// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects on the outputs of a patch: one chain for all that plays through it.
//!
//! On a cue output the chain takes the patch's bus before the matrix, so the output's level, mute
//! and polarity come after it. On a device output it takes what the matrix sends there. Its level,
//! mute and solo have to come after it too, or muting it would leave it ringing; so that output is
//! *split* ([`CommandKind::SplitOutput`]): the matrix leaves them out, and they are gains of their
//! own, the matrix's row after the last cue output.
//!
//! A chain rings on by itself when nothing plays through it any more, and sleeps, free of cost,
//! once it is quiet. A patch without any takes none of the paths here.
//!
//! [`CommandKind::SplitOutput`]: crate::CommandKind::SplitOutput

use crate::gain::{Curve, Fade, Param, Shapes, sanitize_gain};

use super::commands::Outbox;
use super::inserts::{AdmittedEffects, EffectParam, Inserts, Sound};
use super::{MAX_CUE_OUTPUTS, Mixer, Patch, SampleTime};

/// Most outputs with effects a mixer is given at once.
pub const MAX_OUTPUT_CHAINS: usize = 128;
/// As many again for those that fade out as others take their place.
pub(super) const OUTPUT_POOL: usize = 2 * MAX_OUTPUT_CHAINS;

/// An output of a patch (0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OutputSide {
    Cue(u16),
    Device(u16),
}

/// What a chain on outputs is known by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OutputPlace {
    pub patch: u16,
    pub side: OutputSide,
    /// This output and the next go through it together.
    pub pair: bool,
}

impl OutputPlace {
    pub fn channels(self) -> u16 {
        1 + u16::from(self.pair)
    }

    /// The first output and the one after the last.
    fn range(self) -> (usize, usize) {
        let (OutputSide::Cue(first) | OutputSide::Device(first)) = self.side;
        let first = usize::from(first);
        (first, first + usize::from(self.channels()))
    }
}

/// What the control thread sends to the effects of outputs ([`MixerController::send_outputs`]),
/// as [`EffectCommand`] to a voice's.
///
/// [`MixerController::send_outputs`]: crate::MixerController::send_outputs
/// [`EffectCommand`]: crate::EffectCommand
#[derive(Debug)]
pub enum OutputCommand {
    /// What plays through the output goes through these effects from now on (none: dry), over the
    /// de-zipper; at once where nothing sounds. Refused ([`EffectEvent::OutputFaulted`]) when they
    /// are not for it.
    ///
    /// [`EffectEvent::OutputFaulted`]: crate::EffectEvent::OutputFaulted
    Replace {
        output: OutputPlace,
        effects: Option<Box<AdmittedEffects>>,
    },
    Set {
        output: OutputPlace,
        values: Box<[EffectParam]>,
    },
    SetOn {
        output: OutputPlace,
        effect: u8,
        on: bool,
    },
}

impl OutputCommand {
    pub fn output(&self) -> OutputPlace {
        match self {
            OutputCommand::Replace { output, .. }
            | OutputCommand::Set { output, .. }
            | OutputCommand::SetOn { output, .. } => *output,
        }
    }
}

/// A place in the mixer's pool of chains on outputs.
pub(super) struct OutputFx {
    place: Option<OutputPlace>,
    fx: Inserts,
    /// 1.0, but while what sounds is being silenced and just after.
    gain: Param,
    /// Silent and empty on this sample.
    ends: Option<SampleTime>,
}

/// Scratch a chain needs, `max_block_frames` a channel.
pub(super) struct Room<'a> {
    pub(super) twin: &'a mut [f32],
    pub(super) gain: &'a mut [f32],
    pub(super) shapes: &'a mut Shapes,
}

impl OutputFx {
    pub(super) fn new() -> Self {
        OutputFx {
            place: None,
            fx: Inserts::of_output(),
            gain: Param::new(1.0),
            ends: None,
        }
    }

    pub(super) fn cost(&self) -> u64 {
        self.fx.cost()
    }

    #[cfg(test)]
    pub(super) fn sabotage(&mut self, how: crate::effects::Sabotage) {
        self.fx.sabotage(how);
    }

    fn rests(&self) -> bool {
        self.ends.is_none() && self.gain.steady() == Some(1.0) && self.fx.rests()
    }

    /// Empty at once.
    pub(super) fn cut(&mut self, outbox: &mut Outbox) {
        self.fx.cut(outbox);
        self.gain.set(1.0);
        self.ends = None;
    }

    fn silence(&mut self, t: SampleTime, fade: Fade, outbox: &mut Outbox) {
        if fade.frames == 0 {
            self.cut(outbox);
            return;
        }
        let end = t.saturating_add(fade.frames);
        if self.ends.is_none_or(|e| end < e) {
            self.gain.ramp_to(0.0, fade.frames, fade.curve);
            self.ends = Some(end);
        }
    }

