// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

//! Helpers for the control-loop tests: small workspaces, WAV files, and an offline show at
//! 8 kHz in 64-frame blocks (sample counts stay small and exact).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, PoisonError};

use openlab_audio::MixerConfig;
use openlab_core::protocol::{
    ClientMessage, Outcome, RuntimeChange, ServerMessage, TransportAction, WireBrokenReason,
    WireCueState, WireWarning, decode_server, encode_server,
};
use openlab_core::{
    ContinueMode, Crosspoint, Cue, CueColor, CueId, CueKind, CueLevels, CueList, CueListId,
    CueOutput, DeviceInfo, FadeCurve, FadeSpec, MachineSettings, MediaRef, OutputPatch, PatchId,
    PatchMapping, PatchOutput, PlayCount, SecondTrigger, SliceMarker, TransportHotkeys, Triggers,
    Workspace, WorkspaceId, WorkspaceSettings,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::watch::WatchMode;
use openlab_engine::control::{ControlConfig, EpochClock};
use uuid::Uuid;

pub mod device;
#[path = "../../../audio/tests/common/media.rs"]
pub mod media;
pub mod process;
#[path = "../../../audio/tests/common/spin.rs"]
pub mod spin;

pub const RATE: u32 = 8000;
pub const BLOCK: u64 = 64;

pub fn id(n: u128) -> CueId {
    CueId(Uuid::from_u128(n))
}

pub fn list_id() -> CueListId {
    CueListId(Uuid::from_u128(900))
}

pub fn patch_id() -> PatchId {
    PatchId(Uuid::from_u128(901))
}

/// Seconds for `frames` at [`RATE`].
pub fn secs(frames: u64) -> f64 {
    frames as f64 / f64::from(RATE)
}

pub fn cue(n: u128, kind: CueKind) -> Cue {
    Cue {
        id: id(n),
        number: Some(n.to_string()),
        name: format!("cue {n}"),
        notes: String::new(),
        notes_runs: Vec::new(),
        color: CueColor::None,
        second_color: CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait: 0.0,
        post_wait: 0.0,
        continue_mode: ContinueMode::DoNotContinue,
        triggers: Triggers {
            midi: Default::default(),
            hotkey: None,
            hotkey_enabled: true,
            wall_clock: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: openlab_core::FadeAndStopOthers::default(),
        duck_others: openlab_core::DuckOthers::default(),
        cart_position: None,
        kind,
    }
}

/// A mono audio cue on `path`, routed to cue output `out` only, all levels 0 dB.
pub fn audio(n: u128, path: &Path, out: u32) -> Cue {
    cue(
        n,
        CueKind::Audio {
            fade_shape: None,
            media: Some(MediaRef::new(path.to_str().unwrap())),
            patch: patch_id(),
            start_time: 0.0,
            end_time: None,
            fade_in: FadeSpec {
                duration: 0.0,
                curve: FadeCurve::Linear,
            },
            fade_out: FadeSpec {
                duration: 0.0,
                curve: FadeCurve::Linear,
            },
            slices: vec![],
            last_slice_play_count: 1.into(),
            levels: Box::new(CueLevels {
                master_db: 0.0,
                outputs: vec![
                    CueOutput {
                        db: 0.0,
                        mute: false,
                    };
                    2
                ],
                crosspoints: vec![Crosspoint {
                    input: 0,
                    output: out,
                    db: 0.0,
                    mute: false,
                }],
                gangs: vec![],
                input_db: vec![],
                trim_db: 0.0,
                output_trim_db: vec![],
            }),
            preload: false,
            rate: 1.0,
            preserve_pitch: false,
            effects: Default::default(),
        },
    )
}

/// Sets an audio cue's slice markers; a count is a stored number (0: until devamped).
pub fn with_slices(c: Cue, markers: &[(f64, u32)], last: u32) -> Cue {
    let markers: Vec<(f64, PlayCount)> = markers.iter().map(|&(t, n)| (t, n.into())).collect();
    with_counts(c, &markers, last.into())
}

/// Sets an audio cue's slice markers and how each slice plays.
pub fn with_counts(mut c: Cue, markers: &[(f64, PlayCount)], last: PlayCount) -> Cue {
    if let CueKind::Audio {
        slices,
        last_slice_play_count,
        ..
    } = &mut c.kind
    {
        *slices = markers
            .iter()
            .map(|&(time, play_count)| SliceMarker { time, play_count })
            .collect();
        *last_slice_play_count = last;
    }
    c
}

/// An effect as a show file has it: its id in the cue, its kind and the parameters that differ
/// from their defaults (nested as in the file).
pub fn effect(n: u128, kind: &str, params: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "id": Uuid::from_u128(n), "kind": kind, "params": params })
}

