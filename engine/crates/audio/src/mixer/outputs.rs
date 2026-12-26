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

use super::commands::{Outbox, slot_of};
use super::inserts::{AdmittedEffects, EffectParam, Inserts, Sound};
use super::voice::Voice;
use super::{MAX_CUE_OUTPUTS, Mixer, Patch, SampleTime, VoiceId};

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

/// What an emptied chain is closed to: every voice sent to start before the silence was, of `show`
/// (none: of any). Such a voice may sound on for a pause's declick, or start, pause or resume up to a
/// block later, as its own dates say; the order things were sent in tells it from one that
/// starts after the cut, whatever sample each comes on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cut {
    before: u64,
    show: Option<u64>,
}

impl Cut {
    fn covers(self, v: &Voice) -> bool {
        v.sent < self.before && self.show.is_none_or(|s| s == v.show)
    }
}

/// A silence that is fading.
#[derive(Clone, Copy, Debug)]
pub(super) struct Closing {
    /// The chains are empty, and closed to what `cut` covers, from this sample on.
    at: SampleTime,
    cut: Cut,
    /// Something new came on this sample: what `cut` covers leaves the chains from here to `at`.
    hurried: Option<SampleTime>,
}

/// The cue outputs (bit `o`) of a patch that reach its chains.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ChainRows {
    all: u128,
    /// Those that reach one that is not being silenced.
    open: u128,
}

/// The cue outputs (bit `o`) a voice is kept from in a segment, as they reach chains that are closed
/// or closing to it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Shut {
    /// Silent on these.
    pub(super) closed: u128,
    /// Fading out on these, linearly between the two samples of `fade`.
    leaving: u128,
    fade: (SampleTime, SampleTime),
}

impl Shut {
    /// Both at once, for a voice moving between two patches.
    pub(super) fn and(self, other: Shut) -> Shut {
        let first = if self.leaving == 0 || (other.leaving != 0 && other.fade.1 < self.fade.1) {
            other
        } else {
            self
        };
        Shut {
            closed: self.closed | other.closed,
            leaving: self.leaving | other.leaving,
            fade: first.fade,
        }
    }

    pub(super) fn leaves(&self, o: usize) -> bool {
        has_row(self.leaving, o)
    }

    /// Multiplies `gain`, of the frames from sample `t0` on, by the fade.
    pub(super) fn fade(&self, gain: &mut [f32], t0: SampleTime) {
        let (from, to) = self.fade;
        let len = to.saturating_sub(from).max(1) as f32;
        for (t, g) in (t0..).zip(gain) {
            *g *= (to.saturating_sub(t) as f32 / len).min(1.0);
        }
    }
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

    fn silence(&mut self, t: SampleTime, fade: Fade) {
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

/// Cue output `o` in a set of them.
fn row(o: usize) -> u128 {
    // Never more than `MAX_CUE_OUTPUTS`.
    u32::try_from(o)
        .ok()
        .and_then(|o| 1u128.checked_shl(o))
        .unwrap_or(0)
}

/// Whether cue output `o` is in `rows`.
pub(super) fn has_row(rows: u128, o: usize) -> bool {
    rows & row(o) != 0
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

    /// Frees the places in the pool of the outputs that play dry again. Whatever may have taken a
    /// chain out for good ends here, or its place would stay taken.
    fn free_spent(&mut self, pool: &mut [OutputFx]) {
        self.chains.retain(|&at| {
            let Some(f) = pool.get_mut(usize::from(at)) else {
                return false;
            };
            let spent = !f.fx.active() && f.rests();
            if spent {
                f.place = None;
            }
            !spent
        });
    }

    /// Where `v` is not to be heard in this segment.
    pub(super) fn shut_to(&mut self, v: &Voice, pool: &[OutputFx]) -> Shut {
        let closed = self.cut.is_some_and(|c| c.covers(v));
        let closing = (self.closing)
            .filter(|c| !closed && c.cut.covers(v))
            .and_then(|c| Some((c.hurried?, c.at)));
        if !closed && closing.is_none() {
            return Shut::default();
        }
        // Looked for once a segment, and only while such a voice is left.
        let rows = match self.chain_rows {
            Some(rows) => rows,
            None => self.rows_into_chains(pool),
        };
        self.chain_rows = Some(rows);
        match closing {
            // A chain that was at rest is not emptied again: nothing old may come in at all.
            Some(fade) => Shut {
                closed: rows.open,
                leaving: rows.all & !rows.open,
                fade,
            },
            None => Shut {
                closed: rows.all,
                ..Shut::default()
            },
        }
    }

    /// Whether `v` was sent to start before its chains were last told to go silent.
    fn silenced_after(&self, v: &Voice) -> bool {
        let last = self.closing.map(|c| c.cut).or(self.cut);
        last.is_some_and(|c| c.covers(v))
    }

    /// The cue outputs that reach a chain, on them or on a device output.
    fn rows_into_chains(&self, pool: &[OutputFx]) -> ChainRows {
        let outs = self.post.len();
        let mut all = ChainRows::default();
        let chains = (self.chains.iter()).filter_map(|&at| pool.get(usize::from(at)));
        for f in chains {
            let Some(place) = f.place else { continue };
            let (first, end) = place.range();
            let mut rows = 0u128;
            match place.side {
                OutputSide::Cue(_) => (first..end).for_each(|o| rows |= row(o)),
                OutputSide::Device(_) => {
                    for (o, gains) in self.gains.chunks_exact(outs.max(1)).enumerate() {
                        let to = gains.get(first..end).unwrap_or_default();
                        if to.iter().any(|g| !g.is_silent()) {
                            rows |= row(o);
                        }
                    }
                }
            }
            all.all |= rows;
            if f.ends.is_none() {
                all.open |= rows;
            }
        }
        all
    }

    /// Runs the chains of one side (`device` or cue outputs) over `planar`; a cue output's is the
    /// bus, made live where a chain still sounds.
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
        }
        self.free_spent(pool);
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
                self.crowded |= effects.is_some();
                self.replace_output(output, effects, t);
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
        // A disabled patch is not mixed: a crossfade on it would never end.
        let quiet = quiet || self.patches.get(k).is_some_and(|p| p.health.disabled);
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
        patch.free_spent(pool);
    }

