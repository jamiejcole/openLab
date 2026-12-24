// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects of voices (AUD-16): what the cue engine says a run's sound goes through, the
//! chain in the mixer that does it, and what rings on once a voice's own sound is over.
//!
//! **Rack.** Every voice of a cue with effects has a [`Rack`]: the list as the cue engine has it
//! for the run, every value where it stands or is moving. The chain itself is built on a thread
//! of its own ([`super::super::chain_builder`]), ahead for a loaded cue and as a spare for one that
//! may start ([`Voices::chains_ahead`]). Its order in the mixer is fixed (`Fit`), so an effect added, moved or removed is another
//! chain; values and ticks are commands to the one that plays.
//!
//! **A late chain.** A voice that starts before its chain is there starts on its sample all the same,
//! without a sound: the mixer holds it down for at most [`WAIT`] and a block, and it comes in
//! where it then is, through its effects. So whatever started with it (a group, a picture) stays
//! in step, and its end is where it was. Past that time it is heard dry, the cue is told of, and
//! its effects come in when they are there. A voice that is to take over from another is not
//! started before its chain is there: that one plays on ([`Rack::is_due`]).
//!
//! **Values a Fade moves** are worked out here: the mixer takes 50 ms to a value, so a moving one
//! is sent where it will be 50 ms on, every [`STEP`], all voices on the same samples.
//!
//! **Hand-overs.** Where one voice of a run takes over from another (a seek, a new rate, plan
//! or device) the old one is released, not cut: its effects ring on for the sound they had, and
//! the new voice's take what comes, so together they sound as one. Such a voice still belongs to
//! the run (`Voices::trails`, then its [`Ring`]): what stops the run stops it. Its compressors' gain
//! reduction goes on in the new chain ([`Rack::take_ready`]).
//!
//! **Rings.** A voice whose own sound is over is gone from the records; what its effects still
//! sound is a [`Ring`] while the mixer lists it (`MixerController::ringing_voices`). The list, not
//! the events, decides, so a lost event leaves nothing ringing here.

use openlab_audio::effects::{self as dsp, Chain, ChainState, EffectSpec, MAX_EFFECTS};
use openlab_audio::{EffectParam, EffectsRefused, VoiceEffects};
use openlab_core::{Effect, EffectId, EffectKind, ParamValue};

use super::super::chain_builder::{BuiltChain, ChainJob, Order};
use super::*;

/// How far ahead a moving value is sent: the time the mixer takes to it.
const REACH: f64 = 0.05;
/// How often a moving value is sent; less than [`REACH`], so the pieces join up.
const STEP: f64 = 0.02;
/// Ringing shorter than this is not shown: an equaliser alone rings 50 ms.
const SHOWN_AFTER: f64 = 0.1;
/// How long a voice is held silent at most for a chain that is not there yet, besides one block (a
/// chain just built reaches the mixer with the next). Building all that the budget of a mixer has
/// room for takes up to 25 ms (measured); past 50 ms a cue would be heard to start late.
pub(super) const WAIT: f64 = 0.05;
/// Memory the chains built ahead may take together, in bytes. The first of them, the next cue to
/// start, has its chain whatever that takes.
const AHEAD_BYTES: f64 = 128e6;

/// The notice of a cue that plays without its effects, or without a change to them, as the
/// processor has no room for more.
pub const EFFECTS_OVER_BUDGET: &str = "effects_over_budget";
/// The notice of a cue whose effects were not there in time ([`WAIT`]).
pub const EFFECTS_LATE: &str = "effects_late";
/// The notice of a cue whose effects could not be built.
pub const EFFECTS_FAILED: &str = "effects_failed";
/// The notice of a cue whose effects faulted while it played.
pub const EFFECT_FAULT: &str = "effect_fault";

/// What is to be done to a voice's effects in its mixer. Effects are named, not numbered: their
/// places are looked up as it is sent, once it is known which chain the voice has.
pub enum ChainCommand {
    /// The voice's sound fades out before its effects, which ring on.
    Release { voice: VoiceId, fade: Fade },
    /// `chain` takes the place of what the voice plays through (`None`: it plays dry), if the
    /// mixer has room for it; chains costing `replaces` go for it.
    Install {
        voice: VoiceId,
        chain: Option<Box<VoiceEffects>>,
        replaces: u64,
    },
    Set {
        voice: VoiceId,
        effect: EffectId,
        param: u8,
        value: f32,
    },
    SetOn {
        voice: VoiceId,
        effect: EffectId,
        on: bool,
    },
    /// Every value and tick the chain does not have yet is sent.
    Settle { voice: VoiceId },
}

impl ChainCommand {
    pub fn voice(&self) -> VoiceId {
        match self {
            Self::Release { voice, .. }
            | Self::Install { voice, .. }
            | Self::Set { voice, .. }
            | Self::SetOn { voice, .. }
            | Self::Settle { voice } => *voice,
        }
    }
}

/// A value on its way: where a Fade cue has it on each sample.
#[derive(Clone, Debug)]
struct Glide {
    from: f32,
    start: SampleTime,
    frames: u64,
    curve: RampCurve,
}

#[derive(Clone, Debug)]
struct Knob {
    key: &'static str,
    /// Its number in the mixer's effect.
    param: u8,
    /// Where it stands, or is going.
    value: f32,
    glide: Option<Glide>,
}

impl Knob {
    fn at(&self, t: SampleTime) -> f32 {
        match &self.glide {
            Some(g) => {
                let pos = t.saturating_sub(g.start);
                g.curve.gain(g.from, self.value, pos, g.frames)
            }
            None => self.value,
        }
    }
}

/// One effect of a voice.
#[derive(Clone, Debug)]
struct Unit {
    id: EffectId,
    kind: EffectKind,
    /// `kind` as the mixer has it.
    dsp: dsp::EffectKind,
    on: bool,
    knobs: Vec<Knob>,
}

/// The mixer's effect for `kind`; `None` for a picture's, which the stage host draws.
pub(in crate::control) fn dsp_kind(kind: EffectKind) -> Option<dsp::EffectKind> {
    Some(match kind {
        EffectKind::Eq => dsp::EffectKind::Eq,
        EffectKind::Compressor => dsp::EffectKind::Compressor,
        EffectKind::Delay => dsp::EffectKind::Delay,
        EffectKind::Reverb => dsp::EffectKind::Reverb,
        EffectKind::Colour
        | EffectKind::Exposure
        | EffectKind::Gamma
        | EffectKind::Tint
        | EffectKind::Invert
        | EffectKind::Temperature
        | EffectKind::Key
        | EffectKind::Shutter
        | EffectKind::Blur
        | EffectKind::Sharpen
        | EffectKind::Bloom
        | EffectKind::Shadow => return None,
    })
}

