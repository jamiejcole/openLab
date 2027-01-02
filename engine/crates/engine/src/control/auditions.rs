// SPDX-License-Identifier: GPL-3.0-or-later

//! Auditions (PB-09): cues tried on outputs of their own while the show runs. What is common to them
//! and their sound; their pictures are in `audition_pictures.rs`.
//!
//! Their voices are in a table of their own (`Doc::auditions`), so whatever goes through the
//! show's voices, primes and seeks finds none of them, and the show's mixer commands are what they
//! are with nothing auditioning. What the engine does to every voice (events, streams, edits,
//! devices, meters) it does to the show's first, then here. Before a voice of theirs reaches the
//! mixer, the slot it is bound for is checked against where its audition goes
//! ([`Voices::belongs_on`]): one that would be heard elsewhere is dropped.

use std::collections::{BTreeSet, HashSet};

use openlab_audio::{CommandKind, Event, Fade, VoiceId};
use openlab_core::protocol::LogLevel;
use openlab_core::{
    Action, AuditionLimit, BrokenReason, CueId, CueKind, CueState, Input, PatchId, RunId,
    SampleTime,
};

use super::DocCx;
use super::audition_pictures::Place;
use super::devices::OutputKey;
use super::transport::Scope;
use super::voices::{self, Effects, Env, Held, Voices};

/// The most voices of auditions, all docs' together, loaded, waiting, playing and fading out: one
/// that finds them all taken is refused. A seek or a move to another device has two for a moment,
/// so half of what the mixers, the streamer and the inputs set aside for guests.
pub(super) const MAX_AUDITIONS: usize = 16;

const _: () = assert!(
    2 * MAX_AUDITIONS <= openlab_audio::GUEST_VOICES
        && 2 * MAX_AUDITIONS <= openlab_audio::GUEST_STREAMS
        && 2 * MAX_AUDITIONS <= openlab_audio::GUEST_TAPS
);

