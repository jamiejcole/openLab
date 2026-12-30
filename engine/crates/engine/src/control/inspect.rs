// SPDX-License-Identifier: GPL-3.0-or-later

//! Read-only views of the control thread's state for the runner, the offline driver and tests:
//! the open docs ([`DocView`]), the first doc's model and engine, and cost and leak counters.

use openlab_audio::MixerController;
use openlab_core::protocol::{DocumentState, OutputStatus, Snapshot, WireWarning};
use openlab_core::video_probe::ProbeReport;
use openlab_core::{CueEngine, CueId, MachineSettings, SampleTime, Workspace};

use super::devices::Device;
use super::watch::WatchBatch;
use super::{Control, Doc, DocId};

impl Control {
    /// The ids of the open docs, in open order.
    pub fn doc_ids(&self) -> Vec<DocId> {
        self.docs.iter().map(|d| d.id).collect()
    }

    /// A read-only view of doc `id`, if it is open.
    pub fn doc(&self, id: DocId) -> Option<DocView<'_>> {
        self.docs
            .iter()
            .find(|d| d.id == id)
            .map(|doc| DocView { doc })
    }

    /// The docs [`Self::open_doc`] installed since the last call, with the request each
    /// answered (the protocol's `opened { doc }` will come later).
    pub fn take_opened(&mut self) -> Vec<(openlab_core::protocol::RequestId, DocId)> {
        std::mem::take(&mut self.eng.opened)
    }

    /// Mixer patch slots no doc holds.
    pub fn free_mixer_patches(&self) -> usize {
        self.eng.patches.free_slots()
    }

    /// Where each patch of doc `id` plays now, as the wire sends it.
    pub fn patch_resolutions(
        &self,
        id: DocId,
    ) -> Vec<(
        openlab_core::PatchId,
        openlab_core::protocol::WireResolution,
    )> {
        self.eng
            .patches
            .resolutions(id)
            .iter()
            .map(|(p, r)| (*p, openlab_core::protocol::WireResolution::from(r)))
            .collect()
    }

    /// Probe workers running: one pool for the engine, whatever the number of docs.
    pub fn probe_workers(&self) -> usize {
        self.eng.pool.workers()
    }

    /// Files the media watch stats (a file several docs use counts once).
    pub fn watched_files(&self) -> usize {
        self.eng.watch.watched_files()
    }

    /// Key changes and closed docs' keys the media watch share still has to handle in the wakes
    /// to come.
    pub fn watch_waiting(&self) -> usize {
        self.eng.watch.waiting()
    }

    /// Voice ids whose owner is recorded (a leak measure: it follows the voices alive).
    pub fn voice_owners(&self) -> usize {
        self.eng.voice_ids.recorded()
    }

    /// The first open doc: what the single-workspace accessors below show.
    fn first(&self) -> Option<&Doc> {
        self.docs.first()
    }

    /// Everything a client needs to draw the show (docs/protocol.md, Snapshot), of the first
    /// open doc (an empty workspace when none is open).
    pub fn snapshot(&self) -> Snapshot {
        match self.first() {
            Some(doc) => doc.snapshot(),
            None => Snapshot {
                revision: 0,
                runtime_seq: 0,
                document: DocumentState {
                    path: None,
                    dirty: false,
                    can_undo: false,
                    can_redo: false,
                    undo_name: None,
                    redo_name: None,
                    show_mode: false,
                    live_fade_preview: false,
                    osc_capture: None,
                    midi_capture: None,
                    always_audition: false,
                    network_held_back: Vec::new(),
                },
                workspace: self.none.ws.clone(),
                cue_states: Vec::new(),
                problems: Vec::new(),
                group_warnings: Vec::new(),
                playheads: Vec::new(),
                active_list: None,
                previewing: Vec::new(),
                previews_fading: Vec::new(),
                played: Vec::new(),
                playlist_next: Vec::new(),
                warnings: Vec::new(),
                media_durations: Vec::new(),
                shown_times: Vec::new(),
                auditioning: Vec::new(),
            },
        }
    }

    /// One media-watch pass on this thread, in manual mode (tests): its batch, if any,
    /// to hand to [`Self::handle`] as `Inbox::Watch`. `None` in thread mode or when the pass
    /// found nothing.
    pub fn watch_pass(&mut self) -> Option<WatchBatch> {
        self.follow_key_changes();
        self.eng.watch.watch_mut().manual_pass()
    }

    /// [`Self::watch_pass`] without first handing the catalogs' key changes to the watch (a test
    /// of a batch the watch thread made before they were handed over).
    #[cfg(any(test, feature = "test-support"))]
    pub fn watch_pass_unfollowed(&mut self) -> Option<WatchBatch> {
        self.eng.watch.watch_mut().manual_pass()
    }

    /// Watch batches of the current generation taken so far (a cost measure).
    pub fn watch_batches(&self) -> u64 {
        self.eng.watch.watch().batches()
    }

    /// Media watchers abandoned in a stalled stat.
    pub fn abandoned_watchers(&self) -> usize {
        self.eng.watch.watch().abandoned()
    }

    /// Slice plans built for the slice-plan checks so far (a cost measure: an edit rebuilds
    /// only the cues it changed), in the first doc.
    pub fn plan_builds(&self) -> u64 {
        self.first().map_or(0, |d| d.checks.builds())
    }

    /// Cues the slice-plan checks have looked at so far (a cost measure: an edit looks at the
    /// cues it touched), in the first doc.
    pub fn plan_cues_examined(&self) -> u64 {
        self.first().map_or(0, |d| d.checks.examined())
    }

    /// Walks of every audio cue the slice-plan checks made so far (a newly followed workspace;
    /// an edit or a probe answer makes none), in the first doc.
    pub fn plan_walks(&self) -> u64 {
        self.first().map_or(0, |d| d.checks.walks())
    }

    /// Cues looked up through the first doc's cue index so far (a cost measure).
    pub fn cue_lookups(&self) -> u64 {
        (self.first()).map_or(0, |d| d.media.index().lookup_steps())
    }

    /// Times the docs' Mic cues were read from their workspaces (a cost measure: once an edit).
    pub fn mic_reads(&self) -> u64 {
        self.docs.iter().map(|d| d.mic_patches.reads).sum()
    }

    /// Times the document worker was handed what wakes let go of (a cost measure: once a wake).
    pub fn discards_handed(&self) -> u64 {
        self.eng.docs.discards_handed()
    }

    /// Edits whose `model_changed` walked the workspace instead of reading the cue index (a
    /// cost measure; none for a valid workspace), in the first doc.
    pub fn model_change_walks(&self) -> u64 {
        self.first().map_or(0, |d| d.model_change_walks)
    }

    /// Network look-ups under way plus messages queued or being sent, every doc's (the offline
    /// driver waits for zero).
    pub fn net_busy(&self) -> usize {
        self.docs.iter().map(|d| d.net.busy()).sum()
    }

    /// MIDI messages handed to the MIDI thread and not yet sent (tests wait for zero).
    pub fn midi_busy(&self) -> usize {
        self.eng.midi.busy()
    }

    /// The MIDI devices the MIDI thread last listed: inputs, then outputs (none listed yet:
    /// `None`).
    pub fn midi_listed(&self) -> Option<(Vec<String>, Vec<String>)> {
        self.eng
            .midi
            .listed_outputs()
            .map(|outputs| (self.eng.midi.inputs().to_vec(), outputs))
    }

    /// Whether received MIDI is still in the inbox.
    pub fn midi_input_waiting(&self) -> bool {
        self.midi_waiting()
    }

    /// The MIDI overrides on now.
    pub fn midi_overrides(&self) -> openlab_core::MidiOverrides {
        self.eng.midi.overrides
    }

    /// PB-10: whether all network output is off (for every doc).
    pub fn network_output_disabled(&self) -> bool {
        self.eng.network_output().is_all()
    }

    /// Which kinds of network output are off (for every doc).
    pub fn network_output(&self) -> openlab_core::protocol::NetworkOutputOverrides {
        self.eng.network_output()
    }

    /// Whether the Timecode output override is on.
    pub fn timecode_output_disabled(&self) -> bool {
        self.eng.timecode_disabled()
    }

    /// Whether the timecode input override is on.
    pub fn timecode_input_disabled(&self) -> bool {
        self.eng.timecode_input_disabled
    }

    /// Whether the network input overrides are on: for other devices, and for this computer.
    pub fn network_input_disabled(&self) -> (bool, bool) {
        (
            self.eng.network_external_input_disabled,
            self.eng.network_local_input_disabled,
        )
    }

    /// The first open doc's workspace.
    pub fn workspace(&self) -> &Workspace {
        self.first().map_or(&self.none.ws, |d| d.model.ws())
    }

    /// The first open doc's cue engine.
    pub fn engine(&self) -> &CueEngine {
        self.first().map_or(&self.none.engine, |d| d.model.engine())
    }

    /// The machine settings in force, including mappings the engine added.
    pub fn machine(&self) -> &MachineSettings {
        &self.eng.config.machine
    }

    /// The primary device's mixer.
    pub fn mixer(&self) -> &MixerController {
        &self.eng.outputs.primary().mixer
    }

    /// The mixer of output device `name`, if it is open.
    pub fn output_mixer(&self, name: &str) -> Option<&MixerController> {
        let key = self.eng.outputs.by_name(name)?;
        self.eng.outputs.get(key).map(|o| &o.mixer)
    }

    /// The output devices open or opening, the primary first, and whether each plays.
    pub fn outputs(&self) -> Vec<(String, bool)> {
        self.eng
            .outputs
            .iter()
            .map(|(_, o)| (o.name.clone(), o.is_up()))
            .collect()
    }

    /// Every open output device as `status.outputs` reports it, the primary first.
    pub fn output_statuses(&self) -> Vec<OutputStatus> {
        self.eng.output_statuses()
    }

    /// The master clock: samples of show time rendered (the primary's counter while it plays).
    pub fn rendered(&self) -> SampleTime {
        self.eng.rendered()
    }

    /// The master clock runs on the wall clock: the primary device is away and another plays.
    pub fn clock_on_wall(&self) -> bool {
        self.eng.outputs.on_wall_clock()
    }

    /// The first open doc's revision.
    pub fn revision(&self) -> u64 {
        self.first().map_or(0, |d| d.revision)
    }

    /// Voice records alive in every doc (none once a show has stopped and every voice has
    /// ended).
    pub fn live_voices(&self) -> usize {
        (self.docs.iter())
            .map(|d| d.voices.live() + d.auditions.live())
            .sum()
    }

    /// Stream handles the loop holds (voices, loads and primes), every doc's.
    pub fn held_streams(&self) -> usize {
        (self.docs.iter())
            .map(|d| d.voices.streams() + d.auditions.streams())
            .sum()
    }

    /// Streams the disk workers have open.
    pub fn open_streams(&self) -> usize {
        self.eng.streamer.open_streams()
    }

    /// The volume the disk streamer files a stream's open under (its per-volume opener cap).
    pub fn stream_volume(&self, path: &std::path::Path) -> Option<String> {
        self.eng.streamer.config().volume_of.map(|f| f(path))
    }

    /// Starts that used a primed stream (not a cold start), in the first doc.
    pub fn prime_hits(&self) -> u64 {
        self.first().map_or(0, |d| d.voices.prime_hits())
    }

    /// Whether the first doc's primed stream of the cue reads preloaded samples.
    pub fn primed_from_memory(&self, cue: CueId) -> bool {
        self.first()
            .is_some_and(|d| d.voices.primed_from_memory(cue))
    }

    /// Cues of the first doc with a primed stream.
    pub fn primed(&self) -> Vec<CueId> {
        let mut v: Vec<CueId> = self
            .first()
            .map(|d| d.voices.primed().collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    /// Media jobs (probes, preloads) the first doc has asked for so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn media_tickets(&self) -> u64 {
        self.first().map_or(0, |d| d.media.tickets_issued())
    }

    /// Probes still running, every doc's.
    pub fn probes_pending(&self) -> usize {
        self.docs.iter().map(|d| d.media.pending()).sum()
    }

    /// Preload jobs started and not answered yet, every doc's.
    pub fn preloads_pending(&self) -> usize {
        self.docs.iter().map(|d| d.media.preloads_pending()).sum()
    }

    /// Test support: the effects of `cue`'s voices fault in the mixer, which takes them out: a
    /// chain made for another number of channels is put in their place.
    #[cfg(feature = "test-support")]
    pub fn break_effects(&mut self, cue: CueId) {
        let at = self.eng.now();
        let voices: Vec<openlab_audio::VoiceId> = (self.docs.iter())
            .flat_map(|d| d.voices.sounding())
            .filter_map(|(voice, of, _)| (of == cue).then_some(voice))
            .collect();
        for voice in voices {
            let key = self.eng.outputs.output_of(voice);
            let rate = self.eng.outputs.rate_of(key);
            let chain = openlab_audio::VoiceEffects::new(rate, 7, &[]).ok();
            let Some(o) = self.eng.outputs.get_mut(key) else {
                continue;
            };
            let effects = chain.and_then(|c| o.mixer.admit_effects(c, 0).ok());
            let command = openlab_audio::EffectCommand::Replace { voice, effects };
            self.eng.send_effects(at, command);
        }
    }

    /// Test support: [`Self::break_effects`] for the first output with effects of `patch`.
    #[cfg(feature = "test-support")]
    pub fn break_output_effects(&mut self, patch: openlab_core::PatchId) {
        let at = self.eng.now();
        let Some((key, output)) = self.eng.output_chains.first_of(patch) else {
            return;
        };
        let rate = self.eng.outputs.rate_of(key);
        let chain = openlab_audio::VoiceEffects::new(rate, 7, &[]).ok();
        let effects = (self.eng.outputs.get_mut(key))
            .zip(chain)
            .and_then(|(o, c)| o.mixer.admit_effects(c, 0).ok());
        let command = openlab_audio::OutputCommand::Replace { output, effects };
        self.eng.send_outputs(key, at, command);
    }

    /// Test support: no effect chain is built while `hold`, as on a machine too slow for them.
    #[cfg(feature = "test-support")]
    pub fn hold_chains(&mut self, hold: bool) {
        self.eng.chains.hold(hold);
    }

    /// Effect chains asked for and not built yet, every doc's.
    pub fn chains_pending(&self) -> usize {
        self.eng.chains.pending()
    }

    /// Waveform reads (AUD-14) running or waiting to, every doc's.
    pub fn waveforms_pending(&self) -> usize {
        self.eng.waveform_reader.pending()
    }

    /// Waveform reads given up on (stuck); apart from [`Self::abandoned_probe_workers`].
    pub fn abandoned_waveform_reads(&self) -> usize {
        self.eng.waveform_reader.abandoned()
    }

    /// Probe workers replaced because they were stuck (the engine's pool).
    pub fn abandoned_probe_workers(&self) -> usize {
        self.eng.pool.abandoned_workers()
    }

    /// Cues the first doc's media catalog has read from the workspace (see
    /// `MediaCatalog::cues_read`).
    pub fn media_cues_read(&self) -> u64 {
        self.first().map_or(0, |d| d.media.cues_read())
    }

    /// What the probe found of a Video cue's file `key` in the first doc, once it plays: a
    /// video's codec, size, rate and length, or a still's format and size.
    pub fn picture_probe(&self, key: &str) -> Option<(std::path::PathBuf, ProbeReport)> {
        let p = self.first()?.media.picture(key)?;
        Some((p.path.clone(), p.report.clone()))
    }

    /// Video cues' pictures up on the stage host, every doc's.
    pub fn pictures_live(&self) -> usize {
        self.eng.pictures_live()
    }

    /// Of those, the ones the stage host said it has open.
    pub fn pictures_opened(&self) -> usize {
        self.eng.pictures_opened()
    }

    /// Test support: the cues of the show whose picture is up, neither stopped nor hushed.
    #[cfg(feature = "test-support")]
    pub fn pictures_in_sight(&self) -> Vec<CueId> {
        self.eng.pictures_in_sight()
    }

    /// Pictures opened ahead for cues standing by, and of those the ones the stage host has
    /// open, every doc's.
    pub fn pictures_primed(&self) -> (usize, usize) {
        self.eng.primes_up()
    }

    /// Pictures opened ahead for auditions on their stage host, and of those the ones it has open
    /// (tests).
    pub fn audition_pictures_primed(&self) -> (usize, usize) {
        self.eng.audition_primes_up()
    }

    /// Pictures being tried alone after stage host crashes, every doc's.
    pub fn picture_trials(&self) -> usize {
        self.eng.picture_trials()
    }

    /// Pictures' opens asked ahead so far, for the cues standing by.
    pub fn picture_opens_ahead(&self) -> u64 {
        self.eng.primes_asked()
    }

    /// Video cue starts waiting for their pictures' files to open (not paused), every doc's.
    pub fn pictures_waiting(&self) -> usize {
        self.eng.pictures_waiting()
    }

    /// Answers of the thread that makes guests' pictures which no tick has looked at yet.
    pub fn stills_unseen(&self) -> usize {
        self.eng.guests.stills_unseen()
    }

    /// Memory taken from the first doc's preload budget.
    pub fn preload_reserved(&self) -> u64 {
        self.first().map_or(0, |d| d.media.preload_reserved())
    }

    /// Device-thread jobs not answered yet (a test driver waits for them; none offline).
    pub fn device_jobs_pending(&self) -> usize {
        self.eng
            .outputs
            .iter()
            .filter_map(|(_, o)| o.backend.device())
            .map(Device::jobs_in_flight)
            .sum()
    }

    /// The primary device is down (an outage).
    pub fn device_down(&self) -> bool {
        !self.eng.outputs.primary().is_up()
    }

    /// Output device `name` is open and plays.
    pub fn output_up(&self, name: &str) -> bool {
        self.eng
            .outputs
            .iter()
            .any(|(_, o)| o.name == name && o.is_up())
    }

    /// A device list read is under way (a test driver waits for it).
    pub fn device_listing(&self) -> bool {
        self.eng
            .outputs
            .primary()
            .backend
            .device()
            .is_some_and(Device::is_listing)
    }

    /// Frames per block the loop schedules with (follows the open stream).
    pub fn block_frames(&self) -> u64 {
        self.eng.block
    }

    /// Feedback waiting for its sample, every doc's.
    pub fn deferred(&self) -> usize {
        self.docs.iter().map(|d| d.deferred.len()).sum()
    }

    /// Voices the mixer is playing or holding paused, from a voice-meter read (diagnostics and
    /// leak tests; the read takes the peaks the next meters message would have had).
    pub fn mixer_voice_count(&mut self) -> usize {
        self.eng.read_voice_meters()
    }

    /// Playing streams of every doc and the frames each must have written before rendered
    /// sample `t` of the master clock ([`Self::rendered`]) can be rendered without an underrun
    /// (offline driver). While the primary is away and the clock runs without it, a voice on it
    /// is counted on from the primary's own last sample: it reads nothing until that plays.
    pub fn stream_needs(&self, t: SampleTime) -> Vec<(&openlab_audio::StreamHandle, u64)> {
        let outputs = &self.eng.outputs;
        let ahead = t.saturating_sub(outputs.rendered());
        let local = outputs.primary().mixer.samples_rendered();
        let on_primary = outputs.master_date(0, local.saturating_add(ahead));
        let until = move |v| match outputs.output_of(v) {
            0 => on_primary,
            _ => t,
        };
        self.docs
            .iter()
            .flat_map(|d| [&d.voices, &d.auditions])
            .flat_map(move |v| v.stream_needs(until))
            .collect()
    }

    /// Streams prepared and not playing yet, every doc's: loads and primes (offline driver).
    pub fn prepared_streams(&self) -> Vec<&openlab_audio::StreamHandle> {
        self.docs
            .iter()
            .flat_map(|d| [&d.voices, &d.auditions])
            .flat_map(|v| v.waiting_streams())
            .collect()
    }

    /// Waits until a render up to sample `end` reads nothing a disk worker has still to write:
    /// every playing stream has written the frames it needs (and has seen a devamp cut it was
    /// sent), every prepared stream is primed. Each wait is bounded by `timeout`; returns how many
    /// timed out. For drivers that render faster than real time (the offline driver, the stepped
    /// virtual device), which a device never does for long.
    pub fn wait_streams(&self, end: SampleTime, timeout: std::time::Duration) -> u64 {
        let mut stalls = self.wait_playing_streams(end, timeout);
        for handle in self.prepared_streams() {
            if !matches!(handle.wait_primed(timeout), Ok(true) | Err(_)) {
                stalls += 1;
            }
        }
        stalls
    }

    /// As [`Self::wait_streams`] for the playing streams alone: a prepared stream whose open is
    /// held (a test of a slow volume) is not waited for.
    pub fn wait_playing_streams(&self, end: SampleTime, timeout: std::time::Duration) -> u64 {
        let mut stalls = 0;
        for (handle, needed) in self.stream_needs(end) {
            // A devamp cut the voice published is seen by the disk worker on its next poll, in
            // real time; the render must not outrun it (live, the loop exit buffer covers it).
            if !matches!(handle.wait_cut_seen(timeout), Ok(true) | Err(_)) {
                stalls += 1;
            }
            if !matches!(handle.wait_fed(needed, timeout), Ok(true) | Err(_)) {
                stalls += 1;
            }
        }
        stalls
    }

    /// No voice, alias or deferred report is left in any doc.
    pub fn is_idle(&self) -> bool {
        self.docs
            .iter()
            .all(|d| d.voices.is_idle() && d.auditions.is_idle() && d.deferred.is_empty())
    }
}