impl Unit {
    /// `None` for an effect openLab does not have or one of a picture, which is not heard.
    fn of(effect: &Effect) -> Option<Self> {
        let kind = effect.kind()?;
        let dsp = dsp_kind(kind)?;
        let knobs = effect.params().filter_map(|(spec, value)| {
            let key: &'static str = spec.key.as_ref();
            let param = dsp.param(key)?;
            Some(Knob {
                key,
                param: u8::try_from(param).ok()?,
                value: match value {
                    ParamValue::Switch(on) => f32::from(u8::from(on)),
                    ParamValue::Number(v) => v as f32,
                },
                glide: None,
            })
        });
        Some(Unit {
            id: effect.id,
            kind,
            dsp,
            on: effect.on,
            knobs: knobs.collect(),
        })
    }
}

/// The effects of a chain in their order, and what it was last told of each.
#[derive(Clone, Debug)]
struct Fit(Vec<Fitted>);

#[derive(Clone, Debug)]
struct Fitted {
    id: EffectId,
    kind: EffectKind,
    on: bool,
    values: Vec<f32>,
}

impl Fit {
    /// For each of its effects, its place in `before`, if it is there.
    fn places_in(&self, before: &Fit) -> [Option<u8>; MAX_EFFECTS] {
        let mut places = [None; MAX_EFFECTS];
        for (place, f) in places.iter_mut().zip(&self.0) {
            let same = |b: &Fitted| (b.id, b.kind) == (f.id, f.kind);
            *place = (before.0.iter().position(same)).and_then(|p| u8::try_from(p).ok());
        }
        places
    }
}

/// The chain that is to take the place of the one the voice has.
enum Next {
    None,
    /// Being built, for a rate and channels, before those built ahead if `urgent`.
    Ordered {
        ticket: u64,
        fit: Fit,
        format: (u32, u16),
        urgent: bool,
    },
    /// Built, for a rate and channels; the voice is not in the mixer yet.
    Ready(Box<VoiceEffects>, Fit, (u32, u16)),
    /// Handed to the control loop with this turn's commands.
    Sent(Fit),
}

/// The chain a voice plays through.
struct Playing {
    fit: Fit,
    /// What it takes of its mixer's budget.
    cost: u64,
    state: ChainState,
}

pub(in crate::control) struct Rack {
    units: Vec<Unit>,
    /// The rate and channels its voice plays at, once known.
    format: Option<(u32, u16)>,
    next: Next,
    playing: Option<Playing>,
    /// The voice was started without its chain: the mixer holds it silent for so many frames at most,
    /// until it is there (0: it is too short to wait, and plays dry until then).
    awaited: Option<u64>,
    /// The latest sample a moving value was sent for: nothing sent later may come before it, or
    /// that value would have the last word.
    sent_until: SampleTime,
    /// What it should play through could not be had: not tried again until the list changes.
    dry: bool,
}

impl Rack {
    /// The rack of a cue holding `list`; `None` when nothing of it is heard.
    pub(in crate::control) fn of(list: &openlab_core::Effects) -> Option<Box<Self>> {
        let units: Vec<Unit> = list.iter().filter_map(Unit::of).collect();
        (!units.is_empty()).then(|| Box::new(Self::with(units)))
    }

    fn with(units: Vec<Unit>) -> Self {
        Self {
            units,
            format: None,
            next: Next::None,
            playing: None,
            awaited: None,
            sent_until: 0,
            dry: false,
        }
    }

    /// The rack of a voice taking over from this one's: the same list, values and moves.
    pub(super) fn handed_on(&self) -> Box<Self> {
        Box::new(Self {
            dry: self.dry,
            ..Self::with(self.units.clone())
        })
    }

    /// The list is now `list`, at the values given there.
    pub(in crate::control) fn relist(&mut self, list: &openlab_core::Effects) {
        self.units = list.iter().filter_map(Unit::of).collect();
        self.dry = false;
        let keeps = match &self.next {
            Next::Ordered { fit, .. } | Next::Ready(_, fit, _) => self.has(fit),
            Next::Sent(_) | Next::None => true,
        };
        if !keeps {
            self.next = Next::None;
        }
    }

    /// Its voice plays at `format`: a chain made for another is of no use.
    pub(in crate::control) fn play_at(&mut self, format: (u32, u16)) {
        self.format = Some(format);
        if let Next::Ordered { format: made, .. } | Next::Ready(_, _, made) = &self.next
            && *made != format
        {
            self.next = Next::None;
        }
    }

    /// Whether its voice, starting now, would be heard without effects that are on their way.
    pub(super) fn is_due(&self) -> bool {
        let on_its_way = self.wants_chain() || matches!(self.next, Next::Ordered { .. });
        on_its_way && !self.dry && self.units.iter().any(|u| u.on)
    }

    /// Whether `fit` has the effects of the list in their order.
    fn has(&self, fit: &Fit) -> bool {
        let (list, fit) = (self.units.iter(), fit.0.iter());
        list.map(|u| (u.id, u.kind)).eq(fit.map(|f| (f.id, f.kind)))
    }

    /// Whether the voice plays through a chain: stopped, it may ring.
    fn chained(&self) -> bool {
        self.playing.is_some() || matches!(self.next, Next::Sent(_))
    }

    pub(in crate::control) fn cost(&self) -> u64 {
        self.playing.as_ref().map_or(0, |p| p.cost)
    }

    pub(in crate::control) fn wants_chain(&self) -> bool {
        !self.dry
            && !self.units.is_empty()
            && matches!(self.next, Next::None)
            && !self.playing.as_ref().is_some_and(|p| self.has(&p.fit))
    }

    /// Asks for the chain of the list, its values as they are on sample `at`.
    pub(in crate::control) fn order(
        &mut self,
        ticket: u64,
        at: SampleTime,
        urgent: bool,
    ) -> Option<ChainJob> {
        let (rate, channels) = self.format?;
        let mut effects = Vec::with_capacity(self.units.len());
        let mut fit = Vec::with_capacity(self.units.len());
        for unit in &self.units {
            let mut spec = EffectSpec::new(unit.dsp);
            spec.on = unit.on;
            let values: Vec<f32> = unit.knobs.iter().map(|k| k.at(at)).collect();
            for (knob, value) in unit.knobs.iter().zip(&values) {
                spec.set(usize::from(knob.param), *value);
            }
            effects.push(spec);
            fit.push(Fitted {
                id: unit.id,
                kind: unit.kind,
                on: unit.on,
                values,
            });
        }
        self.next = Next::Ordered {
            ticket,
            fit: Fit(fit),
            format: (rate, channels),
            urgent,
        };
        Some(ChainJob {
            ticket,
            rate,
            channels,
            effects,
            urgent,
            audition: false,
        })
    }