    /// The chains of patch `patch`, or of all, are silent at the end of `fade`, or at once, and
    /// closed from then on to what was sent to start before this ([`Cut`]).
    pub(super) fn silence_outputs(
        &mut self,
        (patch, show): (Option<u16>, Option<u64>),
        fade: Fade,
        t: SampleTime,
    ) {
        let cut = Cut {
            before: self.applying,
            show,
        };
        for k in 0..self.patches.len() {
            let Some(p) = self.patches.get_mut(k) else {
                return;
            };
            if patch.is_some_and(|p| usize::from(p) != k) {
                continue;
            }
            // A disabled patch is not mixed: a fade on it would never end.
            if fade.frames == 0 || p.health.disabled {
                (p.cut, p.closing) = (Some(cut), None);
                self.reset_outputs(k);
                continue;
            }
            let end = t.saturating_add(fade.frames);
            p.closing = Some(Closing {
                at: p.closing.map_or(end, |c| c.at.min(end)),
                cut,
                hurried: p.closing.and_then(|c| c.hurried),
            });
            for at in &p.chains {
                if let Some(f) = self.output_fx.get_mut(usize::from(*at)) {
                    f.silence(t, fade);
                }
            }
        }
    }

    /// Closes the chains whose silence has come by sample `t`; the sample the next one comes on.
    pub(super) fn close_outputs(&mut self, t: SampleTime) -> Option<SampleTime> {
        for p in &mut self.patches {
            if let Some(c) = p.closing.take_if(|c| c.at <= t) {
                p.cut = Some(c.cut);
            }
        }
        let closing = self.patches.iter().filter_map(|p| p.closing);
        closing.map(|c| c.at).min()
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
        for at in &patch.chains {
            if let Some(f) = output_fx.get_mut(usize::from(*at)) {
                f.fx.clear(outbox);
                f.gain.set(1.0);
                f.ends = None;
            }
        }
        patch.free_spent(output_fx);
        patch.split = 0;
        patch.post.iter_mut().for_each(|g| g.set(1.0));
    }

    /// Voice `voice` comes onto patch `k` on sample `t`.
    pub(super) fn revive_outputs(&mut self, k: usize, voice: VoiceId, t: SampleTime) {
        let Some(patch) = self.patches.get_mut(k) else {
            return;
        };
        if patch.closing.is_none() && patch.chains.is_empty() {
            return;
        }
        // One the silence was meant for too fades with the rest.
        let v = slot_of(&self.voices, &self.names, voice).and_then(|k| self.voices.get(k));
        if v.is_none_or(|v| patch.silenced_after(v)) {
            return;
        }
        // What is fading out would go on into the chains, empty by then, up to the silence's own end.
        if let Some(c) = patch.closing.as_mut().filter(|c| c.hurried.is_none()) {
            c.at = c.at.min(t.saturating_add(self.dezip));
            c.hurried = Some(t);
        }
        for at in &patch.chains {
            if let Some(f) = self.output_fx.get_mut(usize::from(*at)) {
                f.revive(t, self.dezip);
            }
        }
    }

