// SPDX-License-Identifier: GPL-3.0-or-later

//! One wake of the control loop ([`Control::tick`]): the engine-wide steps (mixer events, the
//! media watch, the probe watchdog, slot hand-outs, health) and each doc's own tick.

use openlab_audio::{Event, VoiceId};
use openlab_core::protocol::LogLevel;
use openlab_core::{CALL_WORK, CueState, Input, SampleTime, seconds_to_samples};

use super::devices::OutputKey;
use super::voices::{Effects, MOVIE_LOST, STREAM_FAILED_AHEAD};
use super::watch::WatchEvent;
use super::{Control, DocCx, DocId, PROBE_HOLD_LIMIT, STREAM_START_LIMIT, media};

/// The work a call of the cue engine counts for in a wake at the least: some 20 µs of the loop's.
const LEAST_WORK: usize = 16;

impl Control {
    /// One wake of the loop (every tick): the device,
    /// the mixer's events (each to the doc owning the voice), the media watch and this wake's
    /// meter read, once; then each doc ([`DocCx::tick`]: its feedback, deadlines, priming,
    /// reports, saves); then the engine's probe watchdog, slot hand-outs, document worker,
    /// settings, health and status, and `pump`. With no doc open only the engine's steps run.
    pub fn tick(&mut self) {
        self.eng.outputs.follow_clock();
        let rendered = self.eng.rendered();
        self.eng.last_tick_stalled = rendered == self.eng.last_tick_rendered;
        self.eng.last_tick_rendered = rendered;
        self.poll_device();
        self.guests_tick();
        self.inputs_tick();
        self.report_lost_midi();
        self.eng.report_called_off();
        self.eng.report_overdue();
        self.open_outputs();
        self.route_mixer_events();
        self.route_effect_events();
        self.watch_tick();
        self.begin_meter_round();
        let moved_before = self.moves_taken_up();
        self.eng.read_local_time();
        self.fit_effects();
        self.each_doc(|cx| cx.tick());
        self.sync_osc_listeners();
        self.clear_left_autosaves();
        self.end_meter_round();
        self.balance_primes();
        // A Save As into another folder taken up this wake gave its catalog thousands of new
        // keys: the watch share takes them at the start of the next wake, so the wake that
        // answers the save does not also pay for them (the share has the doc's old keys until
        // then, and no batch of the watch is read before they are replaced).
        if self.moves_taken_up() == moved_before {
            self.follow_key_changes();
        }
        self.probe_watchdog();
        self.waveform_watchdog();
        self.hand_out_freed_slots();
        self.check_stalled_read();
        self.check_stalled_template();
        self.eng.check_stalled_save();
        self.eng.poll_clears();
        self.poll_orphan_saves();
        self.copy_tick();
        self.eng.resend_closed();
        self.publish_workspaces();
        self.sync_stages();
        self.each_doc(|cx| {
            cx.sync_audition_stages();
            cx.fonts_tick();
        });
        self.eng.stages_alive();
        self.eng.answer_late_stand_backs();
        let gone = self.eng.prune_pictures();
        let now = self.eng.now();
        self.eng.try_held_back_pictures(now);
        if self.eng.trials_ended() || gone {
            self.reprime();
        }
        self.eng.picture_clock(false);
        self.open_ahead_for_auditions();
        self.eng.audition_pictures_tick();
        self.eng.flush_report_lines();
        self.push_video_outputs();
        let awake = self
            .docs
            .iter()
            .any(|d| d.show_mode || d.model.engine().has_active_cues());
        self.eng.keep_awake(awake);
        self.eng.settings_tick();
        self.health();
        let paths = self.docs.iter().map(|d| d.show_path.as_deref());
        self.eng.observe_tick(paths);
        // What the watch share let go of this wake is freed off the control thread.
        if let Some(gone) = self.eng.watch.take_gone() {
            self.eng.docs.discard(gone);
        }
        self.eng.docs.hand_over_discarded();
        self.eng.watch.end_wake();
        self.eng.outputs.pump();
    }