    /// The ticket of a chain asked for ahead, of which a started voice is waiting now.
    fn hurry(&mut self) -> Option<u64> {
        match &mut self.next {
            Next::Ordered { ticket, urgent, .. } if !*urgent => {
                *urgent = true;
                Some(*ticket)
            }
            _ => None,
        }
    }

    pub(in crate::control) fn waits_for(&self, ticket: u64) -> bool {
        matches!(&self.next, Next::Ordered { ticket: t, .. } if *t == ticket)
    }

    /// The chain asked for arrived. Whether it could be built.
    pub(in crate::control) fn built(
        &mut self,
        chain: Result<Box<VoiceEffects>, String>,
    ) -> Result<(), String> {
        let Next::Ordered { fit, format, .. } = std::mem::replace(&mut self.next, Next::None)
        else {
            return Ok(());
        };
        let chain = chain.inspect_err(|_| self.dry = true)?;
        self.next = Next::Ready(chain, fit, format);
        Ok(())
    }

    /// The chain built for a voice of `format`, on its way to the mixer. It comes in in the middle of
    /// a sound, in place of the chain `over` (another voice's) or the one its voice has, and goes
    /// on from the gain reduction of the same effects there.
    fn take_ready(
        &mut self,
        format: (u32, u16),
        over: Option<(&Fit, ChainState)>,
    ) -> Option<Box<VoiceEffects>> {
        match std::mem::replace(&mut self.next, Next::None) {
            Next::Ready(mut chain, fit, made) if made == format => {
                let own = self.playing.as_ref().map(|p| (&p.fit, p.state.clone()));
                if let Some((before, state)) = over.or(own) {
                    chain.follow(state, fit.places_in(before));
                }
                self.next = Next::Sent(fit);
                Some(chain)
            }
            // Its device has another rate since.
            Next::Ready(..) => None,
            other => {
                self.next = other;
                None
            }
        }
    }

    /// [`Self::take_ready`] for effects of an output, in place of those `before` plays through.
    pub(in crate::control) fn take_over(
        &mut self,
        format: (u32, u16),
        before: Option<&Rack>,
    ) -> Option<Box<VoiceEffects>> {
        let before = before.and_then(|b| b.playing.as_ref());
        self.take_ready(format, before.map(|p| (&p.fit, p.state.clone())))
    }

    /// Whether its chain is being built.
    pub(in crate::control) fn is_ordered(&self) -> bool {
        matches!(self.next, Next::Ordered { .. })
    }

    /// The chain sent is in, or was refused: then what played plays on, and no other is asked for
    /// until [`Self::retry`] or a change of the list.
    pub(in crate::control) fn installed(&mut self, chain: Option<(u64, ChainState)>) {
        if let Next::Sent(fit) = std::mem::replace(&mut self.next, Next::None)
            && let Some((cost, state)) = chain
        {
            self.playing = Some(Playing { fit, cost, state });
        } else {
            self.dry = true;
        }
    }

    /// Its chain is out, and no other is asked for as [`Self::installed`] says.
    pub(in crate::control) fn taken_out(&mut self) {
        self.playing = None;
        self.next = Next::None;
        self.dry = true;
    }

    pub(in crate::control) fn retry(&mut self) {
        self.dry = false;
    }

    /// A Fade cue or an edit moves a value from sample `at` on. Whether the list has it.
    fn aim(
        &mut self,
        (effect, param): (EffectId, &str),
        (at, to, frames): (SampleTime, f32, u64),
        curve: &RampCurve,
        reach: u64,
    ) -> bool {
        let unit = self.units.iter_mut().find(|u| u.id == effect);
        let Some(knob) = unit.and_then(|u| u.knobs.iter_mut().find(|k| k.key == param)) else {
            return false;
        };
        let from = knob.at(at);
        knob.value = to;
        knob.glide = (frames > reach).then(|| Glide {
            from,
            start: at,
            frames,
            curve: curve.clone(),
        });
        true
    }

    /// Every value on its way is a `later` later, or starts on `from` if it was to start since
    /// the pause `paused` (the voice stood still until `from`).
    pub(super) fn stood_still(&mut self, paused: SampleTime, from: SampleTime) {
        let glides = self.units.iter_mut().flat_map(|u| &mut u.knobs);
        for g in glides.filter_map(|k| k.glide.as_mut()) {
            g.start = if g.start >= paused {
                g.start.max(from)
            } else {
                g.start.saturating_add(from.saturating_sub(paused))
            };
        }
    }

    /// The moving values where they are on sample `at`.
    fn moving_at(&self, at: SampleTime) -> Vec<(EffectId, u8, f32)> {
        let knobs = (self.units.iter()).flat_map(|u| u.knobs.iter().map(|k| (u.id, k)));
        knobs
            .filter(|(_, k)| k.glide.is_some())
            .map(|(id, k)| (id, k.param, k.at(at)))
            .collect()
    }

    fn glides(&self) -> bool {
        (self.units.iter()).any(|u| u.knobs.iter().any(|k| k.glide.is_some()))
    }

    /// The moving values as they are to be sent on sample `at`, those that arrive no longer
    /// moving.
    fn step(&mut self, at: SampleTime, reach: u64) -> Vec<(EffectId, u8, f32)> {
        let then = at.saturating_add(reach);
        let mut values = Vec::new();
        self.sent_until = at;
        for unit in &mut self.units {
            for knob in &mut unit.knobs {
                let Some(g) = &knob.glide else { continue };
                if at < g.start {
                    continue;
                }
                values.push((unit.id, knob.param, knob.at(then)));
                if then >= g.start.saturating_add(g.frames) {
                    knob.glide = None;
                }
            }
        }
        values
    }

    /// What the chain that plays has not been told: values where they are on `at`, and ticks.
    pub(in crate::control) fn unsettled(
        &mut self,
        at: SampleTime,
    ) -> (Vec<EffectParam>, Vec<(u8, bool)>) {
        let (mut values, mut ticks) = (Vec::new(), Vec::new());
        let Some(playing) = &mut self.playing else {
            return (values, ticks);
        };
        for (place, f) in playing.fit.0.iter_mut().enumerate() {
            let (Ok(place), Some(unit)) = (
                u8::try_from(place),
                self.units.iter().find(|u| u.id == f.id && u.kind == f.kind),
            ) else {
                continue;
            };
            for (knob, told) in unit.knobs.iter().zip(&mut f.values) {
                let value = knob.at(at);
                if *told != value {
                    *told = value;
                    values.push(EffectParam {
                        effect: place,
                        param: knob.param,
                        value,
                    });
                }
            }
            if f.on != unit.on {
                f.on = unit.on;
                ticks.push((place, unit.on));
            }
        }
        (values, ticks)
    }
}

