// SPDX-License-Identifier: GPL-3.0-or-later

//! Feeding a doc's cue engine and carrying out what it decides: inputs in (probe answers, media
//! status, deferred reports), actions out to the voices, the network and the model.

use std::collections::VecDeque;
use std::time::Duration;

use openlab_audio::Curve;
use openlab_core::protocol::{LogLevel, Mover, RuntimeChange, WireWarning};
use openlab_core::{
    Action, CueEngine, CueId, CueListId, Footprint, Input, PatchId, PatchParam, PlayheadMove,
    RampCurve, SampleTime, Workspace, is_audition_run,
};

use super::patches::LiveRamp;
use super::voices::{Effects, Env, UNDERRUN, UNDERRUN_TEXT, mixer_shape, to_curve};
use crate::osc::events::ShowEvent;

use super::{DocCx, MAX_CARRIES, ProbeAnswer, output_chains};

/// A runtime notice from the binary.
fn notice_change(
    code: &str,
    message: String,
    cue: Option<CueId>,
    count: Option<u64>,
) -> RuntimeChange {
    let mut warning = WireWarning::notice(code, message, cue);
    if let WireWarning::Notice { count: c, .. } = &mut warning {
        *c = count;
    }
    RuntimeChange::Warning { warning }
}

/// Whether an input is feedback of an audition, which is counted apart from the show's.
fn of_audition(input: &Input) -> bool {
    input.run().is_some_and(is_audition_run)
}

/// `inputs` in turns: what follows each other of the show, or of the auditions, is one, as the cue
/// engine looks at every sound that plays for each it is given.
fn in_turns(inputs: Vec<Input>) -> Vec<Vec<Input>> {
    let mut turns: Vec<Vec<Input>> = Vec::new();
    for input in inputs {
        match turns.last_mut() {
            Some(turn) if turn.first().map(of_audition) == Some(of_audition(&input)) => {
                turn.push(input);
            }
            _ => turns.push(vec![input]),
        }
    }
    turns
}

