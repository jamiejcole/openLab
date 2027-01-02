// SPDX-License-Identifier: GPL-3.0-or-later

//! What the control thread broadcasts to clients as the show runs: progress reports, meters,
//! the warnings list, state sent again after a drop, and the open-workspaces list.

use std::collections::{BTreeMap, BTreeSet};

use openlab_audio::VoiceId;
use openlab_core::protocol::{
    CueMeter, OutputMeter, PatchLiveLevel, PatchLiveLevels, ProgressItem, RuntimeChange,
    ServerMessage, WaitProgress, WireWait, WireWarning, WorkspaceInfo,
};
use openlab_core::{
    AuditionOutputs, AuditionRow, CueId, CueProblem, Input, MAX_NOTICES_OF_A_KIND, PatchId,
    PatchResolution, SampleTime, Timer, Workspace, db_to_gain,
};

use super::voices::Effects;
use super::{Control, DocCx, DocId, Engine, Listed, LoadedPoint, MeterRound, REPORT_HZ, notice};

impl Control {
    pub(super) fn mark_warnings_dirty(&mut self) {
        for doc in &mut self.docs {
            doc.warnings_dirty = true;
        }
    }

    /// Reads the output and voice meters once when a report is due; each doc takes its part in
    /// its tick ([`DocCx::reports`]).
    pub(super) fn begin_meter_round(&mut self) {
        let rendered = self.eng.rendered();
        let period = (u64::from(self.eng.rate.get()) / REPORT_HZ).max(1);
        if self.eng.last_meters.is_some_and(|l| rendered < l + period) {
            return;
        }
        self.eng.last_meters = Some(rendered);
        self.eng.read_output_meters();
        let listed = self.eng.read_voice_meters();
        let prev = self.eng.last_meter_read.replace(rendered);
        self.eng.meter_round = Some(MeterRound {
            rendered,
            prev,
            listed,
        });
    }

    /// After the docs took their meters: voice ids no doc knows any more are forgotten (their
    /// owners stay recorded only while an event of them can still mean something).
    pub(super) fn end_meter_round(&mut self) {
        if self.eng.meter_round.take().is_none() {
            return;
        }
        let docs = &self.docs;
        self.eng.voice_ids.retain(|id, owner| {
            docs.iter()
                .find(|d| d.id == owner)
                .is_some_and(|d| d.voices.knows(id) || d.auditions.knows(id))
        });
        let ids = &self.eng.voice_ids;
        self.eng.outputs.retain_voices(|id| ids.owner(id).is_some());
    }

    /// The open docs as the app connections list them, in open order.
    pub fn workspace_list(&self) -> Vec<WorkspaceInfo> {
        self.docs
            .iter()
            .map(|d| WorkspaceInfo {
                doc: d.id,
                workspace_id: d.model.ws().id,
                name: openlab_core::workspace_shown_name(
                    &d.model.ws().name,
                    d.show_path.as_deref().and_then(|p| p.to_str()),
                ),
                path: d
                    .show_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                dirty: d.is_dirty(),
                path_hash: d.show_path.as_deref().map(crate::persist::path_key),
                from_template: d.is_only_copy(),
                host: None,
            })
            .collect()
    }

    /// Sends the `workspaces` list to the app connections when a doc opened or closed, or one's
    /// name, path or unsaved state changed since it was last sent (or that send did not fit).
    pub(super) fn publish_workspaces(&mut self) {
        let same = self.eng.listed.len() == self.docs.len()
            && self
                .eng
                .listed
                .iter()
                .zip(&self.docs)
                .all(|(l, d)| l.lists(d));
        if same && !self.eng.list_unsent {
            return;
        }
        self.eng.listed = self.docs.iter().map(Listed::of).collect();
        let workspaces = self.workspace_list();
        self.eng.list_unsent = !self
            .eng
            .out
            .send_state(None, ServerMessage::Workspaces { workspaces });
    }
}

impl Engine {
    /// Tells doc `doc`'s connections it closed (again on a later tick if that does not fit).
    pub(super) fn announce_closed(&mut self, doc: DocId) {
        if !self
            .out
            .send_state(Some(doc), ServerMessage::Closed { doc })
        {
            self.closed_unsent.push(doc);
        }
    }