/// What a voice that is over still sounds.
pub(super) struct Ring {
    pub(super) cue: CueId,
    /// The run it is part of: its own, or the one that took over from it.
    pub(super) run: RunId,
    pub(super) preview: bool,
    /// The patch slots it sounds through.
    pub(super) slots: Vec<u16>,
    /// The outputs it was given levels for.
    pub(super) levelled: usize,
    /// See [`VoiceRec::on_primary`].
    pub(super) on_primary: bool,
    pub(super) hushed: super::hush::Hushed,
}

/// A run whose own voice is over: the cue engine is told when what it left ringing is too.
pub(super) struct Left {
    pub(super) cue: CueId,
    /// When the cue engine was first seen to know its tail.
    since: Option<SampleTime>,
    /// The cue engine was told that it sounds.
    told: bool,
}

/// Whether voice `voice` has its effects from what was just sent.
pub(in crate::control) enum Installed {
    /// They cost this much, and tell their gain reduction there.
    In(u64, ChainState),
    /// It plays dry, as asked.
    Out,
    /// The mixer does not take them, and why.
    Refused(Option<EffectsRefused>),
}

impl VoiceRec {
    /// Whether it plays through effects: stopped, it may ring.
    pub(super) fn chained(&self) -> bool {
        self.rack.as_ref().is_some_and(|r| r.chained())
    }

    /// It has begun to sound without the effects it waited for by sample `at`.
    fn began_dry(&self, at: SampleTime) -> bool {
        let awaited = self.rack.as_ref().and_then(|k| k.awaited);
        let began = self.start_at.saturating_add(self.paused_frames);
        self.paused_at.is_none() && awaited.is_some_and(|wait| at > began.saturating_add(wait))
    }

    /// The earliest sample a command to its effects sent now may be dated.
    fn reached_from(&self, now: SampleTime) -> SampleTime {
        let sent = self.rack.as_ref().map_or(0, |k| k.sent_until);
        now.max(self.began()).max(sent)
    }

    /// Paused on `date`: its moving values wait where that finds them, though the mixer is on its
    /// way to where they were to be a moment on.
    pub(super) fn hold_values(&self, id: VoiceId, date: SampleTime, fx: &mut Effects) {
        let at = self.reached_from(date);
        let moving = self.rack.iter().flat_map(|k| k.moving_at(date));
        fx.chains.extend(moving.map(|(effect, param, value)| {
            let set = ChainCommand::Set {
                voice: id,
                effect,
                param,
                value,
            };
            (at, set)
        }));
    }
}

impl Voices {
    /// Run `from` goes on as run `to`: what rings of it does too.
    pub(super) fn rekey_rings(&mut self, from: RunId, to: RunId) {
        for run in self.trails.values_mut().filter(|r| **r == from) {
            *run = to;
        }
        for (run, _) in (self.outgoing.values_mut()).filter(|(run, _)| *run == from) {
            *run = to;
        }
        for ring in self.rings.values_mut().filter(|r| r.run == from) {
            ring.run = to;
        }
        if let Some(left) = self.left.remove(&from) {
            self.left.insert(to, left);
        }
    }