impl DocCx<'_> {
    /// Has `act` do something to the auditions' voices; returns the effects, for
    /// [`Self::follow_auditions`].
    pub(super) fn with_auditions(
        &mut self,
        now: SampleTime,
        act: impl FnOnce(&mut Voices, Held<'_>, &mut Env<'_>, &mut Effects),
    ) -> Effects {
        let mut fx = Effects::default();
        let floor = self.stop_floor();
        let engine = self.doc.model.engine();
        let runs = |cue, run| engine.runs_action(cue, run);
        let mut env = Env {
            doc: self.doc.id,
            ws: self.doc.model.ws(),
            engine: self.doc.model.engine(),
            media: &self.doc.media,
            streamer: &mut self.eng.streamer,
            patches: &self.eng.patches,
            inputs: &self.eng.inputs.table,
            ids: &mut self.eng.voice_ids,
            rate: self.eng.rate,
            rates: self.eng.outputs.rates(),
            cue_outputs: self.eng.cue_outputs,
            now,
            window: self.eng.block,
            floor,
        };
        act(&mut self.doc.auditions, &runs, &mut env, &mut fx);
        fx
    }

    /// Carries out the auditions' part of one `handle` call. Returns feedback to hand back.
    ///
    /// As for the show's (`execute`): the sounds first, then the pictures, each turned to where its
    /// audition is shown, then what of both is over; sounds started in the call with a picture wait
    /// with it for its open.
    pub(super) fn execute_auditions(&mut self, actions: &[Action], now: SampleTime) -> Vec<Input> {
        let mut refused = Vec::new();
        let mut sounds = Vec::new();
        let mut pictures = Vec::new();
        let mut states = Vec::new();
        for action in actions {
            let (outputs, action) = match action {
                Action::Audition { outputs, action } => {
                    self.doc.auditions.follow_hush(action);
                    self.note_start(action);
                    (outputs, action)
                }
                Action::AuditionStateChanged { cue, state, at } => {
                    let (cue, state, at) = (*cue, *state, *at);
                    states.push(Action::StateChanged { cue, state, at });
                    continue;
                }
                _ => continue,
            };
            let Some((cue, run)) = voice_run(action) else {
                continue;
            };
            let place = self.picture_place(action, cue, run, outputs);
            match place {
                Some(place) => pictures.push((place, cue, &**action)),
                None => sounds.push((outputs, cue, &**action)),
            }
        }
        if sounds.is_empty() && pictures.is_empty() && states.is_empty() {
            return refused;
        }
        // What auditions may hold is set aside for them, all docs' together, so there is a most.
        let doc = self.doc.id;
        let others = self.eng.auditions.iter().filter(|(d, _)| **d != doc);
        let mut used: usize = others.map(|(_, n)| n).sum();
        used = used.saturating_add(self.audition_count());
        let mut full = |cx: &Self, cue, action: &Action| {
            let Some(run) = made_run(action).filter(|_| !moves(action)) else {
                return false;
            };
            if cx.has_audition_run(run) {
                return false;
            }
            if used < MAX_AUDITIONS {
                used += 1;
                return false;
            }
            let why = AuditionLimit::Room;
            refused.push(Input::AuditionRefused { cue, run, why });
            true
        };
        sounds.retain(|(_, cue, action)| !full(self, *cue, action));
        pictures.retain(|(_, cue, action)| !full(self, *cue, action));
        pictures.retain(|(place, cue, action)| {
            let Some(run) = made_run(action).filter(|_| !moves(action)) else {
                return true;
            };
            let plays = !matches!(action, Action::LoadVoice { .. });
            if *place != Place::Windows || self.ready_window(*cue, plays) {
                return true;
            }
            let (cue, why) = (*cue, AuditionLimit::Window);
            refused.push(Input::AuditionRefused { cue, run, why });
            false
        });

        let starts = |a: &Action| matches!(a, Action::StartVoice { .. });
        let first = pictures.iter().find(|(_, _, a)| starts(a)).map(|p| p.0);
        for place in Place::AUDITIONS {
            if pictures.iter().any(|p| p.0 == place) {
                let of: Vec<Action> = (pictures.iter().filter(|p| p.0 == place))
                    .map(|(_, _, a)| (*a).clone())
                    .collect();
                let every = vec![true; of.len()];
                self.turned(place).begin_sequence(&of, &every);
            }
        }
        let group = first.and_then(|place| self.turned(place).sequence_begun());
        let mut fx = self.with_auditions(now, |voices, _, env, fx| {
            // The sounds of movies too, which their pictures pause below.
            let movies = pictures.iter().map(|(_, _, action)| *action);
            voices.hold_together(sounds.iter().map(|(_, _, action)| *action).chain(movies));
            for (outputs, cue, action) in &sounds {
                match group {
                    Some(group) if starts(action) => {
                        voices.apply_audition_gated(outputs, *cue, action, group, env, fx);
                    }
                    _ => voices.apply_audition(outputs, *cue, action, env, fx),
                }
            }
        });
        for (_, _, action) in &sounds {
            if let Action::RelocateVoice { run, from, .. } = **action {
                self.at_run(from, |cx| cx.relocate_picture(run, from, &mut fx));
            }
        }
        for (place, _, action) in pictures {
            self.turned(place).picture_action(action, &mut fx);
        }
        for place in Place::AUDITIONS {
            self.turned(place).cross_pictures();
        }
        for place in Place::AUDITIONS {
            self.turned(place).end_pictures(&states);
        }
        self.turned(Place::Nowhere).end_sounds(&states, &mut fx);
        for place in Place::AUDITIONS {
            self.turned(place).end_sequence(&mut fx);
        }
        self.doc.auditions.end_crosses(self.doc.model.engine());
        self.eng.auditions.insert(doc, self.audition_count());
        let mut feedback = self.after_auditions(fx, now);
        feedback.append(&mut refused);
        feedback
    }

    /// Whether run `run` of an audition has a sound or a picture already.
    fn has_audition_run(&self, run: RunId) -> bool {
        self.doc.auditions.holds(run) || self.picture_of_audition(run)
    }

    /// [`Self::after`] for what the auditions' voices did, checked first: a voice bound for a slot
    /// that is not its audition's is not started, or cut if it plays, and its run fails.
    fn after_auditions(&mut self, mut fx: Effects, now: SampleTime) -> Vec<Input> {
        let mut lost: HashSet<VoiceId> = HashSet::new();
        let mut cut = Vec::new();
        for (at, command) in &fx.commands {
            let (voice, slot) = match command {
                CommandKind::StartVoice(v) => (v.voice, v.patch),
                CommandKind::MoveVoice { voice, patch } => (*voice, *patch),
                _ => continue,
            };
            let (doc, ws) = (self.doc.id, self.doc.model.ws());
            let voices = &self.doc.auditions;
            if !voices.belongs_on(voice, slot, doc, ws, &self.eng.patches) {
                lost.insert(voice);
                let fade = Fade::NONE;
                cut.push((*at, CommandKind::StopVoice { voice, fade }));
            }
        }
        if !lost.is_empty() {
            fx.commands.retain(|(_, command)| match command {
                CommandKind::StartVoice(v) => !lost.contains(&v.voice),
                CommandKind::MoveVoice { voice, .. } => !lost.contains(voice),
                _ => true,
            });
            fx.commands.append(&mut cut);
            fx.chains
                .retain(|(_, chain)| !lost.contains(&chain.voice()));
            for voice in lost {
                if let Some((cue, run)) = self.doc.auditions.refuse(voice) {
                    let label = self.cue_label(cue);
                    self.log(
                        LogLevel::Error,
                        format!(
                            "the audition of {label} was bound for an output that is not its \
                             own at sample {now}; it was dropped"
                        ),
                    );
                    let reason = BrokenReason::VoiceRejected;
                    fx.feedback.push(Input::ActionFailed { cue, run, reason });
                }
            }
        }
        let mut commands = std::mem::take(&mut fx.commands);
        let chains = std::mem::take(&mut fx.chains);
        let chains = self.place_chains(true, &mut commands, chains, &mut fx.notices);
        self.eng.send_routed(commands, true);
        self.eng.send_audition_effects(chains);
        self.order_chains(true);
        self.after(fx)
    }

    /// [`Self::after_auditions`], then hands the feedback to the engine (outside a `feed`).
    pub(super) fn follow_auditions(&mut self, fx: Effects, now: SampleTime) {
        for input in self.after_auditions(fx, now) {
            self.feed(input, now);
        }
    }

    /// The auditions' part of a wake, after the show's voices had theirs: `events` are the
    /// mixer's about their voices, the limits as for the show's.
    pub(super) fn auditions_tick(
        &mut self,
        events: Vec<Event>,
        (start_limit, hold): (SampleTime, SampleTime),
        now: SampleTime,
    ) {
        let muted = self.eng.timecode_disabled();
        let mut fx = Effects::default();
        let model = &self.doc.model;
        let voices = &mut self.doc.auditions;
        // With none too: the first to start finds the override as it is.
        voices.set_timecode_muted(model.ws(), muted, now, &mut fx);
        // Nothing primes a cue for having been auditioned.
        voices.take_freed();
        if voices.is_idle() && !self.auditions_pictures() {
            self.eng.auditions.remove(&self.doc.id);
            return;
        }
        // Before their voices' events, as for the show's.
        self.each_audition_place(now, |cx, fx| cx.part_mixed_pairs(fx));
        let model = &self.doc.model;
        let held = |cue, run| model.holds_run(cue, run);
        let voices = &mut self.doc.auditions;
        for e in events {
            voices.event(e, &held, &mut fx);
        }
        voices.settle_rings(&self.eng.ringing, self.eng.rendered(), &held, &mut fx);
        voices.poll_streams(now, start_limit, &mut fx);
        voices.expire_held(now, hold, &mut fx);
        self.follow_auditions(fx, now);
        self.each_audition_place(now, |cx, fx| {
            cx.expire_held_pictures(now, hold, fx);
            cx.start_waiting_pictures(now, fx);
            cx.follow_late_hand_overs(now, fx);
            cx.follow_held_glides(now, fx);
        });
        let fx = self.with_auditions(now, |voices, runs, env, fx| {
            voices.start_seeks(env, fx);
            voices.follow_rates(runs, env, fx);
            voices.step_effects(env, fx);
            voices.late_chains(env.now, fx);
        });
        let outputs = &self.eng.outputs;
        self.doc.auditions.note_drifts(|v| outputs.drift(v));
        self.follow_auditions(fx, now);
        self.each_audition_place(now, |cx, fx| {
            cx.follow_paces(now, fx);
            cx.follow_sound_clocks(now, fx);
            cx.cross_pictures();
            cx.tell_effects_not_drawn(fx);
        });
        if self.doc.auditions.take_due_moves(now) {
            for input in self.follow_devices(now) {
                self.feed(input, now);
            }
            let cues: BTreeSet<CueId> = (self.doc.auditions.sounding().into_iter())
                .map(|(_, cue, _)| cue)
                .collect();
            self.follow_audition_plans(now, &cues);
        }
        let count = self.audition_count();
        self.eng.auditions.insert(self.doc.id, count);
    }

    /// End times edited while their cues audition, as `DocCx::follow_end_times`.
    pub(super) fn follow_audition_ends(&mut self, now: SampleTime, cues: &BTreeSet<CueId>) {
        if self.doc.auditions.is_idle() && !self.auditions_pictures() {
            return;
        }
        let mut rates = Vec::new();
        self.each_audition_place(now, |cx, fx| {
            for &cue in cues {
                rates.extend(cx.hand_back_for_end(cue, fx));
            }
        });
        let fx = self.with_auditions(now, |voices, runs, env, fx| {
            for &cue in cues {
                voices.follow_end_time(cue, runs, env, fx);
            }
        });
        self.follow_auditions(fx, now);
        self.each_audition_place(now, |cx, fx| {
            for &cue in cues {
                cx.follow_picture_end(cue, now, fx);
            }
            cx.ask_rates_again(&rates, fx);
        });
        self.follow_audition_plans(now, cues);
    }

    /// Slices, play counts or rates edited while their cues audition, as `DocCx::follow_plans`.
    fn follow_audition_plans(&mut self, now: SampleTime, cues: &BTreeSet<CueId>) {
        let fx = self.with_auditions(now, |voices, runs, env, fx| {
            for &cue in cues {
                voices.follow_plan(cue, runs, env, fx);
            }
        });
        self.follow_auditions(fx, now);
        self.each_audition_place(now, |cx, fx| {
            for &cue in cues {
                cx.follow_picture_plan(cue, now, fx);
            }
        });
    }

    /// After a patch sync: the auditions' voices whose patch is another now, or on another slot
    /// of the same device.
    pub(super) fn follow_audition_patches(&mut self, now: SampleTime) {
        if self.doc.auditions.is_idle() {
            return;
        }
        let commands = self.doc.auditions.follow_patches(
            self.doc.id,
            self.doc.model.ws(),
            &self.eng.patches,
            self.doc.model.engine(),
            now,
        );
        if !commands.is_empty() {
            let fx = Effects {
                commands,
                ..Effects::default()
            };
            self.follow_auditions(fx, now);
        }
    }

    /// The runs of auditions heard through a patch for which `on` holds, with a voice yet or not.
    fn audition_runs_on(&self, on: impl Fn(PatchId) -> bool) -> Vec<(CueId, RunId)> {
        let ws = self.doc.model.ws();
        (self.doc.model.engine().audition_runs())
            .filter(|(cue, run, outputs)| {
                let Some(kind) = ws.find_cue(*cue).map(|c| &c.kind) else {
                    return false;
                };
                let outlet = match kind {
                    CueKind::Audio { .. } | CueKind::Mic { .. } => outputs.audio,
                    CueKind::Timecode { .. } => outputs.timecode,
                    // One known to have nothing to hear needs no device.
                    CueKind::Video { .. } if self.audition_sounds(*cue, *run) => outputs.audio,
                    _ => return false,
                };
                voices::outlet_patch(kind, outlet).is_some_and(&on)
            })
            .map(|(cue, run, _)| (cue, run))
            .collect()
    }

    /// The auditions among `runs` end as on a lost device.
    pub(super) fn end_auditions(&mut self, runs: Vec<(CueId, RunId)>, now: SampleTime) {
        for (cue, run) in runs {
            let reason = BrokenReason::DeviceLost;
            self.feed(Input::ActionFailed { cue, run, reason }, now);
        }
    }

    /// This doc's auditions on output `key`'s device `name`, which was lost: they end, and nothing
    /// of them sounds when it is back. `last`: no other device plays.
    pub(super) fn auditions_lost(&mut self, key: OutputKey, name: &str, last: bool) {
        let now = self.now();
        let outputs = &self.eng.outputs;
        let mut runs = (self.doc.auditions).on_device_where(|voice, _, playing| {
            playing && (last || outputs.output_of(voice) == key)
        });
        for run in self.audition_runs_on(|patch| last || self.patch_on_device(patch, name)) {
            if !runs.contains(&run) {
                runs.push(run);
            }
        }
        runs.sort();
        self.end_auditions(runs, now);
        // What still rang there of auditions that had ended goes with it.
        let outputs = &self.eng.outputs;
        let mut rang = (self.doc.auditions).ringing_runs(|voice| outputs.output_of(voice) == key);
        rang.retain(|(_, run)| self.doc.model.engine().lets_ring(*run));
        self.end_auditions(rang, now);
        let floor = if key == 0 { self.stop_floor() } else { None };
        let voices = (self.eng.outputs).on_output(key, self.doc.auditions.playing_ids());
        self.doc.auditions.unmeter(&voices);
        let ended = (self.eng.outputs).on_output(key, self.doc.auditions.gone_ids());
        self.doc.auditions.unmeter(&ended);
        self.cut_auditions(voices, now, floor);
    }

    /// The operator cleared the device of `patch`: what auditions through it ends, as when its
    /// device goes.
    pub(super) fn end_auditions_on(&mut self, patch: PatchId, now: SampleTime) {
        let runs = self.audition_runs_on(|on| on == patch);
        self.end_auditions(runs, now);
    }

    /// Hard stops `voices` of the auditions.
    pub(super) fn cut_auditions(
        &mut self,
        voices: Vec<VoiceId>,
        now: SampleTime,
        floor: Option<SampleTime>,
    ) {
        let fade = Fade::NONE;
        let stops = (voices.into_iter())
            .map(|voice| {
                let at = self.doc.auditions.stop_date(voice, now, floor);
                (at, CommandKind::StopVoice { voice, fade })
            })
            .collect();
        self.eng.send_routed(stops, true);
    }

    /// [`Self::silence_orphans`] for the auditions: voices still sounding for a cue in `scope`
    /// whose audition no longer owns them.
    pub(super) fn silence_audition_orphans(&mut self, scope: Scope<'_>, now: SampleTime) {
        if self.doc.auditions.is_idle() {
            return;
        }
        let model = &self.doc.model;
        let (engine, index) = (model.engine(), self.doc.media.index());
        let owned = |cue: CueId, run: RunId| {
            model.holds_run(cue, run)
                && matches!(
                    engine.audition_state(cue),
                    CueState::Running | CueState::Paused | CueState::Fading | CueState::Stopping
                )
        };
        let orphans = (self.doc.auditions)
            .orphans(|cue, run| scope.holds(cue, model.ws(), index) && !owned(cue, run));
        if orphans.is_empty() {
            return;
        }
        let fade = self.orphan_fade(scope, now);
        let floor = self.stop_floor();
        let mut fx = Effects::default();
        for (voice, run, plays) in orphans {
            let at = self.doc.auditions.stop_date(voice, now, floor);
            if !self.doc.model.engine().lets_ring(run) {
                (fx.commands).push((at, CommandKind::StopVoice { voice, fade }));
            } else if plays && fade.frames == 0 {
                self.doc.auditions.release_voice(voice, at, &mut fx);
            }
        }
        self.follow_auditions(fx, now);
    }

    /// After the patches were synced and before the slots handed out are routed: auditions that
    /// played through a slot that is another patch's now, or whose patch is gone, are cut on the
    /// sample, and end. Returns what to hand the engine.
    pub(super) fn cut_displaced_auditions(&mut self, now: SampleTime) -> Vec<Input> {
        let handed = self.eng.patches.take_handed();
        if self.doc.auditions.is_idle() {
            return Vec::new();
        }
        let (doc, ws) = (self.doc.id, self.doc.model.ws());
        let gone = (self.doc.auditions).displaced(&handed, doc, ws, &self.eng.patches);
        let runs = self.drop_auditions(gone, now);
        let reason = BrokenReason::DeviceLost;
        (runs.into_iter())
            .map(|(cue, run)| Input::ActionFailed { cue, run, reason })
            .collect()
    }

    /// Cuts `voices` of the auditions and forgets them; returns their runs. What has not reached
    /// the mixer yet never does. The stops do not wait behind other commands of auditions: what
    /// they played through may be the show's from this sample on.
    pub(super) fn drop_auditions(
        &mut self,
        voices: Vec<VoiceId>,
        now: SampleTime,
    ) -> Vec<(CueId, RunId)> {
        if voices.is_empty() {
            return Vec::new();
        }
        for output in self.eng.outputs.iter_mut() {
            (output.mixer).withdraw_guests(|c| {
                super::outputs::command_voice(c).is_some_and(|v| voices.contains(&v))
            });
        }
        let floor = self.stop_floor();
        let stops = (voices.iter())
            .flat_map(|&voice| self.doc.auditions.cut(voice, now, floor))
            .collect();
        self.send_commands(stops);
        (voices.into_iter())
            .filter_map(|voice| self.doc.auditions.refuse(voice))
            .collect()
    }

    /// Where in its action a Video cue's plan first stands at `position` seconds into its file: for
    /// its audition, if a click in its timeline moves that.
    pub(super) fn seek_point(&mut self, cue: CueId, position: f64) -> Option<f64> {
        let place = self.side_of(cue);
        self.turned(place).video_seek_point(cue, position)
    }

    /// Where a seek of `cue` goes: the show if it runs there, else its audition.
    pub(super) fn side_of(&self, cue: CueId) -> Place {
        let engine = self.doc.model.engine();
        if engine.state(cue).is_active() {
            Place::Show
        } else {
            self.place_of_cue(cue).unwrap_or(Place::Show)
        }
    }

    /// [`Self::release_held_stops`] for the auditions.
    pub(super) fn release_held_audition_stops(
        &mut self,
        panic_end: Option<SampleTime>,
        now: SampleTime,
    ) {
        self.each_audition_place(now, |cx, fx| cx.release_held_stops(panic_end, fx));
    }
}