/// A delay that adds one echo as loud as the sound, `frames` later (at [`RATE`]); `feedback` in
/// per cent for more of them.
pub fn echo(n: u128, frames: u64, feedback: f64) -> serde_json::Value {
    let time = secs(frames) * 1000.0;
    let params = serde_json::json!({
        "time": time, "feedback": feedback, "high_cut": 20_000.0, "mix": 50.0
    });
    effect(n, "delay", params)
}

/// An equaliser that only changes the level, by `db`.
pub fn trim(n: u128, db: f64) -> serde_json::Value {
    effect(n, "eq", serde_json::json!({ "output": db }))
}

/// `c` with these effects ([`effect`]).
pub fn with_effects(mut c: Cue, list: &[serde_json::Value]) -> Cue {
    let list = serde_json::from_value(serde_json::json!(list)).unwrap();
    match &mut c.kind {
        CueKind::Audio { effects, .. } | CueKind::Mic { effects, .. } => *effects = list,
        CueKind::Fade { effects, .. } => **effects = list,
        other => panic!("no effects: {other:?}"),
    }
    c
}

/// Edits the effects of cue `n` as a client does (`edit_effects`); the edit must be accepted.
pub fn edit_effects(s: &mut OfflineShow, n: u128, edit: serde_json::Value) {
    let command = serde_json::json!({
        "type": "set_cue_property", "id": id(n),
        "property": { "type": "edit_effects", "edit": edit },
    });
    let message = ClientMessage::Command {
        id: s.request_id(),
        command: Box::new(serde_json::from_value(command).unwrap()),
        coalesce: None,
    };
    let replies = s.send(message);
    let ok = |m: &ServerMessage| {
        let outcome = |o: &Outcome| matches!(o, Outcome::Ok(_));
        matches!(m, ServerMessage::Result { outcome: o, .. } if outcome(o))
    };
    assert!(replies.iter().any(ok), "{replies:?}");
}

/// Whether `cue`'s row shows that its effects still sound, each time that changed.
pub fn tail_marks(msgs: &[ServerMessage], cue: CueId) -> Vec<bool> {
    let mut marks: Vec<bool> = changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::CueState {
                cue: c, tailing, ..
            } if c == cue => Some(tailing),
            _ => None,
        })
        .collect();
    marks.dedup();
    marks
}

/// The codes of the notices about `cue`.
pub fn notices(msgs: &[ServerMessage], cue: CueId) -> Vec<String> {
    (warnings(msgs).into_iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, cue: c, .. } if c == Some(cue) => Some(code),
            _ => None,
        })
        .collect()
}

/// The largest step from one sample to the next.
pub fn largest_step(x: &[f32]) -> f32 {
    let next = x.iter().skip(1);
    x.iter()
        .zip(next)
        .fold(0.0, |most, (a, b)| most.max((b - a).abs()))
}

/// Every sample of `x` is `want`, give or take `by`.
#[track_caller]
pub fn assert_level(x: &[f32], want: f32, by: f32, what: &str) {
    assert!(!x.is_empty(), "{what}: nothing");
    let off = x.iter().enumerate().find(|(_, v)| (*v - want).abs() > by);
    if let Some((k, got)) = off {
        panic!("{what}: {got} at {k} of {}, not {want}", x.len());
    }
}