    /// Something new plays through it from `t` on: what is being silenced goes now.
    fn revive(&mut self, t: SampleTime, dezip: u64) {
        if self.ends.is_some() && self.fx.rests() {
            self.gain.set(1.0);
            self.ends = None;
        } else if self.ends.is_some_and(|e| e > t.saturating_add(dezip)) {
            self.gain.ramp_to(0.0, dezip, Curve::Linear);
            self.ends = Some(t.saturating_add(dezip));
        }
    }

    /// `len` frames from sample `t0` of its outputs, planar with `stride` frames each.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        planar: &mut [f32],
        stride: usize,
        len: usize,
        t0: SampleTime,
        dezip: u64,
        room: &mut Room<'_>,
        outbox: &mut Outbox,
    ) {
        let Some(place) = self.place else { return };
        let channels = usize::from(place.channels());
        // What is no number is not the effects' doing, and would not leave them again.
        for c in planar.chunks_mut(stride).take(channels) {
            for x in c.iter_mut().take(len).filter(|x| !x.is_finite()) {
                *x = 0.0;
            }
        }
        let mut at = 0;
        while at < len {
            let now = t0.saturating_add(at as u64);
            if self.ends.is_some_and(|e| e <= now) {
                self.cut(outbox);
                // Whatever still comes in, comes in softly.
                self.gain.set(0.0);
                self.gain.ramp_to(1.0, dezip, Curve::Linear);
            }
            let left = self.ends.map_or(u64::MAX, |e| e - now);
            let n = usize::try_from(left).unwrap_or(usize::MAX).min(len - at);
            let part = planar.get_mut(at..).unwrap_or_default();
            let sound = Sound {
                planar: &mut *part,
                stride,
                channels,
                twin: &mut *room.twin,
                gain: &mut *room.gain,
                shapes: &mut *room.shapes,
            };
            let (_, faulted) = self.fx.run(sound, n, None, dezip, outbox);
            if faulted {
                outbox.output_faulted(place, now);
            }
            if self.gain.steady() != Some(1.0)
                && let Some(gain) = room.gain.get_mut(..n)
            {
                self.gain.fill(gain, room.shapes);
                for c in part.chunks_mut(stride).take(channels) {
                    c.iter_mut().zip(gain.iter()).for_each(|(x, g)| *x *= g);
                }
            }
            at += n;
        }
    }
}

impl Patch {
    /// Whether it has effects on outputs, or split ones.
    pub(super) fn is_dressed(&self) -> bool {
        self.split != 0 || !self.chains.is_empty()
    }

    pub(super) fn is_split(&self, device_output: usize) -> bool {
        u32::try_from(device_output)
            .ok()
            .and_then(|d| self.split.checked_shr(d))
            .is_some_and(|s| s & 1 == 1)
    }

    /// Ramps gain `(o, d)` of the matrix, or in the row after its last (`rows`) the own gain of a
    /// device output, from where it is.
    pub(super) fn ramp(
        &mut self,
        (o, d, rows): (usize, usize, usize),
        to: (f32, u64, Curve, Option<u8>),
        shapes: &mut Shapes,
    ) {
        let outs = self.post.len();
        let own = o == rows;
        let gain = if own {
            self.post.get_mut(d)
        } else {
            (self.gains.get_mut(o * outs + d)).filter(|_| o < rows && d < outs)
        };
        let Some(g) = gain else { return };
        // Also part way along a patch Fade's own curve.
        let from = g.current_own(shapes, &self.fade_shapes);
        let (gain, frames, curve, slot) = to;
        g.ramp_shaped(from, sanitize_gain(gain), frames, curve, slot);
        if own {
            self.post_dirty = true;
        } else {
            self.dirty = true;
            self.dirty_rows = self.dirty_rows.max(o + 1);
        }
    }

    /// See [`CommandKind::SplitOutput`](crate::CommandKind::SplitOutput).
    pub(super) fn split_output(&mut self, d: usize, gain: f32, shapes: &mut Shapes) {
        let outs = self.post.len();
        if d >= outs || self.is_split(d) {
            return;
        }
        self.split |= 1 << d;
        if let Some(post) = self.post.get_mut(d) {
            post.set(gain);
        }
        if gain > 0.0 && gain != 1.0 {
            for g in self.gains.iter_mut().skip(d).step_by(outs) {
                let now = g.current_own(shapes, &self.fade_shapes);
                g.set(now / gain);
            }
        }
    }