    /// The `closed` messages that did not fit, once there is room.
    pub(super) fn resend_closed(&mut self) {
        while let Some(&doc) = self.closed_unsent.first() {
            if !self
                .out
                .send_state(Some(doc), ServerMessage::Closed { doc })
            {
                return;
            }
            self.closed_unsent.remove(0);
        }
    }
}

/// The times of the cues that are active, as the lists of active cues show them.
pub(super) struct Rows {
    /// The actions of the show's cues.
    pub items: Vec<ProgressItem>,
    pub waits: Vec<WaitProgress>,
    /// The previews and auditions of cues `items` has nothing of.
    pub previews: Vec<ProgressItem>,
}

impl DocCx<'_> {
    /// Progress and meters, each at most [`REPORT_HZ`] in sample time; reconciliation of lost
    /// voice ends rides on the voice-meter read.
    pub(super) fn reports(&mut self) {
        let rendered = self.eng.rendered();
        let period = (u64::from(self.eng.rate.get()) / REPORT_HZ).max(1);
        let due = |last: Option<SampleTime>| last.is_none_or(|l| rendered >= l + period);
        let engine = self.doc.model.engine();
        self.doc
            .lost_progress
            .retain(|(cue, ..)| engine.is_lost(*cue));
        if due(self.doc.last_progress) {
            let Rows {
                mut items,
                waits,
                previews,
            } = self.rows(rendered);
            // Loaded cues stand at a time (Load to Time, a Load cue) or at a point of their file
            // (a click in the timeline): their items carry how far into the action they stand
            // (`elapsed`) and, for Audio and Video, that `position`. They ride on the message sent
            // for anything else, and make one of their own only when the set changed, so a
            // standing loaded cue costs no traffic.
            let loaded: Vec<LoadedPoint> = self
                .loaded_points()
                .into_iter()
                .filter(|(cue, ..)| !previews.iter().any(|p| p.cue == *cue))
                .collect();
            // What stands at a point (loaded cues, then previews): one more message when it changes,
            // so a stopped preview's item is withdrawn and the loaded point it covered comes back.
            let mut standing = loaded.clone();
            standing.extend(
                previews
                    .iter()
                    .map(|p| (p.cue, p.elapsed, p.position, None)),
            );
            let loaded_changed = standing != self.doc.last_loaded;
            // Patches a Fade cue moved: with every message while there are any, and in one of
            // their own when they change (a Fade moving them, a Reset putting them back).
            let engine = self.doc.model.engine();
            let patches: Vec<PatchLiveLevels> = engine
                .live_patches()
                .map(|patch| PatchLiveLevels {
                    patch,
                    levels: engine
                        .patch_levels(patch, rendered)
                        .into_iter()
                        .map(|(param, now, _)| PatchLiveLevel::of(param, now))
                        .collect(),
                })
                .collect();
            let patches_changed = patches != self.doc.last_patch_levels;
            if !items.is_empty()
                || !waits.is_empty()
                || loaded_changed
                || patches_changed
                || !previews.is_empty()
            {
                items.extend(previews);
                items.extend(loaded.iter().map(|&(cue, elapsed, position, remaining)| {
                    ProgressItem {
                        cue,
                        elapsed,
                        remaining,
                        position,
                    }
                }));
                items.sort_by_key(|i| i.cue);
                self.doc.last_progress = Some(rendered);
                let mut m = ServerMessage::Progress {
                    items,
                    waits,
                    patches: patches.clone(),
                };
                m.sanitise();
                // A message dropped for a slow client is made again next pass while the loaded
                // set it carried is still unsent (a playing cue's progress comes again anyway).
                if self.eng.out.send_lossy(Some(self.doc.id), m) {
                    self.doc.last_loaded = standing;
                    self.doc.last_patch_levels = patches;
                }
            }
        }
        // The engine read the meters once this wake ([`Control::begin_meter_round`]): this
        // doc's voices and patches are taken from it.
        if let Some(round) = self.eng.meter_round {
            self.meters(round);
        }
    }

    /// What every cue that runs, previews or auditions counts on sample `rendered`.
    pub(super) fn rows(&self, rendered: SampleTime) -> Rows {
        let mut items: Vec<ProgressItem> = self
            .doc
            .voices
            .progress(rendered)
            .into_iter()
            // A cue its device left paused shows where it stood (below), not the voice its
            // stop is still ending.
            .filter(|(cue, ..)| !self.doc.model.engine().is_lost(*cue))
            // A Video cue's sound is where its picture is, reported below.
            .filter(|(cue, ..)| !self.is_video(*cue))
            .map(|(cue, pos, left, at)| ProgressItem {
                cue,
                elapsed: self.seconds(pos),
                remaining: left.map(|l| self.seconds(l)),
                position: at.map(|f| self.seconds(f)),
            })
            .collect();
        // Video cues: their picture is the stage host's, not a mixer voice.
        let audio = items.len();
        let doc = self.doc.id;
        items.extend(self.eng.picture_progress(doc, rendered).into_iter().map(
            |(cue, elapsed, remaining, position)| ProgressItem {
                cue,
                elapsed,
                remaining,
                position,
            },
        ));
        // Cues without a voice: their actions join the voices' (an audio cue's action is
        // never among them), their pre-waits and post-waits go in `waits`.
        let mut waits: Vec<WaitProgress> = Vec::new();
        let pictured = items.len() > audio;
        let voiced = items.len();
        for t in self.doc.model.engine().timers(rendered) {
            let elapsed = self.seconds(t.elapsed);
            let wait = match t.timer {
                // A cue its lost device left paused shows its voice where it stood, as a
                // paused voice would.
                Timer::Action => {
                    let stood = self.doc.lost_progress.iter().find(|(c, ..)| *c == t.cue);
                    items.push(match stood {
                        Some(&(cue, pos, left, at)) => ProgressItem {
                            cue,
                            elapsed: self.seconds(pos),
                            remaining: left.map(|l| self.seconds(l)),
                            position: at.map(|f| self.seconds(f)),
                        },
                        None => ProgressItem {
                            cue: t.cue,
                            elapsed,
                            remaining: t.remaining.map(|l| self.seconds(l)),
                            position: None,
                        },
                    });
                    continue;
                }
                Timer::PreWait => WireWait::PreWait,
                Timer::PostWait => WireWait::PostWait,
            };
            waits.push(WaitProgress {
                cue: t.cue,
                wait,
                elapsed,
                remaining: self.seconds(t.remaining.unwrap_or(0)),
            });
        }
        if items.len() > voiced || pictured {
            items.sort_by_key(|i| i.cue);
        }
        // A previewed cue (no show voice of its own sounding) counts as a play does; while
        // it previews, its item is the preview's and not the point a Load left it at.
        // So does an auditioning one, unless the show has something of it to report.
        let mut seen: BTreeSet<CueId> = items.iter().map(|i| i.cue).collect();
        let auditions = &self.doc.auditions;
        let previews: Vec<ProgressItem> = (self.doc.voices.preview_progress(rendered))
            .into_iter()
            .chain(auditions.progress(rendered))
            .chain(auditions.preview_progress(rendered))
            // A Video cue's sound is where its picture is.
            .filter(|(cue, ..)| !self.has_audition_picture(*cue))
            .map(|(cue, pos, left, at)| {
                let left = left.map(|l| self.seconds(l));
                (cue, self.seconds(pos), left, at.map(|f| self.seconds(f)))
            })
            .chain(self.eng.audition_progress(self.doc.id, rendered))
            .filter(|(cue, ..)| seen.insert(*cue))
            .map(|(cue, elapsed, remaining, position)| ProgressItem {
                cue,
                elapsed,
                remaining,
                position,
            })
            .collect();
        Rows {
            items,
            waits,
            previews,
        }
    }

    /// Where each loaded cue of this doc stands, by cue: seconds into its action and, for a
    /// voice or picture, the point of its media file (seconds).
    fn loaded_points(&self) -> Vec<LoadedPoint> {
        let engine = self.doc.model.engine();
        // A group loaded inside its shown length has the rest of it left, which an edit changes.
        let mut points: BTreeMap<openlab_core::CueId, _> = engine
            .loaded_offsets()
            .map(|(cue, offset)| {
                let left = engine.shown_left(cue, offset).flatten();
                let left = left.map(|l| self.seconds(l));
                (cue, (self.seconds(offset), None, left))
            })
            .collect();
        let positions = self
            .doc
            .voices
            .loaded_at()
            .into_iter()
            .filter(|(cue, _)| !self.is_video(*cue))
            .map(|(cue, frame)| (cue, self.seconds(frame)))
            .chain(self.eng.loaded_pictures(self.doc.id));
        for (cue, position) in positions {
            points.entry(cue).or_insert((0.0, None, None)).1 = Some(position);
        }
        points
            .into_iter()
            .filter(|(cue, _)| engine.state(*cue) == openlab_core::CueState::Loaded)
            .map(|(cue, (elapsed, position, left))| (cue, elapsed, position, left))
            .collect()
    }

    fn seconds(&self, frames: u64) -> f64 {
        frames as f64 / f64::from(self.eng.rate.get())
    }

    /// This doc's part of the wake's meter read: its cues' peaks, its patches' outputs, and
    /// the reconciliation of its voices against the voices listed (ids are unique engine-wide,
    /// so another doc's listed voice is never taken for one of this doc's).
    fn meters(&mut self, round: MeterRound) {
        let MeterRound {
            rendered,
            prev,
            listed: n,
        } = round;
        let gone = self.doc.voices.take_gone();
        let outs = self.eng.cue_outputs.max(1);
        let mut cues: Vec<CueMeter> = Vec::new();
        let mut listed = Vec::with_capacity(n);
        for (k, id) in self.eng.meter_ids.iter().take(n).enumerate() {
            listed.push(*id);
            // Cut by a lost device: what its mixer still holds was rendered before the loss.
            if self.doc.voices.is_unmetered(*id) {
                continue;
            }
            let cue = self
                .doc
                .voices
                .cue_of(*id)
                .or_else(|| gone.iter().find(|(g, _)| g == id).map(|(_, c)| *c));
            let Some(cue) = cue else { continue };
            // A cue's meter has one peak per output of its patch, not one per mixer cue output.
            let located = self.doc.media.index().locate(self.doc.model.ws(), cue);
            let width = match located.and_then(|c| c.kind.sound_patch()) {
                Some(patch) => self.eng.patches.outputs(self.doc.id, patch).clamp(1, outs),
                None => outs,
            };
            let peaks = self
                .eng
                .meter_peaks
                .get(k * outs..k * outs + width)
                .unwrap_or(&[]);
            match cues.iter_mut().find(|m| m.cue == cue) {
                Some(m) => {
                    for (a, b) in m.peaks.iter_mut().zip(peaks) {
                        *a = a.max(*b);
                    }
                }
                None => cues.push(CueMeter {
                    cue,
                    peaks: peaks.to_vec(),
                }),
            }
        }
        // An auditioning cue's level, unless the show plays the cue: its meter is the show's.
        let mut theirs: Vec<CueMeter> = Vec::new();
        for (k, id) in listed.iter().enumerate() {
            let auditions = &self.doc.auditions;
            let Some(cue) = auditions
                .cue_of(*id)
                .filter(|_| !auditions.is_unmetered(*id))
            else {
                continue;
            };
            let width = auditions.width_of(*id).clamp(1, outs);
            let peaks = (self.eng.meter_peaks.get(k * outs..k * outs + width)).unwrap_or(&[]);
            if cues.iter().any(|m| m.cue == cue) {
                continue;
            }
            match theirs.iter_mut().find(|m| m.cue == cue) {
                Some(m) => {
                    for (a, b) in m.peaks.iter_mut().zip(peaks) {
                        *a = a.max(*b);
                    }
                }
                None => theirs.push(CueMeter {
                    cue,
                    peaks: peaks.to_vec(),
                }),
            }
        }
        cues.extend(theirs);
        self.doc.voices.forget_unmetered();
        self.doc.auditions.take_gone();
        self.doc.auditions.forget_unmetered();
        self.reconcile(&listed, rendered, prev);
        let outputs: Vec<OutputMeter> = self
            .doc
            .model
            .ws()
            .patches
            .iter()
            .filter_map(|p| {
                let channels = self.eng.patches.channels(self.doc.id, p.id)?;
                // The patch's device's meters.
                let key = self
                    .eng
                    .patches
                    .mixer_patch(self.doc.id, p.id)
                    .and_then(|slot| self.eng.patches.slot_output(slot))
                    .unwrap_or(0);
                let base = key * self.eng.device_outputs;
                let width = self
                    .eng
                    .outputs
                    .get(key)
                    .map_or(0, |o| o.mixer.device_outputs())
                    .min(self.eng.device_outputs);
                let peaks = channels
                    .iter()
                    .map(|&c| {
                        usize::try_from(c)
                            .ok()
                            .filter(|&c| c < width)
                            .and_then(|c| self.eng.out_peaks.get(base + c))
                            .copied()
                            .unwrap_or(0.0)
                    })
                    .collect();
                // Each cue output itself: its bus after its level and mute in the patch (the
                // matrix carries them, so they are applied here), before crosspoints. A cue still
                // playing on a slot the patch left when it was resized is metered there.
                let patches = &self.eng.patches;
                let slots = patches
                    .mixer_patch(self.doc.id, p.id)
                    .into_iter()
                    .chain(patches.retired_slots(self.doc.id, p.id));
                let mut bus = vec![0.0f32; p.outputs.len()];
                for slot in slots {
                    let out = patches.slot_output(slot).unwrap_or(key);
                    for (b, x) in bus.iter_mut().zip(self.eng.bus_peaks(out, slot)) {
                        *b = b.max(*x);
                    }
                }
                let cue_outputs = p
                    .outputs
                    .iter()
                    .zip(bus)
                    .map(|(out, peak)| {
                        let gain = if out.mute {
                            0.0
                        } else {
                            db_to_gain(out.level_db)
                        };
                        peak * gain
                    })
                    .collect();
                Some(OutputMeter {
                    patch: p.id,
                    peaks,
                    cue_outputs,
                })
            })
            .collect();
        let live = self.doc.voices.has_playing()
            || self.doc.auditions.has_playing()
            || !cues.is_empty()
            || self.outputs_sound();
        // Only while audio plays, plus one message after, so meters fall back to silence.
        if live || self.doc.meters_live {
            self.doc.meters_live = live;
            let mut m = ServerMessage::Meters { outputs, cues };
            m.sanitise();
            self.eng.out.send_lossy(Some(self.doc.id), m);
        }
    }

    /// A started voice the mixer has not listed in two meter reads in a row, while mixer
    /// events have been lost, has ended without its report reaching us: report it ended so its
    /// cue does not run forever.
    fn reconcile(&mut self, listed: &[VoiceId], rendered: SampleTime, prev: Option<SampleTime>) {
        let Some(prev) = prev else {
            return;
        };
        let lost_events = self
            .eng
            .outputs
            .iter()
            .any(|(_, o)| o.mixer.dropped_events() > 0);
        let mut fxs = [Effects::default(), Effects::default()];
        let tables = [&mut self.doc.voices, &mut self.doc.auditions];
        for (voices, fx) in tables.into_iter().zip(&mut fxs) {
            let started: Vec<(VoiceId, SampleTime)> = voices.started().collect();
            for (id, start) in started {
                if start >= prev {
                    continue;
                }
                let absent = voices.mark_absent(id, !listed.contains(&id));
                if absent >= 2 && lost_events {
                    let model = &self.doc.model;
                    let held = |cue, run| model.holds_run(cue, run);
                    voices.lost(id, rendered, &held, fx);
                }
            }
        }
        let [fx, theirs] = fxs;
        let now = self.now();
        self.follow(fx, now);
        self.follow_auditions(theirs, now);
    }

    /// This doc's state its clients missed goes again, newest, once there is room
    /// ([`Control::health`]).
    pub(super) fn resend_state(&mut self) {
        if self.doc.resend_document && self.eng.out.has_room() {
            self.document();
        }
        if self.doc.resend_warnings && self.eng.out.has_room() {
            self.doc.resend_warnings = !self.eng.out.send_state(
                Some(self.doc.id),
                ServerMessage::Warnings {
                    warnings: self.doc.warnings.clone(),
                },
            );
        }
    }

    /// While always audition is on: the patches auditions are sent to that nothing can go through
    /// now, one notice each, so the operator knows before a GO that is skipped.
    fn audition_output_warnings(&self, outputs: &AuditionOutputs, list: &mut Vec<WireWarning>) {
        let ws = self.doc.model.ws();
        let mut told: Vec<(PatchId, Vec<&str>, String)> = Vec::new();
        for (row, problem) in self.doc.model.engine().audition_output_problems(outputs) {
            let (kind, why) = (row.words(), why_unusable(&problem));
            let sound = match row {
                AuditionRow::Audio { value } | AuditionRow::Timecode { value } => value.patch(),
                _ => None,
            };
            if let Some(patch) = sound {
                match told.iter_mut().find(|(p, ..)| *p == patch) {
                    Some((_, kinds, _)) => kinds.push(kind),
                    None => told.push((patch, vec![kind], why)),
                }
                continue;
            }
            let name = chosen(row, ws);
            let text = format!("{kind} goes to \"{}\": {why}", name.unwrap_or_default());
            list.push(notice("audition_output_missing", text, None));
        }
        for (patch, kinds, why) in told {
            let name = (ws.patches.iter().find(|p| p.id == patch)).map_or("", |p| p.name.as_str());
            let go = if kinds.len() == 1 { "goes" } else { "go" };
            let text = format!("{} {go} to \"{name}\": {why}", kinds.join(" and "));
            let mut said = notice("audition_output_missing", text, None);
            if let WireWarning::Notice { patch: of, .. } = &mut said {
                *of = Some(patch);
            }
            list.push(said);
        }
    }

    /// The workspace-level notices in force: damaged media, preloads over budget, audio-thread
    /// allocations. Sent when the list changes. Also checks the cues' slice plans and tells the
    /// cue engine and clients what they changed.
    pub(super) fn refresh_warnings(&mut self) {
        let mut list = self.doc.file.notices.clone();
        // A notice a file: at most MAX_NOTICES_OF_A_KIND of each, then how many more, so the
        // list a snapshot carries does not grow with the show.
        let mut damaged: Vec<(&str, usize)> = self.doc.media.damaged().collect();
        damaged.sort_unstable();
        let more = damaged.len().saturating_sub(MAX_NOTICES_OF_A_KIND);
        for (path, n) in damaged.into_iter().take(MAX_NOTICES_OF_A_KIND) {
            list.push(notice(
                "damaged_media",
                format!("{path} is damaged ({n} part(s)): it plays with gaps or ends early"),
                None,
            ));
        }
        more_files(&mut list, "damaged_media", more, "are damaged too");
        let mut over: Vec<&str> = self.doc.media.over_budget().collect();
        over.sort_unstable();
        let more = over.len().saturating_sub(MAX_NOTICES_OF_A_KIND);
        for path in over.into_iter().take(MAX_NOTICES_OF_A_KIND) {
            list.push(notice(
                "preload_over_budget",
                format!("{path} does not fit the preload memory budget and is streamed"),
                None,
            ));
        }
        more_files(
            &mut list,
            "preload_over_budget",
            more,
            "do not fit the preload memory budget and are streamed",
        );
        let mut failed: Vec<&str> = self.doc.media.preload_failed().collect();
        failed.sort_unstable();
        let more = failed.len().saturating_sub(MAX_NOTICES_OF_A_KIND);
        for path in failed.into_iter().take(MAX_NOTICES_OF_A_KIND) {
            list.push(notice(
                "preload_failed",
                format!("{path} could not be loaded into memory and is streamed"),
                None,
            ));
        }
        more_files(
            &mut list,
            "preload_failed",
            more,
            "could not be loaded into memory and are streamed",
        );
        // Cues whose slices cannot be played are broken cues (`slices_unplayable`, below), not
        // workspace notices.
        self.doc
            .checks
            .check(self.doc.model.ws(), &mut self.doc.media, self.eng.rate);
        for (cue, track) in self.doc.checks.missing_tracks() {
            list.push(notice(
                "audio_track_missing",
                format!("a Video cue's file has no audio track {track}; its first track plays"),
                Some(cue),
            ));
        }
        if self.doc.always_audition {
            // So no one runs a show in it unaware: it is in the pre-show check too.
            let outputs = self.doc.model.ws().settings.audition;
            list.push(notice(
                "always_audition",
                always_audition(self.doc.model.ws()),
                None,
            ));
            self.audition_output_warnings(&outputs, &mut list);
        }
        if let Some(whose) = match (
            self.eng.network_external_input_disabled,
            self.eng.network_local_input_disabled,
        ) {
            (true, true) => Some("other devices and from this computer"),
            (true, false) => Some("other devices"),
            (false, true) => Some("this computer"),
            (false, false) => None,
        } {
            // As always audition: no one runs a show with its remotes off unaware.
            let text = format!("OSC from {whose} is held back, but for a stop of everything");
            list.push(notice("network_input_off", text, None));
        }
        self.missed_time_warnings(&mut list);
        self.device_warnings(&mut list);
        self.output_chain_warnings(&mut list);
        self.input_warnings(&mut list);
        if self.eng.observe.sound.disk_behind {
            list.push(notice(
                "disk_behind",
                "disk reads are falling behind: cues streaming from disk drop out and play late"
                    .to_owned(),
                None,
            ));
        }
        self.eng.watch.watch().notices(&mut list);
        if self.eng.seen.alloc_violations > 0 {
            list.push(notice(
                "realtime_allocation",
                format!(
                    "the audio thread allocated memory {} time(s): report this bug",
                    self.eng.seen.alloc_violations
                ),
                None,
            ));
        }
        if list != self.doc.warnings {
            self.doc.warnings = list.clone();
            self.doc.resend_warnings = !self.eng.out.send_state(
                Some(self.doc.id),
                ServerMessage::Warnings { warnings: list },
            );
        }
        // The plans just checked give the cues whose slices cannot be played, which the cue
        // engine shows broken before a GO (`Input::SliceProblems`); the cues' nominal lengths,
        // which a playlist halted by a broken child times its auto-follow by, and one pass of
        // them, which a Load cue's negative time counts back from; and the media lengths clients show: only
        // the cues whose plan changed.
        let changes = self.doc.checks.take_changes();
        if !changes.slices.is_empty() {
            let now = self.now();
            self.feed(
                Input::SliceProblems {
                    cues: changes.slices,
                },
                now,
            );
        }
        if !changes.media.is_empty() {
            self.runtime(
                changes
                    .media
                    .into_iter()
                    .map(RuntimeChange::MediaDuration)
                    .collect(),
            );
        }
        if !changes.lengths.is_empty() {
            let now = self.now();
            self.feed(
                Input::CueLengths {
                    lengths: changes.lengths,
                },
                now,
            );
        }
        if !changes.passes.is_empty() {
            let now = self.now();
            self.feed(
                Input::CuePassLengths {
                    lengths: changes.passes,
                },
                now,
            );
        }
    }
}