    /// Every mixer's events, drained once, dated in master time and handed to the doc that owns
    /// each voice. An event of a voice no open doc owns (a closed doc's) is dropped;
    /// `PendingFull` means nothing to any doc; a stage fault is the engine's
    /// ([`Self::stage_faulted`]).
    fn route_mixer_events(&mut self) {
        for key in 0..self.eng.outputs.len() {
            for e in self.eng.outputs.poll_events(key) {
                self.route_mixer_event(key, e);
            }
        }
    }

    pub(super) fn route_mixer_event(&mut self, key: OutputKey, e: Event) {
        if let Event::StageFaulted {
            stage, disabled, ..
        } = e
        {
            self.stage_faulted(key, stage, disabled);
            return;
        }
        let Some(voice) = event_voice(&e) else {
            return;
        };
        let Some(owner) = self.eng.voice_ids.owner(voice) else {
            return;
        };
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == owner) {
            doc.events.push(e);
            doc.events_routed += 1;
        }
    }

    /// Each catalog's key changes to the shared watch, then the watch's batches to the docs
    /// that watch their files, its watchdog, log entries and notices.
    fn watch_tick(&mut self) {
        // What a doc opening or closing left waiting, within this wake's share.
        self.send_probes();
        self.eng.watch.pump();
        self.follow_key_changes();
        for batch in std::mem::take(&mut self.eng.watch_batches) {
            let events = self.eng.watch.accept(batch);
            let mut touched: Vec<DocId> = Vec::new();
            for (doc, event) in events {
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.watch_event(event);
                    if !touched.contains(&doc) {
                        touched.push(doc);
                    }
                }
            }
            for doc in &mut self.docs {
                if touched.contains(&doc.id) {
                    // Primes of a file gone are dropped; a file probed again near a playhead
                    // is probed first.
                    doc.primes_dirty = true;
                    doc.warnings_dirty = true;
                }
            }
        }
        self.follow_key_changes();
        let watch = self.eng.watch.watch_mut();
        watch.supervise();
        let logs = watch.take_logs();
        let changed = watch.take_notices_changed();
        let stalled: Vec<String> = watch.stalled_volumes().map(str::to_owned).collect();
        self.eng
            .pool
            .set_watch_stalled(stalled.iter().map(String::as_str));
        for (level, message) in logs {
            self.eng.log(level, message);
        }
        if changed {
            self.mark_warnings_dirty();
        }
    }

    /// The next probes of the docs opened or saved into another folder just now, a wake's share.
    pub(super) fn send_probes(&mut self) {
        for doc in &mut self.docs {
            doc.media.send_probes();
        }
    }

    /// Saves into another folder whose prepared copy every doc has taken up, in all.
    fn moves_taken_up(&self) -> u64 {
        self.docs.iter().map(|d| d.file.moves_taken_up).sum()
    }

    /// Hands every catalog's new key changes to the shared watch.
    pub(super) fn follow_key_changes(&mut self) {
        for doc in &mut self.docs {
            let changes = doc.media.take_key_changes();
            self.eng.watch.apply(doc.id, changes);
        }
    }

    /// The waveform reader's watchdog: a read past its timeout is given up on and its requests
    /// fail with `io`. Apart from the probe pool's: a slow read never counts as a stuck probe.
    fn waveform_watchdog(&mut self) {
        let given_up = self.eng.waveform_reader.watchdog();
        if given_up.is_empty() {
            return;
        }
        let message = format!(
            "a waveform read did not finish in time and was given up on ({} so far)",
            self.eng.waveform_reader.abandoned()
        );
        self.eng.log(LogLevel::Error, message);
        for (doc, ticket) in given_up {
            if let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) {
                d.waveforms.give_up(ticket);
            }
        }
    }

    /// The probe pool's watchdog: stuck workers replaced and logged, each with its file; a file
    /// with no answer yet is reported unplayable in the doc that asked (from the next tick's
    /// `Availability`); volume notes logged once. One line per worker replaced, so at most
    /// [`media::MAX_ABANDONED_WORKERS`] in the engine's life.
    fn probe_watchdog(&mut self) {
        let stuck = self.eng.pool.watchdog();
        let abandoned = self.eng.pool.abandoned_workers();
        for s in stuck {
            let message = s.log_line(abandoned);
            match self.cx_of(s.doc) {
                Some(mut cx) => {
                    cx.log(LogLevel::Error, message);
                    let mut out = Vec::new();
                    cx.doc.media.give_up(&s.key, s.ticket, &mut out);
                    cx.doc.pending_media.extend(out);
                }
                // Its doc has closed.
                None => self.eng.log(LogLevel::Error, message),
            }
        }
        for (volume, stalled) in self.eng.pool.take_volume_events() {
            // Not a "does not answer" warning: that notice is the media watch's alone.
            let message = if stalled {
                format!(
                    "probes of volume \"{volume}\" are held back: two files did not answer in \
                     time; one is tried at a time"
                )
            } else {
                format!("probes of volume \"{volume}\" run again: it answered")
            };
            self.eng.log(LogLevel::Info, message);
        }
        match self.eng.pool.take_worker_note() {
            Some(media::WorkerNote::SpawnFailed(e)) => self.eng.log(
                LogLevel::Error,
                format!(
                    "could not start a media probe worker ({e}); {} of {} running, retrying",
                    self.eng.pool.workers(),
                    media::PROBE_WORKERS
                ),
            ),
            Some(media::WorkerNote::Restored) => self.eng.log(
                LogLevel::Info,
                "media probe workers running again".to_owned(),
            ),
            None => {}
        }
        if self.eng.pool.take_limit_reached() {
            self.eng.log(
                LogLevel::Error,
                format!(
                    "{} probe workers were stuck and replaced; no more are replaced, so further \
                     stuck probes wait (their starts fail after the hold limit)",
                    media::MAX_ABANDONED_WORKERS
                ),
            );
        }
    }

    /// A mixer slot went back to the free list (a doc's voice ended on a retired slot, or a doc
    /// closed): docs with patches waiting for one sync again.
    fn hand_out_freed_slots(&mut self) {
        if !self.eng.patches.take_freed() {
            return;
        }
        self.each_doc(|cx| {
            if !cx.eng.patches.exhausted(cx.doc.id).is_empty() {
                let now = cx.now();
                for input in cx.sync_patches(false) {
                    cx.feed(input, now);
                }
            }
        });
    }

    /// Reports counters that must never rise (lost events, mixer faults, allocations on the
    /// audio thread, dropped outbound messages) once for the engine, and lets each doc
    /// send again what its clients missed.
    fn health(&mut self) {
        let eng = &mut self.eng;
        let sum = |f: fn(&openlab_audio::MixerController) -> u64| -> u64 {
            eng.outputs.iter().map(|(_, o)| f(&o.mixer)).sum()
        };
        let effects = sum(openlab_audio::MixerController::faulted_effects);
        let (dropped, faults, faulted, stages) = (
            sum(openlab_audio::MixerController::dropped_events),
            sum(openlab_audio::MixerController::faults),
            sum(openlab_audio::MixerController::faulted_voices),
            sum(openlab_audio::MixerController::faulted_stages),
        );
        if dropped > eng.seen.dropped_events {
            eng.seen.dropped_events = dropped;
            eng.log(
                LogLevel::Warn,
                format!("{dropped} mixer event(s) lost; voice ends are reconciled from meters"),
            );
        }
        if faults > eng.seen.faults {
            eng.seen.faults = faults;
            eng.log(
                LogLevel::Error,
                format!("audio engine fault: {faults} block(s) replaced with silence"),
            );
        }
        if effects > eng.seen.faulted_effects {
            eng.seen.faulted_effects = effects;
            eng.log(
                LogLevel::Error,
                format!(
                    "audio engine fault: {effects} cue(s) or output(s) lost their effects and played on"
                ),
            );
        }
        if faulted > eng.seen.faulted_voices {
            eng.seen.faulted_voices = faulted;
            eng.log(
                LogLevel::Error,
                format!("audio engine fault: {faulted} voice(s) dropped after repeated faults"),
            );
        }
        let strays = eng
            .outputs
            .iter()
            .map(|(_, o)| o.mixer.stray_voices())
            .sum();
        if strays > eng.seen.stray_voices {
            eng.seen.stray_voices = strays;
            eng.log(
                LogLevel::Error,
                format!(
                    "audio engine fault: {strays} voice(s) no cue owned any more were still \
                     playing at a hard stop; they were stopped"
                ),
            );
        }
        // Reports counted at the previous check have been drained by now (the mixer counts a
        // fault just before it queues the report). Each report is logged as it is handled.
        let counted_before = std::mem::replace(&mut eng.seen.faulted_stages, stages);
        let disabled: Vec<(OutputKey, openlab_audio::DisabledUnits)> = eng
            .outputs
            .iter()
            .map(|(k, o)| (k, o.mixer.disabled_units()))
            .collect();
        self.lost_stage_reports(counted_before);
        for (key, disabled_now) in disabled {
            let before = self
                .eng
                .seen
                .disabled_units
                .insert(key, disabled_now)
                .unwrap_or_default();
            self.lost_disabled_reports(key, before, disabled_now);
        }
        let eng = &mut self.eng;
        let allocs: u64 = eng
            .outputs
            .iter()
            .map(|(_, o)| o.backend.alloc_violations())
            .sum::<u64>()
            .saturating_add(eng.inputs.alloc_violations());
        if allocs > eng.seen.alloc_violations {
            eng.seen.alloc_violations = allocs;
            eng.log(
                LogLevel::Error,
                format!("real-time violation: {allocs} allocation(s) on the audio thread"),
            );
            self.mark_warnings_dirty();
        }
        if self.eng.sound_health() {
            self.mark_warnings_dirty();
        }
        self.each_doc(|cx| cx.resend_state());
        let eng = &mut self.eng;
        let out = eng.out.dropped() + eng.out.lossy_dropped();
        if out > eng.seen.outbound_dropped && eng.out.has_room() {
            let (seq, lossy) = (eng.out.dropped(), eng.out.lossy_dropped());
            eng.seen.outbound_dropped = out;
            eng.log(
                LogLevel::Warn,
                format!(
                    "clients were not keeping up: {seq} message(s) and {lossy} meter/progress \
                     update(s) dropped so far"
                ),
            );
        }
    }
}

