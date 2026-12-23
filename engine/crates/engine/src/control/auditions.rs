// SPDX-License-Identifier: GPL-3.0-or-later

//! The sound of auditions (PB-09): cues tried on outputs of their own while the show runs.
//!
//! Their voices are in a table of their own (`Doc::auditions`), so whatever goes through the
//! show's voices, primes and seeks finds none of them, and the show's mixer commands are what they
//! are with nothing auditioning. What the engine does to every voice (events, streams, edits,
//! devices, meters) it does to the show's first, then here. Before a voice of theirs reaches the
//! mixer, the slot it is bound for is checked against where its audition goes
//! ([`Voices::belongs_on`]): one that would be heard elsewhere is dropped.

use std::collections::{BTreeSet, HashSet};

use openlab_audio::{CommandKind, Event, Fade, VoiceId};
use openlab_core::protocol::{LogLevel, TransportAction};
use openlab_core::{
    Action, AuditionLimit, BrokenReason, CueId, CueKind, CueState, Input, PatchId, RunId,
    SampleTime,
};

use super::DocCx;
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

/// Why a cue whose picture would be auditioned is refused.
const NO_PICTURES: &str =
    "this openLab cannot audition Video and Text cues yet; nothing was started";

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
    pub(super) fn execute_auditions(&mut self, actions: &[Action], now: SampleTime) -> Vec<Input> {
        let mut theirs = Vec::new();
        let mut refused = Vec::new();
        for action in actions {
            let Action::Audition { outputs, action } = action else {
                continue;
            };
            let Some(cue) = voice_cue(action) else {
                continue;
            };
            let kind = self.doc.model.ws().find_cue(cue).map(|c| &c.kind);
            if matches!(kind, Some(CueKind::Video { .. } | CueKind::Text { .. })) {
                // Its picture has no output of its own yet, and the show's is not for it.
                if let Some(run) = made_run(action) {
                    let why = AuditionLimit::Picture;
                    refused.push(Input::AuditionRefused { cue, run, why });
                }
                continue;
            }
            theirs.push((outputs, cue, action));
        }
        if theirs.is_empty() {
            return refused;
        }
        // What auditions may hold is set aside for them, all docs' together, so there is a most.
        let doc = self.doc.id;
        let others = self.eng.auditions.iter().filter(|(d, _)| **d != doc);
        let elsewhere: usize = others.map(|(_, n)| n).sum();
        let full = &mut refused;
        let fx = self.with_auditions(now, |voices, _, env, fx| {
            voices.hold_together(theirs.iter().map(|(_, _, action)| &***action));
            for (outputs, cue, action) in theirs {
                if let Some(run) = made_run(action).filter(|_| !moves(action))
                    && !voices.holds(run)
                    && elsewhere.saturating_add(voices.live()) >= MAX_AUDITIONS
                {
                    let why = AuditionLimit::Room;
                    full.push(Input::AuditionRefused { cue, run, why });
                    continue;
                }
                voices.apply_audition(outputs, cue, action, env, fx);
            }
        });
        self.eng.auditions.insert(doc, self.doc.auditions.live());
        let mut feedback = self.after_auditions(fx, now);
        feedback.append(&mut refused);
        feedback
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
        let held = |cue, run| model.holds_run(cue, run);
        let voices = &mut self.doc.auditions;
        // With none too: the first to start finds the override as it is.
        voices.set_timecode_muted(model.ws(), muted, now, &mut fx);
        // Nothing primes a cue for having been auditioned.
        voices.take_freed();
        if voices.is_idle() {
            self.eng.auditions.remove(&self.doc.id);
            return;
        }
        for e in events {
            voices.event(e, &held, &mut fx);
        }
        voices.settle_rings(&self.eng.ringing, self.eng.rendered(), &held, &mut fx);
        voices.poll_streams(now, start_limit, &mut fx);
        voices.expire_held(now, hold, &mut fx);
        self.follow_auditions(fx, now);
        let fx = self.with_auditions(now, |voices, runs, env, fx| {
            voices.start_seeks(env, fx);
            voices.follow_rates(runs, env, fx);
            voices.step_effects(env, fx);
            voices.late_chains(env.now, fx);
        });
        let outputs = &self.eng.outputs;
        self.doc.auditions.note_drifts(|v| outputs.drift(v));
        self.follow_auditions(fx, now);
        if self.doc.auditions.take_due_moves(now) {
            for input in self.follow_devices(now) {
                self.feed(input, now);
            }
            let cues: BTreeSet<CueId> = (self.doc.auditions.sounding().into_iter())
                .map(|(_, cue, _)| cue)
                .collect();
            self.follow_audition_plans(now, &cues);
        }
        self.eng
            .auditions
            .insert(self.doc.id, self.doc.auditions.live());
    }

    /// End times edited while their cues audition, as `DocCx::follow_end_times`.
    pub(super) fn follow_audition_ends(&mut self, now: SampleTime, cues: &BTreeSet<CueId>) {
        if self.doc.auditions.is_idle() {
            return;
        }
        let fx = self.with_auditions(now, |voices, runs, env, fx| {
            for &cue in cues {
                voices.follow_end_time(cue, runs, env, fx);
            }
        });
        self.follow_auditions(fx, now);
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
            .filter(|(cue, _, outputs)| {
                let Some(kind) = ws.find_cue(*cue).map(|c| &c.kind) else {
                    return false;
                };
                let outlet = match kind {
                    CueKind::Audio { .. } | CueKind::Mic { .. } => outputs.audio,
                    CueKind::Timecode { .. } => outputs.timecode,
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

    /// Why `action`, or an item of the batch it is, cannot be auditioned. A group is, with its
    /// Video and Text cues skipped.
    pub(super) fn audition_refusal(&self, action: &TransportAction) -> Option<&'static str> {
        let cue = match action {
            TransportAction::Batch { actions } => {
                return actions.iter().find_map(|a| self.audition_refusal(a));
            }
            action if !action.auditions() => return None,
            TransportAction::Go { list, .. } => self.doc.model.engine().playhead(*list)?,
            TransportAction::GoFrom { cue, .. }
            | TransportAction::Start { cue, .. }
            | TransportAction::Preview { cue, .. } => *cue,
            // No other action auditions.
            _ => return None,
        };
        let kind = &self.doc.model.ws().find_cue(cue)?.kind;
        matches!(kind, CueKind::Video { .. } | CueKind::Text { .. }).then_some(NO_PICTURES)
    }
}

/// Whether an action goes on with a voice there is, rather than adding one.
fn moves(action: &Action) -> bool {
    matches!(
        action,
        Action::SeekVoice { .. } | Action::RelocateVoice { .. } | Action::ResumeVoice { .. }
    )
}

/// The cue whose voice an action is about.
fn voice_cue(action: &Action) -> Option<CueId> {
    match action {
        Action::LoadVoice { cue, .. }
        | Action::LoadVoiceAt { cue, .. }
        | Action::SeekVoice { cue, .. }
        | Action::RelocateVoice { cue, .. }
        | Action::UnloadVoice { cue, .. }
        | Action::StartVoice { cue, .. }
        | Action::StopVoice { cue, .. }
        | Action::PauseVoice { cue, .. }
        | Action::ResumeVoice { cue, .. }
        | Action::Ramp { cue, .. }
        | Action::Picture { cue, .. }
        | Action::DuckVoice { cue, .. }
        | Action::SetEffects { cue, .. }
        | Action::SwitchEffect { cue, .. }
        | Action::DevampVoice { cue, .. }
        | Action::PreviewStart { cue, .. }
        | Action::PreviewStop { cue, .. } => Some(*cue),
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
    use openlab_core::protocol::ServerMessage;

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