pub fn workspace(cues: Vec<Cue>) -> Workspace {
    Workspace {
        midi_patches: Vec::new(),
        input_patches: Vec::new(),
        id: WorkspaceId(Uuid::from_u128(1)),
        name: "test".into(),
        settings: WorkspaceSettings {
            midi_controls: Default::default(),
            log_midi_in: false,
            log_midi_out: false,
            audition: openlab_core::AuditionOutputs::default(),
            min_go_interval: 0.0,
            panic_duration: 0.1,
            osc_access: openlab_core::OscAccess::default(),
            output_max_db: 12.0,
            output_min_db: -60.0,
            hotkeys: TransportHotkeys::default(),
            osc_controls: Default::default(),
            auto_number_increment: 1.0,
            new_cues_auto_load: false,
            auto_number_new_cues: true,
            lock_playhead: true,
            go_needs_key_up: false,
            autosave: true,
            backup_automatically: true,
            backup_before_saving: true,
            rotate_backups: true,
            osc_port: 53000,
            osc_text_port: 53535,
            active_cues_newest_top: false,
            osc_enabled: true,
            copy_media_on_add: true,
            log_osc_in: false,
            log_osc_out: false,
            cue_list_row_size: Default::default(),
            cart_tile_size: Default::default(),
            toolbox_order: Vec::new(),
            open_cue: None,
            open_cue_on: false,
            close_cue: None,
            close_cue_on: false,
            cue_templates: Default::default(),
        },
        patches: vec![OutputPatch {
            crosspoints: Vec::new(),
            device_outputs: Vec::new(),
            id: patch_id(),
            name: "Main".into(),
            master_db: 0.0,
            outputs: vec![
                PatchOutput {
                    name: String::new(),
                    level_db: 0.0,
                    mute: false,
                    polarity_inverted: false,
                    chain: Default::default(),
                };
                2
            ],
        }],
        network_patches: vec![],
        routes: Vec::new(),
        stages: Vec::new(),
        show_mode: false,
        cue_lists: vec![CueList {
            number: None,
            id: list_id(),
            name: "Main".into(),
            cues,
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        }],
    }
}

pub fn mixer_config() -> MixerConfig {
    mixer_config_at(RATE, BLOCK)
}

/// [`mixer_config`] at another device rate and block size.
pub fn mixer_config_at(rate: u32, block: u64) -> MixerConfig {
    MixerConfig {
        sample_rate: rate,
        output_channels: 2,
        cue_outputs: openlab_audio::MAX_CUE_OUTPUTS,
        max_block_frames: block as usize,
        max_voices: 64,
        max_voice_channels: 8,
        patches: 2,
        lookahead_ms: 500,
    }
}

/// Patch mapped to the offline device's two outputs.
pub fn config(ws: &Workspace) -> ControlConfig {
    config_at(ws, RATE, BLOCK)
}

/// [`config`] at another device rate and block size.
pub fn config_at(ws: &Workspace, rate: u32, block: u64) -> ControlConfig {
    let mut c = ControlConfig::new(rate, block);
    c.seed = 7;
    // No watch thread: a test runs passes itself (`OfflineShow::watch_pass`).
    c.watch.mode = WatchMode::Manual;
    c.devices = vec![DeviceInfo {
        name: "Offline".into(),
        output_channels: 2,
    }];
    let mut machine = MachineSettings::default();
    machine
        .set_patch_mapping(
            ws.id,
            patch_id(),
            PatchMapping {
                device: "Offline".into(),
                channels: vec![0, 1],
                system: false,
            },
        )
        .unwrap();
    c.machine = machine;
    c.mixer_patches = 2;
    c
}

/// An offline show of `ws` with every probe answered.
pub fn show(ws: Workspace) -> OfflineShow {
    let c = config(&ws);
    show_with(ws, c)
}

pub fn show_with(ws: Workspace, config: ControlConfig) -> OfflineShow {
    let mut s = OfflineShow::new(ws, mixer_config(), config).unwrap();
    s.settle_media();
    s
}

/// [`show`] on an offline device at `rate` Hz in blocks of `block` frames.
pub fn show_at(ws: Workspace, rate: u32, block: u64) -> OfflineShow {
    let c = config_at(&ws, rate, block);
    let mut s = OfflineShow::new(ws, mixer_config_at(rate, block), c).unwrap();
    s.settle_media();
    s
}

