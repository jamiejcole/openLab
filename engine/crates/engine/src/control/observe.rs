// SPDX-License-Identifier: GPL-3.0-or-later

//! The control thread's side of the show log and the status message (DX-02, DX-03): turns what the loop does into log records, and gathers the counters for
//! `status`. The decisions about files, rotation, cadence and crash reports are in `diag`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use openlab_core::protocol::{
    DeviceState, DeviceStatus, LogEntry, LogKind, LogLevel, OutputStatus, RuntimeChange,
    ServerMessage, TransportAction, WireCueState,
};
use openlab_core::{Cue, CueId, CueListId, ListActCame};

use super::devices::OutputKey;
use super::wall_clock::Missed;
use super::{Control, ControlConfig, DocCx, DocId, Engine};
use crate::diag::health::{DiskWatch, DropoutChange, Dropouts, LoadWatch};
use crate::diag::{Counters, Peek, StatusReporter, outputs_fingerprint};

/// Entries `log_tail` returns when the request names no limit: the whole ring.
const TAIL_ALL: usize = usize::MAX;

/// The "fell behind the disk" notice is sent at most this often (wall clock): while the writer
/// is stuck every record is refused, the notice included, so it must not answer itself.
const DROP_NOTE_GAP_MS: i64 = 10_000;
/// Trigger records per source per window; the rest are counted and summarised (a chatty
/// controller must not flush the GO history out of the 1000-entry ring).
const TRIGGER_WINDOW_MS: i64 = 10_000;
const TRIGGERS_LOGGED_PER_WINDOW: u32 = 5;
/// OSC message records (received, or sent by Network cues) per source per window: room for a
/// controller's fader and a cue sequence, not for a flood. The rest are counted and summarised.
const OSC_LOGGED_PER_WINDOW: u32 = 50;
/// Live `log_entry` pushes per window, on the same 10 s wall-clock window as the
/// trigger records: a burst (a GO that starts a hundred cues) goes out whole, a flood is cut
/// to 20 a second on average. A record over the budget is not pushed (the client sees the gap
/// in `seq` and reads `log_tail`); the newest one held back is pushed when the window ends.
const LOG_PUSH_WINDOW_MS: i64 = TRIGGER_WINDOW_MS;
const LOG_PUSHES_PER_WINDOW: u32 = 200;
/// Sources tracked at once per record kind; more share one entry. Each kind has its own table,
/// so a flood of OSC from forged addresses cannot push the real consoles' triggers, or the
/// Network cues' destinations, into the shared entry.
const MAX_TRIGGER_SOURCES: usize = 256;
const OTHER_SOURCES: &str = "other sources";

/// One source's trigger records in the current window.
struct TriggerWindow {
    start_ms: i64,
    logged: u32,
    suppressed: u64,
}

/// State of the observers, kept in [`Control`].
pub(super) struct Observe {
    /// The last state logged per doc and cue (idle cues are forgotten), to tell a start from a
    /// resume, and whether it was broken by a failure.
    states: HashMap<(DocId, CueId), (WireCueState, bool)>,
    status: Option<StatusReporter>,
    /// `log_dropped` already reported to the log.
    seen_log_dropped: u64,
    /// When the "fell behind" notice was last logged.
    last_drop_note_ms: Option<i64>,
    /// Per record kind, then per source: a source's trigger records and its OSC records are
    /// limited apart, and each kind has its own [`MAX_TRIGGER_SOURCES`].
    triggers: HashMap<LogKind, HashMap<String, TriggerWindow>>,
    /// The open docs' show files last told to the crash hook.
    paths: Vec<Option<PathBuf>>,
    /// The `log_entry` budget: (window start, pushes in it).
    push_window: Option<(i64, u32)>,
    /// The newest `log_entry` not delivered (over the budget, or the channel was too full);
    /// offered again each tick until a newer one goes out.
    unsent: Option<ServerMessage>,
    pub(super) sound: SoundHealth,
}

/// What the operator is told about the sound going wrong while it plays: each output device's
/// dropouts and the disk falling behind (workspace warnings and the show log), high engine
/// load (the show log). Read every tick from counters the audio thread already keeps.
#[derive(Default)]
pub(super) struct SoundHealth {
    /// Per output device, from the first tick it was seen.
    pub(super) dropouts: BTreeMap<OutputKey, Dropouts>,
    disk: DiskWatch,
    /// Disk reads are falling behind: a voice underran less than ten seconds ago.
    pub(super) disk_behind: bool,
    load: LoadWatch,
    /// Fade cue ramps that moved linearly for want of a free curve slot on their voice, as last
    /// logged.
    shapeless: u64,
}

impl Observe {
    pub(super) fn new(config: &ControlConfig) -> Self {
        Self {
            states: HashMap::new(),
            status: config.status.map(StatusReporter::new),
            seen_log_dropped: 0,
            last_drop_note_ms: None,
            triggers: HashMap::new(),
            paths: Vec::new(),
            push_window: None,
            unsent: None,
            sound: SoundHealth::default(),
        }
    }