/// The notice that `more` files beyond those listed are as they are (`what`).
fn more_files(list: &mut Vec<WireWarning>, code: &str, more: usize, what: &str) {
    if more > 0 {
        list.push(notice(code, format!("{more} more file(s) {what}"), None));
    }
}

/// The words of the always audition notice: which kinds of cue go out in the show all the same, and
/// which patches the others are sent to, as cues of the show may play through those too.
fn always_audition(ws: &Workspace) -> String {
    let rows = ws.settings.audition.rows();
    let kinds: Vec<&str> = (rows.iter().filter(|row| row.in_show()))
        .map(|row| row.words())
        .collect();
    let mut said = Vec::new();
    if !kinds.is_empty() {
        said.push(format!("still going out in the show: {}", kinds.join(", ")));
    }
    said.extend(
        (rows.iter())
            .filter_map(|row| Some(format!("{} goes to \"{}\"", row.words(), chosen(*row, ws)?))),
    );
    if said.is_empty() {
        return "nothing auditioned is sent to a patch or a stage".to_owned();
    }
    said.join("; ")
}

/// The name of the patch `row` sends auditions to, if it names one.
fn chosen(row: AuditionRow, ws: &Workspace) -> Option<&str> {
    match row {
        AuditionRow::Audio { value } | AuditionRow::Timecode { value } => (ws.patches.iter())
            .find(|p| Some(p.id) == value.patch())
            .map(|p| p.name.as_str()),
        AuditionRow::Midi { value } => (ws.midi_patches.iter())
            .find(|p| Some(p.id) == value.patch())
            .map(|p| p.name.as_str()),
        AuditionRow::Network { value } => (ws.network_patches.iter())
            .find(|p| Some(p.id) == value.patch())
            .map(|p| p.name.as_str()),
        AuditionRow::Video { .. } | AuditionRow::PatchCues { .. } => None,
    }
}

/// Why nothing goes through an audition patch, in a few words that name no id.
fn why_unusable(problem: &CueProblem) -> String {
    let gone = |device: &str| format!("its device \"{device}\" is not connected");
    match problem {
        CueProblem::DeviceUnavailable { resolution, .. } => match resolution {
            PatchResolution::DeviceMissing { device } => gone(device),
            PatchResolution::Unmapped => "it has no device on this computer".to_owned(),
            _ => "its device does not have the outputs it needs".to_owned(),
        },
        CueProblem::MidiDeviceMissing { device, .. } => match device {
            Some(device) => gone(device),
            None => "it has no device".to_owned(),
        },
        _ => "it cannot be used".to_owned(),
    }
}