impl DocCx<'_> {
    pub(super) fn probe_answer(&mut self, answer: ProbeAnswer) {
        let key = match &answer {
            ProbeAnswer::Probed { key, .. } | ProbeAnswer::Pictured { key, .. } => {
                Some(key.clone())
            }
            ProbeAnswer::Preloaded { .. } => None,
        };
        if let ProbeAnswer::Preloaded { key, .. } = &answer {
            // A preload that lands changes what a stream of the file reads: primes built from
            // the file before it are rebuilt from memory, before the operator's GO needs them.
            let was = self.doc.media.is_preloaded(key);
            let key = key.clone();
            self.doc.media.answer(answer);
            if self.doc.media.is_preloaded(&key) != was {
                self.doc.primes_dirty = true;
            }
            return;
        }
        if let Some(status) = self.doc.media.answer(answer) {
            self.doc.pending_media.push(status);
            if let Some(key) = key {
                self.doc.ready_media.push(key);
            }
            self.doc.warnings_dirty = true;
            self.doc.primes_dirty = true;
        }
    }

    /// Hands the probe answers gathered since the last tick to the engine in one
    /// `Availability`, then starts the voices that waited for them.
    pub(super) fn flush_media(&mut self, now: SampleTime) {
        let unresolved = self.doc.media.take_unresolved();
        self.doc.pending_media.extend(unresolved);
        if !self.doc.pending_media.is_empty() {
            let media = std::mem::take(&mut self.doc.pending_media);
            // Which of the files are movies with sound, first: their cues need their patch.
            let sound = media
                .iter()
                .map(|(file, _)| (file.clone(), self.doc.media.has_sound(file.as_str())))
                .collect();
            self.feed(Input::MediaSound { media: sound }, now);
            self.feed(
                Input::Availability {
                    media,
                    patches: Vec::new(),
                },
                now,
            );
        }
        for key in std::mem::take(&mut self.doc.ready_media) {
            let mut fx = Effects::default();
            let floor = self.stop_floor();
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
            self.doc.voices.media_ready(&key, &mut env, &mut fx);
            self.follow(fx, now);
            let fx = self.with_auditions(now, |v, _, env, fx| v.media_ready(&key, env, fx));
            self.follow_auditions(fx, now);
            let mut fx = Effects::default();
            self.release_pictures(&key, now, &mut fx);
            self.follow(fx, now);
            self.each_audition_place(now, |cx, fx| cx.release_pictures(&key, now, fx));
        }
    }

    /// Swaps in the seeks whose streams are ready, and has the voices a Fade cue moves the rate
    /// of follow it (each tick; see `Voices::start_seeks` and `Voices::follow_rates`).
    pub(super) fn start_seeks(&mut self, now: SampleTime, fx: &mut Effects) {
        let floor = self.stop_floor();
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
        self.doc.voices.start_seeks(&mut env, fx);
        let engine = self.doc.model.engine();
        let runs = |cue, run| engine.runs_action(cue, run);
        self.doc.voices.follow_rates(&runs, &env, fx);
    }

    /// The reports whose sample has passed, in order, at most a wake's worth.
    pub(super) fn deliver_deferred(&mut self, now: SampleTime) {
        for audition in [false, true] {
            let (carried, carries) = self.doc.carries.of(audition);
            *carries = if std::mem::take(carried) {
                carries.saturating_add(1)
            } else {
                0
            };
        }
        if self.doc.deferred.is_empty() {
            return;
        }
        let limit = self.eng.config.feedback_limit;
        let (mut show, mut auditions) = (limit, limit);
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.doc.deferred)
            .into_iter()
            .partition(|(at, input)| {
                let room = if of_audition(input) {
                    &mut auditions
                } else {
                    &mut show
                };
                let take = *at < now && *room > 0;
                *room -= usize::from(take);
                take
            });
        self.doc.deferred = wait;
        self.feed_all(due.into_iter().map(|(_, input)| input).collect(), now);
    }

    /// Hands `input` to the engine and carries out what it says, then the feedback that causes.
    pub(super) fn feed(&mut self, input: Input, now: SampleTime) {
        self.feed_all(vec![input], now);
    }

    fn feed_all(&mut self, inputs: Vec<Input>, now: SampleTime) {
        let mut queue = VecDeque::from(in_turns(inputs));
        let limit = self.eng.config.feedback_limit;
        let (mut show, mut auditions) = (0, 0);
        let mut rest = VecDeque::new();
        while let Some(mut turn) = queue.pop_front() {
            // The auditions' feedback counts for itself: theirs never holds up the show's.
            let count = if turn.first().is_some_and(of_audition) {
                &mut auditions
            } else {
                &mut show
            };
            rest.extend(turn.drain(turn.len().min(limit.saturating_sub(*count))..));
            *count += turn.len();
            let input = match turn.len() {
                0 | 1 => match turn.pop() {
                    Some(input) => input,
                    None => continue,
                },
                _ => Input::Each { inputs: turn },
            };
            let silences = output_chains::silences(&input);
            let (room, auditions) = (self.eng.cart_room(), self.eng.audition_cart_room());
            self.doc.model.set_cart_room(room, auditions);
            let aside = self.doc.guest_acts.is_some() || self.doc.moves_aside;
            self.doc.model.set_guest(aside);
            let actions = self.doc.model.handle(input, now);
            self.observe_list_acts();
            self.observe_cart_load();
            let unsignalled = self.doc.model.engine().unsignalled_model_changes();
            if unsignalled > self.doc.seen_unsignalled {
                self.doc.seen_unsignalled = unsignalled;
                self.log(
                    LogLevel::Error,
                    format!("cue engine saw {unsignalled} model change(s) nobody signalled"),
                );
            }
            // A Target cue ran, or a reset dropped what one set: the cue a retargeted cue
            // will act on is primed instead of the one it acted on before.
            let retargets = self.doc.model.engine().temp_target_changes();
            if retargets != self.doc.seen_temp_targets {
                self.doc.seen_temp_targets = retargets;
                self.doc.primes_dirty = true;
            }
            // What took more than one call is carried out on one sample still ahead, and what it was
            // late is counted into the lengths, as for a start held up by its file.
            let now = match self.doc.model.engine().is_late() {
                true => self.now().max(now),
                false => now,
            };
            queue.extend(in_turns(self.execute(&actions, now)));
            // One that waits is not carried out yet.
            if self.doc.model.engine().stops_of_all() == 0 {
                self.silence_with(silences, now);
            }
            self.stops_over(now);
            self.asks_over();
        }
        if !rest.is_empty() {
            self.carry(rest);
        }
        // Once for all of the above: a flag check when nothing a length goes by changed.
        let shown = self.doc.model.take_shown_times();
        if !shown.is_empty() {
            self.runtime(shown.into_iter().map(RuntimeChange::ShownTimes).collect());
        }
    }

    /// Feedback past what one wake follows: due at the next (dated 0, so [`Self::wait_hint`]
    /// asks for that at once), ahead of the reports that wait for their sample. A loop among the
    /// auditions loses theirs alone.
    ///
    /// [`Self::wait_hint`]: super::Control::wait_hint
    fn carry(&mut self, mut rest: VecDeque<Input>) {
        for audition in [false, true] {
            let side = |input: &Input| of_audition(input) == audition;
            if !rest.iter().any(side) {
                continue;
            }
            let carries = self.doc.carries.of(audition);
            if carries.1 < MAX_CARRIES {
                carries.0 = true;
                continue;
            }
            rest.retain(|input| !side(input));
            let whose = if audition { "the auditions' " } else { "" };
            self.log(
                LogLevel::Error,
                format!(
                    "{whose}feedback loop cut after {MAX_CARRIES} wakes in a row carried it on"
                ),
            );
        }
        let after = self.doc.deferred.partition_point(|(at, _)| *at == 0);
        self.doc
            .deferred
            .splice(after..after, rest.into_iter().map(|input| (0, input)));
    }

    /// Carries out one `handle` call's actions: runtime changes to the clients, `SetArmed` to the
    /// model, voice actions to the mixer and streams. Returns feedback to hand back at once.
    pub(super) fn execute(&mut self, actions: &[Action], now: SampleTime) -> Vec<Input> {
        let mut changes = Vec::new();
        let mut armed = Footprint::default();
        let mut fx = Effects::default();
        // The active list may be gone since: GO is on the main list then, and stays there.
        self.doc.active_list = self.active_list();
        self.log_playback(actions);
        if actions
            .iter()
            .any(|a| matches!(a, Action::GoProtection { .. }))
        {
            self.publish_go_window(now);
        }
        for action in actions {
            self.doc.voices.follow_hush(action);
            self.note_start(action);
        }
        // A Video cue's picture is a voice of the stage host's, not the mixer's.
        let pictures: Vec<bool> = actions.iter().map(|a| self.is_picture_action(a)).collect();
        // Sound starts of a call that starts a picture wait with it (one GO's sequence).
        let (group, hold) = self.begin_sequence(actions, &pictures);
        {
            let floor = self.stop_floor();
            let mover = self.mover();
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
            self.doc.voices.hold_together(actions.iter());
            for ((action, picture), held) in actions.iter().zip(&pictures).zip(&hold) {
                if let Some(mut change) =
                    RuntimeChange::from_action(action, self.doc.model.engine())
                {
                    if let RuntimeChange::Playhead { active, by, .. } = &mut change {
                        *by = mover;
                        *active = follow_active(
                            &mut self.doc.active_list,
                            self.doc.model.engine(),
                            action,
                        );
                    }
                    changes.push(change);
                }
                if matches!(
                    action,
                    Action::PlayheadChanged { .. } | Action::PlaylistNextChanged { .. }
                ) {
                    self.doc.primes_dirty = true;
                }
                if !*picture {
                    self.doc.voices.follow_cross(action, now, floor);
                }
                match (picture, group) {
                    (false, Some(group)) if *held => {
                        self.doc
                            .voices
                            .apply_gated(action, group, &mut env, &mut fx);
                    }
                    (false, _) => self.doc.voices.apply(action, &mut env, &mut fx),
                    (true, _) => {}
                }
            }
        }
        // A sequence of pictures shifts all it holds by the same.
        if group.is_none() && self.stop_floor().is_none() {
            fx.not_before(now);
        }
        self.ramp_patches(actions);
        for action in actions {
            if let Action::RelocateVoice { run, from, .. } = *action {
                self.relocate_picture(run, from, &mut fx);
            }
        }
        for (action, picture) in actions.iter().zip(&pictures) {
            if *picture {
                self.picture_action(action, &mut fx);
            }
        }
        // Before the plays, so none is seen at full level ahead of its rise.
        self.cross_pictures();
        // A picture or sound whose cue's action is over in this call ends with the others its
        // stops took: held with the call's sequence, if it starts pictures.
        self.end_pictures(actions);
        self.end_sounds(actions, &mut fx);
        self.end_sequence(&mut fx);
        self.doc.voices.end_crosses(self.doc.model.engine());
        for action in actions {
            match action {
                Action::SetArmed { cue, armed: value } => {
                    let mut edit = self.doc.model.edit();
                    let applied = set_armed(&mut edit, *cue, *value);
                    edit.touched(&Footprint::edited([*cue]));
                    if applied {
                        armed.edited.insert(*cue);
                    }
                }
                Action::SetListArmed { list, armed: value } => {
                    let mut edit = self.doc.model.edit();
                    let found = edit.cue_lists.iter_mut().find(|l| l.id == *list);
                    if let Some(found) = found.filter(|l| l.settings.armed != *value) {
                        found.settings.armed = *value;
                        armed.lists.changed.insert(*list);
                    }
                    // No cue changed, and the engine keeps nothing that goes by whether a list is
                    // armed: it reads that where a list starts. A rebuild would hold up the next GO.
                    edit.touched(&Footprint::default());
                }
                Action::SendNetwork {
                    cue,
                    destination,
                    message,
                    ..
                } => self.send_network(*cue, *destination, message),
                Action::SendMidi {
                    cue, patch, bytes, ..
                } => self.send_midi(*cue, *patch, bytes.clone()),
                _ => {}
            }
        }
        if (changes.iter()).any(|c| matches!(c, RuntimeChange::CueState { .. })) {
            let loaded = self.doc.model.engine().loaded_count();
            self.eng.loaded.insert(self.doc.id, loaded);
        }
        // Before the changes it made, so a listener can tell this start from the others.
        for action in actions {
            if let Action::Went { cue, audition, .. } = *action {
                self.tell_listeners(ShowEvent::Went { cue, audition });
            }
        }
        // Before the changes, so a remote that has seen one reads what goes with it.
        if let Some(osc) = &self.eng.config.osc {
            let currents = self.doc.model.engine().playlist_currents();
            osc.publish_playlist_currents(self.doc.id, currents);
        }
        if !changes.is_empty() {
            self.observe_changes(&changes);
            self.runtime(changes);
        }
        let mut feedback = self.after(fx);
        if !armed.is_empty() {
            feedback.extend(self.model_changed(&armed));
            self.document();
        }
        // After the show's, in batches of their own: its commands go out as without them.
        feedback.extend(self.execute_auditions(actions, now));
        feedback
    }

    /// Tells the OSC side how long no GO is taken yet.
    fn publish_go_window(&self, now: SampleTime) {
        let Some(osc) = &self.eng.config.osc else {
            return;
        };
        let ends = self.doc.model.engine().go_protection_ends();
        let left = ends.map(|ends| {
            let samples = ends.saturating_sub(now) as f64;
            Duration::from_secs_f64(samples / f64::from(self.eng.rate.get()))
        });
        osc.publish_go_window(self.doc.id, left);
    }

    /// Tells the OSC remotes that listen, if any do. Never waits: what does not fit is counted as left
    /// out.
    pub(super) fn tell_listeners(&self, event: ShowEvent) {
        let Some(osc) = &self.eng.config.osc else {
            return;
        };
        let listeners = osc.listeners();
        if listeners.any() && !self.eng.out.event(self.doc.id, event) {
            listeners.leave_out(1);
        }
    }

    /// Makes `list` the active one, its playhead left where it is. It has its turn in the cue engine as a
    /// GO has: one still being worked out would take the active list back afterwards.
    pub(super) fn go_to_list(&mut self, list: CueListId) {
        let now = self.now();
        let before = self.moves(Some(Mover::You));
        self.feed(Input::GoToList { list }, now);
        self.mover_waits(before);
    }

    /// Carries out the `PatchRamp`s of one `handle` call: each run of them for one patch, sample,
    /// length and curve (one Fade's levels) moves its matrices together.
    fn ramp_patches(&mut self, actions: &[Action]) {
        let mut ramps = actions.iter().filter_map(|a| match a {
            Action::PatchRamp {
                patch,
                at,
                param,
                gain,
                frames,
                curve,
            } => Some((*patch, *at, *frames, curve, (*param, *gain))),
            _ => None,
        });
        let Some(first) = ramps.next() else {
            return;
        };
        let (mut key, mut changes) = ((first.0, first.1, first.2, first.3), vec![first.4]);
        for (patch, at, frames, curve, change) in ramps {
            if (patch, at, frames, curve) == key {
                changes.push(change);
                continue;
            }
            self.ramp_patch(key, &changes);
            key = (patch, at, frames, curve);
            changes = vec![change];
        }
        self.ramp_patch(key, &changes);
    }

    fn ramp_patch(
        &mut self,
        (patch, at, frames, curve): (PatchId, SampleTime, SampleTime, &RampCurve),
        changes: &[(PatchParam, Option<f32>)],
    ) {
        let (curve, shape) = match curve {
            RampCurve::Standard(c) => (to_curve(*c), None),
            RampCurve::Shaped(s) => (Curve::Linear, mixer_shape(s)),
        };
        let ramp = LiveRamp {
            frames,
            curve,
            shape,
        };
        let commands =
            self.eng
                .patches
                .ramp_live(self.doc.id, self.doc.model.ws(), patch, changes, at, &ramp);
        self.eng.send_on(at, commands);
        for (when, later) in self.eng.patches.take_later() {
            self.eng.send_on(when, later);
        }
    }

    /// Sends the mixer commands and notices of `fx`; queues its deferred feedback; returns its
    /// immediate feedback (which `feed` hands to the engine).
    pub(super) fn after(&mut self, fx: Effects) -> Vec<Input> {
        let Effects {
            commands,
            chains,
            feedback,
            deferred,
            notices,
            reprobe,
            warnings,
            late,
            began,
            pictured,
            hand_overs,
        } = fx;
        let mut commands = commands;
        let mut notices = notices;
        // Of a Video cue's voice only failures are passed on: its run's length, end and
        // devamp are its picture's to tell. Dropped here, where every report of the voices
        // passes, whichever way it was made (an event, a lost event made up for, a device
        // closed).
        let (mut feedback, mut deferred) = (feedback, deferred);
        feedback.retain(|i| !self.pictures_report(i));
        deferred.retain(|(_, i)| !self.pictures_report(i));
        for (at, input) in pictured {
            match at {
                Some(at) => deferred.push((at, input)),
                None => feedback.push(input),
            }
        }
        for (run, at, frames) in late {
            self.at_run(run, |cx| cx.picture_late(run, at, frames, &mut feedback));
        }
        for (run, at, own) in began {
            self.at_run(run, |cx| cx.picture_began(run, at, own, &mut feedback));
        }
        // After the late ones: a picture takes its hand-over from where those leave it.
        for (run, news) in hand_overs {
            self.at_run(run, |cx| cx.picture_hand_over(run, news, &mut feedback));
        }
        for message in warnings {
            self.log(LogLevel::Warn, message);
        }
        let chains = self.place_chains(false, &mut commands, chains, &mut notices);
        self.send_commands(commands);
        for (at, command) in chains {
            self.eng.send_effects(at, command);
        }
        self.order_chains(false);
        self.doc.deferred.extend(deferred);
        for key in reprobe {
            self.doc.media.reprobe(&key);
        }
        if !notices.is_empty() {
            let now_ms = self.eng.config.clock.now_ms();
            let changes = notices
                .into_iter()
                .filter_map(|(code, message, cue)| {
                    // A starved cue can underrun many times a second: told at once, then at
                    // most once per ten seconds with the number since.
                    let count = match (code, cue) {
                        (UNDERRUN, Some(c)) => {
                            Some(self.doc.underruns.entry(c).or_default().hit(now_ms, 1)?)
                        }
                        _ => None,
                    };
                    Some(notice_change(code, message, cue, count))
                })
                .collect::<Vec<_>>();
            if !changes.is_empty() {
                self.observe_changes(&changes);
                self.runtime(changes);
            }
        }
        feedback
    }

    /// Each cue's underruns held back whose notice is due, told with their number; a cue
    /// quiet for ten seconds is forgotten.
    pub(super) fn flush_underruns(&mut self) {
        if self.doc.underruns.is_empty() {
            return;
        }
        let now_ms = self.eng.config.clock.now_ms();
        let mut due = Vec::new();
        self.doc.underruns.retain(|&cue, t| {
            if let Some(n) = t.due(now_ms) {
                due.push(notice_change(
                    UNDERRUN,
                    UNDERRUN_TEXT.to_owned(),
                    Some(cue),
                    Some(n),
                ));
            }
            !t.idle(now_ms)
        });
        if !due.is_empty() {
            self.observe_changes(&due);
            self.runtime(due);
        }
    }

    /// [`Self::after`], then hands the feedback to the engine (outside a `feed`).
    pub(super) fn follow(&mut self, fx: Effects, now: SampleTime) {
        for input in self.after(fx) {
            self.feed(input, now);
        }
    }
}

/// Applies an Arm/Disarm cue's change to the model, as a runtime change (no undo step).
fn set_armed(ws: &mut Workspace, cue: CueId, armed: bool) -> bool {
    ws.find_cue_mut(cue)
        .is_some_and(|c| std::mem::replace(&mut c.armed, armed) != armed)
}

/// Whether a playhead's move makes its list the one GO acts on, and makes it so: only a move the
/// operator made does, or a GoTo cue of the list the operator is on. A trigger, a reset, an edit
/// or the first report of a list never takes GO away from it. Nor does a move by a person at
/// another computer: the operator here, and what is wired to this computer, stay on
/// their list. Nor one that names its list, as OSC can: it may be out of sight.
fn follow_active(active: &mut Option<CueListId>, engine: &CueEngine, action: &Action) -> bool {
    let Action::PlayheadChanged { list, .. } = action else {
        return false;
    };
    let follows = match engine.playhead_move(*list) {
        Some(PlayheadMove::Operator) => true,
        Some(PlayheadMove::GoTo(from)) => from.is_some() && from == *active,
        Some(PlayheadMove::Guest) | None => false,
    };
    if follows {
        *active = Some(*list);
    }
    follows
}
