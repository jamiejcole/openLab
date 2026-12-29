// SPDX-License-Identifier: GPL-3.0-or-later

//! A Video cue's sound (VID-06): its movie's audio track plays as a mixer voice of the run, made,
//! routed, levelled, faded, paused, devamped and stopped by the same code as an Audio cue's
//! voice.
//!
//! The run's picture decides when the run starts, where it is and how long it lasts (its plan,
//! a start held by its probe, hold at end), so each voice action is passed on from where the
//! picture carries it out, dated as the picture is: both follow one slice table on one sample
//! clock. Of what the voice reports back, only failures reach the cue engine; its length, end
//! and devamp answers are the picture's to give, once.
//!
//! The sound is the clock: a voice the disk starved plays on late by what it missed, and its
//! picture is moved back by as much, so the two stay together.

use openlab_audio::{CommandKind, Fade, MediaInfo, Speed};
use openlab_core::stage_link::FileId;
use openlab_core::{Action, CueId, CueKind, CueState, Input, PatchId, RunId, SampleTime};

use super::DocCx;
use super::voices::{Effects, Env, SeekTo, Voices};

/// Feedback about a run's length, end or devamp: for a Video cue's run, its picture's to give.
fn lifecycle(input: &Input) -> Option<CueId> {
    match input {
        Input::ActionLength { cue, .. }
        | Input::ActionEnded { cue, .. }
        | Input::DevampScheduled { cue, .. }
        | Input::DevampIgnored { cue, .. } => Some(*cue),
        _ => None,
    }
}

/// The cue and run whose sound `action` is for, if it is one a voice carries out.
fn sound_run(action: &Action) -> Option<(CueId, RunId)> {
    match action {
        Action::LoadVoice { cue, run, .. }
        | Action::UnloadVoice { cue, run, .. }
        | Action::StartVoice { cue, run, .. }
        | Action::SeekVoice { cue, run, .. }
        | Action::StopVoice { cue, run, .. }
        | Action::PauseVoice { cue, run, .. }
        | Action::ResumeVoice { cue, run, .. }
        | Action::Ramp { cue, run, .. }
        | Action::SetEffects { cue, run, .. }
        | Action::SwitchEffect { cue, run, .. }
        | Action::DuckVoice { cue, run, .. }
        | Action::CrossVoice { cue, run, .. }
        | Action::DevampVoice { cue, run, .. } => Some((*cue, *run)),
        _ => None,
    }
}

