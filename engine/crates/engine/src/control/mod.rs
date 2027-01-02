// SPDX-License-Identifier: GPL-3.0-or-later

//! The control thread: owns the workspace, its undo
//! history, the cue engine and the mixer controller, and wires them to the disk streams.
//!
//! The state is split: an `Engine` every workspace shares (the output devices, each with its
//! mixer, and the master clock; disk streamer, voice-id and patch-slot allocators, machine settings, document worker,
//! outbound channel, show log, probe pool, media watch) and a `Doc` per open workspace (model,
//! history, cue engine, voices, media catalog, file state), at most [`MAX_DOCS`]. Per-doc work
//! runs on a `DocCx` (one doc and the engine); engine-wide work (the device, mixer events and
//! meters, the watch, the probe watchdog, health, status) runs once per wake and hands each doc
//! its part. The client protocol still addresses one doc, the first open (several connections,
//! each bound to a doc, come later); [`Control::open_doc`], [`Control::close_doc`] and
//! [`Control::handle_doc`] address any doc by its [`DocId`].
//!
//! [`Control`] is the loop's state and logic, with no thread or clock of its own: time is the
//! primary device's mixer's sample counter (`samples_rendered`; `outputs.rs` for several
//! devices), whether a device callback ([`runner::run`]) or the offline render driver
//! ([`offline::OfflineShow`], tests) advances it. Both call the same
//! [`Control::handle`] for each inbox message and [`Control::tick`] on every wake.

pub(crate) mod ahead;
mod audition_pictures;
mod auditions;
mod chain_builder;
mod chains;
mod checks;
mod client;
mod copy_media;
mod device_events;
pub mod devices;
mod docs;
mod edits;
mod execute;
mod faults;
mod fire;
mod fonts;
pub mod guests;
mod here;
pub mod hosts;
pub(crate) mod hush;
mod inbox;
pub mod inputs;
mod inspect;
mod mapping;
mod media;
pub mod midi;
mod model;
mod netout;
mod network;
mod observe;
pub mod offline;
mod osc_words;
mod output_chains;
mod outputs;
mod overdue;
mod patches;
mod picture_sound;
mod pictures;
pub mod plan;
mod preshow;
mod prime;
mod qlab;
mod reports;
pub mod runner;
mod scrub;
mod seen;
mod stages;
pub mod still_reader;
mod templates;
mod tick;
mod timecode_in;
mod transport;
#[cfg(feature = "test-support")]
pub mod virtual_device;
mod voice_ids;
mod voices;
mod wake;
pub mod wall_clock;
pub mod watch;
mod watch_share;
mod waveform_reader;
mod waveforms;

use std::hash::{BuildHasher, RandomState};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use crossbeam_channel::Sender;
use openlab_audio::{
    COMMAND_CAPACITY, CommandKind, DiskStreamer, Event, Fade, GainTarget, MAX_RAMP_SET, MediaError,
    MixerController, ShapedRamp, StreamerConfig, VoiceId,
};
use openlab_core::protocol::{
    CueProblems, CueStateEntry, DocumentState, ErrorBody, ErrorCode, LogKind, LogLevel,
    NetworkOutputOverrides, OkBody, Outcome, PlayheadEntry, PlaylistNextEntry, Request,
    RuntimeChange, ServerMessage, Snapshot, TransportAction, WireProblem, WireWarning,
};
use openlab_core::{
    CommandError, CueEngine, CueId, DeviceInfo, EngineConfig, EngineConfigError, Histories, Input,
    MachineSettings, MediaStatus, SampleTime, Workspace,
};

pub use ahead::StopCounts;
pub use copy_media::{COPY_PROGRESS_EVERY, CopyConfig};
pub use docs::{
    DocAnswer, DocHook, DocSource, EpochClock, FinalWrites, Loaded, ManualClock, SaveHook,
};
pub use inbox::{
    Inbox, OUTBOUND_CAPACITY, OscAnswer, OscJudged, OscLogTicket, OutboundRx, OutboundTx, Outgoing,
    ProbeAnswer, ReplyRx, ReplyTx, Sent, outbound_channel, reply_channel,
};
pub use inspect::DocView;
pub use media::{PROBE_WORKERS, ProbeClock};
pub use netout::{
    Destination, LINK_QUEUE, LookupThreads, NetAnswer, NetTransport, SystemTransport, Transport,
};
pub use outputs::MAX_OUTPUTS;
pub use overdue::SteadyClock;
pub use transport::transport_input;
pub use wake::{stall_floor, wake_frames};

use crate::diag::health::Throttle;
use crate::persist::AppDirs;
use checks::PlanChecks;
use device_events::playable_device;
use devices::{Device, OutputKey};
use docs::{DocFile, Docs};
use inbox::Outbound;
pub(crate) use inbox::{is_half_full, reply};
use media::{MediaCatalog, ProbePool};
use model::DocModel;
use netout::NetOut;
use observe::Observe;
use outputs::{Output, Outputs};
use patches::Patches;
use transport::Scope;
use voice_ids::VoiceIds;
use voices::Voices;

/// Where a loaded cue stands: the cue, seconds into its action, the point of its media file
/// (seconds) for a voice or picture, and the seconds a group has left of its shown length.
type LoadedPoint = (CueId, f64, Option<f64>, Option<f64>);
use watch::{MediaWatch, WatchBatch};
use watch_share::WatchShare;

/// The longest the loop sleeps without a reason to wake.
pub const MAX_WAIT: Duration = Duration::from_millis(5);
/// The longest floor on the wait after a tick that saw sample time standing still (see
/// [`stall_floor`]): the mixer renders whole blocks, so waiting less for a deadline to enter
/// the window only spins the loop (a stalled device before the watchdog declares it lost, or
/// the wake between two callbacks).
pub const MIN_STALL_WAIT: Duration = Duration::from_millis(1);
/// Progress and meters go out at most this often (docs/protocol.md §4).
pub const REPORT_HZ: u64 = 30;
/// Cues primed from each playhead.
pub const PRIME_CUES: usize = 16;
/// Most streams kept primed at once.
pub const MAX_PRIMES: usize = 64;
/// A start held up by its file's probe fails after this long (sample time), so the cue goes
/// broken instead of showing as running with no sound.
pub const PROBE_HOLD_LIMIT: Duration = Duration::from_secs(5);
/// A started voice whose stream has not delivered its first chunk after this long (sample
/// time; an open that hangs on a dead volume) is stopped and its cue breaks, instead of
/// running silent and playing late if the volume ever answers.
pub const STREAM_START_LIMIT: Duration = Duration::from_secs(5);
/// A document read stuck this long fails with `io` and its worker is replaced.
pub const DOC_TIMEOUT: Duration = Duration::from_secs(20);
/// How long shutdown waits for the final recovery writes of the docs with unsaved changes:
/// a whole-show serialisation on a slow machine plus a write to a slow disk, and
/// short enough that a hung volume does not keep a quitting engine alive.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(10);
/// A probe worker stuck on one file this long is replaced.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// The most the clock pictures are drawn by is put back for a device's output latency
/// (seconds): past any wired or Bluetooth output, so a device reporting a wrong latency never
/// keeps a picture from showing. An output slower still (a network speaker) has its picture
/// ahead of its sound by the rest.
pub const MAX_HEARD_LAG_S: f64 = 1.0;
/// Feedback rounds one input may cause in a wake; the rest is carried to the next, so that a GO
/// of thousands of cues whose starts all fail is told of every one.
const FEEDBACK_LIMIT: usize = 4096;
/// Wakes in a row that may carry feedback on before it is taken for a loop and dropped (a
/// safety net; the cue engine bounds its own chains): with [`FEEDBACK_LIMIT`], some 260,000
/// rounds.
const MAX_CARRIES: u32 = 64;
/// The calls of the cue engine a quit gives what is under way: four times a cycle's, which is cut.
const MAX_LAST_CALLS: usize = 100;
/// Workspaces open at once; one more is `command_refused`.
pub const MAX_DOCS: usize = 8;
// Every open show's show file and recovery file may be stuck on a hung volume with a writer
// thread still serving the others (#327).
const _: () = assert!(crate::persist::MAX_WRITERS > 2 * MAX_DOCS);

/// An open doc (workspace) in this engine run: the protocol's (ids never reused).
pub use openlab_core::protocol::DocId;

/// How the control loop reaches one output's audio side, besides its mixer controller: what
/// only a device has.
pub enum Backend {
    /// A device stream on the device thread: list, loss and reopen ([`devices`]).
    Device(Box<Device>),
    /// The offline render driver: nothing but the clock.
    Offline,
}

impl Backend {
    pub(super) fn alloc_violations(&self) -> u64 {
        match self {
            Self::Device(d) => d.alloc_violations(),
            Self::Offline => 0,
        }
    }

    fn device(&self) -> Option<&Device> {
        match self {
            Self::Device(d) => Some(d),
            Self::Offline => None,
        }
    }
}