    /// The voices that sound for `run` besides its own: those it was moved on from, and what
    /// rings of it.
    pub(super) fn trailing(&self, run: RunId) -> Vec<VoiceId> {
        if self.trails.is_empty() && self.rings.is_empty() {
            return Vec::new();
        }
        let trails = self.trails.iter().filter(|(_, r)| **r == run);
        let rings = self.rings.iter().filter(|(_, r)| r.run == run);
        let mut ids: Vec<VoiceId> = (trails.map(|(id, _)| *id))
            .chain(rings.map(|(id, _)| *id))
            .collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    /// Voice `old` goes on sample `at` over `fade`, run `run` going on without it: what its
    /// effects hold rings on.
    pub(super) fn let_go(
        &mut self,
        old: VoiceId,
        run: RunId,
        (at, fade): (SampleTime, Fade),
        fx: &mut Effects,
    ) {
        if self.recs.get(&old).is_some_and(VoiceRec::chained) {
            self.trails.insert(old, run);
            let release = ChainCommand::Release { voice: old, fade };
            fx.chains.push((at, release));
        } else {
            let gone = at.saturating_add(fade.frames);
            self.outgoing.insert(old, (run, gone));
            let stop = CommandKind::StopVoice { voice: old, fade };
            fx.commands.push((at, stop));
        }
    }

    /// The sound of voice `id` goes on sample `at`, what its effects hold ringing on, unless it
    /// was told so already.
    pub fn release_voice(&mut self, id: VoiceId, at: SampleTime, fx: &mut Effects) {
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        if std::mem::replace(&mut r.released, true) {
            return;
        }
        let fade = Fade::NONE;
        if r.chained() {
            fx.chains
                .push((at, ChainCommand::Release { voice: id, fade }));
        } else {
            fx.commands
                .push((at, CommandKind::StopVoice { voice: id, fade }));
        }
    }

    /// Record `id` starts: its cue's effects as they are now, keeping a chain made ahead for them.
    pub(super) fn rack_up(&mut self, id: VoiceId, env: &Env<'_>) {
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let list = cue_of(env, r.cue).and_then(|c| c.kind.effects());
        match (&mut r.rack, list) {
            (Some(rack), Some(list)) => rack.relist(list),
            (rack, Some(list)) => *rack = Rack::of(list),
            (_, None) => {}
        }
    }

    /// Voice `id` was put in the mixer to start on `at`, playing `format` (rate, channels), in
    /// place of `over` if given: its chain goes with it if it is there. If it is not, the frames the
    /// mixer is to hold the voice silent for it at most: `wait`, or 0 when none is to come.
    pub(super) fn chain_start(
        &mut self,
        id: VoiceId,
        at: SampleTime,
        format: (u32, u16),
        (over, wait): (Option<VoiceId>, u64),
        fx: &mut Effects,
    ) -> u64 {
        let old = over.and_then(|o| self.recs.get(&o)?.rack.as_ref()?.playing.as_ref());
        let replaces = old.map_or(0, |p| p.cost);
        let old = old.map(|p| (p.fit.clone(), p.state.clone()));
        let Some(rack) = self.recs.get_mut(&id).and_then(|r| r.rack.as_mut()) else {
            return 0;
        };
        // Its values stood still until it started, but for a voice's that takes over.
        if over.is_none() {
            rack.stood_still(0, at);
            // Another chain is made for its next start.
            self.freed = true;
        }
        rack.play_at(format);
        let old = old.as_ref().map(|(fit, state)| (fit, state.clone()));
        if let Some(chain) = rack.take_ready(format, old) {
            let install = ChainCommand::Install {
                voice: id,
                chain: Some(chain),
                replaces,
            };
            fx.chains.push((at, install));
            return 0;
        }
        rack.awaited = rack.is_due().then_some(wait);
        rack.awaited.unwrap_or(0)
    }

    /// A voice that played to its end without the effects it waited for is told of.
    pub(super) fn ended_waiting(r: &mut VoiceRec, reason: FinishReason, fx: &mut Effects) {
        let awaited = r.rack.as_mut().and_then(|k| k.awaited.take());
        if awaited.is_some() && matches!(reason, FinishReason::OutPoint | FinishReason::EndOfStream)
        {
            fx.notices.push(late_notice(r.cue));
        }
    }

    /// The cues that are heard without the effects they waited for are told of.
    pub(in crate::control) fn late_chains(&mut self, now: SampleTime, fx: &mut Effects) {
        for r in self.recs.values_mut() {
            let late = matches!(r.phase, Phase::Playing) && r.began_dry(now);
            if late && let Some(rack) = &mut r.rack {
                rack.awaited = None;
                fx.notices.push(late_notice(r.cue));
            }
        }
    }

    /// The records an action on the effects of `run` reaches: its own, and, while that waits to
    /// take over from a voice, the one that sounds.
    fn racked(&self, run: RunId) -> impl Iterator<Item = VoiceId> + use<> {
        let own = self.by_run.get(&run).copied();
        let old = own
            .and_then(|id| self.recs.get(&id))
            .and_then(|r| r.replaces);
        own.into_iter().chain(old)
    }

    /// `Action::Ramp` of a value of an effect.
    pub(super) fn fade_effect(
        &mut self,
        run: RunId,
        what: (EffectId, &str),
        to: (SampleTime, f32, u64),
        curve: &RampCurve,
        env: &Env<'_>,
        fx: &mut Effects,
    ) {
        let reach = seconds_to_samples(REACH, env.rate);
        for id in self.racked(run) {
            let Some(r) = self.recs.get_mut(&id) else {
                continue;
            };
            let at = r.reached_from(to.0);
            let (playing, paused) = (matches!(r.phase, Phase::Playing), r.paused_at.is_some());
            let Some(rack) = r.rack.as_mut() else {
                continue;
            };
            if !rack.aim(what, to, curve, reach) || !playing {
                continue;
            }
            let unit = rack.units.iter().find(|u| u.id == what.0);
            let Some(knob) = unit.and_then(|u| u.knobs.iter().find(|k| k.key == what.1)) else {
                continue;
            };
            // A paused voice's goes on from its resume.
            if knob.glide.is_some() && paused {
                continue;
            }
            let set = ChainCommand::Set {
                voice: id,
                effect: what.0,
                param: knob.param,
                value: knob.at(at.saturating_add(reach)),
            };
            fx.chains.push((at, set));
        }
    }

    /// `Action::SwitchEffect`.
    pub(super) fn switch_effect(
        &mut self,
        run: RunId,
        at: SampleTime,
        (effect, on): (EffectId, bool),
        fx: &mut Effects,
    ) {
        for id in self.racked(run) {
            let Some(r) = self.recs.get_mut(&id) else {
                continue;
            };
            let (at, playing) = (r.reached_from(at), matches!(r.phase, Phase::Playing));
            let units = r.rack.iter_mut().flat_map(|rack| &mut rack.units);
            for unit in units.filter(|u| u.id == effect) {
                unit.on = on;
            }
            if playing {
                let voice = id;
                fx.chains
                    .push((at, ChainCommand::SetOn { voice, effect, on }));
            }
        }
    }

    /// `Action::SetEffects`: the chain for the new list is asked for at the end of the turn
    /// ([`Self::order_chains`]), what plays playing on until it is there.
    pub(super) fn set_effects(
        &mut self,
        run: RunId,
        at: SampleTime,
        list: &openlab_core::Effects,
        fx: &mut Effects,
    ) {
        for id in self.racked(run) {
            let Some(r) = self.recs.get_mut(&id) else {
                continue;
            };
            let (at, playing) = (r.reached_from(at), matches!(r.phase, Phase::Playing));
            let format = r.format();
            match &mut r.rack {
                Some(rack) => rack.relist(list),
                rack => *rack = Rack::of(list),
            }
            let Some(rack) = r.rack.as_mut() else {
                continue;
            };
            rack.format = rack.format.or(format);
            if !playing {
                continue;
            }
            let voice = id;
            if !rack.units.is_empty() {
                // Nothing to tell a chain that is about to go; one that stays has the new values.
                if (rack.playing.as_ref()).is_some_and(|p| rack.has(&p.fit)) {
                    fx.chains.push((at, ChainCommand::Settle { voice }));
                }
            } else if rack.chained() || rack.awaited.take().is_some() {
                let install = ChainCommand::Install {
                    voice,
                    chain: None,
                    replaces: rack.cost(),
                };
                fx.chains.push((at, install));
            }
        }
    }

    /// The moving values of every voice that are due before `now + window`, each voice's on the
    /// same samples.
    pub fn step_effects(&mut self, env: &Env<'_>, fx: &mut Effects) {
        let moving = |r: &VoiceRec| {
            matches!(r.phase, Phase::Playing)
                && r.paused_at.is_none()
                && r.rack.as_ref().is_some_and(|k| k.glides())
        };
        if !self.recs.values().any(moving) {
            return;
        }
        let (reach, step) = (
            seconds_to_samples(REACH, env.rate),
            seconds_to_samples(STEP, env.rate).max(1),
        );
        let mut at = self.next_step.max(env.now);
        while at < env.now.saturating_add(env.window) {
            for (&id, r) in &mut self.recs {
                if !moving(r) || r.reached_from(at) > at {
                    continue;
                }
                let values = r.rack.iter_mut().flat_map(|k| k.step(at, reach));
                fx.chains.extend(values.map(|(effect, param, value)| {
                    let set = ChainCommand::Set {
                        voice: id,
                        effect,
                        param,
                        value,
                    };
                    (at, set)
                }));
            }
            at = at.saturating_add(step);
        }
        self.next_step = at;
    }

    /// The chains voices want and nobody builds yet, each to be asked for now.
    pub(in crate::control) fn order_chains(
        &mut self,
        now: SampleTime,
        mut ticket: impl FnMut() -> u64,
    ) -> Vec<Order> {
        let mut orders = Vec::new();
        // In the order they started: the first asked for are the first there is room for.
        let mut ids: Vec<VoiceId> = (self.recs.iter())
            .filter(|(_, r)| {
                (r.rack.as_ref())
                    .is_some_and(|k| k.wants_chain() || matches!(k.next, Next::Ordered { .. }))
            })
            .filter(|(_, r)| !r.retired && !matches!(r.phase, Phase::Ended))
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable_by_key(|id| id.0);
        let audition = self.auditions;
        let build = |job| Order::Build(ChainJob { audition, ..job });
        for id in ids {
            let Some(r) = self.recs.get_mut(&id) else {
                continue;
            };
            let format = r.format();
            let urgent = !matches!(r.phase, Phase::Waiting { start: None, .. });
            let Some(rack) = r.rack.as_mut() else {
                continue;
            };
            if !rack.wants_chain() {
                orders.extend(urgent.then(|| rack.hurry()).flatten().map(Order::Hurry));
                continue;
            }
            rack.format = format.or(rack.format);
            if rack.format.is_some() {
                orders.extend(rack.order(ticket(), now, urgent).map(build));
            }
        }
        for cue in std::mem::take(&mut self.ahead) {
            if let Some(rack) = self.spares.get_mut(&cue).filter(|k| k.wants_chain()) {
                orders.extend(rack.order(ticket(), now, false).map(Order::Build));
            }
        }
        orders
    }

    /// Whether a voice here waits for the chain asked for as `ticket`.
    pub(in crate::control) fn waits_for_chain(&self, ticket: u64) -> bool {
        let racks = self.recs.values().filter_map(|r| r.rack.as_ref());
        racks
            .chain(self.spares.values())
            .any(|k| k.waits_for(ticket))
    }

    /// A chain asked for as `ticket` is there: it goes into its voice, or waits for its start.
    pub(in crate::control) fn chain_built(
        &mut self,
        ticket: u64,
        chain: BuiltChain,
        now: SampleTime,
        fx: &mut Effects,
    ) {
        if let Some(rack) = self.spares.values_mut().find(|k| k.waits_for(ticket)) {
            // The start asks again, and tells the operator.
            let _ = rack.built(chain.0);
            return;
        }
        // Nobody's any more: its cue was stopped, or its effects changed again.
        let waits = |r: &VoiceRec| r.rack.as_ref().is_some_and(|k| k.waits_for(ticket));
        let Some((&id, r)) = self.recs.iter_mut().find(|(_, r)| waits(r)) else {
            return;
        };
        let at = r.reached_from(now);
        let playing = matches!(r.phase, Phase::Playing) && !r.retired;
        let (cue, late) = (r.cue, r.began_dry(at));
        let Some(rack) = r.rack.as_mut() else { return };
        if let Err(why) = rack.built(chain.0) {
            let text = format!("the cue plays without its effects: {why}");
            fx.notices.push((EFFECTS_FAILED, text, Some(cue)));
            if rack.awaited.take().is_some() {
                let install = ChainCommand::Install {
                    voice: id,
                    chain: None,
                    replaces: 0,
                };
                fx.chains.push((at, install));
            }
            return;
        }
        if late {
            rack.awaited = None;
            fx.notices.push(late_notice(cue));
        }
        let replaces = rack.cost();
        if playing && let Some(chain) = rack.format.and_then(|f| rack.take_ready(f, None)) {
            let install = ChainCommand::Install {
                voice: id,
                chain: Some(chain),
                replaces,
            };
            fx.chains.push((at, install));
        }
    }

    /// What became of the chain sent for `voice`. Whether the mixer is to be told that the voice waits
    /// for none.
    pub(in crate::control) fn chain_installed(
        &mut self,
        voice: VoiceId,
        what: Installed,
        fx: &mut Effects,
    ) -> bool {
        let Some(r) = self.recs.get_mut(&voice) else {
            return false;
        };
        let cue = r.cue;
        let Some(rack) = r.rack.as_mut() else {
            return false;
        };
        let refused = matches!(what, Installed::Refused(_));
        match (what, std::mem::replace(&mut rack.next, Next::None)) {
            (Installed::In(cost, state), Next::Sent(fit)) => {
                rack.playing = Some(Playing { fit, cost, state });
            }
            (Installed::Out, next) => {
                rack.playing = None;
                if !matches!(next, Next::Sent(_)) {
                    rack.next = next;
                }
            }
            (Installed::Refused(Some(EffectsRefused::SampleRate)), Next::Sent(_)) => {
                rack.dry = true;
                let text = "the sample rate of the audio device changed as the cue's effects came \
                            in: they are not heard until it starts again";
                fx.notices
                    .push((EFFECTS_FAILED, text.to_owned(), Some(cue)));
            }
            (Installed::Refused(_), Next::Sent(_)) => {
                rack.dry = true;
                let text = match rack.playing {
                    Some(_) => {
                        "too many effects are playing at once: the change to the cue's effects is \
                         not heard until it starts again"
                    }
                    None => {
                        "too many effects are playing at once: the cue plays without its effects"
                    }
                };
                fx.notices
                    .push((EFFECTS_OVER_BUDGET, text.to_owned(), Some(cue)));
            }
            (_, next) => rack.next = next,
        }
        rack.awaited.take().is_some() && refused
    }

    /// The place of `effect` in the chain `voice` plays through; notes there that `value` of
    /// `param`, or its tick, is sent.
    pub(in crate::control) fn chain_place(
        &mut self,
        voice: VoiceId,
        effect: EffectId,
        value: Option<(u8, f32)>,
        on: Option<bool>,
    ) -> Option<u8> {
        let rack = self.recs.get_mut(&voice)?.rack.as_mut()?;
        let unit = rack.units.iter().find(|u| u.id == effect)?;
        let fit = &mut rack.playing.as_mut()?.fit;
        let same = |f: &Fitted| f.id == effect && f.kind == unit.kind;
        let place = fit.0.iter().position(same)?;
        let fitted = fit.0.get_mut(place)?;
        if let Some((param, value)) = value {
            let k = unit.knobs.iter().position(|k| k.param == param)?;
            *fitted.values.get_mut(k)? = value;
        }
        if let Some(on) = on {
            fitted.on = on;
        }
        u8::try_from(place).ok()
    }

    /// What the chain of `voice` has not been told yet.
    pub(in crate::control) fn chain_unsettled(
        &mut self,
        voice: VoiceId,
        at: SampleTime,
    ) -> (Vec<EffectParam>, Vec<(u8, bool)>) {
        (self.recs.get_mut(&voice))
            .and_then(|r| r.rack.as_mut())
            .map(|rack| rack.unsettled(at))
            .unwrap_or_default()
    }

    /// The mixer took the effects out of `voice`: it plays on dry.
    pub(in crate::control) fn chain_faulted(&mut self, voice: VoiceId, fx: &mut Effects) {
        let id = self.aliases.get(&voice).map_or(voice, |&(cur, _)| cur);
        // One that only rang is over.
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let (cue, retired) = (r.cue, r.retired);
        let Some(rack) = r.rack.as_mut() else { return };
        rack.playing = None;
        rack.next = Next::None;
        rack.dry = true;
        // The voice that took over from it has effects of its own.
        if retired {
            return;
        }
        let text = "the cue's effects failed while it played: it plays on without them";
        fx.notices.push((EFFECT_FAULT, text.to_owned(), Some(cue)));
    }

    /// The voices that play through effects, not those that only ring, and what each takes of its
    /// mixer's budget.
    pub(in crate::control) fn chain_costs(&self) -> impl Iterator<Item = (VoiceId, u64)> + '_ {
        (self.recs.iter())
            .filter(|(_, r)| matches!(r.phase, Phase::Playing) && !r.retired)
            .filter_map(|(id, r)| Some((*id, r.rack.as_ref()?.cost())))
            .filter(|(_, cost)| *cost > 0)
    }