    /// Doc `doc` has a new workspace, or closed: no cue of it is running.
    pub(super) fn reset(&mut self, doc: DocId) {
        self.states.retain(|(d, _), _| *d != doc);
    }
}

/// True when `then` is at least `gap` ms before `now`; a clock that went back counts as long
/// enough (it must not silence a notice).
fn elapsed(now: i64, then: i64, gap: i64) -> bool {
    let d = now.saturating_sub(then);
    d < 0 || d >= gap
}

impl Engine {
    /// Seconds of audio rendered: the show's own time.
    fn show_time(&self) -> f64 {
        self.rendered() as f64 / f64::from(self.rate.get())
    }

    /// Adds a record to the show log (ring and disk) and, when the host asked for it, offers it
    /// to the clients as a `log_entry` (lossy, rate-limited).
    pub(super) fn record(
        &mut self,
        kind: LogKind,
        level: LogLevel,
        message: String,
        cue: Option<CueId>,
        source: Option<String>,
    ) {
        let now = self.config.clock.now_ms();
        self.record_at(now, kind, level, message, cue, source);
    }

    /// [`Self::record`], of time `now`: what one call changed is read off the clock once.
    fn record_at(
        &mut self,
        now: i64,
        kind: LogKind,
        level: LogLevel,
        message: String,
        cue: Option<CueId>,
        source: Option<String>,
    ) {
        let entry = LogEntry {
            time_ms: now,
            show_time: Some(self.show_time()),
            level,
            kind,
            message,
            cue,
            source,
        };
        if !self.config.push_log {
            self.config.show_log.record(entry);
            return;
        }
        let (seq, entry) = self.config.show_log.record_copy(entry);
        self.push(now, ServerMessage::LogEntry { seq, entry });
    }

    /// Offers a `log_entry` within the window's budget. Only a delivered push spends from it:
    /// a client that is not keeping up must not use up the budget of the records after it.
    /// What is not delivered is kept as the newest unsent (an older one is superseded).
    fn push(&mut self, now: i64, message: ServerMessage) {
        let (start, pushed) = match self.observe.push_window {
            Some((start, n)) if !elapsed(now, start, LOG_PUSH_WINDOW_MS) => (start, n),
            _ => (now, 0),
        };
        self.observe.push_window = Some((start, pushed));
        if pushed >= LOG_PUSHES_PER_WINDOW {
            self.observe.unsent = Some(message);
            return;
        }
        match self.out.try_lossy(None, message) {
            Ok(()) => {
                self.observe.push_window = Some((start, pushed + 1));
                self.observe.unsent = None;
            }
            Err(message) => self.observe.unsent = Some(message),
        }
    }

    /// Once a tick: the newest record not yet delivered, once the budget and the channel allow,
    /// so a client learns of a gap without waiting for the next record.
    fn flush_log_push(&mut self, now: i64) {
        if let Some(message) = self.observe.unsent.take() {
            self.push(now, message);
        }
    }

    /// An input reached the control thread from a client or OSC peer (sent by the network
    /// layer just before the input itself, on the same channel, so the order holds).
    pub(super) fn observe_trigger(&mut self, source: String, detail: String) {
        self.limited(LogKind::Trigger, TRIGGERS_LOGGED_PER_WINDOW, source, detail);
    }

    /// OSC messages arrived from `source` (`osc <ip>`), each as its address and arguments, and
    /// `more` besides that were not listed: all count against the source's allowance.
    pub(super) fn observe_osc_received(&mut self, source: String, texts: Vec<String>, more: u64) {
        for text in texts {
            self.observe_osc(LogKind::OscIn, source.clone(), text);
        }
        if more > 0 {
            self.limited_many(
                LogKind::OscIn,
                LogLevel::Info,
                OSC_LOGGED_PER_WINDOW,
                source,
                None,
                more,
            );
        }
    }

    /// An OSC message arrived (`OscIn`, `source` `osc <ip>`) or a Network cue sent one
    /// (`OscOut`, `source` names the destination); `text` is its address and arguments.
    pub(super) fn observe_osc(&mut self, kind: LogKind, source: String, text: String) {
        self.limited(kind, OSC_LOGGED_PER_WINDOW, source, text);
    }

    /// A MIDI message arrived (`MidiIn`, `source` `midi <device>`) or a MIDI cue sent one
    /// (`MidiOut`, `source` names the patch): limited per source as OSC is.
    pub(super) fn observe_midi(&mut self, kind: LogKind, source: String, text: String) {
        self.limited(kind, OSC_LOGGED_PER_WINDOW, source, text);
    }

    /// A `warn` about a received MIDI message (`source` `midi <device>`), counted against the
    /// same allowance as [`Self::observe_midi`]'s records from it: a device can flood it.
    pub(super) fn observe_midi_warning(&mut self, source: String, text: String) {
        self.limited_many(
            LogKind::MidiIn,
            LogLevel::Warn,
            OSC_LOGGED_PER_WINDOW,
            source,
            Some(text),
            1,
        );
    }