/// What the control loop is started with.
#[derive(Clone, Debug)]
pub struct ControlConfig {
    /// The mixer's (device) rate.
    pub sample_rate: u32,
    /// Frames per device block: the scheduling lookahead (`now = samples_rendered + block`).
    pub block_frames: u64,
    /// Seeds random groups and shuffled playlists ([`entropy_seed`] for a show).
    pub seed: u64,
    /// The first doc's show file, if saved: relative media references resolve against its
    /// folder. Only the initial path: `Control::new` takes it into the doc, so it is `None`
    /// in the engine's config afterwards.
    pub show_path: Option<PathBuf>,
    pub machine: MachineSettings,
    /// False when `machine` is defaults standing in for a settings file that could not be read:
    /// the engine then keeps default mappings in memory and never writes the file.
    pub machine_writable: bool,
    /// Devices present, for the offline backend (a device backend plays on its open stream's
    /// device and lists what the host lists).
    pub devices: Vec<DeviceInfo>,
    /// Output patch matrices the mixer was built with.
    pub mixer_patches: usize,
    /// The mixer every further output device is built with (at the primary's rate and
    /// output count): a patch mapped to a listed device other than the primary opens that
    /// device, asked for its buffer size from `machine`. `None`: the engine plays on the
    /// primary device only.
    pub output_mixer: Option<openlab_audio::MixerConfig>,
    pub streamer: StreamerConfig,
    /// Memory all preloaded media may take together (AUD-05).
    pub preload_budget: u64,
    pub prime_cues: usize,
    pub max_primes: usize,
    /// Feedback rounds of a wake ([`FEEDBACK_LIMIT`]).
    pub feedback_limit: usize,
    /// Where backups, autosaves and the settings file live. `None`: nothing can be saved
    /// (saves answer `io`), autosave and recovery are off.
    pub app_dirs: Option<AppDirs>,
    /// Wall-clock milliseconds for backup names, times written to files and wall-clock
    /// triggers (tests inject one). Never for measuring how long something took: it can step.
    pub clock: EpochClock,
    /// The computer's time zone, for wall-clock triggers: the host sets the system's; tests
    /// and the offline driver have UTC or one of their own.
    pub local_zone: wall_clock::LocalZone,
    /// Called on the writer thread before each save (tests only).
    pub save_hook: Option<SaveHook>,
    /// Called on the document worker before each read (tests only).
    pub doc_hook: Option<DocHook>,
    /// Called on the templates thread before each request (tests only).
    pub template_hook: Option<DocHook>,
    /// Called on the templates thread once a request is committed to changing a file, before
    /// the change (tests only).
    pub template_change_hook: Option<DocHook>,
    /// Test support: while true, writing a template fails part way, as on a full disk.
    #[cfg(any(test, feature = "test-support"))]
    pub template_write_fault: Option<Arc<AtomicBool>>,
    /// A document read that has not answered after this long fails with `io` and its worker is
    /// replaced (a stalled network volume), like [`Self::probe_timeout`].
    pub doc_timeout: Duration,
    /// Bounds on a `relink` folder walk (WS-03); tests shrink them.
    pub relink_limits: crate::persist::ScanLimits,
    /// How copies of media into the show folder are paced (tests drop the pause and add holds).
    pub copy: copy_media::CopyConfig,
    /// Test support (feature `test-support`, not in the shipping engine): the `relink` folder
    /// walk's thread fails to start, as when the process is out of threads.
    #[cfg(any(test, feature = "test-support"))]
    pub fail_relink_spawn: bool,
    /// How long [`Control::shutdown`] waits for the final recovery writes ([`SHUTDOWN_WAIT`]).
    pub shutdown_wait: Duration,
    /// How files are probed (tests inject a stand-in).
    pub probe: media::ProbeFn,
    /// A probe worker busy on one file longer than this is replaced (a stalled volume).
    pub probe_timeout: Duration,
    /// How waveforms are read on the waveform reader's thread (tests inject a stand-in).
    pub waveform: waveform_reader::WaveformFn,
    /// A waveform read running longer than this is given up on (measured on `probe_clock`).
    pub waveform_timeout: Duration,
    /// The clock `probe_timeout` is measured on (tests inject one that only moves when told).
    pub probe_clock: media::ProbeClock,
    /// The monotonic clock the save and read watchdogs measure `doc_timeout` on (a wall-clock
    /// step must not fail a save or a read, or postpone a watchdog; tests inject one).
    pub stall_clock: media::ProbeClock,
    /// The monotonic clock autosaves are paced by: a wall clock stepped back must not stop
    /// them, nor one stepped forward bring one early. The system's; a stepped virtual device
    /// sets its own time; tests inject one.
    pub autosave_clock: media::ProbeClock,
    /// The clock an app's presses say their time by ([`overdue`]); tests inject one.
    pub steady_clock: SteadyClock,
    /// Which volume a media path is on, for probe scheduling (tests inject one; the media
    /// watch's `bucket_of` by default).
    pub probe_volume: Option<fn(&std::path::Path) -> String>,
    /// The show log: its ring always, and the disk writer's sink when the host started one.
    pub show_log: crate::diag::ShowLog,
    /// Send `status` messages (DX-03). `None`: never (offline tests; the host turns it on).
    pub status: Option<crate::diag::StatusConfig>,
    /// Push each new show-log record as a `log_entry` message (DX-02). Off by default
    /// (offline tests); the host turns it on.
    pub push_log: bool,
    /// Process CPU seconds for `status` (tests inject a fake).
    pub cpu_probe: fn() -> Option<f64>,
    /// The host clock the audio devices' timestamps are on (`openlab_audio::host_now_ns`;
    /// tests inject a stand-in): what the sample heard is read at.
    pub host_clock: fn() -> Option<u64>,
    /// What Network cues send through and host names are looked up with (tests inject a
    /// stand-in).
    pub net: NetTransport,
    /// The media watch: how files are statted, how often, and on which thread.
    pub watch: watch::WatchConfig,
    /// Where the loop says whether the computer must stay awake (SM-07: a doc in Show Mode or
    /// a cue running; `platform::power`). `None`: nobody listens (offline tests).
    pub awake: Option<Sender<bool>>,
    /// The OSC server, for the settings page's port and state (`None`: no OSC).
    pub osc: Option<std::sync::Arc<crate::net::OscServer>>,
    /// The stage host the engine runs for video output (docs/protocol.md section 5); `None`: no video
    /// output (tests that do not need it).
    pub stage_host: Option<crate::stage::StageHostConfig>,
    /// Test support: the auditions' stage host, in place of another run as `stage_host` says.
    #[cfg(feature = "test-support")]
    pub audition_host: Option<crate::stage::StageHostConfig>,
    /// Test support: how Video cues' files are probed instead of the stage host's `--probe`
    /// (a test wraps the real probe to hold an answer back).
    #[cfg(feature = "test-support")]
    pub picture_probe: Option<crate::stage_probe::PictureProbeFn>,
    /// Test support: how long a Video cue's file's probe process may take
    /// ([`crate::stage_probe::PROBE_PROCESS_LIMIT`] unless a test lengthens it for a machine
    /// whose media framework is slow).
    #[cfg(feature = "test-support")]
    pub picture_probe_limit: Duration,
    /// Test support: how a small picture of a file is made for joined computers instead of the
    /// stage host's `--frame`.
    #[cfg(feature = "test-support")]
    pub still: Option<still_reader::StillMaker>,
    /// Test support: the offline driver's sound taken as reaching the listener this long after
    /// it is rendered, as a device's does by its output latency (pictures follow it).
    #[cfg(feature = "test-support")]
    pub output_latency: Option<Duration>,
    /// The virtual devices the backend's streams run on (`--virtual-device`): they answer the
    /// test-only `advance`, `lose_device`, `restore_device`, `set_default_device` and `drop_out` requests.
    #[cfg(feature = "test-support")]
    pub virtual_device: Option<virtual_device::VirtualDevice>,
    /// `false`: a stop of the whole show is heard in its turn alone, to compare with.
    #[cfg(feature = "test-support")]
    pub hushes: bool,
    /// Which MIDI devices the loop uses: none unless set.
    pub midi: midi::MidiConfig,
    /// Which audio inputs Mic cues read: none unless set.
    pub inputs: inputs::InputConfig,
    /// Other computers may join shows open here (NET-06). `None`: no show can be shared, and the
    /// collaboration requests answer `unsupported`.
    pub guests: Option<guests::GuestConfig>,
    /// The network layer joins shows on other computers (its relay). `false`: the requests about
    /// them answer `unsupported`.
    pub joins_shows: bool,
    /// Finds shows on the local network, for `find_shows`. `None`: that is `unsupported`.
    pub finder: Option<Arc<crate::net::collab::Finder>>,
}

impl ControlConfig {
    pub fn new(sample_rate: u32, block_frames: u64) -> Self {
        Self {
            sample_rate,
            block_frames,
            seed: entropy_seed(),
            show_path: None,
            machine: MachineSettings::default(),
            machine_writable: true,
            devices: Vec::new(),
            mixer_patches: 1,
            output_mixer: None,
            streamer: StreamerConfig::new(sample_rate),
            preload_budget: openlab_audio::DEFAULT_PRELOAD_BUDGET,
            app_dirs: None,
            clock: EpochClock::system(),
            local_zone: wall_clock::LocalZone::fixed(0),
            save_hook: None,
            doc_hook: None,
            template_hook: None,
            template_change_hook: None,
            #[cfg(any(test, feature = "test-support"))]
            template_write_fault: None,
            doc_timeout: DOC_TIMEOUT,
            relink_limits: crate::persist::ScanLimits::default(),
            copy: copy_media::CopyConfig::default(),
            #[cfg(any(test, feature = "test-support"))]
            fail_relink_spawn: false,
            shutdown_wait: SHUTDOWN_WAIT,
            prime_cues: PRIME_CUES,
            feedback_limit: FEEDBACK_LIMIT,
            max_primes: MAX_PRIMES,
            probe: openlab_audio::probe,
            probe_timeout: PROBE_TIMEOUT,
            waveform: waveform_reader::read_waveform,
            waveform_timeout: waveform_reader::WAVEFORM_TIMEOUT,
            probe_clock: media::ProbeClock::system(),
            stall_clock: media::ProbeClock::system(),
            autosave_clock: media::ProbeClock::system(),
            steady_clock: SteadyClock::system(),
            probe_volume: None,
            show_log: crate::diag::ShowLog::default(),
            status: None,
            push_log: false,
            cpu_probe: crate::diag::cpu::process_cpu_seconds,
            host_clock: openlab_audio::host_now_ns,
            net: NetTransport::default(),
            watch: watch::WatchConfig::default(),
            awake: None,
            osc: None,
            stage_host: None,
            #[cfg(feature = "test-support")]
            audition_host: None,
            #[cfg(feature = "test-support")]
            picture_probe: None,
            #[cfg(feature = "test-support")]
            picture_probe_limit: crate::stage_probe::PROBE_PROCESS_LIMIT,
            #[cfg(feature = "test-support")]
            still: None,
            #[cfg(feature = "test-support")]
            output_latency: None,
            #[cfg(feature = "test-support")]
            virtual_device: None,
            #[cfg(feature = "test-support")]
            hushes: true,
            midi: midi::MidiConfig::Off,
            inputs: inputs::InputConfig::Off,
            guests: None,
            joins_shows: false,
            finder: None,
        }
    }
}

/// Fresh seed for each run, from the OS-seeded keys of std's `RandomState` mixed with the time
/// and process id (no extra dependency), so shows with random groups differ between runs.
pub fn entropy_seed() -> u64 {
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    RandomState::new().hash_one((time, std::process::id()))
}

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("engine settings: {0}")]
    Config(#[from] EngineConfigError),
    #[error("disk streamer: {0}")]
    Streamer(MediaError),
    #[error("could not start a worker thread: {0}")]
    Thread(#[from] std::io::Error),
}

/// Whether the loop goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Shutdown,
}

/// The control loop's state: the [`Engine`] every workspace shares and the open [`Doc`]s, in
/// open order.
pub struct Control {
    eng: Engine,
    docs: Vec<Doc>,
    /// What the first-doc accessors show while no doc is open.
    none: NoDoc,
}

/// An empty workspace and an idle cue engine, for the accessors of "the first doc" when none is
/// open (the engine itself runs with zero docs; nothing is played from these).
struct NoDoc {
    ws: Workspace,
    engine: CueEngine,
}

/// A doc's use of the engine's prime pool.
#[derive(Clone, Copy, Debug, Default)]
struct PrimeUse {
    /// Cues it would keep primed (at most `max_primes`).
    want: usize,
    /// Primes it holds.
    held: usize,
    /// The allowance its last pass kept to: below `want`, it takes more when the allowance
    /// grows (another doc let go or closed).
    cap: usize,
}

/// One meter read of this wake, shared by every doc's report (seams note (d): read once,
/// handed out per doc).
#[derive(Clone, Copy)]
struct MeterRound {
    rendered: SampleTime,
    /// The previous read, if any (reconciliation needs two in a row).
    prev: Option<SampleTime>,
    /// Voices the read listed.
    listed: usize,
}

