// SPDX-License-Identifier: GPL-3.0-or-later

//! Control-thread handle to the mixer. Owns the producer end of the command queue and the
//! consumer ends of the event and return queues; never touches the audio thread otherwise.
//!
//! Every command goes through a control-side hold queue ordered by `(at, send order)`. [`pump`]
//! releases those due within the lookahead horizon, whole batches at a time, so the mixer only
//! ever holds near-term commands and a far-future schedule cannot delay a stop. A batch of
//! stops also overtakes batches of ramps queued ahead of it (ramps can still fill the queue, one
//! queue's worth released per block). The engine's control loop calls
//! [`pump`] on every tick; [`send`] pumps too.
//!
//! [`pump`]: MixerController::pump
//! [`send`]: MixerController::send

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rtrb::{Consumer, Producer};

use crate::gain::{Fade, MAX_GAIN_DB, SILENCE_DB, db_to_linear};
use crate::guests::GUEST_COMMANDS;
use crate::meter::MeterReader;
use crate::mixer::{
    AdmittedEffects, AnyCommand, COMMAND_CAPACITY, Command, CommandKind, EffectCommand,
    EffectEvent, EffectsRefused, Event, GainTarget, OutputCommand, Returned, SampleTime, Shared,
    VoiceEffects, VoiceId,
};

/// A batch larger than the command queue can never be delivered atomically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchTooLarge;

impl std::fmt::Display for BatchTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command batch larger than {COMMAND_CAPACITY}")
    }
}

impl std::error::Error for BatchTooLarge {}

pub struct MixerController {
    commands: Producer<Command>,
    events: Consumer<Event>,
    effect_events: Consumer<EffectEvent>,
    returns: Consumer<Returned>,
    shared: Arc<Shared>,
    cue_outputs: usize,
    device_outputs: usize,
    sample_rate: u32,
    lookahead: u64,
    /// Batches waiting on the control thread, keyed by `(earliest at, first send order)`; a
    /// batch is released whole or not at all.
    held: BTreeMap<(SampleTime, u64), Vec<Command>>,
    held_commands: usize,
    /// The guests' batches waiting, as `held`.
    guests: BTreeMap<(SampleTime, u64), Vec<Command>>,
    /// The guests' commands released and maybe not applied yet: each the sample it is applied by.
    guests_out: BinaryHeap<Reverse<SampleTime>>,
    silent_patch: usize,
    seq: u64,
    /// The latest date effects were taken out on ([`Self::fit_tails`]).
    taken_out: SampleTime,
    meters: MeterReader,
}