    /// Records `detail` as `kind` from `source` unless that source has used its `limit` for the
    /// current window; what is held back is counted and summarised when the window ends (or
    /// the next record of the source opens a new one).
    fn limited(&mut self, kind: LogKind, limit: u32, source: String, detail: String) {
        self.limited_many(kind, LogLevel::Info, limit, source, Some(detail), 1);
    }

    /// `count` records of `kind` from `source`: the first is `detail` (none: only counted) at
    /// `level`, logged while the window has room; the rest are counted as held back.
    fn limited_many(
        &mut self,
        kind: LogKind,
        level: LogLevel,
        limit: u32,
        source: String,
        detail: Option<String>,
        count: u64,
    ) -> bool {
        let now = self.config.clock.now_ms();
        let table = self.observe.triggers.entry(kind).or_default();
        let key = if table.contains_key(&source) || table.len() < MAX_TRIGGER_SOURCES {
            source
        } else {
            OTHER_SOURCES.to_owned()
        };
        let window = table.entry(key.clone()).or_insert(TriggerWindow {
            start_ms: now,
            logged: 0,
            suppressed: 0,
        });
        let mut summary = 0;
        if elapsed(now, window.start_ms, TRIGGER_WINDOW_MS) {
            summary = std::mem::take(&mut window.suppressed);
            window.start_ms = now;
            window.logged = 0;
        }
        let log_it = detail.is_some() && window.logged < limit;
        if log_it {
            window.logged += 1;
        }
        window.suppressed = window
            .suppressed
            .saturating_add(count.saturating_sub(u64::from(log_it)));
        self.note_suppressed(kind, &key, summary);
        if let (true, Some(detail)) = (log_it, detail) {
            self.record(kind, level, detail, None, Some(key));
        }
        log_it
    }

    /// An Override Controls switch changed: a warning, unless they are flipping too fast (a
    /// remote can send them as fast as it likes, and they must not push everything else out of
    /// the log).
    pub(super) fn log_override(&mut self, message: String) {
        let logged = self.limited_many(
            LogKind::Engine,
            LogLevel::Warn,
            OSC_LOGGED_PER_WINDOW,
            "overrides".to_owned(),
            Some(message.clone()),
            1,
        );
        if logged {
            let level = LogLevel::Warn;
            self.out.send(None, ServerMessage::Log { level, message });
        }
    }

    fn note_suppressed(&mut self, kind: LogKind, source: &str, suppressed: u64) {
        if suppressed > 0 {
            let noun = match kind {
                LogKind::Trigger => "input(s)",
                LogKind::MidiIn | LogKind::MidiOut => "MIDI message(s)",
                LogKind::Engine => "override change(s)",
                _ => "OSC message(s)",
            };
            self.record(
                kind,
                LogLevel::Info,
                format!("{suppressed} more {noun} not logged (too many too fast)"),
                None,
                Some(source.to_owned()),
            );
        }
    }

    /// Summarises and forgets the sources whose window is over.
    fn flush_trigger_windows(&mut self, now: i64) {
        let mut over = Vec::new();
        for (kind, table) in &mut self.observe.triggers {
            table.retain(|source, w| {
                let keep = !elapsed(now, w.start_ms, TRIGGER_WINDOW_MS);
                if !keep {
                    over.push((*kind, source.clone(), w.suppressed));
                }
                keep
            });
        }
        self.observe.triggers.retain(|_, table| !table.is_empty());
        for (kind, source, suppressed) in over {
            self.note_suppressed(kind, &source, suppressed);
        }
    }

    /// Records and broadcasts a message of `kind`: [`Engine::log`] for events with their own
    /// kind (device, document).
    pub(super) fn log_kind(&mut self, kind: LogKind, level: LogLevel, message: String) {
        self.record(kind, level, message.clone(), None, None);
        self.out.send(None, ServerMessage::Log { level, message });
    }

    /// The entries `log_tail` answers with, the records the disk writer lost, and the `seq`
    /// of the newest record.
    pub(super) fn log_tail(&self, max: Option<u32>) -> (Vec<LogEntry>, u64, u64) {
        let max = max.map_or(TAIL_ALL, |m| usize::try_from(m).unwrap_or(TAIL_ALL));
        let (entries, seq) = self.config.show_log.tail_seq(max);
        (entries, self.config.show_log.dropped(), seq)
    }