/// What every open workspace shares: the mixer and its clock, the
/// device, the disk streamer, the voice-id and patch-slot allocators, the machine settings,
/// the document worker and the save writer, the outbound channel, the show log and status.
struct Engine {
    /// The output devices, each with its mixer, and the master clock.
    outputs: Outputs,
    streamer: DiskStreamer,
    /// Mixer voice ids: engine-wide, never reused (shared by every workspace).
    voice_ids: VoiceIds,
    /// The auditions each doc has, for the most there may be together
    /// ([`auditions::MAX_AUDITIONS`]).
    auditions: std::collections::BTreeMap<DocId, usize>,
    patches: Patches,
    /// What patches resolve against: the devices that play, each with its output (a device is
    /// left out while it is away).
    playable: Vec<(DeviceInfo, OutputKey)>,
    /// A patch mapping may name a device that is not open yet ([`Control::open_outputs`]).
    outputs_dirty: bool,
    /// Devices the engine could not open as outputs, already warned about.
    output_warned: std::collections::HashSet<String>,
    /// Listed devices a patch maps to that do not play, and why (cannot run at the show's
    /// rate, a first open that failed, too many open): the patch warning and its resolution
    /// say so. Cleared when the device opens or is tried again.
    unusable: std::collections::HashMap<String, String>,
    /// Saves the machine settings when the engine changes them (default patch mappings).
    settings_writer: Option<crate::persist::SettingsWriter>,
    /// Patches and devices the default mapping already warned about, per doc.
    mapping_warned: std::collections::HashSet<(
        DocId,
        openlab_core::WorkspaceId,
        openlab_core::PatchId,
        String,
    )>,
    /// The unwritable-settings warning went out.
    unwritable_warned: bool,
    out: Outbound,
    /// The document worker (one read at a time, engine-wide) and the save writer.
    docs: Docs,
    /// Workspace template requests, on a thread of their own.
    templates: templates::Templates,
    /// Copies of media into show folders (one at a time, engine-wide).
    copies: copy_media::Copies,
    config: ControlConfig,
    rate: NonZeroU32,
    /// Frames per device block: the lookahead and the `now` offset. It follows the open
    /// stream (a reopen may bring another buffer size).
    block: u64,
    /// `now` never goes back: after a reopen with a smaller block it stays at least where it
    /// was.
    now_floor: SampleTime,
    /// `samples_rendered` at the last tick, and whether that tick saw it unchanged.
    last_tick_rendered: SampleTime,
    last_tick_stalled: bool,
    /// The UTC second and the local second it is, at this wake (`wall_clock`).
    local_time: (Option<i64>, Option<i64>),
    /// The mixers' cue outputs: the most a patch can have, the stride of a voice-meter read.
    cue_outputs: usize,
    /// The most device outputs of any output's mixer (each device has its own count): the
    /// stride of `out_peaks`.
    device_outputs: usize,
    seen: Seen,
    /// Mixer stage fault reports handled ([`Control::stage_faulted`]).
    stage_reports: u64,
    /// Mixer units disabled after repeated faults, and when each stage was last told.
    stage_faults: faults::StageFaults,
    last_meters: Option<SampleTime>,
    /// Rendered sample of the previous voice-meter read (reconciliation).
    last_meter_read: Option<SampleTime>,
    /// This wake's meter read, while the docs take their parts of it.
    meter_round: Option<MeterRound>,
    out_peaks: Vec<f32>,
    /// Each output's patch bus meters, `[output][slot][cue output]`: what each cue output of a
    /// patch carries before its matrix.
    bus_peaks: Vec<f32>,
    meter_ids: Vec<VoiceId>,
    meter_peaks: Vec<f32>,
    /// Show-log and status bookkeeping (`observe.rs`).
    observe: Observe,
    /// The probe workers every doc's catalog uses (one pool).
    pool: ProbePool,
    /// The one thread reading waveforms (AUD-14), apart from the probe workers.
    waveform_reader: waveform_reader::WaveformReader,
    /// The one media watch, shared by the docs with per-file counts.
    watch: WatchShare,
    /// Watch batches taken from the inbox, handled at the next tick.
    watch_batches: Vec<WatchBatch>,
    /// PB-10: Network cues of every doc send nothing to other devices, or to this computer (runtime
    /// state, never saved).
    net_switches: Arc<netout::OutputSwitches>,
    /// This computer's addresses, and the copy looked at here.
    own_addresses: Arc<crate::net::OwnAddresses>,
    own: crate::net::OwnCopy,
    /// The Timecode output override: Timecode cues keep running but their LTC is silent
    /// (runtime state, never saved).
    timecode_disabled: AtomicBool,
    /// The timecode input override: incoming timecode acts on nothing while set.
    timecode_input_disabled: bool,
    /// The network input overrides: what comes over OSC from other devices, or from this computer, is
    /// held back while set (runtime state, never saved).
    network_external_input_disabled: bool,
    network_local_input_disabled: bool,
    /// MIDI devices, input and output, and the MIDI overrides.
    midi: midi::Midi,
    /// Audio input devices (Mic cues).
    inputs: inputs::Inputs,
    /// Host look-up threads alive, every doc's (at most `netout::MAX_LOOKUPS`).
    lookups: LookupThreads,
    /// Where workers answer (each new doc's network output gets a clone).
    inbox: Sender<Inbox>,
    /// Builds the effect chains of voices, on a thread of its own.
    chains: chain_builder::ChainBuilder,
    /// The last chain asked for (each has its own number, whichever doc's).
    chain_ticket: u64,
    /// The effects on patches' outputs, every doc's.
    output_chains: output_chains::OutputChains,
    /// The voices the mixers list as only ringing, as of this wake.
    ringing: std::collections::HashSet<VoiceId>,
    /// Looks in a row, while it played on, that found an output's effects over what its blocks
    /// leave room for, and where its clock was: by output, for auditions or the show, and for what
    /// only rings or what plays.
    over_budget: std::collections::BTreeMap<(OutputKey, bool, bool), (u32, SampleTime)>,
    /// The stage host and what it last said (video output).
    stages: stages::Stages,
    /// The fonts Text cues name, and which this machine lacks (the stage host's word).
    fonts: fonts::FontChecks,
    /// Video cues' pictures on the stage host.
    pictures: pictures::Pictures,
    /// The pictures of auditions, and their stage host (PB-09).
    aside: audition_pictures::AuditionPictures,
    /// What was stopped while the message under way waited (`ahead`), and how many starts that has
    /// called off so far.
    stopped_since: ahead::Stopped,
    called_off_told: u64,
    called_off: crate::diag::health::Throttle,
    overdue: crate::diag::health::Throttle,
    /// The next doc's id; never reused.
    next_doc: u64,
    /// Docs open (log lines name their doc while there are several).
    open_docs: usize,
    /// Each doc's use of the prime pool as of its last priming pass.
    primes: std::collections::BTreeMap<DocId, PrimeUse>,
    /// Cues standing loaded in each doc: carts share one limit (`cart_room`).
    loaded: std::collections::BTreeMap<DocId, usize>,
    /// `primes` changed since the docs' allowances were last looked at.
    primes_changed: bool,
    /// Docs installed by [`Control::open_doc`] and the request each answered (until taken).
    opened: Vec<(openlab_core::protocol::RequestId, DocId)>,
    /// The open docs as the last `workspaces` message listed them.
    listed: Vec<Listed>,
    /// That message did not fit the outbound channel: send the list again.
    list_unsent: bool,
    /// Closed docs whose `closed` message did not fit the outbound channel yet.
    closed_unsent: Vec<DocId>,
    /// What was last said on `config.awake` (SM-07).
    awake: bool,
    /// A client asked the engine to shut down (the app quits); not set when a signal does.
    quitting: bool,
    /// What is being carried out came by OSC.
    by_console: bool,
    /// The time edits and saves over OSC took of late.
    osc_work: osc_words::Work,
    /// The same for reads of live values, of which another right makes a flood.
    osc_reads: osc_words::Work,
    /// The people at other computers, joined to the shows shared here.
    guests: guests::Guests,
}

/// One doc as the `workspaces` list showed it, to tell when the list changes without
/// building it (checked every tick).
#[derive(PartialEq)]
struct Listed {
    doc: DocId,
    workspace_id: openlab_core::WorkspaceId,
    name: String,
    path: Option<PathBuf>,
    dirty: bool,
}

impl Listed {
    fn of(d: &Doc) -> Self {
        Self {
            doc: d.id,
            workspace_id: d.model.ws().id,
            name: d.model.ws().name.clone(),
            path: d.show_path.clone(),
            dirty: d.is_dirty(),
        }
    }

    fn lists(&self, d: &Doc) -> bool {
        self.doc == d.id
            && self.workspace_id == d.model.ws().id
            && self.name == d.model.ws().name
            && self.path == d.show_path
            && self.dirty == d.is_dirty()
    }
}

/// One open workspace: its model, undo history, cue engine, voices, media
/// catalog, plan checks, network output, file state (path, saves, autosave) and what its
/// clients have been told (revision, runtime sequence, warnings).
/// Feedback carried on to the next wake (`DocCx::carry`), of the show and of its auditions:
/// whether some was since the last, and how many wakes in a row did so.
#[derive(Default)]
struct Carries {
    show: (bool, u32),
    auditions: (bool, u32),
}

impl Carries {
    fn of(&mut self, audition: bool) -> &mut (bool, u32) {
        if audition {
            &mut self.auditions
        } else {
            &mut self.show
        }
    }
}