/// Runs `edit` (a path that changes the first doc's workspace) and checks that doc's cue engine
/// followed the change as a signalled one, in every build: its whole-model passes ran again
/// (`model_syncs` counts only follow-ups of a signal) and no change went unsignalled. Nothing in
/// the control loop signals an edit by hand any more: the signal is the workspace's write
/// guard's.
pub fn assert_engine_follows<R>(
    s: &mut OfflineShow,
    edit: impl FnOnce(&mut OfflineShow) -> R,
) -> R {
    let syncs = s.control().engine().model_syncs();
    let unsignalled = s.control().engine().unsignalled_model_changes();
    let out = edit(s);
    // The engine follows a signal on its next call (an edit's own tick, or this one: a
    // transport action that changes nothing here).
    s.transport(TransportAction::ResumeAll);
    let engine = s.control().engine();
    assert!(
        engine.model_syncs() > syncs,
        "the cue engine was not told of the edit"
    );
    assert_eq!(engine.unsignalled_model_changes(), unsignalled);
    out
}

pub fn go(s: &mut OfflineShow) -> u64 {
    let at = s.now();
    s.transport(TransportAction::Go {
        list: list_id(),
        audition: false,
    });
    at
}

pub fn start(s: &mut OfflineShow, n: u128) -> u64 {
    let at = s.now();
    s.transport(TransportAction::Start {
        cue: id(n),
        audition: false,
    });
    at
}

/// Points cue `n` at the file `media` (a relink, also while it plays); the edit must be
/// accepted.
pub fn set_media(s: &mut OfflineShow, n: u128, media: &str) {
    let rid = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(n),
            property: openlab_core::CueProperty::Media {
                value: Some(MediaRef::new(media)),
            },
        }),
        coalesce: None,
    });
    let ok = replies.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )
    });
    assert!(ok, "{replies:?}");
}

/// Writes a mono 32-bit float WAV at [`RATE`] to a fresh file.
pub fn wav(samples: &[f32]) -> PathBuf {
    let data_len = samples.len() * 4;
    let mut v = Vec::with_capacity(44 + data_len);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&3u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&RATE.to_le_bytes());
    v.extend_from_slice(&(RATE * 4).to_le_bytes());
    v.extend_from_slice(&4u16.to_le_bytes());
    v.extend_from_slice(&32u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(data_len as u32).to_le_bytes());
    for x in samples {
        v.extend_from_slice(&x.to_le_bytes());
    }
    file("wav", &v)
}

/// Rewrites `path` (a [`wav`] file) as if made at another rate, as a file changed after its
/// probe: its stream refuses it at its open (`Changed`), before any frame plays.
pub fn changed_rate(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    let (rate, per_second) = bytes.get_mut(24..32).unwrap().split_at_mut(4);
    rate.copy_from_slice(&(RATE * 2).to_le_bytes());
    per_second.copy_from_slice(&(RATE * 8).to_le_bytes());
    std::fs::write(path, bytes).unwrap();
}

/// Writes `bytes` to a fresh file (tests run in parallel and must never share one). The file
/// is created, never opened: whatever is in the way (a pipe nobody reads would block the write
/// for ever) fails the test at once instead.
pub fn file(ext: &str, bytes: &[u8]) -> PathBuf {
    let p = fresh_path(ext);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&p)
        .unwrap();
    std::io::Write::write_all(&mut f, bytes).unwrap();
    p
}

/// A path nothing exists at, in a folder of this process's own.
pub fn fresh_path(ext: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    process_dir().join(format!("{n}.{ext}"))
}

/// Created new for this process. A folder named after the pid alone outlives the run (the target
/// dir is never cleaned), and pids are reused: a later process with the same pid found the old
/// run's files at its "fresh" paths, a named pipe among them, and blocked for ever writing one.
fn process_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // Cargo makes it when it builds the tests, not when it runs them: it may since be gone.
        std::fs::create_dir_all(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let dir = tempfile::Builder::new()
            .prefix(&format!("control-{}-", std::process::id()))
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap()
            .keep();
        prune_old_process_dirs(&dir, "control-");
        dir
    })
}

/// Removes earlier runs' folders named `prefix...` (each run keeps its own, and they add up).
/// Only folders untouched for an hour go: a test process running alongside this one is younger.
/// Best effort; nothing here fails a test.
pub fn prune_old_process_dirs(own: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let hour = std::time::Duration::from_secs(3600);
    for entry in entries.flatten() {
        let path = entry.path();
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(prefix));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > hour);
        if named && old && path != own && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// `frames` samples of `value`.