/// What tests (and later the protocol's bound connections) can read of one open doc.
pub struct DocView<'a> {
    doc: &'a Doc,
}

impl<'a> DocView<'a> {
    pub fn id(&self) -> DocId {
        self.doc.id
    }

    pub fn workspace(&self) -> &'a Workspace {
        self.doc.model.ws()
    }

    pub fn engine(&self) -> &'a CueEngine {
        self.doc.model.engine()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.doc.snapshot()
    }

    pub fn revision(&self) -> u64 {
        self.doc.revision
    }

    pub fn runtime_seq(&self) -> u64 {
        self.doc.runtime_seq
    }

    pub fn is_unsaved(&self) -> bool {
        self.doc.revision != self.doc.saved_revision
    }

    pub fn show_path(&self) -> Option<&'a std::path::Path> {
        self.doc.show_path.as_deref()
    }

    /// Voice records alive.
    pub fn live_voices(&self) -> usize {
        self.doc.voices.live() + self.doc.auditions.live()
    }

    /// Mixer events routed to this doc so far.
    pub fn events_routed(&self) -> u64 {
        self.doc.events_routed
    }

    /// No voice, alias or deferred report is left.
    pub fn is_idle(&self) -> bool {
        self.doc.voices.is_idle() && self.doc.auditions.is_idle() && self.doc.deferred.is_empty()
    }

    /// Probes still running.
    pub fn probes_pending(&self) -> usize {
        self.doc.media.pending()
    }

    /// Saves into another folder whose copy and index, prepared on the writer thread, the doc
    /// took up as they were.
    pub fn moves_taken_up(&self) -> u64 {
        self.doc.file.moves_taken_up
    }

    /// Watch changes of the doc's catalog the media watch share has not been handed yet.
    pub fn key_changes_pending(&self) -> usize {
        self.doc.media.key_changes_pending()
    }

    /// Media jobs (probes, preloads) the doc has asked for so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn media_tickets(&self) -> u64 {
        self.doc.media.tickets_issued()
    }

    /// The workspace-level notices in force.
    pub fn warnings(&self) -> &'a [WireWarning] {
        &self.doc.warnings
    }

    /// Cues with a primed stream.
    pub fn primed(&self) -> Vec<CueId> {
        let mut v: Vec<CueId> = self.doc.voices.primed().collect();
        v.sort();
        v
    }
}