struct Doc {
    id: DocId,
    /// The workspace and its cue engine: an edit of the workspace always reaches the engine.
    model: DocModel,
    /// Each person's undo steps: the show computer's, and every guest's.
    history: Histories,
    /// An upper bound on how much of a snapshot frame the workspace takes: an edit that would
    /// take it past what one frame carries is refused (`History::execute_within`).
    weight: openlab_core::Weight,
    media: MediaCatalog,
    /// Network cues' output and the look-ups of their hosts (CT-30, PB-10, NFR-07).
    net: NetOut,
    /// Mixer events of this doc's voices, routed here by the engine this wake.
    events: Vec<Event>,
    /// Mixer events routed to this doc, ever (tests: an event reaches its owner only).
    events_routed: u64,
    /// Model changes nobody signalled, already reported (seams note (c)).
    seen_unsignalled: u64,
    /// The cue engine's temporary-target changes already primed for.
    seen_temp_targets: u64,
    voices: Voices,
    /// Its stops of the whole show that were heard before their turn, which is to come.
    hushes: hush::Hushes,
    /// The voices of this doc's auditions, which no function of the show's reaches.
    auditions: Voices,
    checks: PlanChecks,
    /// The show file, if saved: relative media references resolve against its folder.
    show_path: Option<PathBuf>,
    /// Saves, autosave and load notices of this workspace.
    file: DocFile,
    revision: u64,
    saved_revision: u64,
    runtime_seq: u64,
    /// Feedback dated on a sample the loop has not passed yet.
    deferred: Vec<(SampleTime, Input)>,
    carries: Carries,
    /// Probe answers not yet handed to the engine (sent together as `Availability`).
    pending_media: Vec<(openlab_core::MediaRef, MediaStatus)>,
    ready_media: Vec<String>,
    /// Every Text cue's font is to be asked about (a new document, or a new stage host), or
    /// only the cues in `fonts_touched`, which an edit changed.
    fonts_scan: bool,
    fonts_touched: std::collections::BTreeSet<CueId>,
    primes_dirty: bool,
    warnings_dirty: bool,
    warnings: Vec<WireWarning>,
    /// Edits whose `model_changed` was found by walking the workspace (the cue index could
    /// not serve; a cost measure).
    model_change_walks: u64,
    /// A `document` / `warnings` message did not fit the outbound channel: send the latest
    /// again once there is room.
    resend_document: bool,
    resend_warnings: bool,
    last_progress: Option<SampleTime>,
    /// The loaded cues' places the last progress message carried.
    last_loaded: Vec<LoadedPoint>,
    /// The live patch levels the last progress message carried.
    last_patch_levels: Vec<openlab_core::protocol::PatchLiveLevels>,
    /// Where the voices of cues a lost device left paused stood when it went (`progress`'s
    /// values): their time is shown as a paused voice's, the loop pass and file position
    /// included. Kept while the cue shows the mark.
    lost_progress: Vec<(CueId, u64, Option<u64>, Option<u64>)>,
    meters_live: bool,
    /// Waveforms read for `waveform` requests (AUD-14) and reads under way.
    waveforms: waveforms::Waveforms,
    /// Show Mode (SM-01, `set_show_mode`): read from the file at open and written into every
    /// saved or autosaved copy (`saved_workspace`); changing it does not mark the doc unsaved.
    /// Holds off sleep (SM-07).
    show_mode: bool,
    /// Other computers may join it (NET-06): kept in this machine's settings for its file, and
    /// moved with it by a save elsewhere.
    sharing: bool,
    /// The app's GO and Preview audition (`set_always_audition`): it sends them so, and the
    /// engine only keeps the switch, for every client to show. Off at open, never saved.
    always_audition: bool,
    /// The network patches held back by a network output switch, as `document` tells them, and what
    /// they were last worked out from.
    network_held_back: Vec<openlab_core::NetworkPatchId>,
    held_back_by: network::HeldBackBy,
    /// Output routes whose alignment guides show (`set_route_guides`): a view aid, never saved
    /// and no undo step, so a reopened workspace shows none. A route that goes takes its
    /// guides with it (`DocCx::edited`), and the doc's closing takes them all.
    guides: std::collections::BTreeSet<openlab_core::RouteId>,
    /// The regions whose test grid shows and the stages whose grids are the light shade
    /// (`set_region_grids`, `set_grid_shade`): view aids too, never saved, no undo step; a
    /// region or stage that goes takes its entry with it (`DocCx::edited`).
    grids: stages::Grids,
    /// Underruns per cue in the last ten seconds: each cue's `underrun` notice goes out at
    /// most once per ten seconds with how many since its previous one.
    underruns: std::collections::HashMap<CueId, Throttle>,
    /// The wall-clock triggers' look at the clock (TRG-05): new with the doc, so a time passed
    /// before it opened does not fire.
    wall_clock: openlab_core::WallClockWatch,
    /// The UTC second until which an engine that is gone watched the clock for this workspace, until
    /// the first look at the clock here.
    wall_clock_watched: Option<i64>,
    /// The cues and lists whose time of day passed without starting them, for the Warnings list.
    missed_times: Vec<wall_clock::MissedTime>,
    /// Since when (UTC second) the local time has been unknown, and whether the operator was
    /// told; `None` while it is known.
    wall_clock_unknown: Option<(i64, bool)>,
    /// The OSC capture wait under way (`set_osc_capture`), by its number; never saved.
    osc_capture: Option<u64>,
    /// The number the last capture wait got: each new one gets the next, so the OSC task tells
    /// a new wait from one it already filled.
    osc_capture_serial: u64,
    /// Who was told of for what they asked of the show over OSC.
    osc_told: osc_words::Told,
    /// The MIDI capture wait under way (`set_midi_capture`), by its number; never saved.
    midi_capture: Option<u64>,
    midi_capture_serial: u64,
    /// The list the operator is on: what a MIDI GO or playhead control acts on, and OSC's by the
    /// same word (`follow_active`). The main list as the show was opened, until the operator goes
    /// to another.
    active_list: Option<openlab_core::CueListId>,
    /// The guest that sent what is being carried out.
    guest_acts: Option<openlab_core::GuestId>,
    /// What is being carried out moves the playhead of a list the operator is not on, and leaves them
    /// where they are.
    moves_aside: bool,
    /// Whose action is being carried out, for the playheads it moves; and of those the cue engine has not
    /// worked out yet, by their number there.
    mover: Option<openlab_core::protocol::Mover>,
    movers: seen::Movers,
    /// What everybody's own last requests did to the playheads.
    own_moves: seen::OwnMoves,
    /// Starts the app sent before then, on the steady clock, are not carried out: their operator had yet to
    /// be told that something they had asked for before was not done, or was only done then.
    told_ms: u64,
    /// What the show computer's window has selected, and what the others were told (NET-06).
    selections: guests::selections::Selections,
    /// Lists whose trigger was told to clash with a workspace control, once each.
    clashes_told: std::collections::BTreeSet<openlab_core::CueListId>,
    /// MIDI cues' send warnings, paced per cue.
    midi_reports: midi::MidiReports,
    /// The cue lists following incoming timecode (TRG-04): runtime only.
    timecode_in: timecode_in::TimecodeIn,
    mic_patches: inputs::MicPatches,
}

/// Counters already reported, so each increase is reported once.
#[derive(Default)]
struct Seen {
    dropped_events: u64,
    faults: u64,
    faulted_voices: u64,
    stray_voices: u64,
    faulted_stages: u64,
    faulted_effects: u64,
    /// Each output's mixer's disabled units at the last health check.
    disabled_units: std::collections::BTreeMap<OutputKey, openlab_audio::DisabledUnits>,
    alloc_violations: u64,
    outbound_dropped: u64,
}

impl Control {
    /// Builds the control state for `ws` around a mixer controller whose mixer is driven by
    /// `backend`: [`Self::empty`] with `ws` installed as the first doc ([`DocId`] 0), its
    /// patches sent to the mixer and the cue engine, and every media file of the show probed.
    /// The engine itself starts empty; this is for tests and the offline driver.
    pub fn new(
        ws: Workspace,
        mixer: MixerController,
        backend: Backend,
        mut config: ControlConfig,
        inbox: Sender<Inbox>,
        outbound: OutboundTx,
    ) -> Result<Self, ControlError> {
        // The doc's from here on (a save-as moves it); the config keeps only engine settings.
        let show_path = config.show_path.take();
        let ws_stages: Vec<openlab_core::StageId> = ws.stages.iter().map(|s| s.id).collect();
        let mut control = Self::empty(mixer, backend, config, inbox, outbound)?;
        let id = control.eng.take_doc_id().unwrap_or(DocId(0));
        let show_dir = show_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(PathBuf::from);
        let media = MediaCatalog::new(
            control.eng.pool.handle(id),
            show_dir,
            control.eng.config.preload_budget,
        );
        let engine = CueEngine::new(control.eng.engine_config(id)?);
        let weight = openlab_core::Weight::of(&ws);
        let doc = Doc::new(
            &control.eng,
            id,
            DocModel::new(ws, engine),
            weight,
            show_path,
            media,
        );
        // This way in stands for a show already running (tests, the offline driver): its stages
        // keep black as if a picture had played on each. A workspace the engine opens
        // (`open_doc`) starts with every stage's black down until its first picture.
        for stage in &ws_stages {
            control.eng.arm_stage(*stage);
        }
        control.docs.push(doc);
        control.eng.open_docs = control.docs.len();
        // Before the doc's first reports: the app connections (and the OSC side, which follows
        // the first doc) learn of the doc before anything about it.
        control.publish_workspaces();
        if let Some(doc) = control.docs.first_mut() {
            let mut cx = DocCx {
                eng: &mut control.eng,
                doc,
            };
            let now = cx.now();
            // A newly opened workspace (the engine was told by `DocModel::new`): report the
            // playheads.
            cx.doc.media.sync(cx.doc.model.ws());
            let mut inputs = vec![Input::Tick];
            inputs.extend(cx.sync_workspace(true));
            for input in inputs {
                cx.feed(input, now);
            }
        }
        control.eng.outputs.pump();
        Ok(control)
    }