    /// The chains of patch `k` are empty at once.
    pub(super) fn reset_outputs(&mut self, k: usize) {
        let Mixer {
            patches,
            output_fx,
            outbox,
            ..
        } = self;
        let Some(patch) = patches.get_mut(k) else {
            return;
        };
        for at in &patch.chains {
            if let Some(f) = output_fx.get_mut(usize::from(*at)) {
                f.cut(outbox);
            }
        }
        patch.free_spent(output_fx);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{EffectKind, EffectSpec};
    use crate::mixer::{CommandKind, MixerConfig, MixerController, VoiceEffects};
    use crate::{OfflineRenderer, VoiceStart};
    use rtrb::RingBuffer;

    fn dress(ctl: &mut MixerController, at: u64, output: OutputPlace, on: bool) {
        let mut delay = EffectSpec::new(EffectKind::Delay);
        assert!(delay.set(EffectKind::Delay.param("feedback").unwrap(), 95.0));
        let effects = on.then(|| {
            let fx = VoiceEffects::new(48_000, output.channels(), &[delay]).unwrap();
            // Whatever it costs: the places are what is counted here.
            ctl.admit_effects(fx, u64::MAX).unwrap()
        });
        ctl.send_outputs(at, OutputCommand::Replace { output, effects });
    }

    /// Chains put on, taken out, swapped and paired, patches cleared, silenced and disabled, a device
    /// that is away meanwhile, with and without sound: every place in the pool is free again once
    /// none is left on an output, at rest or not, and none is refused meanwhile.
    #[test]
    fn every_place_in_the_pool_is_free_again_whatever_took_the_chains_out() {
        for seed in 1..=5u64 {
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut rnd = move |m: u64| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x % m
            };
            let (mut ctl, mixer) = Mixer::new(MixerConfig {
                output_channels: 4,
                cue_outputs: 4,
                max_block_frames: 256,
                max_voices: 16,
                patches: 2,
                ..MixerConfig::default()
            })
            .unwrap();
            let mut r = OfflineRenderer::new(mixer);
            let places = |patch: u16| {
                (0..4u16).flat_map(move |o| {
                    [OutputSide::Cue(o), OutputSide::Device(o)]
                        .into_iter()
                        .flat_map(move |side| {
                            [false, true].map(|pair| OutputPlace { patch, side, pair })
                        })
                        .filter(move |p| o < 3 || !p.pair)
                })
            };
            let mut at = 0;
            for id in 0..400 {
                let patch = rnd(2) as u16;
                let Some(output) = places(patch).nth(rnd(14) as usize) else {
                    panic!("14 places");
                };
                match rnd(16) {
                    0..=5 => dress(&mut ctl, at, output, true),
                    6 | 7 => dress(&mut ctl, at, output, false),
                    // The patch goes and is back, all in one.
                    8 | 9 => {
                        for on in [true, false] {
                            places(patch).for_each(|p| dress(&mut ctl, at, p, on));
                        }
                    }
                    10 => ctl.send(at, CommandKind::ClearOutputs { patch }),
                    11 | 12 => {
                        let patch = (rnd(2) == 0).then_some(patch);
                        let fade = Fade::new(rnd(2) * rnd(600), Curve::Linear);
                        ctl.send(
                            at,
                            CommandKind::SilenceOutputs {
                                patch,
                                show: None,
                                fade,
                            },
                        );
                    }
                    13 => {
                        // As after repeated faults, until the mixer is set up again.
                        let off = rnd(3) == 0;
                        r.mixer_mut().patches[usize::from(patch)].health.disabled = off;
                        r.mixer_mut().reset_outputs(usize::from(patch));
                    }
                    _ => {
                        let (mut tx, rx) = RingBuffer::new(2000);
                        tx.push_entire_slice(&[0.2; 2000]).unwrap();
                        let mut v = VoiceStart::new(VoiceId(id), rx, 1, 4);
                        v.patch = patch;
                        v.set_crosspoint(0, rnd(4) as usize, 1.0);
                        ctl.send(at, CommandKind::StartVoice(Box::new(v)));
                    }
                }
                // None of these: the device is away and all of it comes at once.
                let frames = rnd(3) * rnd(700);
                r.render(frames as usize, &[256, 31]);
                at += frames;
                ctl.pump();
                ctl.collect_returns();
                let spent = |f: &&OutputFx| f.place.is_some() && !f.fx.active() && f.rests();
                assert_eq!(r.mixer_mut().output_fx.iter().filter(spent).count(), 0);
            }
            for output in [0, 1].into_iter().flat_map(places) {
                dress(&mut ctl, at, output, false);
            }
            // The last crossfades, one of which may have waited for another.
            r.render(1000, &[256]);
            let refused = std::iter::from_fn(|| ctl.poll_effect_event()).count();
            let m = r.mixer_mut();
            let taken = m.output_fx.iter().filter(|f| f.place.is_some()).count();
            let listed: usize = m.patches.iter().map(|p| p.chains.len()).sum();
            assert_eq!((taken, listed, refused), (0, 0, 0), "seed {seed}");
            ctl.collect_returns();
            assert_eq!((ctl.effects_cost(), ctl.faults()), (0, 0), "seed {seed}");
        }
    }
}