    /// Runs the chains of one side (`device` or cue outputs) over `planar`; a cue output's is the
    /// bus, made live where a chain still sounds. Those that went out for good leave the pool.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_chains(
        &mut self,
        mut device: Option<&mut [f32]>,
        pool: &mut [OutputFx],
        block: usize,
        len: usize,
        t0: SampleTime,
        dezip: u64,
        mut room: Room<'_>,
        outbox: &mut Outbox,
    ) {
        let mut k = 0;
        while let Some(&at) = self.chains.get(k) {
            k += 1;
            let Some(fx) = pool.get_mut(usize::from(at)) else {
                continue;
            };
            let Some(place) = fx.place else { continue };
            let (first, end) = place.range();
            let planar = match (&mut device, place.side) {
                (Some(device), OutputSide::Device(_)) => {
                    if !self.live && fx.rests() {
                        continue;
                    }
                    device.get_mut(first * block..end * block)
                }
                (None, OutputSide::Cue(_)) => {
                    if !(self.live && self.rows > first) && fx.rests() {
                        continue;
                    }
                    self.reach(end, block, len);
                    self.bus.get_mut(first * block..end * block)
                }
                _ => continue,
            };
            let Some(planar) = planar else { continue };
            fx.run(planar, block, len, t0, dezip, &mut room, outbox);
            if !fx.fx.active() && fx.rests() {
                fx.place = None;
                k -= 1;
                self.chains.remove(k);
            }
        }
    }

    /// The split outputs' `split` (planar, `block` frames each) at their own gains into `dev`.
    pub(super) fn mix_split(
        &mut self,
        split: &[f32],
        dev: &mut [f32],
        block: usize,
        tmp: &mut [f32],
        shapes: &mut Shapes,
    ) {
        self.post_dirty = false;
        let columns = dev.chunks_exact_mut(block).zip(split.chunks_exact(block));
        for (d, ((to, from), g)) in columns.zip(&mut self.post).enumerate() {
            if self.split >> d & 1 == 0 {
                continue;
            }
            if g.steady().is_some() {
                tmp.fill(g.current());
            } else {
                g.fill_own(tmp, shapes, &self.fade_shapes);
                self.post_dirty |= g.is_ramping();
            }
            for ((y, x), g) in to.iter_mut().zip(from).zip(tmp.iter()) {
                *y += x * g;
            }
        }
    }

    /// The same gains move on where nothing sounds.
    pub(super) fn advance_post(&mut self, len: usize) {
        if std::mem::take(&mut self.post_dirty) {
            for g in self.post.iter_mut().filter(|g| g.is_ramping()) {
                g.advance(len);
                self.post_dirty |= g.is_ramping();
            }
        }
    }

    /// Whether a chain on a device output sounds though no cue plays.
    pub(super) fn rings_on_device(&self, pool: &[OutputFx]) -> bool {
        self.chains.iter().any(|&at| {
            pool.get(usize::from(at)).is_some_and(|f| {
                matches!(f.place, Some(p) if matches!(p.side, OutputSide::Device(_))) && !f.rests()
            })
        })
    }
}

impl Mixer {
    pub(super) fn apply_outputs(&mut self, cmd: OutputCommand, t: SampleTime) {
        let output = cmd.output();
        match cmd {
            OutputCommand::Replace { effects, .. } => {
                self.replace_output(output, effects, t);
                self.crowded = true;
            }
            OutputCommand::Set { values, .. } => {
                if let Some(f) = self.output_mut(output) {
                    let fresh = f.fx.rests();
                    f.fx.set(&values, fresh);
                    if fresh {
                        f.fx.sleep();
                    }
                }
                self.outbox.give_back_values(values);
            }
            OutputCommand::SetOn { effect, on, .. } => {
                if let Some(f) = self.output_mut(output) {
                    let fresh = f.fx.rests();
                    f.fx.set_on(effect, on, fresh);
                    if fresh {
                        f.fx.sleep();
                    }
                }
            }
        }
    }

    pub(super) fn output_mut(&mut self, output: OutputPlace) -> Option<&mut OutputFx> {
        let patch = self.patches.get(usize::from(output.patch))?;
        let held = |at: &&u16| {
            let f = self.output_fx.get(usize::from(**at));
            f.is_some_and(|f| f.place == Some(output))
        };
        let at = patch.chains.iter().find(held).copied()?;
        self.output_fx.get_mut(usize::from(at))
    }