    /// The control state with no doc open, as the engine starts: the
    /// client opens what it wants (`new`, `open`, which offers recovery, `open_recovery`).
    /// Starts the disk workers, the probe workers and the document worker (which answer on
    /// `inbox`).
    pub fn empty(
        mixer: MixerController,
        backend: Backend,
        mut config: ControlConfig,
        inbox: Sender<Inbox>,
        outbound: OutboundTx,
    ) -> Result<Self, ControlError> {
        let block = config.block_frames.max(1);
        let midi_config = config.midi.clone();
        let input_config = config.inputs.clone();
        let engine_config = EngineConfig::new(config.sample_rate, block, config.seed)?;
        let rate = engine_config.sample_rate();
        // Stream opens are told apart by the probe gate's volumes, so opens hung on one volume
        // never take every opener.
        let mut streamer_config = config.streamer;
        streamer_config.volume_of = streamer_config
            .volume_of
            .or(config.probe_volume)
            .or(Some(watch::bucket_of));
        let streamer = DiskStreamer::new(streamer_config).map_err(ControlError::Streamer)?;
        // Only a doc has a show path ([`Self::new`]).
        config.show_path = None;
        let docs = Docs::new(&config, inbox.clone())?;
        let copies = copy_media::Copies::new(inbox.clone(), &config.copy);
        let watch = WatchShare::new(MediaWatch::new(&config.watch, inbox.clone())?);
        let waveform_reader = waveform_reader::WaveformReader::new(
            inbox.clone(),
            config.waveform,
            config.waveform_timeout,
            config.probe_clock.clone(),
        );
        #[cfg(feature = "test-support")]
        let picture_limit = config.picture_probe_limit;
        #[cfg(not(feature = "test-support"))]
        let picture_limit = crate::stage_probe::PROBE_PROCESS_LIMIT;
        let picture = crate::stage_probe::picture_probe(
            config.stage_host.as_ref().map(|h| h.program.clone()),
            picture_limit,
        );
        #[cfg(feature = "test-support")]
        let picture: crate::stage_probe::PictureProbe = match config.picture_probe {
            Some(probe) => Arc::new(probe),
            None => picture,
        };
        let mut pool = ProbePool::new(
            inbox.clone(),
            config.probe,
            picture,
            Arc::clone(&config.watch.fs),
            config.probe_timeout,
            config.probe_clock.clone(),
        )?;
        if let Some(volume) = config.probe_volume {
            pool.set_volume_of(volume);
        }
        let (cue_outputs, device_outputs) = (mixer.cue_outputs(), mixer.device_outputs());
        let dezip = openlab_audio::dezip_frames(mixer.sample_rate());
        let patches = Patches::new(config.mixer_patches, cue_outputs, device_outputs, dezip)
            .with_silent(mixer.silent_patch());
        let name = match backend.device() {
            Some(d) => d.info().name.clone(),
            None => config
                .devices
                .first()
                .map(|d| d.name.clone())
                .unwrap_or_default(),
        };
        let outputs = Outputs::new(
            Output {
                name,
                mixer,
                backend,
            },
            rate.get(),
        );
        // Not essential: without the thread default mappings stay in memory (warned below).
        let (settings_writer, writer_error) = match &config.app_dirs {
            Some(dirs) => match crate::persist::SettingsWriter::spawn(dirs.clone()) {
                Ok(w) => (Some(w), None),
                Err(e) => (None, Some(e.to_string())),
            },
            None => (None, None),
        };
        let observe = Observe::new(&config);
        let program = config.stage_host.as_ref().map(|h| h.program.clone());
        let still = program.map(still_reader::StillMaker::with_stage);
        #[cfg(feature = "test-support")]
        let still = config.still.clone().or(still);
        let guests = guests::Guests::new(config.guests.clone(), &config.machine, still);
        let none = NoDoc {
            ws: Workspace::new_empty(
                openlab_core::WorkspaceId(uuid::Uuid::nil()),
                openlab_core::CueListId(uuid::Uuid::nil()),
                openlab_core::PatchId(uuid::Uuid::nil()),
                openlab_core::NetworkPatchId(uuid::Uuid::nil()),
            ),
            engine: CueEngine::new(engine_config),
        };
        let own_addresses = (config.osc.as_ref())
            .map(|osc| osc.own_addresses())
            .unwrap_or_default();
        let mut eng = Engine {
            outputs,
            streamer,
            voice_ids: VoiceIds::new(),
            patches,
            playable: Vec::new(),
            outputs_dirty: true,
            auditions: Default::default(),
            output_warned: std::collections::HashSet::new(),
            unusable: std::collections::HashMap::new(),
            settings_writer,
            mapping_warned: std::collections::HashSet::new(),
            unwritable_warned: false,
            out: Outbound::new(outbound),
            docs,
            templates: templates::Templates::default(),
            copies,
            config,
            rate,
            block,
            now_floor: 0,
            last_tick_rendered: 0,
            last_tick_stalled: false,
            local_time: (None, None),
            cue_outputs,
            device_outputs,
            seen: Seen::default(),
            stage_reports: 0,
            stage_faults: faults::StageFaults::default(),
            last_meters: None,
            last_meter_read: None,
            meter_round: None,
            out_peaks: vec![0.0; device_outputs],
            bus_peaks: Vec::new(),
            meter_ids: Vec::new(),
            meter_peaks: Vec::new(),
            observe,
            pool,
            waveform_reader,
            watch,
            watch_batches: Vec::new(),
            net_switches: Arc::default(),
            own_addresses,
            own: Default::default(),
            timecode_disabled: AtomicBool::new(false),
            timecode_input_disabled: false,
            network_external_input_disabled: false,
            network_local_input_disabled: false,
            midi: midi::Midi::start(&midi_config, inbox.clone()),
            inputs: inputs::Inputs::start(&input_config, inbox.clone(), block),
            lookups: LookupThreads::default(),
            chains: chain_builder::ChainBuilder::start(inbox.clone())?,
            chain_ticket: 0,
            ringing: std::collections::HashSet::new(),
            output_chains: Default::default(),
            over_budget: std::collections::BTreeMap::new(),
            inbox,
            stages: stages::Stages::default(),
            fonts: fonts::FontChecks::default(),
            pictures: pictures::Pictures::default(),
            aside: audition_pictures::AuditionPictures::default(),
            stopped_since: ahead::Stopped::new(),
            called_off_told: 0,
            called_off: Default::default(),
            overdue: Default::default(),
            next_doc: 0,
            open_docs: 0,
            primes: std::collections::BTreeMap::new(),
            loaded: std::collections::BTreeMap::new(),
            primes_changed: false,
            opened: Vec::new(),
            listed: Vec::new(),
            list_unsent: false,
            closed_unsent: Vec::new(),
            awake: false,
            quitting: false,
            by_console: false,
            osc_work: osc_words::Work::default(),
            osc_reads: osc_words::Work::default(),
            guests,
        };
        if let Some(e) = writer_error {
            eng.record(
                LogKind::Engine,
                LogLevel::Warn,
                format!(
                    "could not start the settings writer ({e}); this machine's settings will not be saved"
                ),
                None,
                None,
            );
        }
        eng.record(
            LogKind::Engine,
            LogLevel::Info,
            format!(
                "openlab-engine {} started, {} Hz, {} frames per block",
                env!("CARGO_PKG_VERSION"),
                rate,
                block
            ),
            None,
            None,
        );
        eng.refresh_playable();
        eng.size_meters();
        eng.check_buffer(0);
        let mut control = Self {
            eng,
            docs: Vec::new(),
            none,
        };
        control.eng.outputs.pump();
        // Started now, so its displays are known by the time a new workspace asks for stages.
        control.eng.start_stage_host();
        Ok(control)
    }

    /// The first doc with the engine (unit tests).
    #[cfg(test)]
    fn first_cx(&mut self) -> DocCx<'_> {
        DocCx {
            eng: &mut self.eng,
            doc: &mut self.docs[0],
        }
    }

    /// Doc `id` with the engine.
    fn cx_of(&mut self, id: DocId) -> Option<DocCx<'_>> {
        let doc = self.docs.iter_mut().find(|d| d.id == id)?;
        Some(DocCx {
            eng: &mut self.eng,
            doc,
        })
    }

    /// Runs `f` on every open doc in open order.
    fn each_doc(&mut self, mut f: impl FnMut(&mut DocCx<'_>)) {
        let eng = &mut self.eng;
        for doc in &mut self.docs {
            f(&mut DocCx {
                eng: &mut *eng,
                doc,
            });
        }
    }

    /// The open docs, in open order.
    fn open_docs(&self) -> impl Iterator<Item = &Doc> {
        self.docs.iter()
    }
}

impl Engine {
    /// The scheduling time: the earliest sample a command can still hit.
    fn now(&self) -> SampleTime {
        self.outputs
            .rendered()
            .saturating_add(self.block)
            .max(self.now_floor)
    }

    /// The sample the listener hears now on the primary device: its latest clock anchor read
    /// at the host's time (`ControlConfig::host_clock`, [`Outputs::heard_at`]), so after the scheduling time by a block and
    /// a little more and by the device's output latency. The scheduling time where that is not
    /// known (no timestamps, the offline driver, the primary away). Never more than
    /// [`MAX_HEARD_LAG_S`] behind it, whatever a device reports.
    fn heard(&self) -> SampleTime {
        let now = self.now();
        let heard = (self.config.host_clock)().and_then(|ns| self.outputs.heard_at(ns));
        #[cfg(feature = "test-support")]
        let heard = heard.or_else(|| self.offline_heard());
        let lag = openlab_core::seconds_to_samples(MAX_HEARD_LAG_S, self.rate);
        let floor = now.saturating_sub(lag);
        heard.map_or(now, |h| h.min(now).max(floor))
    }

    /// Test support: the offline driver taken as a device whose sound reaches the listener
    /// `ControlConfig::output_latency` after it is rendered.
    #[cfg(feature = "test-support")]
    fn offline_heard(&self) -> Option<SampleTime> {
        let latency = self.config.output_latency?;
        let Backend::Offline = self.outputs.primary().backend else {
            return None;
        };
        let frames = latency.as_secs_f64() * f64::from(self.rate.get());
        Some(self.rendered().saturating_sub(frames as SampleTime))
    }

    /// The master clock: samples of show time rendered ([`Outputs::rendered`]).
    fn rendered(&self) -> SampleTime {
        self.outputs.rendered()
    }

    /// The engine started with no output device and its primary has not played since
    /// ([`devices::start_waiting`]).
    fn no_device_yet(&self) -> bool {
        self.outputs
            .primary()
            .backend
            .device()
            .is_some_and(|d| !d.has_opened())
    }

    /// The devices patches resolve against, from the outputs that play. The offline driver
    /// renders every configured device's patches into its one mixer.
    fn refresh_playable(&mut self) {
        let mut playable = Vec::new();
        for (key, o) in self.outputs.iter() {
            match &o.backend {
                Backend::Device(d) if !d.is_down() && !d.is_parked() => {
                    playable.push((playable_device(d), key));
                }
                Backend::Device(_) => {}
                Backend::Offline => {
                    playable.extend(self.config.devices.iter().map(|d| (d.clone(), key)));
                }
            }
        }
        self.playable = playable;
    }

    /// Voice-meter and output-meter buffers for every output's mixer.
    fn size_meters(&mut self) {
        let cap: usize = self
            .outputs
            .iter()
            .map(|(_, o)| o.mixer.voice_meter_capacity())
            .sum();
        self.device_outputs = self
            .outputs
            .iter()
            .map(|(_, o)| o.mixer.device_outputs())
            .max()
            .unwrap_or(1);
        self.meter_ids = vec![VoiceId(0); cap];
        self.meter_peaks = vec![0.0; cap * self.cue_outputs.max(1)];
        self.out_peaks = vec![0.0; self.device_outputs * self.outputs.len()];
        self.bus_peaks =
            vec![0.0; self.outputs.len() * self.patches.capacity() * self.cue_outputs.max(1)];
    }

    /// Reads every mixer's voice meters into `meter_ids`/`meter_peaks`, one after another.
    /// Returns the voices listed.
    fn read_voice_meters(&mut self) -> usize {
        let outs = self.cue_outputs.max(1);
        let mut n = 0;
        for o in self.outputs.iter_mut() {
            let (Some(ids), Some(peaks)) = (
                self.meter_ids.get_mut(n..),
                self.meter_peaks.get_mut(n.saturating_mul(outs)..),
            ) else {
                break;
            };
            n += o.mixer.read_voice_meters_into(ids, peaks);
        }
        n
    }

    /// Reads every mixer's output meters into `out_peaks`, output `k`'s at `k * device_outputs`
    /// (as many as its mixer has), and its patch bus meters into `bus_peaks`.
    fn read_output_meters(&mut self) {
        for key in 0..self.outputs.len() {
            self.read_output_meters_of(key);
        }
    }

    /// [`Self::read_output_meters`] of output `key` alone; returns whether it exists.
    fn read_output_meters_of(&mut self, key: OutputKey) -> bool {
        let n = self.device_outputs;
        let (slots, rows) = (self.patches.capacity(), self.cue_outputs.max(1));
        let Some(o) = self.outputs.get_mut(key) else {
            return false;
        };
        let width = o.mixer.device_outputs().min(n);
        if let Some(out) = self.out_peaks.get_mut(key * n..key * n + width) {
            o.mixer.read_output_meters_into(out);
        }
        for slot in 0..slots {
            let at = (key * slots + slot) * rows;
            if let Some(out) = self.bus_peaks.get_mut(at..at + rows) {
                out.fill(0.0);
                o.mixer.read_patch_meters_into(slot, out);
            }
        }
        true
    }

    /// Throws away the output and patch bus peaks output `key`'s mixer still holds: what it
    /// rendered before its device was lost, which no meter may show once the device is back.
    fn drop_held_meters(&mut self, key: OutputKey) {
        if !self.read_output_meters_of(key) {
            return;
        }
        let n = self.device_outputs;
        if let Some(out) = self.out_peaks.get_mut(key * n..(key + 1) * n) {
            out.fill(0.0);
        }
        let (slots, rows) = (self.patches.capacity(), self.cue_outputs.max(1));
        if let Some(out) = self
            .bus_peaks
            .get_mut(key * slots * rows..(key + 1) * slots * rows)
        {
            out.fill(0.0);
        }
    }

    /// The bus meters of `slot` on output `key`'s mixer: one per cue output, as last read.
    pub(super) fn bus_peaks(&self, key: OutputKey, slot: u16) -> &[f32] {
        let (slots, rows) = (self.patches.capacity(), self.cue_outputs.max(1));
        let at = (key * slots + usize::from(slot)) * rows;
        self.bus_peaks.get(at..at + rows).unwrap_or(&[])
    }