/// Whether an action goes on with a voice there is, rather than adding one.
fn moves(action: &Action) -> bool {
    matches!(
        action,
        Action::SeekVoice { .. } | Action::RelocateVoice { .. } | Action::ResumeVoice { .. }
    )
}

/// The cue and the run whose voice an action is about: the one it goes on from, if it moves one.
fn voice_run(action: &Action) -> Option<(CueId, RunId)> {
    match action {
        Action::LoadVoice { cue, run, .. }
        | Action::LoadVoiceAt { cue, run, .. }
        | Action::UnloadVoice { cue, run, .. }
        | Action::StartVoice { cue, run, .. }
        | Action::StopVoice { cue, run, .. }
        | Action::SetSpeed { cue, run, .. }
        | Action::PauseVoice { cue, run, .. }
        | Action::Ramp { cue, run, .. }
        | Action::Picture { cue, run, .. }
        | Action::DuckVoice { cue, run, .. }
        | Action::CrossVoice { cue, run, .. }
        | Action::SetEffects { cue, run, .. }
        | Action::SwitchEffect { cue, run, .. }
        | Action::DevampVoice { cue, run, .. }
        | Action::PreviewStart { cue, run, .. }
        | Action::PreviewStop { cue, run, .. } => Some((*cue, *run)),
        Action::SeekVoice { cue, from, .. } | Action::RelocateVoice { cue, from, .. } => {
            Some((*cue, *from))
        }
        Action::ResumeVoice { cue, paused, .. } => Some((*cue, *paused)),
        _ => None,
    }
}