    /// Once per tick: the crash hook's workspace paths (`paths`: every open doc's show file),
    /// a note when log records were lost, and the `status` message when one is due.
    pub(super) fn observe_tick<'p>(
        &mut self,
        paths: impl Iterator<Item = Option<&'p Path>> + Clone,
    ) {
        // Compared in place: nothing is built on the (usual) tick where nothing changed.
        let same = {
            let mut known = self.observe.paths.iter();
            let mut now = paths.clone();
            loop {
                match (known.next(), now.next()) {
                    (None, None) => break true,
                    (Some(a), Some(b)) if a.as_deref() == b => {}
                    _ => break false,
                }
            }
        };
        if !same {
            let paths: Vec<Option<PathBuf>> = paths.map(|p| p.map(Path::to_path_buf)).collect();
            // The open shows, in open order; untitled ones are left out.
            let named: Vec<String> = paths
                .iter()
                .flatten()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            self.observe.paths = paths;
            self.config
                .show_log
                .set_workspace((!named.is_empty()).then(|| named.join("; ")));
        }
        let now = self.config.clock.now_ms();
        self.flush_trigger_windows(now);
        self.flush_log_push(now);
        let lost = self.config.show_log.dropped();
        if lost > self.observe.seen_log_dropped
            && self
                .observe
                .last_drop_note_ms
                .is_none_or(|at| elapsed(now, at, DROP_NOTE_GAP_MS))
        {
            let more = lost - self.observe.seen_log_dropped;
            self.observe.last_drop_note_ms = Some(now);
            self.log(
                LogLevel::Warn,
                format!(
                    "the show log fell behind the disk: {more} more record(s) not written \
                     ({lost} so far; still available to log_tail)"
                ),
            );
            // The notice is a record too, and a full queue refuses it: count it as seen, or
            // it would be reported again on the next tick, and so on.
            self.observe.seen_log_dropped = self.config.show_log.dropped();
        }
        // Taken out so the counters can borrow `self` while the reporter decides.
        if let Some(mut reporter) = self.observe.status.take() {
            // Counters are gathered only when a status is due: the CPU probe is a syscall or a
            // file read, and the device name a copy.
            let status = reporter.poll(now, &self.status_peek(), || self.status_counters());
            self.observe.status = Some(reporter);
            if let Some(status) = status {
                // The load it carried was the worst since the previous status.
                self.observe.sound.load.take_status_peak();
                let mut message = ServerMessage::Status {
                    status: Box::new(status),
                };
                message.sanitise();
                self.out.send_lossy(None, message);
            }
        }
    }

    /// What decides whether a status is due: atomics and borrowed fields, no copies.
    fn status_peek(&self) -> Peek<'_> {
        let (device_name, device_state) = match self.outputs.primary().backend.device() {
            Some(d) => (Some(d.info().name.as_str()), wire_device_state(d)),
            None => (None, DeviceState::Absent),
        };
        Peek {
            xruns: self.xruns(),
            underrun_frames: self.underrun_frames(),
            disk_healthy: !self.observe.sound.disk_behind,
            device_name,
            device_state,
            outputs: outputs_fingerprint(self.outputs.iter().map(|(_, o)| o.state())),
            network_output_disabled: self.network_disabled(),
            timecode_output_disabled: self.timecode_disabled(),
            midi_overrides: self.midi.overrides,
            timecode_input_disabled: self.timecode_input_disabled,
            network_external_input_disabled: self.network_external_input_disabled,
            network_local_input_disabled: self.network_local_input_disabled,
        }
    }

    /// The fingerprint that decides an early status tells apart the states of up to 16 outputs.
    const _FINGERPRINT_FITS: () = assert!(super::outputs::MAX_OUTPUTS <= 16);

    /// Every open output device, the primary first (`status.outputs`).
    pub(super) fn output_statuses(&self) -> Vec<OutputStatus> {
        self.outputs
            .iter()
            // A primary started with no device is no device until one is found for it.
            .filter(|(_, o)| o.backend.device().is_none_or(|d| d.target().is_some()))
            .map(|(key, o)| {
                let (channels, block_frames, latency_ms) = match o.backend.device() {
                    // Nothing is known of a stream that has never opened: its info holds only
                    // what was asked for.
                    Some(d) if !d.has_opened() => (0, None, None),
                    Some(d) => {
                        let info = d.info();
                        (
                            u32::from(info.channels),
                            info.block_frames,
                            info.monitor.device_latency_seconds().map(|s| s * 1000.0),
                        )
                    }
                    None => (
                        u32::try_from(o.mixer.device_outputs()).unwrap_or(u32::MAX),
                        u32::try_from(self.block).ok(),
                        None,
                    ),
                };
                OutputStatus {
                    name: o.name.clone(),
                    state: o.state(),
                    primary: key == 0,
                    // Each device runs at its own rate (its mixer's).
                    sample_rate: o.mixer.sample_rate(),
                    channels,
                    block_frames,
                    latency_ms,
                }
            })
            .collect()
    }

    fn status_counters(&self) -> Counters {
        let device = match self.outputs.primary().backend.device() {
            Some(d) => {
                let info = d.info();
                DeviceStatus {
                    // None while the engine has had no device to name (started with none).
                    name: d.target().map(|_| info.name.clone()),
                    state: wire_device_state(d),
                    sample_rate: self.rate.get(),
                    block_frames: info.block_frames,
                    channels: u32::from(info.channels),
                    latency_ms: info.monitor.device_latency_seconds().map(|s| s * 1000.0),
                }
            }
            None => DeviceStatus {
                name: None,
                state: DeviceState::Absent,
                sample_rate: self.rate.get(),
                block_frames: u32::try_from(self.block).ok(),
                channels: u32::try_from(self.outputs.primary().mixer.device_outputs())
                    .unwrap_or(u32::MAX),
                latency_ms: None,
            },
        };
        Counters {
            xruns: self.xruns(),
            underrun_frames: self.underrun_frames(),
            disk_healthy: !self.observe.sound.disk_behind,
            streams: u32::try_from(self.streamer.open_streams()).unwrap_or(u32::MAX),
            log_dropped: self.config.show_log.dropped(),
            log_seq: self.config.show_log.seq(),
            network_output_disabled: self.network_disabled(),
            timecode_output_disabled: self.timecode_disabled(),
            midi_overrides: self.midi.overrides,
            timecode_input_disabled: self.timecode_input_disabled,
            network_external_input_disabled: self.network_external_input_disabled,
            network_local_input_disabled: self.network_local_input_disabled,
            device,
            outputs: self.output_statuses(),
            cpu_seconds: (self.config.cpu_probe)(),
            // Worst callback since the previous status, as the health check read it each tick.
            // Offline there is no audio callback to time.
            engine_load: self.observe.sound.load.status_peak(),
        }
    }

    /// Once per tick: each output device's dropouts, the disk's health and the engine load,
    /// logged as they begin, go on (at most once per ten seconds, with a count) and end.
    /// Returns whether a workspace warning came or went.
    pub(super) fn sound_health(&mut self) -> bool {
        let now = self.config.clock.now_ms();
        let mut changed = false;
        let mut lines: Vec<(LogKind, LogLevel, String)> = Vec::new();
        let sound = &mut self.observe.sound;
        for (key, o) in self.outputs.iter() {
            let xruns = o.mixer.xruns();
            let watch = sound
                .dropouts
                .entry(key)
                .or_insert_with(|| Dropouts::new(xruns));
            let Some(change) = watch.update(now, xruns) else {
                continue;
            };
            changed = true;
            let name = &o.name;
            let (level, message) = match change {
                DropoutChange::Raised { count } => (
                    LogLevel::Warn,
                    format!(
                        "audio device \"{name}\" dropped out {count} time(s): gaps in its sound"
                    ),
                ),
                DropoutChange::More { more, count } => (
                    LogLevel::Warn,
                    format!(
                        "audio device \"{name}\" dropped out {more} more time(s) ({count} since the \
                         dropouts began)"
                    ),
                ),
                DropoutChange::Cleared { count } => (
                    LogLevel::Info,
                    format!("audio device \"{name}\": no dropouts for 10 s ({count} in all)"),
                ),
            };
            lines.push((LogKind::Device, level, message));
        }
        let underruns: u64 = self
            .outputs
            .iter()
            .map(|(_, o)| o.mixer.underrun_frames())
            .sum();
        let behind = !sound.disk.update(now, underruns);
        if behind != sound.disk_behind {
            sound.disk_behind = behind;
            changed = true;
            lines.push(if behind {
                (
                    LogKind::Engine,
                    LogLevel::Warn,
                    "disk reads are falling behind: cues streaming from disk drop out and play \
                     late"
                        .to_owned(),
                )
            } else {
                (
                    LogKind::Engine,
                    LogLevel::Info,
                    "disk reads keep up again: no underrun for 10 s".to_owned(),
                )
            });
        }
        let shapeless: u64 = self
            .outputs
            .iter()
            .map(|(_, o)| o.mixer.shapeless_ramps())
            .sum();
        if shapeless > sound.shapeless {
            lines.push((
                LogKind::Engine,
                LogLevel::Warn,
                format!(
                    "{} Fade cue ramp(s) moved evenly instead of on their curve: too many \
                     different Fade curves on one cue at once",
                    shapeless - sound.shapeless
                ),
            ));
            sound.shapeless = shapeless;
        }
        // The callback's worst load since the previous tick; this is the meter's only reader.
        let load = self
            .outputs
            .iter()
            .filter_map(|(_, o)| o.backend.device())
            .filter_map(|d| d.info().monitor.take_engine_load())
            .filter(|l| l.is_finite())
            .reduce(f64::max);
        if let Some(high) = sound.load.update(now, load) {
            let more = if high.crossings > 1 {
                format!(" ({} times since the last notice)", high.crossings)
            } else {
                String::new()
            };
            lines.push((
                LogKind::Engine,
                LogLevel::Warn,
                format!(
                    "audio engine load reached {:.0}% of the block time{more}: dropouts are near",
                    high.peak * 100.0
                ),
            ));
        }
        for (kind, level, message) in lines {
            self.log_kind(kind, level, message);
        }
        changed
    }

    /// Xruns of every output device's mixer.
    fn xruns(&self) -> u64 {
        self.outputs.iter().map(|(_, o)| o.mixer.xruns()).sum()
    }

    /// Voice underruns of every output device's mixer.
    fn underrun_frames(&self) -> u64 {
        self.outputs
            .iter()
            .map(|(_, o)| o.mixer.underrun_frames())
            .sum()
    }
}