    /// `voice` goes on without its effects: its device now has shorter blocks, which leave no
    /// room for them.
    pub(in crate::control) fn shed_chain(
        &mut self,
        voice: VoiceId,
        now: SampleTime,
        fx: &mut Effects,
    ) {
        let Some(r) = self.recs.get_mut(&voice) else {
            return;
        };
        let (at, cue) = (r.reached_from(now), r.cue);
        let Some(rack) = r.rack.as_mut() else { return };
        rack.dry = true;
        rack.next = Next::None;
        let install = ChainCommand::Install {
            voice,
            chain: None,
            replaces: rack.cost(),
        };
        fx.chains.push((at, install));
        let text = if self.auditions {
            "there is no room left for the audition's effects beside those of the show: it plays on \
             without them"
        } else {
            "the audio device's buffer is too short now for the effects that play: the cue plays on \
             without its effects"
        };
        fx.notices
            .push((EFFECTS_OVER_BUDGET, text.to_owned(), Some(cue)));
    }

    /// `voice` is over in the mixer: what its effects may still sound is kept as ringing until
    /// the mixer no longer lists it.
    pub(super) fn begin_ring(&mut self, voice: VoiceId, id: VoiceId) {
        let trail = self.trails.remove(&id);
        let Some(r) = self.recs.get(&id).filter(|r| r.chained()) else {
            return;
        };
        let ring = Ring {
            cue: r.cue,
            run: trail.unwrap_or(r.run),
            preview: r.preview,
            slots: r.slot.iter().chain(&r.former).copied().collect(),
            levelled: r.levelled,
            on_primary: r.on_primary,
            hushed: r.hushed,
        };
        self.rings.insert(voice, ring);
    }