/// The voice a mixer event is about (none for `PendingFull`).
fn event_voice(e: &Event) -> Option<VoiceId> {
    match e {
        Event::VoiceFinished { voice, .. }
        | Event::Underrun { voice, .. }
        | Event::UnderrunEnded { voice, .. }
        | Event::VoiceRejected { voice, .. }
        | Event::LoopReached { voice, .. }
        | Event::SliceEnded { voice, .. }
        | Event::DevampScheduled { voice, .. }
        | Event::DevampIgnored { voice, .. }
        | Event::MoveEnded { voice, .. } => Some(*voice),
        Event::PendingFull { .. } | Event::StageFaulted { .. } => None,
    }
}

impl DocCx<'_> {
    /// This doc's part of a wake ([`Control::tick`]).
    fn tick(&mut self) {
        let now = self.now();
        for fx in self.picture_failures() {
            self.follow(fx, now);
        }
        self.end_failed_audition_pictures(now);
        self.flush_media(now);
        let mut fx = Effects::default();
        let muted = self.eng.timecode_disabled();
        self.doc
            .voices
            .set_timecode_muted(self.doc.model.ws(), muted, now, &mut fx);
        // Before a sound opened from another file than its picture's ends (an event) or fails,
        // which would break its cue.
        self.part_mixed_pairs(&mut fx);
        // The mixer's events of this doc's voices, routed here by the engine this wake.
        let mut events = std::mem::take(&mut self.doc.events);
        let mut of_auditions = Vec::new();
        for e in events.drain(..) {
            if event_voice(&e).is_some_and(|v| self.doc.auditions.knows(v)) {
                of_auditions.push(e);
                continue;
            }
            let model = &self.doc.model;
            let held = |cue, run| model.holds_run(cue, run);
            self.doc.voices.event(e, &held, &mut fx);
        }
        self.doc.events = events;
        {
            let model = &self.doc.model;
            let held = |cue, run| model.holds_run(cue, run);
            let rendered = self.eng.rendered();
            (self.doc.voices).settle_rings(&self.eng.ringing, rendered, &held, &mut fx);
        }
        // A cue broken meanwhile (its picture failed) was told why: its sound's end adds no
        // notice. One that still runs with its file missing, or is broken only by a mark, was not.
        let engine = self.doc.model.engine();
        fx.notices.retain(|&(code, _, cue)| {
            !matches!(code, STREAM_FAILED_AHEAD | MOVIE_LOST)
                || cue.is_none_or(|c| engine.state(c) != CueState::Broken || !engine.cannot_play(c))
        });
        let start_limit = seconds_to_samples(STREAM_START_LIMIT.as_secs_f64(), self.eng.rate);
        self.doc.voices.poll_streams(now, start_limit, &mut fx);
        let hold = seconds_to_samples(PROBE_HOLD_LIMIT.as_secs_f64(), self.eng.rate);
        self.doc.voices.expire_held(now, hold, &mut fx);
        self.expire_held_pictures(now, hold, &mut fx);
        self.start_waiting_pictures(now, &mut fx);
        self.follow_late_hand_overs(now, &mut fx);
        self.follow_held_glides(now, &mut fx);
        self.start_seeks(now, &mut fx);
        self.step_effects(now, &mut fx);
        let outputs = &self.eng.outputs;
        self.doc.voices.note_drifts(|v| outputs.drift(v));
        self.follow_paces(now, &mut fx);
        self.follow_sound_clocks(now, &mut fx);
        self.cross_pictures();
        self.tell_effects_not_drawn(&mut fx);
        self.follow(fx, now);
        self.auditions_tick(of_auditions, (start_limit, hold), now);
        self.flush_underruns();
        // A move to another device given up on a slow disk is tried again when due.
        if self.doc.voices.take_due_moves(now) {
            for input in self.follow_devices(now) {
                self.feed(input, now);
            }
            // An edit to a cue's slices given up so is too.
            let cues = (self.doc.voices.sounding().into_iter())
                .map(|(_, cue, _)| cue)
                .collect();
            self.follow_plans(now, cues);
        }
        self.reclaim_slots(now);
        self.doc.net.tick(now);
        self.note_lookup_limit();
        self.follow_held_back();
        self.deliver_deferred(now);
        self.tails(now);
        self.wall_clock_triggers(now);
        self.timecode_inputs(now);
        self.stops_over(now);
        if self.doc.model.engine().is_due(now) {
            // As much as one call may do, though it may take several: each hands out what one moment
            // did, which is answered before the next is worked out.
            let mut work = 0;
            loop {
                self.feed(Input::Tick, now);
                let engine = self.doc.model.engine();
                work += engine.last_work().max(LEAST_WORK);
                if !engine.is_behind() || work >= CALL_WORK {
                    break;
                }
            }
        }
        // The playhead may stand on a cue whose stopped voice was still there at the playhead
        // move's priming pass (a Reset All, a stop then Set Playhead): now it is gone, the cue
        // is primed again before its GO.
        if self.doc.voices.take_freed() {
            self.doc.primes_dirty = true;
        }
        if self.doc.primes_dirty {
            self.doc.primes_dirty = false;
            self.prime(now);
            // What stands by for the show may be another cue's now, and so for an audition.
            self.eng.audition_ahead_due();
        }
        self.reports();
        if self.doc.warnings_dirty {
            self.doc.warnings_dirty = false;
            self.refresh_warnings();
        }
        self.docs_tick();
    }

    /// A retired patch slot whose last voice has left is freed (zeroed), and a patch waiting
    /// for a slot gets it.
    fn reclaim_slots(&mut self, now: SampleTime) {
        let doc = self.doc.id;
        if !self.eng.patches.has_retired(doc)
            || !self.eng.patches.reclaimable(doc, &self.busy_slots())
        {
            return;
        }
        for input in self.sync_patches(false) {
            self.feed(input, now);
        }
    }

    /// One event of the shared media watch about a file of this doc ([`Control::watch_tick`]):
    /// a file gone is `Missing` in this tick's `Availability` (its cues are broken within the
    /// tick); a file back, changed or unreadable is probed again.
    fn watch_event(&mut self, event: WatchEvent) {
        match event {
            WatchEvent::Gone { key, id, .. } => {
                if let Some(status) = self.doc.media.mark_missing(&key, id) {
                    self.doc.pending_media.push(status);
                }
            }
            WatchEvent::Back { key, id, fp } | WatchEvent::Changed { key, id, fp } => {
                self.doc.media.recheck(&key, id, Some(&fp));
            }
            WatchEvent::Unreadable { key, id, .. } => {
                self.doc.media.recheck(&key, id, None);
            }
        }
    }
}
