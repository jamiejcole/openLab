// SPDX-License-Identifier: GPL-3.0-or-later

//! Commands in, events and returned voice starts out: the pending set ordered by sample time,
//! applying each command on its sample, and the outbox back to the controller.

use std::cmp::Ordering as CmpOrdering;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rtrb::{Producer, PushError};

use crate::fade_shape::FadeShape;
use crate::gain::{Curve, Fade, Shapes, sanitize_gain};
use crate::guests::GUEST_VOICES;
use crate::plan::{MAX_SLICES, Plays};

use super::inserts::free_slots;
use super::{
    AdmittedEffects, AnyCommand, Command, CommandKind, EffectCommand, EffectEvent, EffectParam,
    Event, FinishReason, GainTarget, Mixer, OutputPlace, PENDING_ROOM, Patch, PatchRamp,
    RejectReason, Returned, SampleTime, ShapedRamp, Shared, Voice, VoiceId, VoiceStart,
};

/// Audio-thread side of the queues back to the controller.
pub(crate) struct Outbox {
    pub(crate) events: Producer<Event>,
    pub(crate) effect_events: Producer<EffectEvent>,
    pub(crate) returns: Producer<Returned>,
    pub(crate) shared: Arc<Shared>,
}

impl Outbox {
    pub(crate) fn emit(&mut self, e: Event) {
        if self.events.push(e).is_err() {
            self.shared.dropped_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// [`Self::emit`] for an event the caller sends again while the queue is full: whether it
    /// was taken. A drop is counted when `count` (the first try), not on each try after it.
    pub(crate) fn try_emit(&mut self, e: Event, count: bool) -> bool {
        let taken = self.events.push(e).is_ok();
        if !taken && count {
            self.shared.dropped_events.fetch_add(1, Ordering::Relaxed);
        }
        taken
    }

    pub(crate) fn emit_effect(&mut self, e: EffectEvent) {
        if self.effect_events.push(e).is_err() {
            self.shared.dropped_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Effects of `voice` were taken out, faulted, on sample `at`.
    pub(crate) fn effects_faulted(&mut self, voice: VoiceId, at: SampleTime) {
        self.shared.faulted_effects.fetch_add(1, Ordering::Relaxed);
        self.emit_effect(EffectEvent::Faulted { voice, at });
    }

    /// [`Self::effects_faulted`] for those of an output.
    pub(crate) fn output_faulted(&mut self, output: OutputPlace, at: SampleTime) {
        self.shared.faulted_effects.fetch_add(1, Ordering::Relaxed);
        self.emit_effect(EffectEvent::OutputFaulted { output, at });
    }

    pub(crate) fn give_back_values(&mut self, values: Box<[EffectParam]>) {
        self.hand_back(Returned::Values(values));
    }

    pub(crate) fn give_back(&mut self, start: Box<VoiceStart>) {
        self.hand_back(Returned::Start(start));
    }

    fn give_back_gains(&mut self, gains: Box<[(GainTarget, f32)]>) {
        self.hand_back(Returned::Gains(gains));
    }

    fn give_back_shaped(&mut self, ramp: Box<ShapedRamp>) {
        self.hand_back(Returned::Shaped(ramp));
    }

    fn give_back_patch(&mut self, ramp: Box<PatchRamp>) {
        self.hand_back(Returned::Patch(ramp));
    }

    pub(crate) fn give_back_effects(&mut self, effects: Box<AdmittedEffects>) {
        self.hand_back(Returned::Effects(effects));
    }

    fn hand_back(&mut self, item: Returned) {
        if let Err(PushError::Full(item)) = self.returns.push(item) {
            // The return queue is sized so this cannot happen while the controller drains it;
            // leaking is the RT-safe fallback to freeing here.
            match item {
                Returned::Start(start) => leak_start(start),
                Returned::Gains(gains) => leak_gains(gains),
                Returned::Shaped(ramp) => std::mem::forget(ramp),
                Returned::Patch(ramp) => std::mem::forget(ramp),
                Returned::Effects(effects) => std::mem::forget(effects),
                Returned::Values(values) => std::mem::forget(values),
            }
            self.shared.leaked_returns.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// The start `leak_start` last gave up on, so a test can free it: LeakSanitizer fails the
    /// whole test binary on a deliberate leak.
    static LEAKED_START: std::cell::Cell<*mut VoiceStart> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    static LEAKED_GAINS: std::cell::Cell<Option<*mut [(GainTarget, f32)]>> = const { std::cell::Cell::new(None) };
}

/// Gives up on `start` without freeing it (the audio thread must not).
fn leak_start(start: Box<VoiceStart>) {
    // Same as `mem::forget`; the raw pointer is only kept for the test above.
    #[cfg_attr(not(test), allow(unused_variables))]
    let raw = Box::into_raw(start);
    #[cfg(test)]
    LEAKED_START.with(|c| c.set(raw));
}

/// Gives up on a ramp set's list without freeing it (the audio thread must not).
fn leak_gains(gains: Box<[(GainTarget, f32)]>) {
    #[cfg_attr(not(test), allow(unused_variables))]
    let raw = Box::into_raw(gains);
    #[cfg(test)]
    LEAKED_GAINS.with(|c| c.set(Some(raw)));
}

/// A `fade` of a ramp as a voice takes it: no fade of its own is the de-zipper, or at once on the
/// sample a voice starts on or resumes on from silence (`unheard`).
fn ramp_shape(fade: Fade, unheard: bool, dezip: u64) -> (u64, Curve) {
    match (fade.frames, unheard) {
        (0, true) => (0, Curve::Linear),
        (0, false) => (dezip, Curve::Linear),
        _ => (fade.frames, fade.curve),
    }
}

/// A command in the pending set, ordered so the heap's top is the earliest `(at, seq)`.
pub(super) struct Pending {
    pub(super) at: SampleTime,
    seq: u64,
    pub(super) cmd: Command,
}

impl Ord for Pending {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        (other.at, other.seq).cmp(&(self.at, self.seq))
    }
}

impl PartialOrd for Pending {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Pending {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.seq) == (other.at, other.seq)
    }
}

impl Eq for Pending {}

/// The most ramps one segment holds for its voices ([`Mixer::take_ramps`]): one more ends it.
pub(super) const RAMPS_AHEAD: usize = 512;

/// A ramp of the gains of the voice in `slot`, due within the segment being rendered.
pub(super) struct VoiceRamp {
    slot: usize,
    ramp: Pending,
}

impl VoiceRamp {
    /// When it is due, if it is for the voice in `slot`.
    pub(super) fn due(&self, slot: usize) -> Option<SampleTime> {
        (self.slot == slot).then_some(self.ramp.at)
    }

    pub(super) fn kind(self) -> AnyCommand {
        self.ramp.cmd.kind
    }
}

/// `v`, if it still plays, takes the ramp `cmd` ([`CommandKind::Ramp`], `RampSet` or `ShapedRamp`),
/// whose list goes back.
pub(super) fn ramp_voice(
    v: Option<&mut Voice>,
    cmd: CommandKind,
    dezip: u64,
    shapes: &mut Shapes,
    outbox: &mut Outbox,
) {
    if let Some(v) = v.filter(|v| v.is_active()) {
        let unheard = v.fresh || v.hushed;
        let mut ramp = |gains: &[(GainTarget, f32)], fade, shape: Option<&FadeShape>| {
            let (frames, curve) = ramp_shape(fade, unheard, dezip);
            // The gains of a playlist's blend keep their shapes apart.
            let shared = shape.filter(|_| gains.iter().any(|(t, _)| t.playlist().is_none()));
            let slot = shared.filter(|_| frames > 0).and_then(|s| v.own_shape(s));
            if shared.is_some() && frames > 0 && slot.is_none() {
                let count = &outbox.shared.shapeless_ramps;
                count.fetch_add(1, Ordering::Relaxed);
            }
            for &(target, gain) in gains {
                if let Some(k) = target.playlist() {
                    let fade = Fade::new(frames, curve);
                    v.ramp_playlist(k, sanitize_gain(gain), fade, shape, shapes);
                    continue;
                }
                v.ramp_gain(target, sanitize_gain(gain), frames, curve, slot, shapes);
            }
            outbox.shared.meters.widen(v.slot, v.width);
        };
        match &cmd {
            CommandKind::Ramp {
                target, gain, fade, ..
            } => ramp(&[(*target, *gain)], *fade, None),
            CommandKind::RampSet { gains, fade, .. } => ramp(gains, *fade, None),
            CommandKind::ShapedRamp(r) => {
                let fade = Fade::new(r.frames, Curve::Linear);
                ramp(&r.gains, fade, Some(&r.shape));
            }
            _ => {}
        }
    }
    match cmd {
        CommandKind::RampSet { gains, .. } => outbox.give_back_gains(gains),
        CommandKind::ShapedRamp(ramp) => outbox.give_back_shaped(ramp),
        _ => {}
    }
}

impl Mixer {
    pub(super) fn pull_commands(&mut self) {
        while self.pending.len() < PENDING_ROOM {
            let Ok(cmd) = self.commands.pop() else { break };
            // The controller's send order breaks ties, however batches and held commands arrive.
            self.pending.push(Pending {
                at: cmd.at,
                seq: cmd.seq,
                cmd,
            });
        }
        if self.pending.len() >= PENDING_ROOM && !self.commands.is_empty() {
            self.outbox
                .shared
                .pending_full_blocks
                .fetch_add(1, Ordering::Relaxed);
            if !self.pending_full {
                self.pending_full = true;
                self.outbox.emit(Event::PendingFull { at: self.now });
            }
        } else {
            self.pending_full = false;
        }
    }

    /// Stops a voice as [`CommandKind::StopVoice`] says.
    fn stop_voice(&mut self, voice: VoiceId, fade: Fade, t: SampleTime) {
        let (dezip, block) = (self.dezip, self.block);
        let Mixer {
            voices,
            names,
            outbox,
            scratch,
            ..
        } = self;
        let Some(v) = active(voices, names, voice) else {
            return;
        };
        v.stop(t, fade, dezip, block, &mut scratch.vgain, outbox);
    }

    /// Cuts what is left of a show as [`CommandKind::StopShow`] says.
    fn stop_show(&mut self, show: u64, guest: bool, t: SampleTime) {
        let (dezip, block, before) = (self.dezip, self.block, self.applying);
        let Mixer {
            voices,
            outbox,
            scratch,
            show_voices,
            ..
        } = self;
        for (k, v) in voices.iter_mut().enumerate() {
            if v.is_active()
                && v.show == show
                && v.sent < before
                && (k >= *show_voices) == guest
                && v.sweep(t, dezip, block, &mut scratch.vgain, outbox)
            {
                outbox.shared.stray_voices.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn apply_effects(&mut self, cmd: EffectCommand, t: SampleTime) {
        let (dezip, block) = (self.dezip, self.block);
        match cmd {
            EffectCommand::Release { voice, fade } => {
                let cut = fade.frames == 0;
                let fade = Fade::new(
                    if fade.frames == 0 { dezip } else { fade.frames },
                    fade.curve,
                );
                let Mixer {
                    voices,
                    names,
                    outbox,
                    scratch,
                    ..
                } = self;
                let Some(v) = active(voices, names, voice) else {
                    return;
                };
                if v.ringing.is_some() {
                    return;
                }
                if cut && v.paused.is_none() && (v.fresh || v.hushed) {
                    // Nothing of it is heard yet (or since its pause): nothing is to ring on.
                    v.finish(t, FinishReason::Stopped, outbox);
                } else if !v.fx.active() || v.silent() {
                    self.stop_voice(voice, fade, t);
                } else if v.paused.is_some() {
                    v.stop_paused(t, block, &mut scratch.vgain, outbox);
                } else {
                    v.release_out(t, fade);
                }
            }
            EffectCommand::Replace { voice, effects } => {
                let Mixer {
                    voices,
                    names,
                    outbox,
                    ..
                } = self;
                match active(voices, names, voice) {
                    Some(v) if v.ringing.is_none() || effects.is_none() => {
                        self.crowded |= effects.is_some();
                        v.take_effects(effects, t, dezip, outbox);
                    }
                    _ => {
                        if let Some(fx) = effects {
                            outbox.give_back_effects(fx);
                        }
                    }
                }
            }
            EffectCommand::Set { voice, values } => {
                if let Some(v) = self.voice_mut(voice) {
                    let fresh = v.fresh || v.fresh_fx || v.hushed;
                    v.fx.set(&values, fresh);
                }
                self.outbox.give_back_values(values);
            }
            EffectCommand::SetOn { voice, effect, on } => {
                if let Some(v) = self.voice_mut(voice) {
                    let fresh = v.fresh || v.fresh_fx || v.hushed;
                    v.fx.set_on(effect, on, fresh);
                }
            }
        }
    }

    /// After the commands of sample `t` that brought voices or effects, once for all of them: the
    /// oldest tails fade out over the de-zipper until the effects cost no more than the budget
    /// (the control thread admitted no more than fits without the tails), and until a few slots
    /// are free for the next starts. The guests' tails make way for guests alone, and nobody else's.
    pub(super) fn make_way(&mut self, t: SampleTime) {
        for guest in [false, true] {
            let part = if guest {
                GUEST_VOICES
            } else {
                self.show_voices
            };
            self.make_way_in(guest, free_slots(part), t);
        }
    }

    /// [`Self::make_way`] in one part of the pool, until `wanted` of its slots are free.
    pub(super) fn make_way_in(&mut self, guest: bool, wanted: usize, t: SampleTime) {
        let budget = self.outbox.shared.effects.budget(guest);
        // Those on outputs stay: they make way for none.
        let outputs = if guest { 0 } else { self.outputs_cost() };
        let (show, guests) = self
            .voices
            .split_at_mut_checked(self.show_voices)
            .unwrap_or_default();
        let voices = if guest { guests } else { show };
        let by = t.saturating_add(self.dezip);
        let (mut total, mut free, mut tails) = (outputs, 0, false);
        for v in voices.iter() {
            let tail = v.ringing.is_some();
            if !v.is_active() || (tail && v.gone_by(by)) {
                free += 1;
            } else {
                tails |= tail;
                if !v.gone_by(by) {
                    total = total.saturating_add(v.fx.cost());
                }
            }
        }
        let fade = Fade::new(self.dezip, Curve::Linear);
        while tails && (total > budget || free < wanted) {
            let lasting = |v: &&mut Voice| v.ringing.is_some() && !v.gone_by(by);
            let oldest = voices.iter_mut().filter(lasting);
            let Some(v) = oldest.min_by_key(|v| v.ringing) else {
                return;
            };
            v.fade_out(t, fade);
            total = total.saturating_sub(v.fx.cost());
            free += 1;
        }
    }

    /// The voice in slot `k` takes a ramp of its gains.
    fn ramp(&mut self, k: Option<usize>, cmd: CommandKind) {
        let Mixer {
            voices,
            scratch,
            outbox,
            dezip,
            ..
        } = self;
        let v = k.and_then(|k| voices.get_mut(k));
        ramp_voice(v, cmd, *dezip, &mut scratch.shapes, outbox);
    }

    /// Takes the ramps of single voices due before `until` off the pending set, for [`Mixer::render`]
    /// to apply to each voice on their samples: they concern nothing else, so only that voice is
    /// cut up by them. Returns where the segment from `t` on ends: `until`, or the sample of the first
    /// command that is not one.
    pub(super) fn take_ramps(&mut self, until: SampleTime) -> SampleTime {
        // Which outputs a silence has closed to a voice is looked at anew in each segment.
        let shut = |p: &Patch| p.cut.is_some() || p.closing.is_some();
        let alone = !self.patches.iter().any(shut);
        let mut end = until;
        while let Some(next) = self.pending.peek().filter(|p| p.at < until) {
            // Unless it is taken, the segment ends where it is due.
            end = next.at;
            let AnyCommand::Mixer(kind) = &next.cmd.kind else {
                break;
            };
            let voice = match kind {
                CommandKind::Ramp { voice, .. } | CommandKind::RampSet { voice, .. } => *voice,
                CommandKind::ShapedRamp(ramp) => ramp.voice,
                _ => break,
            };
            // Who is not there now does not come before the segment ends: what is for them is left
            // to end it.
            let slot = slot_of(&self.voices, &self.names, voice);
            let (Some(slot), true, true) = (slot, alone, self.ramps.len() < RAMPS_AHEAD) else {
                break;
            };
            if let Some(ramp) = self.pending.pop() {
                self.ramps.push(VoiceRamp { slot, ramp });
            }
            end = until;
        }
        // The first one of the first voice last, to be taken from the end.
        let order = |r: &VoiceRamp| (r.slot, r.ramp.at, r.ramp.seq);
        self.ramps
            .sort_unstable_by_key(|r| std::cmp::Reverse(order(r)));
        end
    }

    /// The ramps a fault kept from their voices wait again.
    pub(super) fn put_back_ramps(&mut self) {
        while let Some(VoiceRamp { ramp, .. }) = self.ramps.pop() {
            self.pending.push(ramp);
        }
    }

    pub(super) fn apply(&mut self, cmd: CommandKind, t: SampleTime) {
        let rows = self.cue_outputs;
        let dezip = self.dezip;
        #[cfg(test)]
        if self.panic_apply.is_some_and(|f| f(&cmd)) {
            panic!("injected command fault");
        }
        match cmd {
            CommandKind::StartVoice(s) => self.start_voice(s, t),
            CommandKind::StopVoice { voice, fade } => self.stop_voice(voice, fade, t),
            CommandKind::HushVoice { voice, fade, ring } => {
                let dezip = self.dezip;
                if let Some(v) = self.voice_mut(voice) {
                    v.hush(fade, ring, dezip);
                }
            }
            CommandKind::StopShow { show, guest } => self.stop_show(show, guest, t),
            CommandKind::Ramp { voice, .. } | CommandKind::RampSet { voice, .. } => {
                let k = slot_of(&self.voices, &self.names, voice);
                self.ramp(k, cmd);
            }
            CommandKind::ShapedRamp(ref ramp) => {
                let k = slot_of(&self.voices, &self.names, ramp.voice);
                self.ramp(k, cmd);
            }
            CommandKind::SetPatchRouting {
                patch,
                cue_output,
                device_output,
                gain,
            } => {
                let at = (usize::from(cue_output), usize::from(device_output), rows);
                let Mixer {
                    patches, scratch, ..
                } = self;
                if let Some(p) = routed(patches).get_mut(usize::from(patch))
                    && !p.health.disabled
                {
                    p.ramp(at, (gain, dezip, Curve::Linear, None), &mut scratch.shapes);
                }
            }
            CommandKind::RampPatch(ramp) => {
                let Mixer {
                    patches,
                    scratch,
                    outbox,
                    ..
                } = self;
                if let Some(p) = routed(patches).get_mut(usize::from(ramp.patch))
                    && !p.health.disabled
                {
                    let frames = ramp.frames.max(1);
                    let slot = ramp.shape.as_ref().and_then(|s| p.own_shape(s));
                    if ramp.shape.is_some() && slot.is_none() {
                        outbox
                            .shared
                            .shapeless_ramps
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    for &(o, d, gain) in &*ramp.gains {
                        let to = (gain, frames, ramp.curve, slot);
                        let at = (usize::from(o), usize::from(d), rows);
                        p.ramp(at, to, &mut scratch.shapes);
                    }
                }
                self.outbox.give_back_patch(ramp);
            }
            CommandKind::SnapPatch { patch } => {
                if let Some(p) = routed(&mut self.patches).get_mut(usize::from(patch))
                    && !p.health.disabled
                {
                    for g in p.gains.iter_mut().chain(&mut p.post) {
                        g.finish();
                    }
                    p.dirty = true;
                }
            }
            CommandKind::SplitOutput {
                patch,
                device_output,
                gain,
            } => {
                let Mixer {
                    patches, scratch, ..
                } = self;
                if let Some(p) = routed(patches).get_mut(usize::from(patch)) {
                    let (d, gain) = (usize::from(device_output), sanitize_gain(gain));
                    p.split_output(d, gain, &mut scratch.shapes);
                }
            }
            CommandKind::ClearOutputs { patch } => self.clear_outputs(usize::from(patch)),
            CommandKind::SilenceOutputs { patch, show, fade } => {
                self.silence_outputs((patch, show), fade, t)
            }
            CommandKind::MoveVoice { voice, patch } => {
                let to = usize::from(patch);
                let known = to < routed(&mut self.patches).len();
                if known {
                    self.revive_outputs(to, voice, t);
                }
                let Mixer {
                    voices,
                    names,
                    outbox,
                    ..
                } = self;
                if let Some(v) = active(voices, names, voice) {
                    v.moves = v.moves.wrapping_add(1);
                    if known {
                        v.move_to(to, dezip);
                    }
                    if v.moving.is_none() {
                        let moves = v.moves;
                        outbox.emit(Event::MoveEnded {
                            voice,
                            at: t,
                            moves,
                        });
                    }
                }
            }
            CommandKind::SetMaster { gain } => {
                if !self.master_health.disabled {
                    self.master
                        .ramp_to(sanitize_gain(gain), dezip, Curve::Linear)
                }
            }
            CommandKind::Devamp { voice, stop } => {
                let Mixer {
                    voices,
                    names,
                    outbox,
                    ..
                } = self;
                match active(voices, names, voice) {
                    Some(v) => v.request_devamp(stop, t, outbox),
                    // Not started yet or already ended: the engine must not think it worked.
                    None => outbox.emit(Event::DevampIgnored { voice, at: t }),
                }
            }
            CommandKind::EndAt {
                voice,
                entry,
                frames,
            } => {
                let Mixer { voices, names, .. } = self;
                if let Some(v) = active(voices, names, voice) {
                    v.end_at(entry, frames);
                }
            }
            CommandKind::SlipVoice { voice, frames } => {
                if let Some(v) = self.voice_mut(voice) {
                    v.slip = v.slip.saturating_add(frames);
                }
            }
            CommandKind::PauseVoice { voice } => {
                if let Some(v) = self.voice_mut(voice) {
                    v.pause(t, usize::try_from(dezip).unwrap_or(usize::MAX));
                }
            }
            CommandKind::ResumeVoice { voice, new_id } => self.resume_voice(voice, new_id, t),
        }
    }

    fn resume_voice(&mut self, voice: VoiceId, new_id: VoiceId, t: SampleTime) {
        let (dezip, block) = (self.dezip, self.block);
        let Mixer {
            voices,
            names,
            outbox,
            scratch,
            ..
        } = self;
        let place = |id| slot_of(voices, names, id);
        let Some(k) = place(voice).filter(|k| voices.get(*k).is_some_and(Voice::resumable)) else {
            return;
        };
        if place(new_id).is_some_and(|i| i != k) {
            outbox.emit(Event::VoiceRejected {
                voice: new_id,
                at: t,
                reason: RejectReason::DuplicateId,
            });
            return;
        }
        if let (Some(v), Some(name)) = (voices.get_mut(k), names.get_mut(k)) {
            *name = new_id;
            v.resume(t, new_id, dezip, block, &mut scratch.vgain, outbox);
        }
    }

    fn voice_mut(&mut self, id: VoiceId) -> Option<&mut Voice> {
        active(&mut self.voices, &self.names, id)
    }

    fn start_voice(&mut self, s: Box<VoiceStart>, t: SampleTime) {
        let ch = usize::from(s.channels);
        let reject = if ch == 0 || ch > self.max_voice_channels {
            Some(RejectReason::BadChannelCount)
        } else if usize::from(s.patch) >= self.patches.len() - usize::from(!s.guest)
            || s.cue_outputs.is_empty()
            || s.cue_outputs.len() > self.cue_outputs
            || s.crosspoints.len() != ch * s.cue_outputs.len()
        {
            Some(RejectReason::BadRouting)
        } else if !s.slices.is_empty()
            && (s.play_frames.is_some()
                // The devamp cut position is in ring frames from the start of the table.
                || s.skip_frames != 0
                || s.slices.len() > MAX_SLICES
                || s.slices
                    .iter()
                    .any(|x| x.frames == 0 || x.plays == Plays::Times(0)))
        {
            Some(RejectReason::BadSlices)
        } else if s.fade_out.frames > 0 && s.play_frames.is_none() && s.slices.is_empty() {
            Some(RejectReason::BadFade)
        } else if self.voice_mut(s.voice).is_some() {
            Some(RejectReason::DuplicateId)
        } else {
            None
        };
        let show = self.show_voices;
        let Mixer {
            voices,
            names,
            outbox,
            ..
        } = self;
        let (first, count) = if s.guest {
            (show, voices.len().saturating_sub(show))
        } else {
            (0, show)
        };
        let part = || (first, count);
        let mut slot = (voices.iter().enumerate().skip(first).take(count))
            .find(|(_, v)| !v.is_active())
            .map(|(k, _)| k);
        if reject.is_none() && slot.is_none() {
            // Only a burst of starts finds none of the slots kept free: a tail is cut short, the
            // one nearest its end or else the oldest.
            let (first, count) = part();
            let tails = voices.iter().enumerate().skip(first).take(count);
            slot = tails
                .filter(|(_, v)| v.ringing.is_some())
                .min_by_key(|(_, v)| (v.stop_end.unwrap_or(u64::MAX), v.ringing))
                .map(|(k, _)| k);
            if let Some(v) = slot.and_then(|k| voices.get_mut(k)) {
                v.finish(t, FinishReason::Stopped, outbox);
            }
        }
        let place = slot.and_then(|k| Some((voices.get_mut(k)?, names.get_mut(k)?)));
        match (reject, place) {
            (None, Some((v, name))) => {
                let mut s = s;
                let effects = s.effects.take();
                let (patch, voice) = (usize::from(s.patch), s.voice);
                *name = voice;
                v.begin(s, t, &outbox.shared.meters);
                v.sent = self.applying;
                if effects.is_some() {
                    v.take_effects(effects, t, self.dezip, outbox);
                }
                self.crowded = true;
                self.revive_outputs(patch, voice, t);
            }
            (reason, _) => {
                let voice = s.voice;
                self.outbox.give_back(s);
                self.outbox.emit(Event::VoiceRejected {
                    voice,
                    at: t,
                    reason: reason.unwrap_or(RejectReason::PoolFull),
                });
            }
        }
    }
}

/// The slot of active voice `id`. Its name is looked for in a list of its own: a voice is some
/// kilobytes, and hundreds of commands may come on one sample.
pub(super) fn slot_of(voices: &[Voice], names: &[VoiceId], id: VoiceId) -> Option<usize> {
    // A slot keeps its last name when its voice is gone.
    let on = |k: &usize| voices.get(*k).is_some_and(|v| v.is_active() && v.id == id);
    // Eight at a time, each of which is looked at: quicker than asking after every one.
    for (i, eight) in names.chunks(8).enumerate() {
        if !eight.iter().fold(false, |any, name| any | (*name == id)) {
            continue;
        }
        let named = eight.iter().enumerate().filter(|(_, name)| **name == id);
        if let Some(k) = named.map(|(k, _)| 8 * i + k).find(on) {
            return Some(k);
        }
    }
    None
}

/// The active voice `id`.
fn active<'a>(voices: &'a mut [Voice], names: &[VoiceId], id: VoiceId) -> Option<&'a mut Voice> {
    slot_of(voices, names, id).and_then(|k| voices.get_mut(k))
}

/// The patches that can be routed: all but the last, which stays silent.
fn routed(patches: &mut [Patch]) -> &mut [Patch] {
    patches.split_last_mut().map_or(&mut [], |(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    fn full_return_queue_leaks_instead_of_freeing_on_the_audio_thread() {
        let (tx, mut rx) = RingBuffer::new(1);
        let (ev_tx, _ev_rx) = RingBuffer::new(1);
        let shared = Arc::new(Shared::default());
        let mut outbox = Outbox {
            events: ev_tx,
            effect_events: RingBuffer::new(1).0,
            returns: tx,
            shared: Arc::clone(&shared),
        };
        let start = || {
            let (_p, c) = RingBuffer::new(4);
            Box::new(VoiceStart::new(VoiceId(1), c, 1, 2))
        };
        let (a, b) = (start(), start());
        crate::no_alloc_for_tests(|| {
            outbox.give_back(a);
            outbox.give_back(b);
            outbox.emit(Event::PendingFull { at: 0 });
            outbox.emit(Event::PendingFull { at: 1 });
        });
        assert_eq!(shared.leaked_returns.load(Ordering::Relaxed), 1);
        assert_eq!(shared.dropped_events.load(Ordering::Relaxed), 1);
        assert!(rx.pop().is_ok());
        let raw = LEAKED_START.with(|c| c.replace(std::ptr::null_mut()));
        assert!(!raw.is_null());
        // SAFETY: `raw` came from `Box::into_raw` in `leak_start` on this thread and nothing else
        // has freed or aliased it.
        drop(unsafe { Box::from_raw(raw) });

        // A ramp set's list the same way; what was queued first stays queued.
        let gains = || -> Box<[(GainTarget, f32)]> { vec![(GainTarget::Master, 0.5)].into() };
        let (a, b) = (gains(), gains());
        crate::no_alloc_for_tests(|| {
            outbox.give_back_gains(a);
            outbox.give_back_gains(b);
        });
        assert_eq!(shared.leaked_returns.load(Ordering::Relaxed), 2);
        assert!(matches!(rx.pop(), Ok(Returned::Gains(_))));
        let raw = LEAKED_GAINS.with(|c| c.take()).unwrap();
        // SAFETY: as above, from `leak_gains`.
        drop(unsafe { Box::from_raw(raw) });
    }
}