    fn replace_output(
        &mut self,
        output: OutputPlace,
        effects: Option<Box<AdmittedEffects>>,
        t: SampleTime,
    ) {
        let (dezip, k) = (self.dezip, usize::from(output.patch));
        let quiet = !(self.voices.iter()).any(|v| {
            let on = v.patch == k || v.moving.is_some_and(|m| m.from == k);
            on && v.is_active() && !v.fresh && !v.silent()
        });
        let (first, end) = output.range();
        let width = match output.side {
            OutputSide::Cue(_) => self.cue_outputs.min(MAX_CUE_OUTPUTS),
            OutputSide::Device(_) => self.outputs,
        };
        let known = k < self.patches.len().saturating_sub(1) && end <= width;
        let have = known && self.output_mut(output).is_some();
        let Mixer {
            patches,
            output_fx: pool,
            outbox,
            ..
        } = self;
        let mut room = None;
        if known && !have {
            if effects.is_none() {
                return;
            }
            room = pool.iter().position(|f| f.place.is_none());
        }
        let patch = patches.get_mut(k).filter(|_| have || room.is_some());
        let Some(patch) = patch else {
            if let Some(fx) = effects {
                outbox.give_back_effects(fx);
                outbox.output_faulted(output, t);
            }
            return;
        };
        if let (Some(at), Ok(index)) = (room, u16::try_from(room.unwrap_or_default()))
            && let Some(f) = pool.get_mut(at)
        {
            f.place = Some(output);
            // Within the capacity: it has room for the whole pool.
            patch.chains.push(index);
            if matches!(output.side, OutputSide::Device(_)) {
                (first..end).for_each(|d| patch.split |= 1 << d);
            }
        }
        let held = |at: &&u16| {
            let f = pool.get(usize::from(**at));
            f.is_some_and(|f| f.place == Some(output))
        };
        let Some(at) = patch.chains.iter().find(held).copied() else {
            return;
        };
        let Some(f) = pool.get_mut(usize::from(at)) else {
            return;
        };
        let silent = quiet && f.rests();
        let channels = usize::from(output.channels());
        if !f.fx.replace(effects, channels, silent, dezip, outbox) {
            outbox.output_faulted(output, t);
        }
    }

    /// The chains of patch `patch`, or of all, are silent at the end of `fade`, or at once.
    pub(super) fn silence_outputs(&mut self, patch: Option<u16>, fade: Fade, t: SampleTime) {
        let Mixer {
            output_fx, outbox, ..
        } = self;
        let of = |f: &&mut OutputFx| match f.place {
            Some(p) => patch.is_none_or(|k| k == p.patch),
            None => false,
        };
        (output_fx.iter_mut().filter(of)).for_each(|f| f.silence(t, fade, outbox));
    }

    /// Patch `k` begins afresh: no chains, no split outputs.
    pub(super) fn clear_outputs(&mut self, k: usize) {
        let Mixer {
            patches,
            output_fx,
            outbox,
            ..
        } = self;
        let Some(patch) = patches.get_mut(k) else {
            return;
        };
        for at in patch.chains.drain(..) {
            if let Some(f) = output_fx.get_mut(usize::from(at)) {
                f.fx.clear(outbox);
                f.place = None;
                f.gain.set(1.0);
                f.ends = None;
            }
        }
        patch.split = 0;
        patch.post.iter_mut().for_each(|g| g.set(1.0));
    }

    /// A voice comes onto patch `k` on sample `t`.
    pub(super) fn revive_outputs(&mut self, k: usize, t: SampleTime) {
        let Some(patch) = self.patches.get(k) else {
            return;
        };
        for at in &patch.chains {
            if let Some(f) = self.output_fx.get_mut(usize::from(*at)) {
                f.revive(t, self.dezip);
            }
        }
    }

    /// Patch `k` was reset after a fault: its chains start empty.
    pub(super) fn reset_outputs(&mut self, k: usize) {
        let Mixer {
            patches,
            output_fx,
            outbox,
            ..
        } = self;
        for at in patches.get(k).into_iter().flat_map(|p| &p.chains) {
            if let Some(f) = output_fx.get_mut(usize::from(*at)) {
                f.cut(outbox);
            }
        }
    }

    /// What the chains on outputs take of the budget.
    pub(super) fn outputs_cost(&self) -> u64 {
        self.output_fx.iter().map(OutputFx::cost).sum()
    }

    /// Tells the control thread which patches' chains sound.
    pub(super) fn note_outputs(&mut self) {
        let mut sounding = 0u64;
        for (k, p) in self.patches.iter().enumerate() {
            let of = |at: &u16| self.output_fx.get(usize::from(*at));
            if p.chains.iter().filter_map(of).any(|f| !f.rests()) {
                sounding |= u32::try_from(k)
                    .ok()
                    .and_then(|k| 1u64.checked_shl(k))
                    .unwrap_or(0);
            }
        }
        if sounding != self.sounding {
            self.sounding = sounding;
            self.outbox.shared.effects.note_outputs(sounding);
        }
    }
}