    /// Says on `config.awake` whether the computer must stay awake, when that changes, and tells the
    /// stage hosts, which the system is not to slow down meanwhile. Never
    /// blocks (unbounded channel; a power thread that is gone is ignored).
    fn keep_awake(&mut self, awake: bool) {
        if awake != self.awake {
            self.awake = awake;
            self.tell_stage_hosts_show_on(awake);
            if let Some(tx) = &self.config.awake {
                let _ = tx.send(awake);
            }
        }
    }

    /// A fresh doc id (never reused); `None` once the counter is spent (2^64 opens).
    fn take_doc_id(&mut self) -> Option<DocId> {
        let id = self.next_doc;
        self.next_doc = id.checked_add(1)?;
        Some(DocId(id))
    }

    /// PB-10: which kinds of network output are off.
    fn network_output(&self) -> NetworkOutputOverrides {
        self.net_switches.off()
    }

    /// Whether the Timecode output override is on.
    fn timecode_disabled(&self) -> bool {
        self.timecode_disabled.load(Ordering::SeqCst)
    }

    /// A message for the show log and every client's `log`.
    fn log(&mut self, level: LogLevel, message: String) {
        self.log_kind(LogKind::Engine, level, message);
    }

    fn log_device(&mut self, level: LogLevel, message: String) {
        self.log_kind(LogKind::Device, level, message);
    }

    /// While the device is down, voice stops are dated on the first sample the mixer renders
    /// when it is back (sample time stands still meanwhile, and `now` is one block past it):
    /// a stopped voice must not play one more block after the outage.
    fn stop_floor(&self) -> Option<SampleTime> {
        let primary = self.outputs.primary();
        (!primary.is_up()).then(|| {
            self.outputs
                .master_date(0, primary.mixer.samples_rendered())
        })
    }

    /// Sends commands, each to the mixer of the device its voice plays on, as batches each
    /// mixer applies whole.
    fn send_commands(&mut self, commands: Vec<(SampleTime, CommandKind)>) {
        self.send_routed(commands, false);
    }

    /// [`Self::send_commands`]; `guest`: commands of auditions' voices, in the room the mixers
    /// set aside for them.
    fn send_routed(&mut self, commands: Vec<(SampleTime, CommandKind)>, guest: bool) {
        for commands in stops_apart(commands) {
            let commands = ramps_together(commands);
            let patches = &self.patches;
            let routed = self
                .outputs
                .route(commands, |slot| patches.slot_output(slot));
            for (key, batch) in routed {
                if !guest {
                    self.send_to(key, batch);
                } else if let Some(output) = self.outputs.get_mut(key) {
                    output.mixer.send_guest_batch(batch);
                }
            }
        }
    }

    /// The end of a hard stop of all of `doc` on `now`, after the stops the cue engine asked for:
    /// every mixer cuts whatever of the show and its auditions still sounds, also a voice the
    /// control thread has lost track of (told by [`Control::health`]).
    fn sweep(&mut self, doc: DocId, now: SampleTime) {
        let floor = self.stop_floor();
        for (key, at) in self.outputs.sweep_dates(now, floor) {
            let sweep = |guest| vec![(at, CommandKind::StopShow { show: doc.0, guest })];
            self.send_to(key, sweep(false));
            if let Some(output) = self.outputs.get_mut(key) {
                output.mixer.send_guest_batch(sweep(true));
            }
        }
    }

    /// Sends patch-slot commands dated `at`, each to the output it names.
    fn send_on(&mut self, at: SampleTime, commands: Vec<(OutputKey, CommandKind)>) {
        let mut by_output: Vec<(OutputKey, Vec<(SampleTime, CommandKind)>)> = Vec::new();
        for (key, kind) in commands {
            match by_output.iter_mut().find(|(k, _)| *k == key) {
                Some((_, batch)) => batch.push((at, kind)),
                None => by_output.push((key, vec![(at, kind)])),
            }
        }
        for (key, batch) in by_output {
            let batch = self.outputs.dated_on(key, batch);
            self.send_to(key, batch);
        }
    }

    /// Sends commands already dated in output `key`'s samples, as batches its mixer applies
    /// whole.
    fn send_to(&mut self, key: OutputKey, mut commands: Vec<(SampleTime, CommandKind)>) {
        let Some(output) = self.outputs.get_mut(key) else {
            return;
        };
        let mut refused = false;
        while !commands.is_empty() {
            let rest = commands.split_off(commands.len().min(COMMAND_CAPACITY));
            // Cannot fail: the batch is at most the queue's size.
            refused |= output.mixer.send_batch(commands).is_err();
            commands = rest;
        }
        if refused {
            self.log(LogLevel::Error, "mixer batch refused".to_owned());
        }
    }
}

/// Stops sent with nothing but ramps (a Panic or Stop All that also holds a running Fade cue's
/// levels where they are) go first, as a batch of their own, so they can overtake ramps held
/// ahead of them (`MixerController::pump`). Their order against those ramps does not matter: a
/// stop and a ramp move different gains, and a ramp of a voice already gone is ignored. Any
/// other mix (a start, a move) is sent as it is.
fn stops_apart(commands: Vec<(SampleTime, CommandKind)>) -> Vec<Vec<(SampleTime, CommandKind)>> {
    let stop = |k: &CommandKind| matches!(k, CommandKind::StopVoice { .. });
    let ramp = |k: &CommandKind| matches!(k, CommandKind::Ramp { .. } | CommandKind::ShapedRamp(_));
    if !commands.iter().all(|(_, k)| stop(k) || ramp(k)) {
        return vec![commands];
    }
    let (stops, ramps): (Vec<_>, Vec<_>) = commands.into_iter().partition(|(_, k)| stop(k));
    [stops, ramps]
        .into_iter()
        .filter(|b| !b.is_empty())
        .collect()
}

/// Each run of ramps of one voice with the same date and fade (a matrix edit, a Fade cue's start)
/// becomes one `RampSet`, whatever made them: it fits the queue whole however large, so the mixer
/// never renders part of it and nothing sent after it waits behind it. A longer run than any edit
/// makes is split at `MAX_RAMP_SET`, the parts applying in order on the same date, so what one
/// command costs the audio thread is bounded.
fn ramps_together(commands: Vec<(SampleTime, CommandKind)>) -> Vec<(SampleTime, CommandKind)> {
    let mut out = Vec::with_capacity(commands.len());
    let mut run = None;
    let mut gains = Vec::new();
    // The shaped run being gathered: its gains grow in one Vec and are boxed once when the run
    // ends, so a Fade over thousands of gains is not copied again for every gain it adds.
    let mut shaped: Option<ShapedRun> = None;
    for (at, kind) in commands {
        // Ramps on one Fade cue curve go as one shaped ramp the same way.
        if let CommandKind::ShapedRamp(mut r) = kind {
            end_ramp_run(run.take(), &mut gains, &mut out);
            match &mut shaped {
                Some((t, last, all))
                    if *t == at
                        && last.voice == r.voice
                        && last.frames == r.frames
                        && last.shape == r.shape
                        && all.len() + r.gains.len() <= MAX_RAMP_SET =>
                {
                    all.extend_from_slice(&r.gains);
                }
                _ => {
                    end_shaped_run(shaped.take(), &mut out);
                    let all = std::mem::take(&mut r.gains).into_vec();
                    shaped = Some((at, r, all));
                }
            }
            continue;
        }
        end_shaped_run(shaped.take(), &mut out);
        if let CommandKind::Ramp {
            voice,
            target,
            gain,
            fade,
        } = kind
        {
            if run != Some((at, voice, fade)) || gains.len() >= MAX_RAMP_SET {
                end_ramp_run(run, &mut gains, &mut out);
                run = Some((at, voice, fade));
            }
            gains.push((target, gain));
        } else {
            end_ramp_run(run.take(), &mut gains, &mut out);
            out.push((at, kind));
        }
    }
    end_ramp_run(run, &mut gains, &mut out);
    end_shaped_run(shaped, &mut out);
    out
}

/// A shaped ramp being gathered: its date, the ramp, and the gains it has so far.
type ShapedRun = (SampleTime, Box<ShapedRamp>, Vec<(GainTarget, f32)>);

/// Sends a gathered shaped run with all its gains.
fn end_shaped_run(run: Option<ShapedRun>, out: &mut Vec<(SampleTime, CommandKind)>) {
    let Some((at, mut ramp, all)) = run else {
        return;
    };
    ramp.gains = all.into_boxed_slice();
    out.push((at, CommandKind::ShapedRamp(ramp)));
}

/// Sends a run of ramps as the plain `Ramp` it is if there is only one.
fn end_ramp_run(
    run: Option<(SampleTime, VoiceId, Fade)>,
    gains: &mut Vec<(GainTarget, f32)>,
    out: &mut Vec<(SampleTime, CommandKind)>,
) {
    let Some((at, voice, fade)) = run else { return };
    let kind = match gains.as_slice() {
        [(target, gain)] => CommandKind::Ramp {
            voice,
            target: *target,
            gain: *gain,
            fade,
        },
        _ => CommandKind::RampSet {
            voice,
            gains: gains.as_slice().into(),
            fade,
        },
    };
    gains.clear();
    out.push((at, kind));
}

impl Doc {
    /// The cue `id`, by the catalog's index: what is done for each of very many cues must not search
    /// the whole show.
    fn cue(&self, id: CueId) -> Option<&openlab_core::Cue> {
        let ws = self.model.ws();
        (self.media.index().locate(ws, id)).or_else(|| ws.find_cue(id))
    }

    /// A doc around a workspace, its cue engine and its catalog, before anything is sent for it.
    fn new(
        eng: &Engine,
        id: DocId,
        model: DocModel,
        weight: openlab_core::Weight,
        show_path: Option<PathBuf>,
        media: MediaCatalog,
    ) -> Self {
        let net = NetOut::shared(
            eng.config.net.clone(),
            eng.inbox.clone(),
            eng.config.sample_rate,
            id,
            Arc::clone(&eng.net_switches),
            Arc::clone(&eng.own_addresses),
            eng.lookups.clone(),
        );
        let main_list = model.ws().main_list();
        let sharing = eng.is_shared(model.ws().id, show_path.as_deref());
        Self {
            id,
            model,
            history: Histories::default(),
            sharing,
            weight,
            media,
            net,
            events: Vec::new(),
            events_routed: 0,
            seen_unsignalled: 0,
            seen_temp_targets: 0,
            voices: Voices::new(),
            auditions: Voices::for_auditions(),
            hushes: hush::Hushes::default(),
            always_audition: false,
            network_held_back: Vec::new(),
            held_back_by: Default::default(),
            checks: PlanChecks::default(),
            show_path,
            file: DocFile::new(),
            revision: 0,
            saved_revision: 0,
            runtime_seq: 0,
            deferred: Vec::new(),
            carries: Carries::default(),
            pending_media: Vec::new(),
            ready_media: Vec::new(),
            fonts_scan: true,
            fonts_touched: std::collections::BTreeSet::new(),
            primes_dirty: true,
            warnings_dirty: true,
            warnings: Vec::new(),
            model_change_walks: 0,
            resend_document: false,
            resend_warnings: false,
            last_progress: None,
            last_loaded: Vec::new(),
            last_patch_levels: Vec::new(),
            lost_progress: Vec::new(),
            meters_live: false,
            waveforms: waveforms::Waveforms::default(),
            show_mode: false,
            guides: std::collections::BTreeSet::new(),
            grids: stages::Grids::default(),
            underruns: std::collections::HashMap::new(),
            wall_clock: openlab_core::WallClockWatch::new(),
            wall_clock_watched: None,
            missed_times: Vec::new(),
            wall_clock_unknown: None,
            osc_capture: None,
            osc_capture_serial: 0,
            osc_told: osc_words::Told::default(),
            midi_capture: None,
            midi_capture_serial: 0,
            active_list: main_list,
            guest_acts: None,
            moves_aside: false,
            mover: None,
            movers: seen::Movers::default(),
            own_moves: seen::OwnMoves::default(),
            told_ms: 0,
            selections: guests::selections::Selections::default(),
            clashes_told: std::collections::BTreeSet::new(),
            midi_reports: midi::MidiReports::default(),
            timecode_in: timecode_in::TimecodeIn::default(),
            mic_patches: inputs::MicPatches::default(),
        }
    }