pub fn dc(frames: usize, value: f32) -> Vec<f32> {
    vec![value; frames]
}

/// A ramp whose every sample is distinct: sample `i` is `(i + 1) / 2^20`.
pub fn ramp(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| (i + 1) as f32 / 1_048_576.0).collect()
}

pub fn first_nonzero(x: &[f32]) -> Option<usize> {
    x.iter().position(|&v| v != 0.0)
}

pub fn last_nonzero(x: &[f32]) -> Option<usize> {
    x.iter().rposition(|&v| v != 0.0)
}

/// Every runtime change broadcast in `msgs`, in order; checks each message encodes and decodes.
pub fn changes(msgs: &[ServerMessage]) -> Vec<RuntimeChange> {
    msgs.iter()
        .inspect(|m| check_wire(m))
        .filter_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => Some(changes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The states `cue` went through.
pub fn states(msgs: &[ServerMessage], cue: CueId) -> Vec<(WireCueState, Option<WireBrokenReason>)> {
    changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::CueState {
                cue: c,
                state,
                reason,
                ..
            } if c == cue => Some((state, reason)),
            _ => None,
        })
        .collect()
}

pub fn warnings(msgs: &[ServerMessage]) -> Vec<WireWarning> {
    changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::Warning { warning } => Some(warning),
            _ => None,
        })
        .collect()
}

/// A message the engine sends must encode, and decode back to itself.
pub fn check_wire(m: &ServerMessage) {
    let text = encode_server(m).unwrap();
    assert_eq!(&decode_server(&text).unwrap(), m, "{text}");
}

/// Steps until `cue` is idle (at most `limit` frames); returns the sample it was seen idle.
pub fn run_until_idle(s: &mut OfflineShow, cue: CueId, limit: u64) -> u64 {
    let until = s.rendered() + limit;
    while s.rendered() < until {
        if s.control().engine().state(cue) == openlab_core::CueState::Idle {
            return s.rendered();
        }
        s.step();
    }
    panic!("cue {cue} still {:?}", s.control().engine().state(cue));
}

static GATED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
static PROBED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
// One condvar per mutex: macOS pthreads refuse a condvar used with two mutexes.
static GATE_CHANGED: std::sync::Condvar = std::sync::Condvar::new();
static PROBED_CHANGED: std::sync::Condvar = std::sync::Condvar::new();

/// A probe that records each file it is asked for and blocks while the file is gated (a stalled
/// volume), then probes it for real.
pub fn gated_probe(path: &Path) -> Result<openlab_audio::Probed, openlab_audio::MediaError> {
    PROBED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(path.to_path_buf());
    PROBED_CHANGED.notify_all();
    let mut gated = GATED.lock().unwrap_or_else(PoisonError::into_inner);
    while gated.iter().any(|g| g == path) {
        gated = GATE_CHANGED
            .wait(gated)
            .unwrap_or_else(PoisonError::into_inner);
    }
    drop(gated);
    openlab_audio::probe(path)
}