impl MixerController {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        commands: Producer<Command>,
        events: Consumer<Event>,
        effect_events: Consumer<EffectEvent>,
        returns: Consumer<Returned>,
        shared: Arc<Shared>,
        cue_outputs: usize,
        device_outputs: usize,
        sample_rate: u32,
        lookahead: u64,
        silent_patch: usize,
    ) -> Self {
        MixerController {
            commands,
            events,
            effect_events,
            returns,
            meters: MeterReader::new(Arc::clone(&shared)),
            shared,
            cue_outputs,
            device_outputs,
            sample_rate,
            lookahead,
            held: BTreeMap::new(),
            held_commands: 0,
            guests: BTreeMap::new(),
            guests_out: BinaryHeap::with_capacity(GUEST_COMMANDS),
            silent_patch,
            seq: 0,
            taken_out: 0,
        }
    }

    /// The rows of every patch matrix: the most cue outputs a [`crate::VoiceStart`] may route,
    /// and the stride of a voice-meter read.
    pub fn cue_outputs(&self) -> usize {
        self.cue_outputs
    }

    /// The mixer's device outputs: the columns of every patch matrix.
    pub fn device_outputs(&self) -> usize {
        self.device_outputs
    }

    /// The rate the mixer renders at ([`crate::MixerConfig::sample_rate`]): every frame count
    /// and sample date sent to it is in frames at this rate.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The patch matrix after the configured ones: silent, for a guest that is to be heard
    /// nowhere.
    pub fn silent_patch(&self) -> usize {
        self.silent_patch
    }

    /// Schedules a command for sample `at`. Never drops it: if it is beyond the lookahead or the
    /// queue is full, it waits on the control thread until a later [`MixerController::pump`].
    pub fn send(&mut self, at: SampleTime, kind: CommandKind) {
        self.hold(vec![(at, AnyCommand::Mixer(kind))]);
        self.pump();
    }

    /// Lets a voice play through `effects`, if the budget ([`Self::effects_budget`]) has room: ask for
    /// it when the voice is to start or its effects change, not when a cue is only loaded, for what
    /// this returns holds its share until it is dropped, played or not. Refused: play the voice
    /// without, and say so. Voices that only ring do not count, they make way.
    ///
    /// The result goes into [`crate::VoiceStart::effects`] or [`EffectCommand::Replace`], for a
    /// voice of this mixer. `replaces` is the cost of the chain it takes the place of (0 for none),
    /// which does not count either.
    pub fn admit_effects(
        &mut self,
        effects: VoiceEffects,
        replaces: u64,
    ) -> Result<Box<AdmittedEffects>, EffectsRefused> {
        self.collect_returns();
        AdmittedEffects::admit(effects, false, replaces, self.sample_rate, &self.shared)
    }

    /// [`Self::admit_effects`] for a guest's voice ([`crate::VoiceStart::guest`]): against
    /// [`Self::guest_effects_budget`]. The others are admitted as if there were none.
    pub fn admit_guest_effects(
        &mut self,
        effects: VoiceEffects,
        replaces: u64,
    ) -> Result<Box<AdmittedEffects>, EffectsRefused> {
        self.collect_returns();
        AdmittedEffects::admit(effects, true, replaces, self.sample_rate, &self.shared)
    }

    /// What the effects of this mixer may cost together at its device's present block size:
    /// [`EFFECTS_BUDGET`] from 48 frames up, in proportion less below.
    ///
    /// [`EFFECTS_BUDGET`]: crate::EFFECTS_BUDGET
    pub fn effects_budget(&self) -> u64 {
        self.shared.effects.budget(false)
    }

    /// [`Self::effects_budget`] of the guests' voices: at most [`crate::GUEST_EFFECTS_BUDGET`], and no
    /// more than the others leave free, so it shrinks as those start.
    pub fn guest_effects_budget(&self) -> u64 {
        self.shared.effects.budget(true)
    }

    /// What every chain admitted and not yet freed takes of the budget together, tails included; the
    /// guests' not counted.
    pub fn effects_cost(&self) -> u64 {
        self.shared.effects.held(false)
    }

    /// [`Self::effects_cost`] without the tails.
    pub fn effects_playing(&self) -> u64 {
        self.shared.effects.playing(false)
    }

    /// [`Self::effects_cost`] of the guests' voices.
    pub fn guest_effects_cost(&self) -> u64 {
        self.shared.effects.held(true)
    }

    /// Schedules a command to a voice's effects for sample `at`, as [`Self::send`] does: among equal
    /// `at` the two apply in the order they were sent.
    pub fn send_effects(&mut self, at: SampleTime, cmd: EffectCommand) {
        self.note_taken_out(at, &cmd);
        self.hold(vec![(at, AnyCommand::Effects(cmd))]);
        self.pump();
    }

    /// [`Self::send_effects`] for the effects of an output. Their chains are admitted as a voice's
    /// ([`Self::admit_effects`]), but make way for none: they hold their share while they are there,
    /// also when nothing plays through them.
    pub fn send_outputs(&mut self, at: SampleTime, cmd: OutputCommand) {
        if matches!(&cmd, OutputCommand::Replace { effects: None, .. }) {
            self.taken_out = self.taken_out.max(at);
        }
        self.hold(vec![(at, AnyCommand::Outputs(cmd))]);
        self.pump();
    }

    fn note_taken_out(&mut self, at: SampleTime, cmd: &EffectCommand) {
        if matches!(cmd, EffectCommand::Replace { effects: None, .. }) {
            self.taken_out = self.taken_out.max(at);
        }
    }

    /// The device's blocks are too short now for the effects there are: the tails, of the guests'
    /// voices or of the others, are held to the budget as when new effects come, the oldest fading
    /// out over the de-zipper. Once all effects taken out before this are out, so that a tail there
    /// is room for then rings on. Without it they wait for the next voice or effects to come.
    pub fn fit_tails(&mut self, guest: bool) {
        let at = self.taken_out.max(self.samples_rendered());
        self.hold(vec![(at, AnyCommand::FitTails { guest })]);
        self.pump();
    }

    /// Bit `k`: effects on outputs of patch `k` sound, or did as the last block ended.
    pub fn sounding_patches(&self) -> u64 {
        self.shared.effects.sounding_patches()
    }

    /// The device's stream was opened again with blocks of `frames` (0: not known): the budget goes
    /// by them at once ([`Self::effects_budget`]).
    pub fn expect_blocks(&mut self, frames: u32) {
        if frames > 0 {
            self.shared.effects.expect(frames);
        }
    }

    /// What happened to effects. Take [`Self::poll_event`]'s events first: a tail's end comes after
    /// its voice's [`Event::VoiceFinished`].
    pub fn poll_effect_event(&mut self) -> Option<EffectEvent> {
        self.effect_events.pop().ok()
    }

    /// The voices that are finished ([`Event::VoiceFinished`] sent) and only ring. They still take
    /// ramps, moves, [`EffectCommand::Set`] and a [`CommandKind::StopVoice`], and have meters. Also
    /// right when an event was lost to a full queue. Effects without a tail take a moment (about 50
    /// ms) to be found quiet, and count until then.
    pub fn ringing_voices(&self) -> impl Iterator<Item = VoiceId> + '_ {
        self.shared.effects.ringing()
    }

    /// Whether `voice` is finished and only rings ([`Self::ringing_voices`]).
    pub fn is_ringing(&self, voice: VoiceId) -> bool {
        self.ringing_voices().any(|v| v == voice)
    }

    /// Effect chains taken out of their voices because they faulted (each one also an
    /// [`EffectEvent::Faulted`]).
    pub fn faulted_effects(&self) -> u64 {
        self.shared.faulted_effects.load(Ordering::Relaxed)
    }

    /// Schedules commands that must reach the mixer together: they are released in one queue
    /// write, so the mixer sees all of them or none. Among equal `at`, every command applies in
    /// send order, whether it was sent alone or in a batch.
    pub fn send_batch(
        &mut self,
        cmds: Vec<(SampleTime, CommandKind)>,
    ) -> Result<(), BatchTooLarge> {
        if cmds.len() > COMMAND_CAPACITY {
            return Err(BatchTooLarge);
        }
        if !cmds.is_empty() {
            self.hold(
                cmds.into_iter()
                    .map(|(at, kind)| (at, AnyCommand::Mixer(kind)))
                    .collect(),
            );
            self.pump();
        }
        Ok(())
    }

    /// Moves every member of a gang by the same dB offset, keeping their relative levels
    /// (AUD-08). `members` pairs each gain with its current level in dB; members at silence (or
    /// with a NaN level or offset) are silent and results are capped at [`MAX_GAIN_DB`]. Sent as
    /// one batch, so the gang moves on the same sample.
    pub fn ramp_gang(
        &mut self,
        at: SampleTime,
        voice: VoiceId,
        members: &[(GainTarget, f64)],
        delta_db: f64,
        fade: Fade,
    ) -> Result<(), BatchTooLarge> {
        let cmds = members
            .iter()
            .map(|&(target, db)| {
                let moved = db + delta_db;
                let gain = if db <= SILENCE_DB || moved.is_nan() {
                    0.0
                } else {
                    db_to_linear(moved.min(MAX_GAIN_DB))
                };
                let kind = CommandKind::Ramp {
                    voice,
                    target,
                    gain,
                    fade,
                };
                (at, kind)
            })
            .collect();
        self.send_batch(cmds)
    }

    /// Stamps each command with its send order and holds the batch, keyed by its earliest `at`.
    fn hold(&mut self, cmds: Vec<(SampleTime, AnyCommand)>) {
        let (key, cmds) = self.stamp(cmds);
        self.held_commands += cmds.len();
        self.held.insert(key, cmds);
    }

    fn stamp(&mut self, cmds: Vec<(SampleTime, AnyCommand)>) -> ((SampleTime, u64), Vec<Command>) {
        let first = self.seq + 1;
        let cmds: Vec<Command> = cmds
            .into_iter()
            .map(|(at, kind)| {
                self.seq += 1;
                Command {
                    at,
                    seq: self.seq,
                    kind,
                }
            })
            .collect();
        let at = cmds.iter().map(|c| c.at).min().unwrap_or(0);
        ((at, first), cmds)
    }

    /// Schedules commands of guests' voices ([`crate::VoiceStart::guest`]). At most
    /// [`GUEST_COMMANDS`] of them are in the mixer at a time, in room of their own, so they never
    /// hold up a command sent another way; the rest wait here, in order. A batch longer than that
    /// is sent in parts.
    pub fn send_guest_batch(&mut self, cmds: Vec<(SampleTime, CommandKind)>) {
        let kind = |(at, kind)| (at, AnyCommand::Mixer(kind));
        self.hold_guests(cmds.into_iter().map(kind).collect());
    }

    /// [`Self::send_effects`] for guests' voices, in the guests' room ([`Self::send_guest_batch`]).
    pub fn send_guest_effects(&mut self, cmds: Vec<(SampleTime, EffectCommand)>) {
        for (at, cmd) in &cmds {
            self.note_taken_out(*at, cmd);
        }
        let kind = |(at, cmd)| (at, AnyCommand::Effects(cmd));
        self.hold_guests(cmds.into_iter().map(kind).collect());
    }

    fn hold_guests(&mut self, cmds: Vec<(SampleTime, AnyCommand)>) {
        let mut rest = cmds;
        while !rest.is_empty() {
            let later = rest.split_off(rest.len().min(GUEST_COMMANDS));
            let (key, part) = self.stamp(rest);
            self.guests.insert(key, part);
            rest = later;
        }
        self.pump();
    }

    /// Drops the guests' commands still waiting here for which `of` holds (a voice that must not
    /// start any more). What the mixer has already is applied.
    pub fn withdraw_guests(&mut self, of: impl Fn(&CommandKind) -> bool) {
        self.guests.retain(|_, cmds| {
            cmds.retain(|c| !matches!(&c.kind, AnyCommand::Mixer(kind) if of(kind)));
            !cmds.is_empty()
        });
    }

    fn pump_guests(&mut self, horizon: SampleTime) -> usize {
        let now = self.samples_rendered();
        while self.guests_out.peek().is_some_and(|Reverse(by)| *by < now) {
            self.guests_out.pop();
        }
        let mut released = 0;
        while let Some(batch) = self.guests.first_entry() {
            let n = batch.get().len();
            if batch.key().0 > horizon || self.guests_out.len() + n > GUEST_COMMANDS {
                break;
            }
            let Ok(chunk) = self.commands.write_chunk_uninit(n) else {
                break;
            };
            let cmds = batch.remove();
            // A late one is applied as the next block begins.
            (self.guests_out).extend(cmds.iter().map(|c| Reverse(c.at.max(now))));
            released += chunk.fill_from_iter(cmds);
        }
        released
    }

    /// Frees returned voice starts, then releases held commands due within the lookahead, in
    /// `(at, send order)`, stopping at the first batch that does not fit; batches of stops
    /// first, past the batches of ramps ahead of them ([`Self::overtaking_stops`]). Returns how
    /// many commands were released.
    pub fn pump(&mut self) -> usize {
        self.collect_returns();
        let horizon = self.samples_rendered().saturating_add(self.lookahead);
        let mut released = 0;
        for key in self.overtaking_stops(horizon) {
            match self.release(key) {
                Some(n) => released += n,
                None => break,
            }
        }
        while let Some(key) = self
            .held
            .first_key_value()
            .map(|(&key, _)| key)
            .filter(|&(at, _)| at <= horizon)
        {
            match self.release(key) {
                Some(n) => released += n,
                None => break,
            }
        }
        released + self.pump_guests(horizon)
    }

    /// The due batches of stops that only batches of ramps are queued ahead of, in order. A
    /// ramp never starts, resumes or ends a voice, so a stop overtaking one cannot leave a voice
    /// playing: the ramp just applies later, to a voice fading out or gone (ignored). Without
    /// this a stop or panic sent just after more ramps than the queue holds waits behind them,
    /// a queue's worth per block.
    fn overtaking_stops(&self, horizon: SampleTime) -> Vec<(SampleTime, u64)> {
        let mut stops = Vec::new();
        for (&key, cmds) in self.held.range(..=(horizon, u64::MAX)) {
            if cmds.iter().all(|c| c.kind.is_stop()) {
                stops.push(key);
            } else if !cmds.iter().all(|c| c.kind.is_ramp()) {
                break;
            }
        }
        stops
    }

    /// Writes held batch `key` to the queue in one chunk commit, so the mixer sees all of it
    /// or none. `None` if it does not fit (it stays held).
    fn release(&mut self, key: (SampleTime, u64)) -> Option<usize> {
        let n = self.held.get(&key)?.len();
        // The guests' part of the queue is kept for them, as theirs is all they take.
        let kept = GUEST_COMMANDS.saturating_sub(self.guests_out.len());
        if self.commands.slots() < n.saturating_add(kept) {
            return None;
        }
        let chunk = self.commands.write_chunk_uninit(n).ok()?;
        let cmds = self.held.remove(&key)?;
        self.held_commands -= n;
        Some(chunk.fill_from_iter(cmds))
    }

    /// Commands waiting on the control thread.
    pub fn held(&self) -> usize {
        self.held_commands
    }

    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop().ok()
    }

    /// Frees voice starts (and their sources), effects and lists the mixer has finished with. Returns
    /// how many.
    pub fn collect_returns(&mut self) -> usize {
        let mut n = 0;
        while self.returns.pop().is_ok() {
            n += 1;
        }
        n
    }

    /// The master clock: frames rendered so far.
    pub fn samples_rendered(&self) -> SampleTime {
        self.shared.samples_rendered.load(Ordering::Acquire)
    }

    /// Blocks that panicked and were replaced with silence. Non-zero = engine fault.
    pub fn faults(&self) -> u64 {
        self.shared.faults.load(Ordering::Relaxed)
    }

    /// Voices a [`CommandKind::StopShow`] cut that nothing had stopped before: the control thread
    /// had lost track of them. Non-zero = engine fault.
    pub fn stray_voices(&self) -> u64 {
        self.shared.stray_voices.load(Ordering::Relaxed)
    }

    /// Voices dropped because their render faulted [`FAULT_LIMIT`] blocks within
    /// [`FAULT_WINDOW`].
    ///
    /// [`FAULT_LIMIT`]: crate::FAULT_LIMIT
    /// [`FAULT_WINDOW`]: crate::FAULT_WINDOW
    pub fn faulted_voices(&self) -> u64 {
        self.shared.faulted_voices.load(Ordering::Relaxed)
    }

    /// Faults blamed on a patch, a device output, the master or the meters, plus rebuilds of the
    /// mixer's non-voice state after repeated faults with no unit to blame (each one also an
    /// [`Event::StageFaulted`]).
    pub fn faulted_stages(&self) -> u64 {
        self.shared.faulted_stages.load(Ordering::Relaxed)
    }

    /// The units the mixer has disabled after repeated faults, until a rebuild: also when the
    /// [`Event::StageFaulted`] that reported one was lost to a full event queue.
    pub fn disabled_units(&self) -> crate::DisabledUnits {
        self.shared.disabled.read()
    }

    /// Frames of silence output because a disk stream's ring was empty.
    pub fn underrun_frames(&self) -> u64 {
        self.shared.underrun_frames.load(Ordering::Relaxed)
    }

    /// Frames of silence live voices (Mic cues) played because their input's ring was empty.
    pub fn live_underrun_frames(&self) -> u64 {
        self.shared.live_underrun_frames.load(Ordering::Relaxed)
    }

    /// Events lost because the event queue was full.
    pub fn dropped_events(&self) -> u64 {
        self.shared.dropped_events.load(Ordering::Relaxed)
    }

    /// Voice starts and ramp lists leaked because the return queue was full (should stay zero).
    pub fn leaked_returns(&self) -> u64 {
        self.shared.leaked_returns.load(Ordering::Relaxed)
    }

    /// Fade cue ramps that moved linearly because their voice was already following as many
    /// different Fade cue curves as it keeps (should stay zero).
    pub fn shapeless_ramps(&self) -> u64 {
        self.shared.shapeless_ramps.load(Ordering::Relaxed)
    }

    /// Blocks in which commands had to wait because the mixer's pending set was full.
    pub fn pending_full_blocks(&self) -> u64 {
        self.shared.pending_full_blocks.load(Ordering::Relaxed)
    }

    /// Xruns the device layer has reported so far (NFR-27). Monotonic. Voice underruns are not
    /// xruns; see [`MixerController::underrun_frames`].
    pub fn xruns(&self) -> u64 {
        self.shared.xruns.load(Ordering::Relaxed)
    }

    /// Takes the peak absolute sample of each device output since the last read (AUD-19), as
    /// sent to the device: after the patch matrices (output level, mute, polarity) and master. Fills
    /// `out[d]` for device output `d` and returns how many it filled; outputs beyond `out` are
    /// not read and keep their peaks. Never blocks the audio thread; allocates nothing.
    pub fn read_output_meters_into(&mut self, out: &mut [f32]) -> usize {
        self.meters.read_outputs(out)
    }

    /// Peak of each cue output of patch matrix `patch` since the last read: its bus as the cues
    /// send it and its effects leave it, before the matrix (its levels, crosspoints and device outputs). Fills `out[o]`
    /// for cue output `o` up to the most rows the patch has ever mixed and returns how many it
    /// filled; the rest of `out` is left alone. Unknown patch: 0. Never blocks the audio thread;
    /// allocates nothing.
    pub fn read_patch_meters_into(&mut self, patch: usize, out: &mut [f32]) -> usize {
        self.meters.read_patch(patch, out)
    }

    /// [`MixerController::read_output_meters_into`] for every device output.
    pub fn output_meters(&mut self) -> Vec<f32> {
        let mut out = vec![0.0; self.meters.device_outputs()];
        self.meters.read_outputs(&mut out);
        out
    }

    /// Entries a full voice-meter read can produce: two per voice slot (a voice that ended or
    /// was re-keyed since the last read, and the slot's current voice).
    pub fn voice_meter_capacity(&self) -> usize {
        self.meters.capacity()
    }

    /// Takes each voice's peak per cue output since the last read (AUD-19). The meter point is
    /// the voice's contribution to its patch's cue-output bus: after crosspoints, cue-output
    /// level, voice master, fades, stop fade and pause declick; before the patch matrix.
    ///
    /// Entry `k` is `ids[k]` with peaks `peaks[k * cue_outputs()..(k + 1) * cue_outputs()]`;
    /// returns the number of entries. Every active voice (paused ones included) has an entry. A
    /// voice that ended, or was re-keyed by a resume, since the last read gets one more entry
    /// with its last non-zero peaks under its old id. Peaks are never reported under another
    /// voice's id; they are dropped for a voice this reader never saw (it started and ended
    /// between two reads) and for the earlier voice when its slot changed hands twice between
    /// two reads. Slots whose entries do not fit are left for the next read, which starts at
    /// the first of them; size `ids` to [`MixerController::voice_meter_capacity`] to read all at
    /// once.
    /// Never blocks the audio thread; allocates nothing.
    pub fn read_voice_meters_into(&mut self, ids: &mut [VoiceId], peaks: &mut [f32]) -> usize {
        self.meters.read_voices(ids, peaks)
    }

    /// [`MixerController::read_voice_meters_into`] collected into `(voice, peaks)` pairs.
    pub fn voice_meters(&mut self) -> Vec<(VoiceId, Vec<f32>)> {
        let outs = self.cue_outputs;
        let cap = self.meters.capacity();
        let mut ids = vec![VoiceId(0); cap];
        let mut peaks = vec![0.0; cap * outs];
        let n = self.meters.read_voices(&mut ids, &mut peaks);
        ids.into_iter()
            .take(n)
            .zip(peaks.chunks(outs.max(1)))
            .map(|(id, p)| (id, p.to_vec()))
            .collect()
    }
}