impl DocCx<'_> {
    fn video_kind(&self, cue: CueId) -> Option<&CueKind> {
        let ws = self.doc.model.ws();
        let index = self.doc.media.index();
        if !index.contains(cue) {
            return None;
        }
        (index.locate(ws, cue).map(|c| &c.kind)).filter(|k| matches!(k, CueKind::Video { .. }))
    }

    /// Whether `cue` is a Video cue.
    pub(super) fn is_video(&self, cue: CueId) -> bool {
        self.video_kind(cue).is_some()
    }

    /// Whether `cue` is a Video cue whose file is known to have nothing to hear: probed, and
    /// a still or a movie without a sound track. Such a cue has no use for its patch, whatever
    /// it names. One not probed yet is not known to be silent.
    pub(super) fn known_silent(&self, cue: CueId) -> bool {
        let Some(CueKind::Video {
            media: Some(media), ..
        }) = self.video_kind(cue)
        else {
            return false;
        };
        (self.doc.media.picture(media.as_str())).is_some_and(|p| p.sound.is_empty())
    }

    /// The probe of the audio track a Video cue's voice plays (fitted to its movie's length),
    /// if `cue` is a Video cue whose probed movie has sound: its picture's plan is built on it,
    /// so picture and sound follow the same table to the sample.
    pub(super) fn sound_info(&self, cue: CueId) -> Option<MediaInfo> {
        let Some(CueKind::Video {
            media: Some(media),
            sound,
            ..
        }) = self.video_kind(cue)
        else {
            return None;
        };
        let (ready, _) = self.doc.media.sound(media.as_str(), sound.audio_track)?;
        Some(ready.probed.info)
    }

    /// The output patch `cue` sounds on: an Audio cue's, or that of a Video cue whose movie has
    /// sound: the one its run plays, though that file is gone or another took its place, or
    /// else its cue's as probed. A Video cue without sound is on no patch and no device.
    pub(super) fn cue_patch(&self, cue: CueId) -> Option<PatchId> {
        let kind = &self.doc.cue(cue)?.kind;
        match kind {
            CueKind::Audio { patch, .. } => Some(*patch),
            CueKind::Mic { patch, .. } => *patch,
            CueKind::Video { sound, .. } => {
                sound
                    .patch
                    .filter(|_| match self.doc.model.engine().run_of(cue) {
                        Some(run) => self.run_has_sound(cue, run),
                        None => self.sound_info(cue).is_some(),
                    })
            }
            _ => None,
        }
    }

    /// Carries out a voice action of a Video cue's run on its sound, if its movie has any.
    pub(super) fn sound_action(&mut self, action: &Action, fx: &mut Effects) {
        let Some((cue, run)) = sound_run(action) else {
            return;
        };
        // A voice is made only for a movie with sound; one already there is seen through
        // whatever its cue was edited into since.
        let makes = matches!(action, Action::LoadVoice { .. } | Action::StartVoice { .. });
        // A Fade cue's rate fade moves the sound with its picture (`glide_picture`), never alone.
        if let Action::Ramp {
            param: openlab_core::LevelParam::Rate,
            ..
        } = action
        {
            return;
        }
        if makes && !(self.is_video(cue) && self.run_has_sound(cue, run)) {
            return;
        }
        self.on_sound(run, fx, |voices, env, own| voices.apply(action, env, own));
    }

    /// Whether Video cue `cue`'s sound is open ahead, as a start from the top would take it.
    pub(super) fn sound_prime_open(&mut self, cue: CueId) -> bool {
        let mut open = false;
        // No run's: only the show opens ahead.
        self.on_sound(RunId(0), &mut Effects::default(), |voices, env, _| {
            open = voices.prime_open(cue, env);
        });
        open
    }

    /// Which file Video cue `cue`'s sound open ahead has open, if a start from the top would take
    /// it.
    pub(super) fn primed_sound_file(&mut self, cue: CueId) -> Option<FileId> {
        let mut file = None;
        self.on_sound(RunId(0), &mut Effects::default(), |voices, env, _| {
            file = voices.primed_file(cue, env);
        });
        file
    }

    /// Loads the sound of run `run` of Video cue `cue` from its top on its primed stream, if it
    /// has sound and a prime that still matches; `false` otherwise (nothing loaded).
    pub(super) fn load_primed_sound(&mut self, cue: CueId, run: RunId, fx: &mut Effects) -> bool {
        if self.sound_info(cue).is_none() {
            return false;
        }
        let mut took = false;
        self.on_sound(run, fx, |voices, env, _| {
            took = voices.load_primed(cue, run, env)
        });
        took
    }

    /// The speed the sound of run `run` of Video cue `cue`, about to start, starts at if the run
    /// was set to a live rate. `None`: it was not, or has no sound ready.
    pub(super) fn sound_start_speed(&mut self, cue: CueId, run: RunId) -> Option<Speed> {
        self.doc.model.engine().live_rate(cue, run)?;
        let mut speed = None;
        self.on_sound(run, &mut Effects::default(), |voices, env, _| {
            speed = voices.start_speed(run, env);
        });
        speed
    }

    /// Whether the movie that run `run` of Video cue `cue` plays has sound: the one its picture
    /// was loaded from, whatever is in its place now.
    pub(super) fn run_has_sound(&self, cue: CueId, run: RunId) -> bool {
        match self.picture_file(run) {
            Some(file) => !file.sound.is_empty(),
            None => self.sound_info(cue).is_some(),
        }
    }

    /// Moves the sound of a Video cue's run `from` to `to` as run `run` from sample `at` (a
    /// seek), if its movie has sound: a run whose sound has ended gets a voice again. It goes on
    /// in the file the run's sound started with, as its picture does.
    pub(super) fn sound_seek(
        &mut self,
        cue: CueId,
        (run, from): (RunId, RunId),
        at: SampleTime,
        to: SeekTo,
        fx: &mut Effects,
    ) {
        if !self.run_has_sound(cue, run) {
            return;
        }
        let started = self.picture_sound(cue, run);
        self.on_sound(run, fx, |voices, env, own| {
            voices.seek(cue, run, from, at, to, started, env, own);
        });
    }

    /// Whether the sound of a Video cue's run `run` can take its picture's edited plan over on
    /// a later sample (`Voices::can_hand_over`).
    pub(super) fn sound_can_hand_over(&self, run: RunId) -> bool {
        self.doc.voices.can_hand_over(run)
    }

    /// Lets go of the hand-over waiting for the sound of a Video cue's run `run`
    /// (`Voices::withdraw_hand_over`).
    pub(super) fn withdraw_sound_hand_over(&mut self, run: RunId, retry: bool, fx: &mut Effects) {
        self.on_sound(run, fx, |voices, env, own| {
            voices.withdraw_hand_over(run, retry, env, own);
        });
    }

    /// Runs `act` on the doc's voices, any it makes for run `run` going where that run's sound
    /// does; of what it reports, the run's length, end and devamp are left to the picture.
    fn on_sound(
        &mut self,
        run: RunId,
        fx: &mut Effects,
        act: impl FnOnce(&mut Voices, &mut Env<'_>, &mut Effects),
    ) {
        let mut own = Effects::default();
        let now = self.now();
        let floor = self.stop_floor();
        let outlet = self.sound_outlet(run);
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
        self.doc.voices.going_to(outlet, |voices| {
            act(voices, &mut env, &mut own);
        });
        own.feedback.retain(|i| lifecycle(i).is_none());
        own.deferred.retain(|(_, i)| lifecycle(i).is_none());
        fx.commands.append(&mut own.commands);
        fx.chains.append(&mut own.chains);
        fx.feedback.append(&mut own.feedback);
        fx.deferred.append(&mut own.deferred);
        fx.notices.append(&mut own.notices);
        fx.reprobe.append(&mut own.reprobe);
        fx.warnings.append(&mut own.warnings);
        fx.late.append(&mut own.late);
        fx.began.append(&mut own.began);
        fx.hand_overs.append(&mut own.hand_overs);
    }

    /// Whether `input` tells the length, end or devamp of a run that a picture tells them
    /// for: a Video cue's, or one whose picture is still up though its cue was edited since.
    pub(super) fn pictures_report(&self, input: &Input) -> bool {
        lifecycle(input).is_some_and(|cue| {
            self.is_video(cue) || self.has_picture(cue) || self.has_audition_picture(cue)
        })
    }

    /// The voices of Video cues whose action is over (`StateChanged` to idle, post-wait or
    /// broken: it ended, stopped, broke or was reset) are cut on that sample, as their pictures
    /// go: a picture that failed takes its sound with it. The effects of one that ended or was
    /// stopped to ring do so. A voice that ended by itself, or is
    /// already stopping to that sample, is not there to cut. A run the cue started since is
    /// left alone.
    pub(super) fn end_sounds(&mut self, actions: &[Action], fx: &mut Effects) {
        if !self.doc.voices.any_sounding() {
            return;
        }
        for action in actions {
            let Action::StateChanged { cue, state, at } = *action else {
                continue;
            };
            if !matches!(
                state,
                CueState::Idle | CueState::PostWaiting | CueState::Broken
            ) || !self.is_video(cue)
            {
                continue;
            }
            let over = matches!(
                self.side_state(cue),
                CueState::Idle | CueState::PostWaiting | CueState::Broken
            );
            let current = self.side_run_of(cue).filter(|_| !over);
            for (voice, of, run) in self.doc.voices.sounding() {
                if of == cue && Some(run) != current && self.doc.model.engine().lets_ring(run) {
                    self.doc.voices.release_voice(voice, at, fx);
                } else if of == cue && Some(run) != current {
                    fx.commands.push((
                        at,
                        CommandKind::StopVoice {
                            voice,
                            fade: Fade::NONE,
                        },
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlab_core::{EffectId, EffectKind, Effects as List, Medium};

    /// An edit of the list or of a tick of a Video cue's sound effects is passed on to its voice.
    #[test]
    fn a_sounds_effect_edits_are_its_voices() {
        let (cue, run) = (CueId(uuid::Uuid::from_u128(1)), RunId(2));
        let set = Action::SetEffects {
            cue,
            run,
            at: 3,
            list: Medium::Sound,
            effects: List::default(),
        };
        let switch = Action::SwitchEffect {
            cue,
            run,
            at: 3,
            effect: EffectId(uuid::Uuid::from_u128(4)),
            kind: EffectKind::Delay,
            on: false,
        };
        assert_eq!(sound_run(&set), Some((cue, run)));
        assert_eq!(sound_run(&switch), Some((cue, run)));
    }
}