/// Why a cart's cues stay unloaded.
const NO_CART_ROOM: &str =
    "to leave the open shows room for what they start; they start all the same";

impl DocCx<'_> {
    pub(super) fn record(
        &mut self,
        kind: LogKind,
        level: LogLevel,
        message: String,
        cue: Option<CueId>,
        source: Option<String>,
    ) {
        let message = self.tagged(message);
        self.eng.record(kind, level, message, cue, source);
    }

    /// [`Self::record`], of time `now`: a stop of thousands makes a record of each cue, and all
    /// that one call changed carries one time.
    fn record_at(
        &mut self,
        now: i64,
        kind: LogKind,
        level: LogLevel,
        message: String,
        cue: Option<CueId>,
    ) {
        let message = self.tagged(message);
        self.eng.record_at(now, kind, level, message, cue, None);
    }

    pub(super) fn log_kind(&mut self, kind: LogKind, level: LogLevel, message: String) {
        let message = self.tagged(message);
        self.eng.log_kind(kind, level, message);
    }

    /// [`Engine::observe_midi_warning`], naming this workspace when several are open.
    pub(super) fn observe_midi_warning(&mut self, source: String, text: String) {
        let text = self.tagged(text);
        self.eng.observe_midi_warning(source, text);
    }

    /// A doc's log line names its workspace while more than one is open (the show log and the
    /// crash report mix every doc's lines); with one doc open it is as before.
    pub(super) fn tagged(&self, message: String) -> String {
        if self.eng.open_docs <= 1 {
            return message;
        }
        let name = if self.doc.model.ws().name.is_empty() {
            format!("workspace {}", self.doc.id)
        } else {
            self.doc.model.ws().name.clone()
        };
        format!("[{name}] {message}")
    }

    /// `cue 5 "Storm"`, for log lines.
    /// The extra lines of the machine's log level (an app preference): from level 1 every voice
    /// start and stop, from level 2 also pauses, resumes and seeks, from level 3 also loads.
    /// Level 0 adds nothing, so the log stays as small as it was.
    pub(super) fn log_playback(&mut self, actions: &[openlab_core::Action]) {
        use openlab_core::Action;
        let level = self.eng.config.machine.log_level;
        if level == 0 {
            return;
        }
        for action in actions {
            let (action, how) = match action {
                Action::Audition { action, .. } => (&**action, "audition of "),
                action => (action, ""),
            };
            let (cue, what, needs) = match action {
                Action::StartVoice { cue, at, .. } => {
                    (*cue, format!("starts playing at sample {at}"), 1)
                }
                Action::StopVoice { cue, at, .. } => (*cue, format!("stops at sample {at}"), 1),
                Action::PauseVoice { cue, at, .. } => (*cue, format!("pauses at sample {at}"), 2),
                Action::ResumeVoice { cue, at, .. } => (*cue, format!("resumes at sample {at}"), 2),
                Action::SeekVoice { cue, at, .. } => (*cue, format!("seeks at sample {at}"), 2),
                Action::LoadVoice { cue, .. } => (*cue, "loads".to_owned(), 3),
                _ => continue,
            };
            if level >= needs {
                let label = self.cue_label(cue);
                self.log(LogLevel::Debug, format!("playback: {how}{label} {what}"));
            }
        }
    }

    pub(super) fn cue_label(&self, id: CueId) -> String {
        match self.doc.cue(id) {
            Some(cue) => cue_label_of(cue),
            None => format!("cue {id}"),
        }
    }

    /// A transport action is about to be carried out: GO with the cue it starts, anything else
    /// with the cue it names. Described from the action's wire form, so a new action is logged
    /// without a change here.
    pub(super) fn observe_transport(&mut self, action: &TransportAction) {
        if let TransportAction::StartList { list }
        | TransportAction::Go {
            list,
            audition: false,
        }
        | TransportAction::GoFrom {
            list,
            audition: false,
            ..
        } = action
        {
            self.missed_time_made_up(Missed::List(*list));
        }
        let value = serde_json::to_value(action).unwrap_or_default();
        let name = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("transport")
            .to_owned();
        let named: Option<CueId> = value
            .get("cue")
            .and_then(|c| serde_json::from_value(c.clone()).ok());
        if name == "go" {
            let at = value
                .get("list")
                .and_then(|l| serde_json::from_value::<CueListId>(l.clone()).ok())
                .and_then(|list| self.doc.model.engine().playhead(list));
            // One that waits its turn acts on the cue that stands by then.
            let waits = self.doc.model.engine().is_behind();
            let message = match at {
                _ if waits => "GO, after what is still starting".to_owned(),
                Some(cue) => format!("GO: {}", self.cue_label(cue)),
                None => "GO: nothing at the playhead".to_owned(),
            };
            let at = at.filter(|_| !waits);
            self.record(LogKind::Go, LogLevel::Info, message, at, None);
        } else if let TransportAction::StartList { list } = action {
            self.observe_list_start(*list);
        } else {
            let message = match named {
                Some(cue) => format!("{name}: {}", self.cue_label(cue)),
                None => name,
            };
            self.record(LogKind::Transport, LogLevel::Info, message, named, None);
        }
    }

    /// A cue list or cart is about to be started itself: what will come of it.
    fn observe_list_start(&mut self, list: CueListId) {
        let label = self.list_label(list);
        let found = (self.doc.model.ws().cue_lists.iter()).find(|l| l.id == list);
        let (armed, cart) = found.map_or((true, false), |l| (l.settings.armed, l.is_cart()));
        let at = self.doc.model.engine().playhead(list);
        let waits = self.doc.model.engine().is_behind();
        let (level, message) = match at {
            _ if waits => (
                LogLevel::Info,
                format!("{label} is started, after what is still starting"),
            ),
            _ if !armed => (
                LogLevel::Warn,
                format!("{label} is disarmed; it does not start"),
            ),
            _ if cart => (LogLevel::Info, format!("{label} is started: its cues load")),
            Some(cue) => (
                LogLevel::Info,
                format!("GO on {label}: {}", self.cue_label(cue)),
            ),
            None => (
                LogLevel::Warn,
                format!("GO on {label}: nothing at the playhead"),
            ),
        };
        self.record(
            LogKind::Go,
            level,
            message,
            at.filter(|_| armed && !waits),
            None,
        );
    }

    /// What cues of the last call did to the lists they start or load.
    pub(super) fn observe_list_acts(&mut self) {
        for act in self.doc.model.engine().list_acts().to_vec() {
            // A GO there by a cue makes up for the list's time of day, as any other start of it, also
            // when what it started is over at once or the cue standing by is skipped; an audition does not.
            if let ListActCame::Go {
                audition: false, ..
            }
            | ListActCame::Skipped {
                audition: false, ..
            } = act.came
            {
                self.missed_time_made_up(Missed::List(act.list));
            }
            let (by, label) = (self.cue_label(act.by), self.list_label(act.list));
            let (level, came, cue) = match act.came {
                ListActCame::Go { cue, .. } => (
                    LogLevel::Info,
                    format!("GO on {label}: {}", self.cue_label(cue)),
                    Some(cue),
                ),
                ListActCame::Skipped { cue, .. } => (
                    LogLevel::Info,
                    format!(
                        "{label} stood on {}, which is disarmed and skipped; nothing starts",
                        self.cue_label(cue)
                    ),
                    Some(cue),
                ),
                ListActCame::NothingStandingBy => (
                    LogLevel::Warn,
                    format!("nothing stands by in {label}"),
                    None,
                ),
                ListActCame::Disarmed => (
                    LogLevel::Warn,
                    format!("{label} is disarmed; it does not start"),
                    None,
                ),
                ListActCame::SecondTrigger => (
                    LogLevel::Info,
                    format!("{label} was playing: its second trigger, and no GO"),
                    None,
                ),
                ListActCame::CartLoaded { left: 0 } => {
                    (LogLevel::Info, format!("the cues of {label} load"), None)
                }
                ListActCame::CartLoaded { left } => (
                    LogLevel::Warn,
                    format!("{label}: {left} of its cues were not loaded, {NO_CART_ROOM}"),
                    None,
                ),
            };
            self.record(LogKind::Go, level, format!("{by}: {came}"), cue, None);
        }
    }

    /// Says so when the cart started in the last call left cues of it unloaded.
    pub(super) fn observe_cart_load(&mut self) {
        if let Some((list, left)) = self.doc.model.engine().cart_cues_not_loaded() {
            let message = format!(
                "{}: {left} of its cues were not loaded, {NO_CART_ROOM}",
                self.list_label(list)
            );
            self.record(LogKind::Transport, LogLevel::Warn, message, None, None);
        }
    }

    /// The list or cart as the log names it.
    pub(super) fn list_label(&self, id: CueListId) -> String {
        match (self.doc.model.ws().cue_lists.iter()).find(|l| l.id == id) {
            Some(l) => format!(
                "{} \"{}\"",
                if l.is_cart() { "cart" } else { "cue list" },
                l.name
            ),
            None => format!("cue list {id}"),
        }
    }

    /// Cue state changes and warnings the engine produced: starts, stops and failures.
    pub(super) fn observe_changes(&mut self, changes: &[RuntimeChange]) {
        use WireCueState::{Broken, Fading, Idle, Loaded, Paused, PostWaiting};
        use WireCueState::{PreWaiting, Running, Stopping};
        let now = self.eng.config.clock.now_ms();
        for change in changes {
            match change {
                RuntimeChange::CueState {
                    cue, state, reason, ..
                } => {
                    let at = (self.doc.id, *cue);
                    let states = &mut self.eng.observe.states;
                    let before = if *state == Idle {
                        states.remove(&at)
                    } else {
                        states.insert(at, (*state, *state == Broken && reason.is_some()))
                    };
                    let (before, had_failed) = (before.map(|b| b.0), before.is_some_and(|b| b.1));
                    match (*state, before) {
                        // Static problems break a cue without a reason; those are not run-time
                        // failures and arrive as `problems`. A cue broken by one of those can
                        // still have played, and fail.
                        (Broken, _) if reason.is_some() && !had_failed => {
                            if let Some(reason) = reason {
                                let why = serde_json::to_value(reason)
                                    .ok()
                                    .and_then(|v| v.as_str().map(str::to_owned))
                                    .unwrap_or_default();
                                let label = self.cue_label(*cue);
                                self.record_at(
                                    now,
                                    LogKind::CueFail,
                                    LogLevel::Error,
                                    format!("{label} failed: {why}"),
                                    Some(*cue),
                                );
                            }
                        }
                        (PreWaiting | Running, None | Some(Idle | Loaded | Broken)) => {
                            let engine = self.doc.model.engine();
                            // An audition makes up for nothing.
                            if !engine.is_auditioning(*cue) || engine.state(*cue).is_active() {
                                self.missed_time_made_up(Missed::Cue(*cue));
                            }
                            let label = self.cue_label(*cue);
                            let message = label + " started";
                            self.record_at(
                                now,
                                LogKind::CueStart,
                                LogLevel::Info,
                                message,
                                Some(*cue),
                            );
                        }
                        // A cue shown broken at rest (a problem that lets it play, or one it got
                        // while it ran; a group, for a cue inside it) ends as broken.
                        (
                            Idle | Broken,
                            Some(PreWaiting | Running | Paused | PostWaiting | Fading | Stopping),
                        ) => {
                            let label = self.cue_label(*cue);
                            let message = label + " stopped";
                            self.record_at(
                                now,
                                LogKind::CueStop,
                                LogLevel::Info,
                                message,
                                Some(*cue),
                            );
                        }
                        _ => {}
                    }
                }
                RuntimeChange::Warning { warning } => {
                    let value = serde_json::to_value(warning).unwrap_or_default();
                    let cue: Option<CueId> = value
                        .get("cue")
                        .and_then(|c| serde_json::from_value(c.clone()).ok());
                    let text = value.to_string();
                    // A Fade or Devamp of a cue that is not running does nothing, as in QLab,
                    // and the app lists no warning for it: not a fault.
                    let level = match warning {
                        openlab_core::protocol::WireWarning::TargetNotRunning { .. } => {
                            LogLevel::Info
                        }
                        _ => LogLevel::Warn,
                    };
                    // A broken cue that was asked to start reads as a sentence naming the cue, not as the
                    // wire record with its internal id.
                    let message = match (warning, cue) {
                        (openlab_core::protocol::WireWarning::CueBroken { .. }, Some(id)) => {
                            format!("{} is broken and was not started", self.cue_label(id))
                        }
                        _ => format!("warning {text}"),
                    };
                    self.record_at(now, LogKind::Engine, level, message, cue);
                }
                _ => {}
            }
        }
    }
}