/// The run an action makes a voice for.
fn made_run(action: &Action) -> Option<RunId> {
    match action {
        Action::LoadVoice { run, .. }
        | Action::LoadVoiceAt { run, .. }
        | Action::SeekVoice { run, .. }
        | Action::RelocateVoice { run, .. }
        | Action::StartVoice { run, .. }
        | Action::ResumeVoice { run, .. }
        | Action::PreviewStart { run, .. } => Some(*run),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::memo_workspace;
    use crate::control::{ControlConfig, DocId};
    use openlab_core::AuditionOutput;
    use openlab_core::protocol::{ServerMessage, TransportAction};

    /// The last check before the mixer: a voice of an audition bound for the house's slot, by a
    /// start or a move, is not put there; the log has an error, the voice is cut and its audition
    /// ends. One bound for its own slot passes.
    #[test]
    fn an_audition_bound_for_a_slot_not_its_own_never_reaches_the_mixer() {
        let mut ws = memo_workspace(0.0);
        let cue = ws.cue_lists[0].cues[0].id;
        let house = PatchId(uuid::Uuid::from_u128(7));
        let empty = openlab_core::Workspace::new_empty(
            ws.id,
            ws.cue_lists[0].id,
            house,
            openlab_core::NetworkPatchId(house.0),
        );
        ws.patches = empty.patches;
        ws.settings.audition.timecode = AuditionOutput::None;
        ws.cue_lists[0].cues[0].kind = CueKind::Timecode {
            patch: house,
            channel: 1,
            rate: openlab_core::TimecodeRate::Fps25,
            start_frame: 0,
            end_frame: None,
        };
        let mixer = openlab_audio::MixerConfig {
            sample_rate: 8000,
            max_block_frames: 64,
            max_voices: 8,
            patches: 2,
            ..openlab_audio::MixerConfig::default()
        };
        let mut config = ControlConfig::new(8000, 64);
        config.mixer_patches = 2;
        for start in [true, false] {
            let mut s =
                crate::control::offline::OfflineShow::new(ws.clone(), mixer, config.clone())
                    .unwrap();
            let audition = true;
            s.transport(TransportAction::Start { cue, audition });
            s.run(640);
            s.take_outbound();
            let mut cx = s.control_mut().cx_of(DocId(0)).unwrap();
            let voice = cx.doc.auditions.playing_ids()[0];
            let theirs = cx.eng.patches.silent();
            let shows = cx.eng.patches.mixer_patch(DocId(0), house).unwrap();
            assert_ne!(theirs, shows);
            let now = cx.now();
            let bound = |patch| {
                let command = if start {
                    let (_, source) = rtrb::RingBuffer::new(8);
                    let mut v = openlab_audio::VoiceStart::new(voice, source, 1, 2);
                    v.patch = patch;
                    CommandKind::StartVoice(Box::new(v))
                } else {
                    CommandKind::MoveVoice { voice, patch }
                };
                Effects {
                    commands: vec![(now, command)],
                    ..Effects::default()
                }
            };
            cx.follow_auditions(bound(theirs), now);
            assert!(cx.doc.model.engine().is_auditioning(cue));
            cx.follow_auditions(bound(shows), now);
            assert!(!cx.doc.model.engine().is_auditioning(cue));
            assert_eq!(cx.doc.auditions.live(), 0);
            let told = s.take_outbound();
            assert!(told.iter().any(|m| matches!(m,
                ServerMessage::Log { level: LogLevel::Error, message }
                    if message.contains("is not its own"))));
            s.run(1280);
            assert_eq!(s.control_mut().mixer_voice_count(), 0);
            assert!(s.audio().iter().all(|x| *x == 0.0));
        }
    }
}