    /// The mixers say which voices only ring (`ringing`): what is not among them is over. A
    /// voice whose end was lost to a full event queue is found there still counted as playing,
    /// two looks running, and ended.
    pub fn settle_rings(
        &mut self,
        ringing: &HashSet<VoiceId>,
        rendered: SampleTime,
        held: Held<'_>,
        fx: &mut Effects,
    ) {
        if !ringing.is_empty() {
            let mut lost = Vec::new();
            for (id, r) in &mut self.recs {
                let rings = matches!(r.phase, Phase::Playing) && ringing.contains(id);
                if rings && r.rings_untold {
                    lost.push(*id);
                }
                r.rings_untold = rings;
            }
            for id in lost {
                self.finished(id, rendered, FinishReason::OutPoint, held, fx);
            }
        }
        if self.rings.is_empty() {
            return;
        }
        let gone = &mut self.gone;
        self.rings.retain(|id, ring| {
            let rings = ringing.contains(id);
            if !rings && gone.len() < GONE_LIMIT {
                gone.push((*id, ring.cue));
            }
            rings
        });
    }

    /// The device of `voice` is closed: nothing of it rings any more, whatever its mixer says.
    pub(super) fn drop_ring(&mut self, voice: VoiceId) {
        self.rings.remove(&voice);
    }

    /// The runs `on` says a ringing voice of is on a lost device.
    pub fn ringing_runs(&self, on: impl Fn(VoiceId) -> bool) -> Vec<(CueId, RunId)> {
        let mut runs: Vec<(CueId, RunId)> = (self.rings.iter())
            .filter(|(id, _)| on(**id))
            .map(|(_, r)| (r.cue, r.run))
            .collect();
        runs.sort_unstable();
        runs.dedup();
        runs
    }

    /// Run `run`'s own voice is over (or it never had one in the mixer).
    pub(super) fn leave(&mut self, cue: CueId, run: RunId) {
        let left = Left {
            cue,
            since: None,
            told: false,
        };
        self.left.insert(run, left);
    }

    /// What the cue engine is to be told of the tails of runs that have ended: one that has
    /// sounded [`SHOWN_AFTER`], and those that are over, also when nothing rang. `noted`: it
    /// knows a tail of the run, `held`: it still has the run itself (a Video cue's, whose
    /// picture goes on), so the news waits.
    pub fn tails(
        &mut self,
        noted: impl Fn(RunId) -> bool,
        held: Held<'_>,
        rendered: SampleTime,
        rate: NonZeroU32,
    ) -> Vec<Input> {
        let mut news = Vec::new();
        let mut left = std::mem::take(&mut self.left);
        left.retain(|&run, l| {
            let (cue, at) = (l.cue, rendered);
            // A move was given up, so the run has its voice still: that tells when it ends.
            if self.by_run.contains_key(&run) {
                return false;
            }
            if !noted(run) {
                return held(cue, run);
            }
            if self.trailing(run).is_empty() {
                news.push(Input::TailEnded { cue, run, at });
                return false;
            }
            let since = *l.since.get_or_insert(rendered);
            if !l.told && rendered >= since.saturating_add(seconds_to_samples(SHOWN_AFTER, rate)) {
                l.told = true;
                news.push(Input::TailBegan { cue, run, at });
            }
            true
        });
        self.left = left;
        news
    }

    /// A spare chain is kept for each cue of `soon` (cues near a playhead, with a key or in a cart),
    /// in its order, then for those that play, for a restart, the latest first: at most `max`,
    /// as far as [`AHEAD_BYTES`] go. A start, a load or a preview takes it.
    pub fn chains_ahead(&mut self, soon: &[CueId], max: usize, env: &Env<'_>) {
        let mut playing: Vec<(VoiceId, CueId)> = (self.recs.iter())
            .filter(|(_, r)| matches!(r.phase, Phase::Playing) && !r.retired && r.rack.is_some())
            .map(|(id, r)| (*id, r.cue))
            .collect();
        playing.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(id.0));
        let mut before = std::mem::take(&mut self.spares);
        self.ahead.clear();
        let mut bytes = 0.0;
        for cue in (soon.iter().copied()).chain(playing.into_iter().map(|(_, cue)| cue)) {
            if self.spares.len() >= max {
                break;
            }
            let c = cue_of(env, cue).filter(|_| !self.spares.contains_key(&cue));
            let list = c.and_then(|c| c.kind.effects()).filter(|l| !l.is_empty());
            let (Some(c), Some(list)) = (c, list) else {
                continue;
            };
            // Not known before its file is probed, or its input open.
            let Ok((ready, _)) = priming::cue_file(c, AuditionOutput::Unchanged, env) else {
                continue;
            };
            let format = (
                rate_for(env, cue, AuditionOutput::Unchanged),
                ready.probed.info.channels,
            );
            let kinds = list.iter().filter_map(|e| dsp_kind(e.kind()?));
            let takes = Chain::line_bytes(format.0, usize::from(format.1), kinds);
            if bytes > 0.0 && bytes + takes > AHEAD_BYTES {
                continue;
            }
            let mut rack = match before.remove(&cue) {
                Some(mut rack) => {
                    // One that could not be built is not tried again on every pass.
                    let dry = rack.dry;
                    rack.relist(list);
                    rack.dry = dry;
                    rack
                }
                None => match Rack::of(list) {
                    Some(rack) => rack,
                    None => continue,
                },
            };
            bytes += takes.max(1.0);
            rack.play_at(format);
            self.ahead.push(cue);
            self.spares.insert(cue, rack);
        }
    }
}