impl Control {
    /// The show log, for tests and the host.
    pub fn show_log(&self) -> &crate::diag::ShowLog {
        &self.eng.config.show_log
    }
}

fn wire_device_state(d: &super::devices::Device) -> DeviceState {
    if d.unrecoverable().is_some() {
        DeviceState::Failed
    } else if !d.has_opened() {
        // Started with no device and none has played yet: nothing was lost.
        DeviceState::Absent
    } else if d.is_down() {
        DeviceState::Lost
    } else {
        DeviceState::Ok
    }
}

/// How a log line names a cue: its number and the name shown for it (its own or its file's), the one
/// it has when it has only one, or its type when it has neither.
pub(super) fn cue_label_of(cue: &Cue) -> String {
    let name = cue.display_name();
    let number = cue.number.as_deref().filter(|n| !n.is_empty());
    if number.is_none() && name.is_empty() {
        return format!(
            "{} cue with no number or name",
            cue.kind.type_name().replace('_', " ")
        );
    }
    // In one piece, with room for what the caller says of it: a stop of thousands makes one for each.
    let mut label = String::with_capacity(name.len() + number.map_or(0, str::len) + 24);
    label.push_str("cue");
    if let Some(number) = number {
        label.push(' ');
        label.push_str(number);
    }
    if !name.is_empty() {
        label.push_str(" \"");
        label.push_str(&name);
        label.push('"');
    }
    label
}