/// A disk-stream open (`StreamerConfig::before_open`) that blocks while the file is gated: a
/// stalled volume under a disk worker (a FIFO no longer stalls one: media opens never wait on
/// it).
pub fn gated_open(path: &Path) {
    let mut gated = GATED.lock().unwrap_or_else(PoisonError::into_inner);
    while gated.iter().any(|g| g == path) {
        gated = GATE_CHANGED
            .wait(gated)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

pub fn gate(path: &Path) {
    GATED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(path.to_path_buf());
}

pub fn release(path: &Path) {
    GATED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|g| g != path);
    GATE_CHANGED.notify_all();
}

/// A waveform read (AUD-14) that, as [`gated_probe`], records its file and blocks while the
/// file is gated, then reads it for real.
pub fn gated_waveform(
    path: &Path,
    media: openlab_audio::Media,
    info: &openlab_audio::MediaInfo,
    cancel: &std::sync::atomic::AtomicBool,
    partial: &mut dyn FnMut(openlab_audio::WaveformPartial),
) -> Result<openlab_audio::WaveformResult, openlab_audio::WaveformError> {
    PROBED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(path.to_path_buf());
    PROBED_CHANGED.notify_all();
    gated_open(path);
    openlab_audio::build_waveform_with(media, info, cancel, partial)
}

/// The probe watchdog's clock, moved only by the test: whether a worker counts as stuck must not
/// depend on how long the machine takes to run it.
#[derive(Clone)]
pub struct ProbeTime {
    base: std::time::Instant,
    elapsed_ms: std::sync::Arc<AtomicU64>,
    /// How far each look at the clock moves it: whatever is timed between two takes as long.
    pub step_ms: std::sync::Arc<AtomicU64>,
}

impl ProbeTime {
    pub fn new() -> Self {
        Self {
            base: std::time::Instant::now(),
            elapsed_ms: std::sync::Arc::new(AtomicU64::new(0)),
            step_ms: std::sync::Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn clock(&self) -> openlab_engine::control::ProbeClock {
        let t = self.clone();
        openlab_engine::control::ProbeClock::new(move || {
            let step = t.step_ms.load(Ordering::Acquire);
            let at = t.elapsed_ms.fetch_add(step, Ordering::AcqRel) + step;
            t.base + std::time::Duration::from_millis(at)
        })
    }

    pub fn advance(&self, by: std::time::Duration) {
        let ms = u64::try_from(by.as_millis()).unwrap();
        self.elapsed_ms.fetch_add(ms, Ordering::AcqRel);
    }
}

/// The order `gated_probe` was asked for these files in (repeats included).
pub fn probe_order(paths: &[PathBuf]) -> Vec<PathBuf> {
    PROBED
        .lock()
        .unwrap()
        .iter()
        .filter(|p| paths.contains(p))
        .cloned()
        .collect()
}

/// Ticks until at most `n` probes are pending (their answers applied); fails the test if they
/// never are.
pub fn settle_probes_to(s: &mut OfflineShow, n: usize) {
    spin::spin_until("probes never answered", || {
        s.tick();
        s.control().probes_pending() <= n
    });
}

/// Waits (event-driven, bounded) until `gated_probe` has been asked for `n` of these files.
pub fn wait_probed(paths: &[PathBuf], n: usize) {
    /// Consecutive 1 s waits with nothing new before the probes are given up on.
    const IDLE_WAITS: u32 = 30;
    let mut probed = PROBED.lock().unwrap_or_else(PoisonError::into_inner);
    let mut idle = 0;
    while probed.iter().filter(|p| paths.contains(p)).count() < n {
        if idle >= IDLE_WAITS {
            // Let go of the lock first, so this failure does not poison the other tests.
            drop(probed);
            panic!("probes never came");
        }
        let seen = probed.iter().filter(|p| paths.contains(p)).count();
        let (guard, _) = PROBED_CHANGED
            .wait_timeout(probed, std::time::Duration::from_secs(1))
            .unwrap_or_else(PoisonError::into_inner);
        probed = guard;
        // Only probes of these files count as progress, not other tests' in the shared list.
        let now = probed.iter().filter(|p| paths.contains(p)).count();
        idle = if now == seen { idle + 1 } else { 0 };
    }
}

pub fn statuses(msgs: Vec<ServerMessage>) -> Vec<openlab_core::protocol::SystemStatus> {
    msgs.into_iter()
        .filter_map(|m| match m {
            ServerMessage::Status { status } => Some(*status),
            _ => None,
        })
        .collect()
}

/// The clock of a stage host's supervisor and of the engine beside it ([`Self::epoch`]), moved by
/// hand: pings, answer times, restart counts and log budgets see only the time a test gives them,
/// never how fast the machine runs.
pub struct HandClock {
    ms: std::sync::Arc<AtomicU64>,
    pings: std::sync::Arc<AtomicU64>,
    wakes: std::sync::Arc<AtomicU64>,
}

impl HandClock {
    pub fn new() -> Self {
        Self {
            ms: std::sync::Arc::new(AtomicU64::new(0)),
            pings: std::sync::Arc::new(AtomicU64::new(0)),
            wakes: std::sync::Arc::new(AtomicU64::new(0)),
        }
    }

    /// Runs `host`'s supervisor on this clock, counting its pings and wakes.
    pub fn drive(&self, host: &mut openlab_engine::stage::StageHostConfig) {
        let base = std::time::Instant::now();
        let ms = std::sync::Arc::clone(&self.ms);
        host.clock = openlab_engine::stage::StageClock::from_fn(move || {
            base + std::time::Duration::from_millis(ms.load(Ordering::SeqCst))
        });
        host.pings_sent = Some(std::sync::Arc::clone(&self.pings));
        host.wakes = Some(std::sync::Arc::clone(&self.wakes));
    }

    /// The epoch clock of an engine beside the supervisors on `hands`: a second begins when a test
    /// says so. It moves with each of them, since a supervisor pings only once the engine has said
    /// that it runs, which it does by this clock.
    pub fn epoch(hands: &[&Self]) -> EpochClock {
        let hands: Vec<_> = (hands.iter())
            .map(|h| std::sync::Arc::clone(&h.ms))
            .collect();
        EpochClock::new(move || {
            let moved: u64 = hands.iter().map(|ms| ms.load(Ordering::SeqCst)).sum();
            1_700_000_000_000 + moved as i64
        })
    }

    /// Moves the clock on by `seconds` and has the supervisor look at it.
    pub fn advance(&self, s: &mut OfflineShow, seconds: u64) {
        self.ms.fetch_add(seconds * 1000, Ordering::SeqCst);
        s.control().wake_stage_supervisor();
    }

    /// [`Self::advance`] for the stage host of the auditions.
    pub fn advance_auditions(&self, s: &mut OfflineShow, seconds: u64) {
        self.ms.fetch_add(seconds * 1000, Ordering::SeqCst);
        s.control().wake_audition_supervisor();
    }

    /// Moves the clock on by a second and has the supervisor look at it, from inside a
    /// condition [`OfflineShow::wait_for`] waits on.
    pub fn nudge(&self, c: &openlab_engine::control::Control) {
        self.nudge_ms(c, 1000);
    }

    /// [`Self::nudge`] for the stage host of the auditions.
    pub fn nudge_auditions(&self, c: &openlab_engine::control::Control) {
        self.ms.fetch_add(1000, Ordering::SeqCst);
        c.wake_audition_supervisor();
    }

    /// [`Self::nudge`] by `ms` milliseconds.
    pub fn nudge_ms(&self, c: &openlab_engine::control::Control, ms: u64) {
        self.ms.fetch_add(ms, Ordering::SeqCst);
        c.wake_stage_supervisor();
    }

    /// Times the supervisor's loop has woken.
    pub fn wakes(&self) -> u64 {
        self.wakes.load(Ordering::SeqCst)
    }

    /// Pings the supervisor has sent.
    pub fn pings(&self) -> u64 {
        self.pings.load(Ordering::SeqCst)
    }

    /// Hangs the stage host and moves the clock until the supervisor kills it as not answering:
    /// a ping goes out behind the hang (waited for), then its answer time passes. Returns the
    /// hung one's pid.
    ///
    /// Pings are counted only once the hang is queued: the supervisor may wake (for an alive
    /// mark, a line from the stage host) and read the moved clock before it takes the hang, and a
    /// ping it sends then is answered; taken for the hung one, the clock would never be moved
    /// past the answer time of the ping that is not answered.
    pub fn hang_until_killed(&self, s: &mut OfflineShow, answer_within: u64) -> u32 {
        let pid = s.control().stage_host_pid().expect("a stage host runs");
        let queued = s.control_mut().hang_stage_host();
        assert!(
            s.wait_for(|_| queued.load(Ordering::SeqCst)),
            "the hang never reached the stage host"
        );
        let sent = self.pings();
        self.advance(s, 1);
        assert!(s.wait_for(|_| self.pings() > sent), "no ping went out");
        self.advance(s, answer_within + 1);
        assert!(
            s.wait_for(|c| c.stage_host_pid().is_none_or(|p| p != pid)),
            "the hung stage host was not killed (pings sent {}, {} after the hang; supervisor \
             wakes {}; its clock {} ms)",
            self.pings(),
            self.pings() - sent,
            self.wakes(),
            self.ms.load(Ordering::SeqCst),
        );
        pid
    }
}