fn late_notice(cue: CueId) -> (&'static str, String, Option<CueId>) {
    let text = "the cue's effects were not ready in time: it began without them, and they come in \
                as soon as they are";
    (EFFECTS_LATE, text.to_owned(), Some(cue))
}

impl Ready {
    /// The rate and channels of its voice.
    fn format(&self) -> (u32, u16) {
        (self.scale.local_rate(), self.stream.channels)
    }
}

impl VoiceRec {
    /// The rate and channels it plays, or its prepared stream will.
    fn format(&self) -> Option<(u32, u16)> {
        match &self.phase {
            Phase::Waiting { prepared, .. } => prepared.as_ref().map(|p| p.format()),
            _ => (self.channels > 0).then(|| (self.scale.local_rate(), self.channels)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The control loop finds the mixer's effects and values by name, and a value the model
    /// takes is one the mixer takes: a mismatch would leave a knob dead or bent.
    #[test]
    fn every_value_of_the_catalogue_is_one_the_mixer_has_in_the_same_range() {
        use openlab_core::ParamRange;
        let sound = |k: &EffectKind| k.medium() == openlab_core::Medium::Sound;
        let ours: Vec<EffectKind> = EffectKind::ALL.into_iter().filter(sound).collect();
        assert_eq!(ours.len(), dsp::EffectKind::ALL.len());
        for kind in EffectKind::ALL {
            assert_eq!(dsp_kind(kind).is_some(), sound(&kind), "{kind:?}");
        }
        for kind in ours {
            let unit = Unit::of(&Effect::new(EffectId(uuid::Uuid::from_u128(1)), kind)).unwrap();
            let theirs = unit.dsp.params();
            assert_eq!(unit.knobs.len(), theirs.len(), "{kind:?}");
            for (spec, knob) in kind.params().iter().zip(&unit.knobs) {
                let p = theirs[usize::from(knob.param)];
                let ends = match &spec.range {
                    ParamRange::Switch { .. } => (0.0, 1.0),
                    ParamRange::Number { min, max, .. } => (*min as f32, *max as f32),
                    ParamRange::Choice { values, .. } => {
                        (values[0] as f32, values[values.len() - 1] as f32)
                    }
                };
                assert_eq!((p.name, p.min, p.max), (knob.key, ends.0, ends.1));
                assert_eq!(p.default, knob.value, "{kind:?} {}", p.name);
            }
        }
    }

    /// A run whose voice is there again after all (a move given up) is not told over before that
    /// voice is.
    #[test]
    fn a_run_that_got_its_voice_back_has_no_tail_yet() {
        let mut v = Voices::new();
        let (cue, run) = (CueId(uuid::Uuid::from_u128(1)), RunId(7));
        let tails = |v: &mut Voices| {
            let rate = NonZeroU32::new(8000).unwrap();
            v.tails(|_| true, &|_, _| true, 100, rate)
        };
        v.leave(cue, run);
        v.insert(VoiceId(1), rec(cue, run, false));
        assert_eq!(tails(&mut v), []);
        v.remove(VoiceId(1));
        assert_eq!(tails(&mut v), [], "it had no effects");
        v.leave(cue, run);
        assert_eq!(tails(&mut v), [Input::TailEnded { cue, run, at: 100 }]);
        assert!(v.is_idle());
    }

    /// Each reason a mixer has not to take a chain is told as what it is.
    #[test]
    fn a_refusal_is_told_for_its_own_reason() {
        let effect = Effect::new(EffectId(uuid::Uuid::from_u128(1)), EffectKind::Eq);
        let full = EffectsRefused::Budget { cost: 2, free: 1 };
        for (why, code, says) in [
            (EffectsRefused::SampleRate, EFFECTS_FAILED, "sample rate"),
            (full, EFFECTS_OVER_BUDGET, "too many effects"),
        ] {
            let (mut v, mut fx) = (Voices::new(), Effects::default());
            let mut rack = Rack::with(vec![Unit::of(&effect).unwrap()]);
            rack.next = Next::Sent(Fit(Vec::new()));
            rack.awaited = Some(464);
            let cue = CueId(uuid::Uuid::from_u128(1));
            let mut r = rec(cue, RunId(7), false);
            r.rack = Some(Box::new(rack));
            v.insert(VoiceId(1), r);
            let dry = v.chain_installed(VoiceId(1), Installed::Refused(Some(why)), &mut fx);
            assert!(dry, "the mixer is told not to wait");
            let (told, text, of) = &fx.notices[0];
            assert_eq!((*told, *of), (code, Some(cue)));
            assert!(text.contains(says), "{text}");
        }
    }

    /// A pause holds a moving value where it is, and one asked for while paused begins on the
    /// resume.
    #[test]
    fn a_value_on_its_way_stands_still_while_its_voice_does() {
        let id = EffectId(uuid::Uuid::from_u128(1));
        let mut rack = Rack::with(vec![Unit::of(&Effect::new(id, EffectKind::Delay)).unwrap()]);
        let mix = (id, "mix");
        assert!(rack.aim(mix, (1000, 100.0, 1000), &RampCurve::LINEAR, 50));
        rack.stood_still(1500, 9000);
        let at = |rack: &Rack, t| rack.units[0].knobs.last().unwrap().at(t);
        assert_eq!(at(&rack, 9000), 62.5, "half way from 25 to 100");
        assert_eq!(at(&rack, 9500), 100.0);
        assert!(rack.aim(mix, (9200, 0.0, 1000), &RampCurve::LINEAR, 50));
        rack.stood_still(9100, 20_000);
        assert_eq!(at(&rack, 20_000), 77.5);
        assert_eq!(at(&rack, 21_000), 0.0);
        // It is sent until it has arrived.
        assert!(rack.step(20_900, 50).len() == 1 && rack.glides());
        assert_eq!(rack.step(20_950, 50), [(id, 4, 0.0)]);
        assert!(!rack.glides());
    }
}