    /// The workspace as it is written to a show file or an autosave: the model's, plus the mode.
    pub(super) fn saved_workspace(&self) -> Workspace {
        let mut copy = self.model.ws().clone();
        copy.show_mode = self.show_mode;
        copy
    }

    fn document_state(&self) -> DocumentState {
        // The show computer's own; a guest is sent its own (`guests`).
        let history = self.history.of(None);
        DocumentState {
            path: self
                .show_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            dirty: self.revision != self.saved_revision,
            can_undo: history.can_undo(),
            can_redo: history.can_redo(),
            undo_name: history.undo_name(),
            redo_name: history.redo_name(),
            show_mode: self.show_mode,
            live_fade_preview: self.model.engine().live_fade_preview(),
            osc_capture: self.osc_capture,
            midi_capture: self.midi_capture,
            always_audition: self.always_audition,
            network_held_back: self.network_held_back.clone(),
        }
    }

    /// Everything a client needs to draw the show (docs/protocol.md, Snapshot).
    fn snapshot(&self) -> Snapshot {
        self.snapshot_with(None)
    }

    /// [`Self::snapshot`] with `workspace` as the snapshot's copy of the workspace when given
    /// (the caller made it from the model as it is now, off this thread).
    fn snapshot_with(&self, workspace: Option<Workspace>) -> Snapshot {
        let engine = self.model.engine();
        // A cue whose effects ring on may have no state of its own any more.
        let mut states: std::collections::BTreeMap<CueId, openlab_core::CueState> =
            engine.shown_states().collect();
        for cue in engine.tailing() {
            states.entry(cue).or_insert_with(|| engine.shown_state(cue));
        }
        let cue_states = states
            .into_iter()
            .map(|(cue, state)| CueStateEntry {
                cue,
                state: state.into(),
                reason: engine.state_reason(cue, state).map(Into::into),
                tailing: engine.is_tailing(cue),
                crossfade: (engine.is_crossfading_out(cue))
                    .then_some(openlab_core::protocol::WireCrossfade::Out),
            })
            .collect();
        let problems = self
            .model
            .engine()
            .broken_cues()
            .into_iter()
            .map(|(cue, problems)| CueProblems {
                cue,
                problems: problems.iter().map(WireProblem::from).collect(),
            })
            .collect();
        let group_warnings = engine.groups_with_problems();
        Snapshot {
            revision: self.revision,
            runtime_seq: self.runtime_seq,
            document: self.document_state(),
            workspace: workspace.unwrap_or_else(|| self.model.ws().clone()),
            cue_states,
            problems,
            group_warnings,
            playheads: self
                .model
                .ws()
                .cue_lists
                .iter()
                .map(|l| PlayheadEntry {
                    list: l.id,
                    cue: self.model.engine().playhead(l.id),
                    rev: self.model.engine().head(l.id).map_or(0, |(_, rev)| rev),
                })
                .collect(),
            active_list: self.active_list,
            previewing: self.model.engine().previewing().collect(),
            previews_fading: self.model.engine().previews_fading().collect(),
            played: self.model.engine().played().collect(),
            playlist_next: self
                .model
                .engine()
                .playlist_marks()
                .map(|(group, cue)| PlaylistNextEntry { group, cue })
                .collect(),
            warnings: self.warnings.clone(),
            media_durations: self.checks.media_durations(),
            shown_times: self.model.engine().shown_times(),
            auditioning: self.model.engine().auditioning().collect(),
        }
    }
}

/// One doc and the engine it plays on: the control loop's work for one workspace.
struct DocCx<'a> {
    eng: &'a mut Engine,
    doc: &'a mut Doc,
}

impl DocCx<'_> {
    /// The scheduling time ([`Engine::now`]).
    fn now(&self) -> SampleTime {
        self.eng.now()
    }

    /// [`Engine::stop_floor`].
    fn stop_floor(&self) -> Option<SampleTime> {
        self.eng.stop_floor()
    }
}

impl DocCx<'_> {
    /// [`Engine::send_commands`].
    fn send_commands(&mut self, commands: Vec<(SampleTime, CommandKind)>) {
        self.eng.send_commands(commands);
    }

    fn runtime(&mut self, changes: Vec<RuntimeChange>) {
        self.doc.runtime_seq += 1;
        self.eng.out.send(
            Some(self.doc.id),
            ServerMessage::Runtime {
                seq: self.doc.runtime_seq,
                changes,
            },
        );
    }

    fn document(&mut self) {
        self.tell_undo_states();
        let document = self.doc.document_state();
        self.doc.resend_document = !self
            .eng
            .out
            .send_state(Some(self.doc.id), ServerMessage::Document { document });
    }

    /// A message for the show log and every client's `log`.
    fn log(&mut self, level: LogLevel, message: String) {
        let message = self.tagged(message);
        self.eng.log(level, message);
    }
}

impl Control {
    /// Stops the show for shutdown: a hard stop of everything in every doc, carried out by the
    /// mixer; then a final recovery write of every doc with unsaved changes, waited for at most
    /// [`ControlConfig::shutdown_wait`]. With no doc open, only the
    /// mixer's queue is pumped.
    pub fn shutdown(&mut self) -> FinalWrites {
        self.eng.copies.stop_all();
        self.each_doc(|cx| {
            let now = cx.now();
            if cx.doc.model.engine().is_behind() {
                cx.hush(&TransportAction::HardStopAll);
            }
            // A second panic within the fade is a hard stop.
            cx.feed(Input::PANIC, now);
            cx.feed(Input::PANIC, now);
            // It has its turn after a GO under way, whose work is bounded.
            for _ in 0..MAX_LAST_CALLS {
                if cx.doc.model.engine().stops_of_all() == 0 {
                    break;
                }
                cx.feed(Input::Tick, now);
            }
            cx.eng.sweep(cx.doc.id, now);
            cx.doc.voices.clear_primes();
        });
        self.eng.outputs.pump();
        self.eng.keep_awake(false);
        // Side by side, so the link's end adds nothing to the longest a quit can take.
        let mut link = self.eng.stop_link();
        let wait = self.eng.config.shutdown_wait;
        let written = self.final_recovery_writes(wait);
        link.finish(crate::net::collab::STOP_WAIT);
        written
    }

    /// Whether the loop last asked to keep the computer awake (SM-07; tests).
    pub fn keeps_awake(&self) -> bool {
        self.eng.awake
    }
}

fn ok(id: openlab_core::protocol::RequestId, revision: Option<u64>) -> ServerMessage {
    ServerMessage::Result {
        id,
        outcome: Outcome::Ok(OkBody {
            revision,
            data: None,
        }),
    }
}

/// The one way an error reply is built.
fn failed(id: openlab_core::protocol::RequestId, error: ErrorBody) -> ServerMessage {
    ServerMessage::Result {
        id,
        outcome: Outcome::Error(error),
    }
}

fn fail(
    to: &ReplyTx,
    id: openlab_core::protocol::RequestId,
    code: ErrorCode,
    message: impl Into<String>,
) {
    reply(to, failed(id, ErrorBody::new(code, message)));
}

fn refused(id: openlab_core::protocol::RequestId, e: &CommandError) -> ServerMessage {
    failed(id, ErrorBody::from(e))
}

fn notice(code: &str, message: String, cue: Option<CueId>) -> WireWarning {
    WireWarning::notice(code, message, cue)
}

/// A notice about the audio device named `device`.
fn device_notice(code: &str, message: String, device: &str) -> WireWarning {
    WireWarning::device_notice(code, message, device)
}

fn request_name(r: &Request) -> &'static str {
    match r {
        Request::New { .. } => "new",
        Request::ListTemplates => "list_templates",
        Request::SaveTemplate { .. } => "save_template",
        Request::NewFromTemplate { .. } => "new_from_template",
        Request::RenameTemplate { .. } => "rename_template",
        Request::DeleteTemplate { .. } => "delete_template",
        Request::SetDefaultTemplate { .. } => "set_default_template",
        Request::Open { .. } => "open",
        Request::OpenRecovery { .. } => "open_recovery",
        Request::ScanRecovery => "scan_recovery",
        Request::InspectQlab { .. } => "inspect_qlab",
        Request::ImportQlab { .. } => "import_qlab",
        Request::DiscardRecovery { .. } => "discard_recovery",
        Request::Save => "save",
        Request::SaveAs { .. } => "save_as",
        Request::Relink { .. } => "relink",
        Request::CopyMedia => "copy_media",
        Request::ListDevices => "list_devices",
        Request::SetOutputDevice { .. } => "set_output_device",
        Request::Preferences => "preferences",
        Request::SetPreferences { .. } => "set_preferences",
        Request::OscState => "osc_state",
        Request::SetStandBack { .. } => "set_stand_back",
        Request::SetBufferSize { .. } => "set_buffer_size",
        Request::PreshowCheck => "preshow_check",
        Request::ListPatchMappings => "list_patch_mappings",
        Request::SequenceSpan { .. } => "sequence_span",
        Request::SetShowMode { .. } => "set_show_mode",
        Request::SetLiveFadePreview { .. } => "set_live_fade_preview",
        Request::SetAlwaysAudition { .. } => "set_always_audition",
        Request::SetAuditionWindows { .. } => "set_audition_windows",
        Request::SetOscCapture { .. } => "set_osc_capture",
        Request::SetMidiCapture { .. } => "set_midi_capture",
        Request::ListMidiDevices => "list_midi_devices",
        Request::ListInputDevices => "list_input_devices",
        Request::SetPatchMapping { .. } => "set_patch_mapping",
        Request::StorePatchMapping { .. } => "store_patch_mapping",
        Request::LogTail { .. } => "log_tail",
        Request::SetOutputOverrides { .. } => "set_output_overrides",
        Request::SetTimecodeInputOverride { .. } => "set_timecode_input_override",
        Request::SetNetworkInputOverrides { .. } => "set_network_input_overrides",
        Request::ListShowFiles { .. } => "list_show_files",
        Request::CueStill { .. } => "cue_still",
        Request::Snapshot => "snapshot",
        Request::Waveform { .. } => "waveform",
        Request::ListDisplays => "list_displays",
        Request::ListRouteDisplays => "list_route_displays",
        Request::SetRouteDisplay { .. } => "set_route_display",
        Request::StoreRouteDisplay { .. } => "store_route_display",
        Request::SetStageMonitor { .. } => "set_stage_monitor",
        Request::SetRouteGuides { .. } => "set_route_guides",
        Request::SetRegionGrids { .. } => "set_region_grids",
        Request::SetGridShade { .. } => "set_grid_shade",
        Request::SetGridBlends { .. } => "set_grid_blends",
        Request::Collaboration => "collaboration",
        Request::SetSharing { .. } => "set_sharing",
        Request::SetGuestRights { .. } => "set_guest_rights",
        Request::ForgetGuest { .. } => "forget_guest",
        Request::SetSelection { .. } => "set_selection",
        Request::SetAskFirst { .. } => "set_ask_first",
        Request::AnswerGuest { .. } => "answer_guest",
        Request::JoinShow { .. } => "join_show",
        Request::CancelJoin { .. } => "cancel_join",
        Request::SetRemoteRights { .. } => "set_remote_rights",
        Request::FindShows { .. } => "find_shows",
        Request::ListHosts => "list_hosts",
        Request::ForgetHost { .. } => "forget_host",
        #[cfg(feature = "test-support")]
        Request::StageTestCard { .. } => "stage_test_card",
        #[cfg(feature = "test-support")]
        Request::StageProbe { .. } => "stage_probe",
        #[cfg(feature = "test-support")]
        Request::DisplayProbe { .. } => "display_probe",
        #[cfg(feature = "test-support")]
        Request::MonitorProbe { .. } => "monitor_probe",
        #[cfg(feature = "test-support")]
        Request::Advance { .. } => "advance",
        #[cfg(feature = "test-support")]
        Request::LoseDevice { .. } => "lose_device",
        #[cfg(feature = "test-support")]
        Request::RestoreDevice { .. } => "restore_device",
        #[cfg(feature = "test-support")]
        Request::DropOut { .. } => "drop_out",
        #[cfg(feature = "test-support")]
        Request::SetDefaultDevice { .. } => "set_default_device",
        #[cfg(feature = "test-support")]
        Request::MidiPlug { .. } => "midi_plug",
        #[cfg(feature = "test-support")]
        Request::MidiUnplug { .. } => "midi_unplug",
        #[cfg(feature = "test-support")]
        Request::MidiPlay { .. } => "midi_play",
        #[cfg(feature = "test-support")]
        Request::MidiSent => "midi_sent",
        #[cfg(feature = "test-support")]
        Request::InputPlug { .. } => "input_plug",
        #[cfg(feature = "test-support")]
        Request::InputUnplug { .. } => "input_unplug",
        #[cfg(feature = "test-support")]
        Request::InputAccess { .. } => "input_access",
        #[cfg(feature = "test-support")]
        Request::InputLtc { .. } => "input_ltc",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlab_core::Cue;

    /// #291: a Panic's stops sent with a Fade cue's hold ramps go apart, first, so they can
    /// overtake ramps held ahead of them; with anything else in the batch it is kept whole.
    #[test]
    fn stops_sent_with_only_ramps_go_first_in_a_batch_of_their_own() {
        let stop = |v| CommandKind::StopVoice {
            voice: VoiceId(v),
            fade: Fade::NONE,
        };
        let ramp = |v| CommandKind::Ramp {
            voice: VoiceId(v),
            target: GainTarget::Master,
            gain: 0.5,
            fade: Fade::NONE,
        };
        let shape = |b: Vec<Vec<(SampleTime, CommandKind)>>| -> Vec<Vec<(SampleTime, bool)>> {
            b.into_iter()
                .map(|b| {
                    b.into_iter()
                        .map(|(at, k)| (at, matches!(k, CommandKind::StopVoice { .. })))
                        .collect()
                })
                .collect()
        };
        let panic = vec![(1, ramp(1)), (2, stop(2)), (3, ramp(3)), (4, stop(4))];
        assert_eq!(
            shape(stops_apart(panic)),
            [vec![(2, true), (4, true)], vec![(1, false), (3, false)]]
        );
        assert_eq!(shape(stops_apart(vec![(5, stop(1))])), [vec![(5, true)]]);
        let mixed = vec![(1, stop(1)), (1, CommandKind::SetMaster { gain: 1.0 })];
        assert_eq!(stops_apart(mixed).len(), 1);
    }

    /// Ramps of one voice, date and fade become one command, in order; anything else between or
    /// different starts another.
    #[test]
    fn a_run_of_ramps_of_one_voice_date_and_fade_is_one_command() {
        let a = GainTarget::Master;
        let b = GainTarget::CueOutput(1);
        let ramp = |v, target, gain, fade| CommandKind::Ramp {
            voice: VoiceId(v),
            target,
            gain,
            fade,
        };
        let long = Fade::new(100, openlab_audio::Curve::SCurve);
        let got = ramps_together(vec![
            (5, ramp(1, a, 0.1, Fade::NONE)),
            (5, ramp(1, b, 0.2, Fade::NONE)),
            // Other voice, date, fade: each its own.
            (5, ramp(2, a, 0.3, Fade::NONE)),
            (6, ramp(2, a, 0.4, Fade::NONE)),
            (6, ramp(2, a, 0.5, long)),
            (6, CommandKind::SetMaster { gain: 1.0 }),
            // A run does not reach across another command.
            (6, ramp(2, b, 0.6, long)),
        ]);
        assert_eq!(got.len(), 6, "{got:?}");
        let CommandKind::RampSet { voice, gains, fade } = &got[0].1 else {
            panic!("{got:?}");
        };
        assert_eq!(got[0].0, 5);
        assert_eq!((*voice, *fade), (VoiceId(1), Fade::NONE));
        assert_eq!(&**gains, [(a, 0.1), (b, 0.2)]);
        assert!(
            got[1..]
                .iter()
                .all(|(_, k)| !matches!(k, CommandKind::RampSet { .. }))
        );
        assert!(matches!(got[4].1, CommandKind::SetMaster { .. }));
    }

    /// A run longer than any edit (several Fades of one voice in one batch) is split, in order.
    #[test]
    fn a_run_of_ramps_is_split_at_the_largest_set() {
        let ramp = |gain| CommandKind::Ramp {
            voice: VoiceId(1),
            target: GainTarget::Master,
            gain,
            fade: Fade::NONE,
        };
        let n = MAX_RAMP_SET * 2 + 3;
        let got = ramps_together((0..n).map(|k| (7, ramp(k as f32))).collect());
        let mut seen = 0.0;
        let sizes: Vec<usize> = got
            .iter()
            .map(|(at, kind)| {
                assert_eq!(*at, 7);
                let CommandKind::RampSet { gains, .. } = kind else {
                    panic!("{kind:?}");
                };
                for (_, g) in &**gains {
                    assert_eq!(*g, seen);
                    seen += 1.0;
                }
                gains.len()
            })
            .collect();
        assert_eq!(sizes, [MAX_RAMP_SET, MAX_RAMP_SET, 3]);
    }

    /// Shaped ramps of one voice, date, length and curve gather into one command per
    /// `MAX_RAMP_SET`, in order; another command between them ends the run.
    #[test]
    fn a_run_of_shaped_ramps_is_one_command_split_at_the_largest_set() {
        use openlab_audio::{FadeShape, ShapeDomain, ShapeKind, ShapeSide};
        let side = |kind| ShapeSide::new(kind, 1.0, &[0.0, 1.0], &[0.0, 1.0]).unwrap();
        let shape = FadeShape::new(
            ShapeDomain::Slider,
            -60.0,
            side(ShapeKind::SCurve),
            side(ShapeKind::SCurve),
        );
        let ramp = |gain| {
            CommandKind::ShapedRamp(Box::new(ShapedRamp {
                voice: VoiceId(1),
                gains: Box::new([(GainTarget::Master, gain)]),
                frames: 100,
                shape,
            }))
        };
        let n = MAX_RAMP_SET + 2;
        let mut commands: Vec<_> = (0..n).map(|k| (7, ramp(k as f32))).collect();
        commands.push((7, CommandKind::SetMaster { gain: 1.0 }));
        commands.push((7, ramp(n as f32)));
        let got = ramps_together(commands);
        let mut seen = 0.0;
        let sizes: Vec<usize> = got
            .iter()
            .filter_map(|(at, kind)| {
                assert_eq!(*at, 7);
                let CommandKind::ShapedRamp(r) = kind else {
                    return None;
                };
                for (_, g) in &*r.gains {
                    assert_eq!(*g, seen);
                    seen += 1.0;
                }
                Some(r.gains.len())
            })
            .collect();
        assert_eq!(sizes, [MAX_RAMP_SET, 2, 1]);
        assert!(matches!(got[2].1, CommandKind::SetMaster { .. }));
    }

    pub(super) fn memo_show() -> crate::control::offline::OfflineShow {
        let mixer = openlab_audio::MixerConfig {
            sample_rate: 8000,
            output_channels: 2,
            cue_outputs: openlab_audio::MAX_CUE_OUTPUTS,
            max_block_frames: 64,
            max_voices: 8,
            max_voice_channels: 2,
            patches: 1,
            lookahead_ms: 500,
        };
        crate::control::offline::OfflineShow::new(
            memo_workspace(10.0),
            mixer,
            ControlConfig::new(8000, 64),
        )
        .unwrap()
    }

    pub(super) fn memo_workspace(pre_wait: f64) -> Workspace {
        Workspace {
            midi_patches: Vec::new(),
            input_patches: Vec::new(),
            id: openlab_core::WorkspaceId(uuid_zero()),
            name: String::new(),
            settings: openlab_core::WorkspaceSettings {
                midi_controls: Default::default(),
                log_midi_in: false,
                log_midi_out: false,
                audition: openlab_core::AuditionOutputs::default(),
                min_go_interval: 0.0,
                panic_duration: 1.0,
                osc_access: openlab_core::OscAccess::default(),
                output_max_db: 12.0,
                output_min_db: -60.0,
                hotkeys: openlab_core::TransportHotkeys::default(),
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
            patches: vec![],
            network_patches: vec![],
            routes: Vec::new(),
            stages: Vec::new(),
            show_mode: false,
            cue_lists: vec![openlab_core::CueList {
                number: None,
                id: openlab_core::CueListId(uuid_zero()),
                name: String::new(),
                cues: vec![Cue {
                    id: CueId(uuid_zero()),
                    number: None,
                    name: String::new(),
                    notes: String::new(),
                    notes_runs: Vec::new(),
                    color: openlab_core::CueColor::None,
                    second_color: openlab_core::CueColor::None,
                    flagged: false,
                    armed: true,
                    auto_load: false,
                    skip_if_disarmed: false,
                    pre_wait,
                    post_wait: 0.0,
                    continue_mode: openlab_core::ContinueMode::DoNotContinue,
                    triggers: openlab_core::Triggers {
                        midi: Default::default(),
                        hotkey: None,
                        hotkey_enabled: true,
                        wall_clock: Default::default(),
                        timecode: Default::default(),
                    },
                    second_trigger: openlab_core::SecondTrigger::Nothing,
                    second_trigger_on_release: false,
                    fade_and_stop_others: openlab_core::FadeAndStopOthers::default(),
                    duck_others: openlab_core::DuckOthers::default(),
                    cart_position: None,
                    kind: openlab_core::CueKind::Memo,
                }],
                timecode: Default::default(),
                cart: None,
                settings: Default::default(),
            }],
        }
    }

    pub(super) fn uuid_zero() -> uuid::Uuid {
        uuid::Uuid::from_u128(0)
    }
}
