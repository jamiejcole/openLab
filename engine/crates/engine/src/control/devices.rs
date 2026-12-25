// SPDX-License-Identifier: GPL-3.0-or-later

//! The output device behind the control loop (NFR-08): the
//! device list, loss detection, and close/reopen with backoff.
//!
//! Opening, closing and listing a device can block in the host's audio system (CoreAudio holds
//! locks while a device goes away), and a cpal stream may not leave the thread that opened it.
//! So opening and closing run on one device thread (`openlab-device`), which owns the stream,
//! and listing on another (`openlab-device-list`), so a hung open or close cannot stop the list
//! from being read. Both answer through the control inbox ([`Inbox::Device`]); the control
//! thread never calls the device layer. [`Device`] is the control thread's side: it decides
//! when to list, close and reopen, and watches for jobs that never finish, from a wall clock
//! that tests inject ([`WallClock`]). What the show does when the device goes (stopping the cues
//! that play on it) is the control loop's (`control/device_events.rs`).

use std::collections::VecDeque;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use openlab_audio::{
    DeviceError, DeviceMonitor, HostLink, Mixer, MixerPending, OpenError, OpenErrorKind,
    OpenRequest, OutputStream, StreamErrors, open_output, output_devices, reopen_delay_ms,
};

use super::Inbox;

/// A reopened stream that has played this long resets the reopen backoff; one lost sooner
/// keeps it growing.
pub const STABLE_UP: Duration = Duration::from_secs(5);
/// How often the device list is read (hot-plug; a device the host stops calling back for
/// without an error shows as gone from the list).
pub const DEVICE_POLL: Duration = Duration::from_secs(1);
/// Stall watchdog, first stage: a running stream silent for the longer of this and
/// [`STALL_WARN_PERIODS`] buffer periods raises the `device_stalled` warning. Nothing stops.
pub const STALL_WARN_MIN: Duration = Duration::from_millis(500);
/// Buffer periods of silence for the warning, for big buffers.
pub const STALL_WARN_PERIODS: u32 = 20;
/// Second stage: silence for the longer of this and [`STALL_LOSS_PERIODS`] buffer periods is a
/// device loss (reason `stalled`).
pub const STALL_LOSS_MIN: Duration = Duration::from_secs(3);
/// Buffer periods of silence for the loss, for big buffers.
pub const STALL_LOSS_PERIODS: u32 = 50;
/// Supervisor samples inside the silent window before either stage may fire: only silence the
/// supervisor watched at its normal cadence counts.
pub const STALL_MIN_SAMPLES: u32 = 10;
/// The warning goes only after callbacks have run without a silence of the warning limit for
/// one warning limit (a device that stutters keeps it up).
/// At most one stall warn log per this long, with the number of stalls since.
pub const STALL_LOG_EVERY: Duration = Duration::from_secs(10);
/// Sliding window of watched time over which a stream that delivered half its audio or less is
/// a loss.
pub const STALL_WINDOW: Duration = Duration::from_secs(10);
/// The window needs this much watched time before it can declare a loss.
pub const STALL_WINDOW_MIN: Duration = Duration::from_secs(8);
/// The least gap between two supervisor samples that is no evidence (the process was frozen,
/// the thread starved); the bound is the longer of this and an eighth of the warning limit.
pub const STALL_MAX_GAP: Duration = Duration::from_millis(100);
/// How much further the system clock (which counts sleep) may move than the monotonic one, or
/// the monotonic one itself, between two samples before the computer is taken to have slept.
pub const SLEEP_SLACK: Duration = Duration::from_secs(1);
/// An open or close the device thread has not finished, or a mixer the host library has not
/// handed back, after this long makes the device unrecoverable until openLab restarts (a late
/// answer still counts). Also how long a list read may take before it is reported stuck.
pub const DEVICE_JOB_TIMEOUT: Duration = Duration::from_secs(10);
/// How long [`start`] waits for the first open.
pub const FIRST_OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// An output device as the host lists it.
pub type ListedDevice = openlab_audio::DeviceInfo;

/// Which open output device a device-thread answer is about: its place in the engine's table of
/// outputs (0 is the primary device, opened at start; the place is never reused in a run).
pub type OutputKey = usize;

/// The wall clock of the device policy (backoff, list polling, watchdog). Tests inject
/// their own.
pub type WallClock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The system's monotonic clock, which stands while the computer sleeps: the master clock runs on it
/// while the primary device is away, and a show stands still in a sleep as it does on a device.
/// `Instant` is that clock on macOS and Linux; on Windows it counts sleep.
pub fn system_clock() -> WallClock {
    #[cfg(windows)]
    {
        let (start, awake) = (Instant::now(), openlab_adapters::time_awake());
        Arc::new(move || start + openlab_adapters::time_awake().saturating_sub(awake))
    }
    #[cfg(not(windows))]
    Arc::new(Instant::now)
}

/// A clock that keeps counting while the computer sleeps (the monotonic [`WallClock`] stops,
/// [`system_clock`]): compared with it between two samples, it shows a sleep. Tests inject their own.
pub type SleepClock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// The system clock.
pub fn system_sleep_clock() -> SleepClock {
    Arc::new(SystemTime::now)
}

/// What the device thread uses to reach the host's audio system: cpal ([`CpalDevices`]), or a
/// stand-in in tests. Every call may block.
pub trait DeviceLayer: Send {
    /// Opens `request`'s device for `mixer` and starts it. On failure the mixer comes back in
    /// the [`OpenFailure`].
    fn open(
        &mut self,
        mixer: Mixer,
        request: &OpenRequest,
    ) -> Result<Box<dyn OpenStream>, OpenFailure>;
    /// What reads the device list, on its own thread.
    fn lister(&self) -> Box<dyn DeviceLister>;
    /// A layer for another device's thread (each open device has a thread of its own).
    fn another(&self) -> Box<dyn DeviceLayer>;
}

/// Reads the device list (may block).
pub trait DeviceLister: Send {
    fn list(&mut self) -> Result<Vec<ListedDevice>, DeviceError>;
}

/// A running stream. It stays on the device thread.
pub trait OpenStream {
    fn info(&self) -> StreamInfo;
    /// Stops the stream and hands the mixer back (perhaps later: [`MixerBack::Pending`]).
    fn close(self: Box<Self>) -> MixerBack;
}

/// A mixer the host library has not let go of yet; polled until it comes.
pub trait PendingMixer: Send {
    fn try_take(&mut self) -> Option<Mixer>;
}

impl PendingMixer for MixerPending {
    fn try_take(&mut self) -> Option<Mixer> {
        MixerPending::try_take(self)
    }
}

impl PendingMixer for HostLink {
    fn try_take(&mut self) -> Option<Mixer> {
        self.take_mixer()
    }
}

impl PendingMixer for OpenError {
    fn try_take(&mut self) -> Option<Mixer> {
        self.take_mixer()
    }
}

/// Where the mixer is after a close or a failed open.
pub enum MixerBack {
    Mixer(Box<Mixer>),
    Pending(Box<dyn PendingMixer>),
    /// It cannot come back (the layer panicked holding it; never expected).
    Lost,
}

/// A failed open.
pub struct OpenFailure {
    pub error: DeviceError,
    pub mixer: MixerBack,
}

/// What the control loop needs to know about a running stream.
#[derive(Clone)]
pub struct StreamInfo {
    /// The concrete device id the stream is bound to (reopened by it).
    pub device_id: String,
    pub name: String,
    /// Mixer outputs that reach the device (`Negotiated::mapped`).
    pub channels: u16,
    /// The device has fewer channels than the mixer has outputs.
    pub outputs_dropped: bool,
    /// Frames per callback, if known.
    pub block_frames: Option<u32>,
    /// The stream's sample rate (sizes the stall limit).
    pub sample_rate: u32,
    pub monitor: DeviceMonitor,
}

impl fmt::Debug for StreamInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamInfo")
            .field("device_id", &self.device_id)
            .field("name", &self.name)
            .field("channels", &self.channels)
            .field("outputs_dropped", &self.outputs_dropped)
            .field("block_frames", &self.block_frames)
            .field("sample_rate", &self.sample_rate)
            .finish_non_exhaustive()
    }
}

/// The real device layer: cpal on the platform's default host.
pub struct CpalDevices;

impl DeviceLayer for CpalDevices {
    fn open(
        &mut self,
        mixer: Mixer,
        request: &OpenRequest,
    ) -> Result<Box<dyn OpenStream>, OpenFailure> {
        match open_output(mixer, request) {
            Ok(stream) => Ok(Box::new(CpalStream(stream))),
            Err(mut e) => {
                let error = e.error.clone();
                let mixer = match e.take_mixer() {
                    Some(m) => MixerBack::Mixer(Box::new(m)),
                    None => MixerBack::Pending(Box::new(e)),
                };
                Err(OpenFailure { error, mixer })
            }
        }
    }

    fn lister(&self) -> Box<dyn DeviceLister> {
        Box::new(CpalDevices)
    }

    fn another(&self) -> Box<dyn DeviceLayer> {
        Box::new(CpalDevices)
    }
}

impl DeviceLister for CpalDevices {
    fn list(&mut self) -> Result<Vec<ListedDevice>, DeviceError> {
        output_devices()
    }
}

struct CpalStream(OutputStream);

impl OpenStream for CpalStream {
    fn info(&self) -> StreamInfo {
        let s = &self.0;
        StreamInfo {
            device_id: s.device_id().to_owned(),
            name: s.device_name().to_owned(),
            channels: s.negotiated().mapped,
            outputs_dropped: s.outputs_dropped(),
            block_frames: s.latency().buffer_frames,
            sample_rate: s.negotiated().sample_rate,
            monitor: s.monitor(),
        }
    }

    fn close(self: Box<Self>) -> MixerBack {
        match self.0.close() {
            Ok(m) => MixerBack::Mixer(Box::new(m)),
            Err(p) => MixerBack::Pending(Box::new(p)),
        }
    }
}

/// Work for the device thread.
enum Job {
    Open {
        mixer: Box<Mixer>,
        request: OpenRequest,
    },
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Open,
    Close,
}

impl JobKind {
    fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Close => "close",
        }
    }
}

/// An answer through the control inbox.
pub enum DeviceAnswer {
    Listed(Result<Vec<ListedDevice>, DeviceError>),
    Opened(Result<StreamInfo, OpenFailure>),
    Closed(MixerBack),
}

impl fmt::Debug for DeviceAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Listed(r) => f.debug_tuple("Listed").field(r).finish(),
            Self::Opened(Ok(info)) => f.debug_tuple("Opened").field(info).finish(),
            Self::Opened(Err(e)) => f.debug_tuple("OpenFailed").field(&e.error).finish(),
            Self::Closed(_) => f.write_str("Closed"),
        }
    }
}

/// Why the device could not be started.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("audio device: {0}")]
    Open(DeviceError),
    #[error("audio device: no answer from the device within {} s", .0.as_secs())]
    Timeout(Duration),
    #[error("could not start a device thread: {0}")]
    Thread(std::io::Error),
}

/// Starts the device threads and opens `request`'s device for `mixer` (waiting at most
/// [`FIRST_OPEN_TIMEOUT`]). `listed` is the device list as read before.
pub fn start(
    layer: Box<dyn DeviceLayer>,
    mixer: Mixer,
    request: OpenRequest,
    listed: Vec<ListedDevice>,
    inbox: Sender<Inbox>,
    wall: WallClock,
) -> Result<Device, StartError> {
    start_with_timeout(
        layer,
        mixer,
        request,
        listed,
        inbox,
        wall,
        FIRST_OPEN_TIMEOUT,
    )
}

/// [`start`] with another wait for the first open. A first open that does not answer in time
/// is abandoned (its thread ends when the host returns, dropping what it opened).
pub fn start_with_timeout(
    layer: Box<dyn DeviceLayer>,
    mixer: Mixer,
    request: OpenRequest,
    listed: Vec<ListedDevice>,
    inbox: Sender<Inbox>,
    wall: WallClock,
    timeout: Duration,
) -> Result<Device, StartError> {
    let (jobs_tx, jobs) = crossbeam_channel::unbounded();
    let (first_tx, first) = crossbeam_channel::bounded(1);
    let first_request = request.clone();
    let lister = layer.lister();
    let spare = layer.another();
    let list_inbox = inbox.clone();
    thread::Builder::new()
        .name("openlab-device".into())
        .spawn(move || {
            let mut layer = layer;
            let opened = catch_unwind(AssertUnwindSafe(|| layer.open(mixer, &first_request)));
            let stream = match opened {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    let _ = first_tx.send(Err(e.error));
                    return;
                }
                Err(_) => {
                    let _ = first_tx.send(Err(panicked("open")));
                    return;
                }
            };
            if first_tx.send(Ok(stream.info())).is_err() {
                // Given up on: the stream (and the mixer) go here.
                return;
            }
            worker(layer, &jobs, &inbox, Some(stream), 0);
        })
        .map_err(StartError::Thread)?;
    let info = match first.recv_timeout(timeout) {
        Ok(Ok(info)) => info,
        Ok(Err(e)) => return Err(StartError::Open(e)),
        Err(RecvTimeoutError::Timeout) => return Err(StartError::Timeout(timeout)),
        Err(RecvTimeoutError::Disconnected) => {
            return Err(StartError::Open(DeviceError {
                kind: OpenErrorKind::Backend,
                message: "the device thread ended".into(),
            }));
        }
    };
    let lists = spawn_lister(lister, list_inbox)?;
    let now = wall();
    // The stream is bound to the concrete device it opened (never the system default).
    let request = OpenRequest {
        device_id: Some(info.device_id.clone()),
        ..request
    };
    let callbacks_at_list = info.monitor.callbacks();
    let (sleep_clock, stream) = (system_sleep_clock(), Stream::Up);
    let down = Device::down(jobs_tx, wall, sleep_clock, listed, request, stream, info);
    Ok(Device {
        lists: Some(lists),
        opened: true,
        next_list: now + DEVICE_POLL,
        callbacks_at_list,
        outage: None,
        spare: Some(spare),
        ..down
    })
}

/// Starts the device threads with no device to open: none is listed, or none can be used. The
/// device is down and opens nothing until the engine names one ([`Device::aim`]); then it opens
/// as a device coming back does, with the reopen backoff on a failure. Until its first open it
/// has never played ([`Device::has_opened`]). `mixer` is as wide as openLab allows, so a device
/// with fewer channels drops none the show was opened with ([`Device::is_wide`]).
pub fn start_waiting(
    layer: Box<dyn DeviceLayer>,
    mixer: Mixer,
    buffer_frames: Option<u32>,
    listed: Vec<ListedDevice>,
    inbox: Sender<Inbox>,
    wall: WallClock,
) -> Result<Device, StartError> {
    let (jobs_tx, jobs) = crossbeam_channel::unbounded();
    let lists = spawn_lister(layer.lister(), inbox.clone())?;
    let spare = layer.another();
    thread::Builder::new()
        .name("openlab-device".into())
        .spawn(move || worker(layer, &jobs, &inbox, None, 0))
        .map_err(StartError::Thread)?;
    let info = StreamInfo {
        device_id: String::new(),
        name: String::new(),
        channels: 0,
        outputs_dropped: false,
        block_frames: buffer_frames,
        sample_rate: 0,
        monitor: DeviceMonitor::idle(),
    };
    let request = OpenRequest {
        device_id: None,
        buffer_frames,
    };
    let stream = Stream::Down(Box::new(mixer));
    let sleep_clock = system_sleep_clock();
    let down = Device::down(jobs_tx, wall, sleep_clock, listed, request, stream, info);
    Ok(Device {
        lists: Some(lists),
        wide: true,
        spare: Some(spare),
        ..down
    })
}

/// Starts another output device without waiting: its thread opens `request`'s device for `mixer`
/// and answers through the inbox tagged `key`. Until then the device is down (an outage that ends
/// with the first open), and a failed open is retried with the reopen backoff like a lost device.
/// It reads no list of its own: the list reader's reads are handed to it ([`Device::answer`]).
fn spawn(
    layer: Box<dyn DeviceLayer>,
    mixer: Mixer,
    request: OpenRequest,
    from: &Device,
    inbox: Sender<Inbox>,
    key: OutputKey,
) -> Result<Device, StartError> {
    let (listed, wall, sleep_clock) = (from.listed.clone(), from.wall(), from.sleep_clock());
    let (jobs_tx, jobs) = crossbeam_channel::unbounded();
    let name = request
        .device_id
        .as_deref()
        .and_then(|id| listed.iter().find(|d| d.id == id))
        .map(|d| d.name.clone())
        .unwrap_or_default();
    let device_id = request.device_id.clone().unwrap_or_default();
    thread::Builder::new()
        .name("openlab-device".into())
        .spawn(move || worker(layer, &jobs, &inbox, None, key))
        .map_err(StartError::Thread)?;
    let info = StreamInfo {
        device_id,
        name,
        channels: 0,
        outputs_dropped: false,
        block_frames: request.buffer_frames,
        sample_rate: 0,
        monitor: DeviceMonitor::idle(),
    };
    let stream = Stream::Down(Box::new(mixer));
    let down = Device::down(jobs_tx, wall, sleep_clock, listed, request, stream, info);
    let mut device = Device { key, ..down };
    device.reopen();
    Ok(device)
}

/// The thread that reads the device list each time `lists` is sent to, answering for the
/// primary (output 0); a panic in the lister is answered as a failed read.
fn spawn_lister(
    mut lister: Box<dyn DeviceLister>,
    inbox: Sender<Inbox>,
) -> Result<Sender<()>, StartError> {
    let (lists_tx, lists) = crossbeam_channel::unbounded::<()>();
    thread::Builder::new()
        .name("openlab-device-list".into())
        .spawn(move || {
            while lists.recv().is_ok() {
                let listed = catch_unwind(AssertUnwindSafe(|| lister.list()))
                    .unwrap_or_else(|_| Err(panicked("list")));
                if inbox
                    .send(Inbox::Device(0, DeviceAnswer::Listed(listed)))
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(StartError::Thread)?;
    Ok(lists_tx)
}

fn panicked(what: &str) -> DeviceError {
    DeviceError {
        kind: OpenErrorKind::Backend,
        message: format!("the device layer panicked during {what}"),
    }
}

/// The device thread: carries out jobs in order until the control side goes away, then drops
/// the stream (freeing the mixer here, never on the audio thread). A panic in the layer is
/// caught and answered as a failure (the mixer it held is then lost).
fn worker(
    mut layer: Box<dyn DeviceLayer>,
    jobs: &Receiver<Job>,
    inbox: &Sender<Inbox>,
    mut stream: Option<Box<dyn OpenStream>>,
    key: OutputKey,
) {
    while let Ok(job) = jobs.recv() {
        let answer = match job {
            Job::Open { mixer, request } => {
                // The control side closes the stream before it reopens (it has the mixer only
                // then), so no stream is open here.
                match catch_unwind(AssertUnwindSafe(|| layer.open(*mixer, &request))) {
                    Ok(Ok(s)) => {
                        let info = s.info();
                        stream = Some(s);
                        DeviceAnswer::Opened(Ok(info))
                    }
                    Ok(Err(e)) => DeviceAnswer::Opened(Err(e)),
                    Err(_) => DeviceAnswer::Opened(Err(OpenFailure {
                        error: panicked("open"),
                        mixer: MixerBack::Lost,
                    })),
                }
            }
            Job::Close => DeviceAnswer::Closed(match stream.take() {
                Some(s) => catch_unwind(AssertUnwindSafe(|| s.close())).unwrap_or(MixerBack::Lost),
                None => MixerBack::Lost,
            }),
        };
        if inbox.send(Inbox::Device(key, answer)).is_err() {
            break;
        }
    }
}

/// Where the mixer is, from the control thread's side.
enum Stream {
    /// On the device's audio thread.
    Up,
    /// A close was asked for.
    Closing,
    /// Closed; the host library still holds the callback (since then).
    Pending(Box<dyn PendingMixer>, Instant),
    /// In hand, waiting for the next open attempt.
    Down(Box<Mixer>),
    /// An open was asked for.
    Opening,
    /// It could not be recovered.
    Gone,
}

/// The silence of a stream of `block_frames` frames per callback at `rate` that raises the
/// warning: [`STALL_WARN_MIN`], or [`STALL_WARN_PERIODS`] buffer periods if that is longer.
pub fn stall_limit(block_frames: Option<u32>, rate: u32) -> Duration {
    periods(block_frames, rate, STALL_WARN_PERIODS).max(STALL_WARN_MIN)
}

/// The silence that is a loss: [`STALL_LOSS_MIN`] or [`STALL_LOSS_PERIODS`] buffer periods.
/// It is also the grace a stream gets for its first callback after an open or a wake.
pub fn stall_loss_limit(block_frames: Option<u32>, rate: u32) -> Duration {
    periods(block_frames, rate, STALL_LOSS_PERIODS).max(STALL_LOSS_MIN)
}

fn periods(block_frames: Option<u32>, rate: u32, n: u32) -> Duration {
    match block_frames {
        Some(frames) if frames > 0 && rate > 0 => {
            Duration::from_secs_f64(f64::from(frames) / f64::from(rate)).saturating_mul(n)
        }
        _ => Duration::ZERO,
    }
}

/// How long `frames` play at `rate`; `None` when the rate is not known.
fn frames_time(frames: u64, rate: u32) -> Option<Duration> {
    (rate > 0).then(|| {
        let micros = u128::from(frames) * 1_000_000 / u128::from(rate);
        Duration::from_micros(u64::try_from(micros).unwrap_or(u64::MAX))
    })
}

/// The stall watchdog's state for the running stream.
struct Stall {
    warn_limit: Duration,
    loss_limit: Duration,
    callbacks: u64,
    /// When the count last moved, or the silent window was started over.
    since: Instant,
    /// Samples inside the window.
    samples: u32,
    /// Frames the stream had delivered at the previous sample.
    frames: u64,
    /// The previous supervisor sample, on both clocks.
    sampled: Instant,
    sampled_sys: SystemTime,
    /// No stage fires before this: the first callback after an open or a wake gets one loss
    /// limit. Cleared by the next callback.
    quiet_until: Option<Instant>,
    /// The warning is up.
    warned: bool,
    /// Since when callbacks have run without a silence of `warn_limit` (the warning clears
    /// once that has lasted `warn_limit`).
    steady_since: Option<Instant>,
    /// The raise of the warning that is up was logged (its clearing is logged too).
    warn_logged: bool,
    /// Stall warnings raised since the last one logged.
    unlogged: u32,
    last_warn_log: Option<Instant>,
    window: Window,
}

/// Watched time and the audio delivered in it over the last [`STALL_WINDOW`], in one-second
/// buckets.
struct Window {
    start: Instant,
    idx: usize,
    watched: [u64; 10],
    delivered: [u64; 10],
}

impl Window {
    fn new(now: Instant) -> Self {
        Window {
            start: now,
            idx: 0,
            watched: [0; 10],
            delivered: [0; 10],
        }
    }

    fn add(&mut self, now: Instant, gap: Duration, delivered: Duration) {
        let bucket = Duration::from_secs(1);
        if now.saturating_duration_since(self.start) >= STALL_WINDOW {
            *self = Window::new(now);
        }
        while now.saturating_duration_since(self.start) >= bucket {
            self.idx = (self.idx + 1) % self.watched.len();
            if let (Some(w), Some(d)) = (
                self.watched.get_mut(self.idx),
                self.delivered.get_mut(self.idx),
            ) {
                *w = 0;
                *d = 0;
            }
            self.start += bucket;
        }
        let micros = u64::try_from(gap.as_micros()).unwrap_or(u64::MAX);
        if let Some(w) = self.watched.get_mut(self.idx) {
            *w = w.saturating_add(micros);
        }
        if let Some(d) = self.delivered.get_mut(self.idx) {
            let micros = u64::try_from(delivered.as_micros()).unwrap_or(u64::MAX);
            *d = d.saturating_add(micros);
        }
    }

    /// (watched, delivered) over the window.
    fn totals(&self) -> (Duration, Duration) {
        let sum =
            |a: &[u64; 10]| Duration::from_micros(a.iter().fold(0u64, |t, v| t.saturating_add(*v)));
        (sum(&self.watched), sum(&self.delivered))
    }
}

impl Stall {
    fn new(info: &StreamInfo, now: Instant, sys: SystemTime) -> Self {
        let loss_limit = stall_loss_limit(info.block_frames, info.sample_rate);
        Stall {
            warn_limit: stall_limit(info.block_frames, info.sample_rate),
            loss_limit,
            callbacks: info.monitor.callbacks(),
            since: now,
            samples: 0,
            frames: info.monitor.frames_delivered(),
            sampled: now,
            sampled_sys: sys,
            quiet_until: Some(now + loss_limit),
            warned: false,
            steady_since: None,
            warn_logged: false,
            unlogged: 0,
            last_warn_log: None,
            window: Window::new(now),
        }
    }
}

/// The current outage.
struct Outage {
    next_try: Instant,
}

/// What changed, for the control loop to act on.
#[derive(Debug, PartialEq)]
pub enum DeviceEvent {
    /// The stream stopped playing on its device: an outage starts.
    Lost { why: String },
    /// A device started without waiting ([`spawn`]) opened for the first time.
    Opened,
    /// The stream was closed and opened again at another buffer size ([`Device::set_buffer`]),
    /// its mixer as it was.
    Reconfigured,
    /// The device plays again (the stream was reopened).
    Restored,
    /// The stream has not called back for `ms` ms (first stage of the stall watchdog): a
    /// warning, nothing stops.
    /// `log`: the number of earlier stall warnings not logged, when this one is (at most one
    /// log per [`STALL_LOG_EVERY`]).
    Stalled { ms: u64, log: Option<u32> },
    /// The stalled stream calls back again.
    /// `log`: the raise was logged, so is this.
    StallCleared { log: bool },
    /// The device list changed.
    ListChanged,
    /// A reopen attempt failed; the next one is in `retry_in`.
    OpenFailed {
        attempt: u32,
        error: String,
        retry_in: Duration,
    },
    /// Something to log as a warning (host errors that need no reopen, a failed listing).
    Warn(String),
    /// The device thread or the host library stopped answering ([`DEVICE_JOB_TIMEOUT`]), or
    /// the mixer was lost: no sound until openLab restarts.
    Unrecoverable { why: String },
    /// A late answer after [`DeviceEvent::Unrecoverable`] for a stuck job: it can go on.
    Unstuck,
    /// A list read has not answered for [`DEVICE_JOB_TIMEOUT`].
    ListStuck,
}

/// The control thread's side of the device (the `Backend::Device` of the loop).
pub struct Device {
    /// Its place in the engine's outputs (tags its thread's answers).
    key: OutputKey,
    jobs: Sender<Job>,
    /// The list thread, for the device that reads the list (the primary); the others are handed
    /// its reads.
    lists: Option<Sender<()>>,
    /// The stream has been up at least once.
    opened: bool,
    /// Started with no device ([`start_waiting`]): its mixer has as many outputs as openLab
    /// allows, so a device with fewer drops none the show was opened with.
    wide: bool,
    /// The stream was closed to be opened again at once at another buffer size.
    reconfiguring: bool,
    /// Closed because nothing plays on it any more ([`Device::park`]): not watched, not
    /// reopened, not reported lost.
    parked: bool,
    /// Opened again after being parked: not reported as away while that open runs.
    resuming: bool,
    wall: WallClock,
    /// Open and close jobs sent whose answer has not come back, oldest first.
    in_flight: VecDeque<(Instant, JobKind)>,
    /// A list read under way, since.
    listing: Option<Instant>,
    list_stuck: bool,
    listed: Vec<ListedDevice>,
    next_list: Instant,
    /// List reads in a row that did not have the open device.
    missing_reads: u32,
    /// The stream's callback count at the previous list read.
    callbacks_at_list: u64,
    stall: Stall,
    sleep_clock: SleepClock,
    request: OpenRequest,
    stream: Stream,
    /// The open stream, or the last one while it is down.
    info: StreamInfo,
    outage: Option<Outage>,
    /// The last word of the device, in an outage, was that it is not there: a list without it, or
    /// an open that did not find it.
    missing: bool,
    /// A list read named the device since the open under way was asked for.
    listed_while_opening: bool,
    /// The device was tried at once though no list had lacked it: not again until one does, or it
    /// has opened. A device listed that never opens waits out the backoff.
    at_once_used: bool,
    /// Opens since the stream last stayed up [`STABLE_UP`]: the backoff step.
    attempts: u32,
    up_since: Instant,
    /// Why the device is unrecoverable (a stuck job or mixer, or a lost mixer).
    stuck: Option<String>,
    /// Allocation violations counted by streams closed since.
    alloc_base: u64,
    /// A layer other devices' threads are made from (the primary keeps one).
    spare: Option<Box<dyn DeviceLayer>>,
}

impl Device {
    /// A device (any output) that has never opened and reads no list, with no outage due and no
    /// spare layer: each start fills in what differs.
    fn down(
        jobs: Sender<Job>,
        wall: WallClock,
        sleep_clock: SleepClock,
        listed: Vec<ListedDevice>,
        request: OpenRequest,
        stream: Stream,
        info: StreamInfo,
    ) -> Device {
        let now = wall();
        Device {
            key: 0,
            jobs,
            lists: None,
            opened: false,
            wide: false,
            reconfiguring: false,
            parked: false,
            resuming: false,
            wall,
            in_flight: VecDeque::new(),
            listing: None,
            list_stuck: false,
            listed,
            next_list: now,
            missing_reads: 0,
            callbacks_at_list: 0,
            stall: Stall::new(&info, now, sleep_clock()),
            sleep_clock,
            request,
            stream,
            info,
            outage: Some(Outage { next_try: now }),
            missing: false,
            listed_while_opening: false,
            at_once_used: false,
            attempts: 0,
            up_since: now,
            stuck: None,
            alloc_base: 0,
            spare: None,
        }
    }

    /// The stream (or the last one, while down).
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Every output device as last listed.
    pub fn listed(&self) -> &[ListedDevice] {
        &self.listed
    }

    /// The stream is not playing on its device (an outage).
    pub fn is_down(&self) -> bool {
        self.outage.is_some()
    }

    /// Its place in the engine's outputs.
    pub fn key(&self) -> OutputKey {
        self.key
    }

    /// The wall clock its policy runs on (the engine's clock while the primary device is away).
    pub fn wall(&self) -> WallClock {
        Arc::clone(&self.wall)
    }

    /// The clock that counts sleep.
    pub fn sleep_clock(&self) -> SleepClock {
        Arc::clone(&self.sleep_clock)
    }

    /// Starts another output device from this one ([`start`]ed, so it has a layer to spare),
    /// on the same clocks and list, without waiting: its thread opens `request`'s device for
    /// `mixer` and answers tagged `key`. Until then it is down; a failed open is retried with
    /// the reopen backoff like a lost device. `None`: this device has no layer to spare.
    pub fn start_another(
        &self,
        mixer: Mixer,
        request: OpenRequest,
        inbox: Sender<Inbox>,
        key: OutputKey,
    ) -> Option<Result<Device, StartError>> {
        let layer = self.spare.as_ref()?.another();
        Some(spawn(layer, mixer, request, self, inbox, key))
    }

    /// The device as the list names it, with the mixer outputs that reach it.
    pub fn listed_info(&self) -> Option<&ListedDevice> {
        self.listed.iter().find(|d| d.id == self.info.device_id)
    }

    /// The stream has been up at least once (a device started with [`spawn`] has not, until its
    /// first open answers).
    pub fn has_opened(&self) -> bool {
        self.opened
    }

    /// Started with no device ([`start_waiting`]): its mixer is as wide as openLab allows.
    pub fn is_wide(&self) -> bool {
        self.wide
    }

    /// The device a stream would open (`None`: started with no device and none named yet).
    pub fn target(&self) -> Option<&str> {
        self.request.device_id.as_deref()
    }

    /// Names the device to open, for a device started with no device ([`start_waiting`]) that
    /// has not opened yet: it is tried at once, then with the reopen backoff while it fails.
    /// Ignored once the stream has opened (it is bound to its device), or while an open or
    /// close is under way (the next call can name it). Returns whether it was taken.
    pub fn aim(&mut self, device_id: &str, name: &str, buffer_frames: u32) -> bool {
        if self.opened || !matches!(self.stream, Stream::Down(_)) {
            return false;
        }
        // The same device again keeps its backoff.
        if self.request.device_id.as_deref() == Some(device_id) {
            return true;
        }
        self.attempts = 0;
        self.request = OpenRequest {
            device_id: Some(device_id.to_owned()),
            buffer_frames: Some(buffer_frames),
        };
        device_id.clone_into(&mut self.info.device_id);
        name.clone_into(&mut self.info.name);
        self.info.block_frames = Some(buffer_frames);
        if let Some(o) = &mut self.outage {
            o.next_try = o.next_try.min((self.wall)());
        }
        true
    }

    /// The frames per callback the device is asked for.
    pub fn requested_buffer(&self) -> Option<u32> {
        self.request.buffer_frames
    }

    /// The stream plays: not away, not opening, not closed for a buffer size change, not
    /// parked.
    pub fn is_playing(&self) -> bool {
        self.outage.is_none() && !self.reconfiguring && !self.parked
    }

    /// Closed because nothing plays on it ([`Self::park`]).
    pub fn is_parked(&self) -> bool {
        self.parked
    }

    /// Opening again after being parked.
    pub fn is_resuming(&self) -> bool {
        self.resuming
    }

    /// Closed to be opened again at once at another buffer size ([`Self::set_buffer`]).
    pub fn is_reconfiguring(&self) -> bool {
        self.reconfiguring
    }

    /// Nothing plays on this device any more: its stream closes (the mixer comes back as it
    /// was) and it is neither watched, reopened nor reported lost until [`Self::unpark`]. An
    /// outage it was in ends. Only for a device other than the list reader's.
    pub fn park(&mut self) {
        if self.parked {
            return;
        }
        self.parked = true;
        self.resuming = false;
        self.reconfiguring = false;
        self.outage = None;
        self.stall.warned = false;
        if matches!(self.stream, Stream::Up) {
            self.close_parked();
        }
    }

    fn close_parked(&mut self) {
        let now = (self.wall)();
        self.alloc_base = self
            .alloc_base
            .saturating_add(self.info.monitor.alloc_violations());
        self.stream = if self.send(Job::Close, JobKind::Close, now) {
            Stream::Closing
        } else {
            Stream::Gone
        };
    }

    /// A patch plays on this parked device again: it opens again at once (and as a device
    /// coming back, with the reopen backoff, if that fails).
    pub fn unpark(&mut self) {
        if !std::mem::take(&mut self.parked) {
            return;
        }
        if !matches!(self.stream, Stream::Up) {
            self.resuming = true;
            self.attempts = 0;
            self.outage = Some(Outage {
                next_try: (self.wall)(),
            });
        }
    }

    /// Asks for `frames` per callback from now on (AUD-21). A stream that plays is closed and
    /// opened again at once at that size, its mixer as it was: voices and its clock carry on
    /// after the gap, which is not an outage (the device does not play meanwhile:
    /// [`Self::is_playing`]). A device that is away or opening takes the size at its next
    /// open. A reopen that fails, or a close or reopen the device thread does not finish within
    /// [`DEVICE_JOB_TIMEOUT`], is a loss ([`DeviceEvent::Lost`]). Returns what changed.
    pub fn set_buffer(&mut self, frames: u32) -> Vec<DeviceEvent> {
        let mut events = Vec::new();
        self.request.buffer_frames = Some(frames);
        if self.outage.is_some() || !matches!(self.stream, Stream::Up) {
            return events;
        }
        let now = (self.wall)();
        self.alloc_base = self
            .alloc_base
            .saturating_add(self.info.monitor.alloc_violations());
        self.stall.warned = false;
        self.reconfiguring = true;
        if self.send(Job::Close, JobKind::Close, now) {
            self.stream = Stream::Closing;
        } else {
            self.stream = Stream::Gone;
            let why = "the device thread is gone".to_owned();
            self.fail_reconfigure(now, why.clone(), &mut events);
            self.stuck = Some(why.clone());
            events.push(DeviceEvent::Unrecoverable { why });
        }
        events
    }

    /// A buffer size change that did not bring the stream back: an outage, reported as a loss
    /// so the cues on the device stop.
    fn fail_reconfigure(&mut self, now: Instant, why: String, events: &mut Vec<DeviceEvent>) {
        if !std::mem::take(&mut self.reconfiguring) {
            return;
        }
        self.missing_reads = 0;
        self.outage = Some(Outage {
            next_try: now + backoff(self.attempts),
        });
        events.push(DeviceEvent::Lost {
            why: format!("it did not come back from a buffer size change: {why}"),
        });
    }

    /// Why sound cannot come back without a restart, if it cannot.
    pub fn unrecoverable(&self) -> Option<&str> {
        self.stuck.as_deref()
    }

    /// A list read has not answered for [`DEVICE_JOB_TIMEOUT`].
    pub fn list_stuck(&self) -> bool {
        self.list_stuck
    }

    /// Jobs (open, close, list) not answered yet.
    pub fn jobs_in_flight(&self) -> usize {
        self.in_flight.len() + usize::from(self.listing.is_some())
    }

    /// A list read is under way.
    pub fn is_listing(&self) -> bool {
        self.listing.is_some()
    }

    /// Allocation violations on the audio thread over every stream so far.
    pub fn alloc_violations(&self) -> u64 {
        let current = match self.stream {
            Stream::Up => self.info.monitor.alloc_violations(),
            _ => 0,
        };
        self.alloc_base.saturating_add(current)
    }

    /// Each control tick: host errors, the pending mixer, reopen attempts,
    /// the watchdog and the device list.
    pub fn poll(&mut self) -> Vec<DeviceEvent> {
        let now = (self.wall)();
        let mut events = Vec::new();
        if matches!(self.stream, Stream::Up) {
            let errors = self.info.monitor.take_errors();
            if self.info.monitor.needs_reopen() {
                self.lose(now, describe(&errors), &mut events);
            } else {
                if let Some(w) = minor(&errors) {
                    events.push(DeviceEvent::Warn(w));
                }
                self.check_stall(now, &mut events);
            }
            if now.saturating_duration_since(self.up_since) >= STABLE_UP {
                self.attempts = 0;
            }
        }
        if let Stream::Pending(p, _) = &mut self.stream
            && let Some(m) = p.try_take()
        {
            self.stream = Stream::Down(Box::new(m));
        }
        if self.reconfiguring && matches!(self.stream, Stream::Down(_)) {
            self.reopen();
        }
        if let Some(o) = &self.outage
            && now >= o.next_try
            && matches!(self.stream, Stream::Down(_))
            && self.request.device_id.is_some()
        {
            self.reopen();
        }
        self.watchdog(now, &mut events);
        if self.listing.is_none()
            && now >= self.next_list
            && let Some(lists) = &self.lists
        {
            self.next_list = now + DEVICE_POLL;
            if lists.send(()).is_ok() {
                self.listing = Some(now);
            }
        }
        events
    }

    /// A device-thread answer.
    pub fn answer(&mut self, answer: DeviceAnswer) -> Vec<DeviceEvent> {
        let now = (self.wall)();
        let mut events = Vec::new();
        match answer {
            DeviceAnswer::Listed(result) => {
                self.listing = None;
                self.list_stuck = false;
                match result {
                    Ok(list) => self.listed_now(list, now, &mut events),
                    Err(e) => events.push(DeviceEvent::Warn(format!(
                        "the output devices could not be listed: {e}"
                    ))),
                }
            }
            DeviceAnswer::Opened(result) => {
                self.answered(JobKind::Open);
                match result {
                    Ok(info) if self.parked => {
                        // Parked while it opened: closed again at once.
                        self.info = info;
                        self.stream = Stream::Up;
                        self.close_parked();
                    }
                    Ok(info) => {
                        self.outage = None;
                        self.at_once_used = false;
                        self.resuming = false;
                        self.callbacks_at_list = info.monitor.callbacks();
                        self.missing_reads = 0;
                        self.info = info;
                        self.arm_stall(now);
                        self.stream = Stream::Up;
                        self.up_since = now;
                        let first = !std::mem::replace(&mut self.opened, true);
                        events.push(if std::mem::take(&mut self.reconfiguring) {
                            DeviceEvent::Reconfigured
                        } else if first {
                            DeviceEvent::Opened
                        } else {
                            DeviceEvent::Restored
                        });
                    }
                    Err(failure) => {
                        self.take_back(failure.mixer, now, &mut events);
                        // It did not come back at the new size: an outage like a loss.
                        self.fail_reconfigure(now, failure.error.to_string(), &mut events);
                        if let Some(o) = &mut self.outage {
                            let not_found = failure.error.kind == OpenErrorKind::NotFound;
                            // Listed since that open looked for it: it has come, so now.
                            let look_again = not_found && !self.at_once_used;
                            let came = look_again && self.listed_while_opening;
                            self.missing = look_again && !came;
                            self.at_once_used |= came;
                            let retry_in = if came {
                                Duration::ZERO
                            } else {
                                backoff(self.attempts)
                            };
                            o.next_try = now + retry_in;
                            events.push(DeviceEvent::OpenFailed {
                                attempt: self.attempts,
                                error: failure.error.to_string(),
                                retry_in,
                            });
                        }
                    }
                }
            }
            DeviceAnswer::Closed(back) => {
                self.answered(JobKind::Close);
                self.take_back(back, now, &mut events);
                if self.reconfiguring && matches!(self.stream, Stream::Down(_)) {
                    self.reopen();
                }
            }
        }
        self.watchdog(now, &mut events);
        events
    }

    fn listed_now(&mut self, list: Vec<ListedDevice>, now: Instant, events: &mut Vec<DeviceEvent>) {
        let was_present = self.listed.iter().any(|d| d.id == self.info.device_id);
        let was_missing = std::mem::take(&mut self.missing);
        if list != self.listed {
            self.listed = list;
            events.push(DeviceEvent::ListChanged);
        }
        let present = self.listed.iter().any(|d| d.id == self.info.device_id);
        self.listed_while_opening |= present;
        // One seen to be away and back is tried for that, which leaves the one try for its open.
        self.at_once_used = present && (self.at_once_used || (was_present && was_missing));
        match &mut self.outage {
            None if matches!(self.stream, Stream::Up) => {
                let callbacks = self.info.monitor.callbacks();
                let stalled = callbacks == self.callbacks_at_list;
                self.callbacks_at_list = callbacks;
                if present {
                    self.missing_reads = 0;
                    return;
                }
                // Some hosts just stop calling back when a device goes: gone from the list is
                // lost, but one read can miss a device that is busy reconfiguring, so only
                // when it stopped calling back too, or is missing twice in a row.
                self.missing_reads = self.missing_reads.saturating_add(1);
                if stalled || self.missing_reads >= 2 {
                    let why = format!("{} is no longer listed", self.info.name);
                    self.lose(now, why, events);
                }
            }
            // Plugged back in: try now rather than at the end of the backoff. It can have been away
            // between two reads, noticed by an open alone.
            Some(o) if present && (was_missing || !was_present) => o.next_try = o.next_try.min(now),
            _ => {}
        }
    }

    /// Uses another clock for sleep detection (tests).
    pub fn with_sleep_clock(mut self, clock: SleepClock) -> Self {
        self.stall.sampled_sys = clock();
        self.sleep_clock = clock;
        self
    }

    /// The first stage of the stall watchdog is up: the stream is silent but not yet lost.
    pub fn is_stalled(&self) -> bool {
        self.stall.warned
    }

    /// Starts the stall watchdog over for the stream now up: its limits from the buffer size
    /// (known once it runs), and a grace of one loss limit for the first callback.
    fn arm_stall(&mut self, now: Instant) {
        self.stall = Stall::new(&self.info, now, (self.sleep_clock)());
    }

    /// The stall watchdog, for a stream that is up (not one being closed, reopened or
    /// down). Silence in the callback count, with the device still listed and no host error,
    /// has two stages: a warning at `warn_limit` (cleared when callbacks resume), a loss like
    /// an unplug at `loss_limit`. Only silence the supervisor watched counts: a gap between two
    /// samples above `max(STALL_MAX_GAP, warn_limit / 8)` (the process was frozen, a thread
    /// starved) is no evidence and starts the window over, a stage needs `STALL_MIN_SAMPLES`
    /// samples in the window, and a sleep of the computer (the system clock moved on further than
    /// the monotonic one, or both by more than `SLEEP_SLACK`) gives a post-wake grace of one loss limit. The intermittent loss
    /// compares watched time with the audio delivered in it (`DeviceMonitor::frames_delivered`
    /// at the stream's rate), so the size and spacing of callbacks do not matter: a stream that
    /// delivered half its audio or less over the window is lost. An empty callback delivers
    /// nothing, though it does hold off the two stages. With no known rate the delivered audio
    /// cannot be judged, so only the two stages apply.
    fn check_stall(&mut self, now: Instant, events: &mut Vec<DeviceEvent>) {
        let sys = (self.sleep_clock)();
        let callbacks = self.info.monitor.callbacks();
        let frames = self.info.monitor.frames_delivered();
        let rate = self.info.sample_rate;
        let st = &mut self.stall;
        let gap = now.saturating_duration_since(st.sampled);
        let sys_gap = sys.duration_since(st.sampled_sys).unwrap_or(Duration::ZERO);
        st.sampled = now;
        st.sampled_sys = sys;
        let moved = callbacks != st.callbacks;
        // Taken on every sample: audio delivered in a gap that is no evidence counts for nothing.
        let new_frames = frames.saturating_sub(st.frames);
        st.frames = frames;
        // The warning of a stream that has run steadily for one warning limit goes: a device
        // that stutters (a callback every 0.5 s) keeps it up instead of flickering.
        if st.warned
            && let Some(since) = st.steady_since
            && now.saturating_duration_since(since) >= st.warn_limit
            && now.saturating_duration_since(st.since) < st.warn_limit
        {
            st.warned = false;
            st.steady_since = None;
            events.push(DeviceEvent::StallCleared {
                log: std::mem::take(&mut st.warn_logged),
            });
        }
        if moved {
            st.callbacks = callbacks;
            st.since = now;
            st.samples = 0;
            st.quiet_until = None;
            if st.warned && st.steady_since.is_none() {
                st.steady_since = Some(now);
            }
        }
        // A clock that counts the sleep itself (Windows, in some of its sleeps) jumps with the other: a step
        // that long is as good as a sleep.
        if sys_gap > gap.saturating_add(SLEEP_SLACK) || gap > SLEEP_SLACK {
            st.since = now;
            st.samples = 0;
            st.quiet_until = Some(now + st.loss_limit);
            return;
        }
        if gap > STALL_MAX_GAP.max(st.warn_limit / 8) {
            st.since = now;
            st.samples = 0;
            return;
        }
        let quiet = st.quiet_until.is_some_and(|q| now < q);
        if !quiet && let Some(delivered) = frames_time(new_frames, rate) {
            st.window.add(now, gap, delivered);
            let (watched, delivered) = st.window.totals();
            let silent = watched.saturating_sub(delivered);
            if watched >= STALL_WINDOW_MIN && silent * 2 >= watched {
                let why = format!(
                    "stalled (intermittent): {:.1} s of audio delivered in the last {:.1} s watched",
                    delivered.as_secs_f64(),
                    watched.as_secs_f64()
                );
                self.lose(now, why, events);
                return;
            }
        }
        if moved {
            return;
        }
        st.samples = st.samples.saturating_add(1);
        if quiet || st.samples < STALL_MIN_SAMPLES {
            return;
        }
        let silent = now.saturating_duration_since(st.since);
        let ms = u64::try_from(silent.as_millis()).unwrap_or(u64::MAX);
        if silent >= st.warn_limit {
            st.steady_since = None;
        }
        if silent >= st.loss_limit {
            let why = format!("stalled: the stream has not called back for {ms} ms");
            self.lose(now, why, events);
        } else if silent >= st.warn_limit && !st.warned {
            st.warned = true;
            let due = st
                .last_warn_log
                .is_none_or(|t| now.saturating_duration_since(t) >= STALL_LOG_EVERY);
            let log = if due {
                st.last_warn_log = Some(now);
                st.warn_logged = true;
                Some(std::mem::take(&mut st.unlogged))
            } else {
                st.warn_logged = false;
                st.unlogged = st.unlogged.saturating_add(1);
                None
            };
            events.push(DeviceEvent::Stalled { ms, log });
        }
    }

    fn lose(&mut self, now: Instant, why: String, events: &mut Vec<DeviceEvent>) {
        if self.outage.is_some() {
            return;
        }
        self.alloc_base = self
            .alloc_base
            .saturating_add(self.info.monitor.alloc_violations());
        self.missing_reads = 0;
        self.stall.warned = false;
        self.outage = Some(Outage {
            next_try: now + backoff(self.attempts),
        });
        events.push(DeviceEvent::Lost { why });
        self.stream = if self.send(Job::Close, JobKind::Close, now) {
            Stream::Closing
        } else {
            Stream::Gone
        };
    }

    fn reopen(&mut self) {
        let now = (self.wall)();
        let Stream::Down(mixer) = std::mem::replace(&mut self.stream, Stream::Opening) else {
            return;
        };
        self.attempts = self.attempts.saturating_add(1);
        // What this open finds is the last word from now on.
        (self.missing, self.listed_while_opening) = (false, false);
        let job = Job::Open {
            mixer,
            request: self.request.clone(),
        };
        if !self.send(job, JobKind::Open, now) {
            // The device thread is gone, and the mixer went with the job.
            self.stream = Stream::Gone;
        }
    }

    fn take_back(&mut self, back: MixerBack, now: Instant, events: &mut Vec<DeviceEvent>) {
        self.stream = match back {
            MixerBack::Mixer(m) => Stream::Down(m),
            MixerBack::Pending(p) => Stream::Pending(p, now),
            MixerBack::Lost => {
                let why = "the audio engine was lost with the device".to_owned();
                self.fail_reconfigure(now, why.clone(), events);
                self.stuck = Some(why.clone());
                events.push(DeviceEvent::Unrecoverable { why });
                Stream::Gone
            }
        };
    }

    /// A job that has not finished, or a mixer not handed back, within [`DEVICE_JOB_TIMEOUT`]
    /// makes the device unrecoverable; a late answer that unblocks it lifts that. A stuck list
    /// read is reported once.
    fn watchdog(&mut self, now: Instant, events: &mut Vec<DeviceEvent>) {
        if matches!(self.stream, Stream::Gone) {
            return;
        }
        let late = |since: Instant| now.saturating_duration_since(since) >= DEVICE_JOB_TIMEOUT;
        let why = if let Some(&(since, kind)) = self.in_flight.front()
            && late(since)
        {
            Some(format!(
                "the device thread has not finished a stream {} in {} s",
                kind.name(),
                DEVICE_JOB_TIMEOUT.as_secs()
            ))
        } else if let Stream::Pending(_, since) = self.stream
            && late(since)
        {
            Some(format!(
                "the host has not handed the audio engine back in {} s",
                DEVICE_JOB_TIMEOUT.as_secs()
            ))
        } else {
            None
        };
        match (&self.stuck, why) {
            (None, Some(why)) => {
                // A buffer size change stuck in the device thread: its cues stop, as for a loss.
                self.fail_reconfigure(now, why.clone(), events);
                self.stuck = Some(why.clone());
                events.push(DeviceEvent::Unrecoverable { why });
            }
            (Some(_), None) => {
                self.stuck = None;
                events.push(DeviceEvent::Unstuck);
            }
            _ => {}
        }
        if !self.list_stuck && self.listing.is_some_and(late) {
            self.list_stuck = true;
            events.push(DeviceEvent::ListStuck);
        }
    }

    fn answered(&mut self, kind: JobKind) {
        if let Some(i) = self.in_flight.iter().position(|&(_, k)| k == kind) {
            self.in_flight.remove(i);
        }
    }

    fn send(&mut self, job: Job, kind: JobKind, now: Instant) -> bool {
        let sent = self.jobs.send(job).is_ok();
        if sent {
            self.in_flight.push_back((now, kind));
        }
        sent
    }
}

/// The delay before reopen attempt `attempts + 1`.
pub(super) fn backoff(attempts: u32) -> Duration {
    Duration::from_millis(u64::from(reopen_delay_ms(attempts)))
}

/// Why a stream needs reopening, for the log.
fn describe(e: &StreamErrors) -> String {
    let mut parts = Vec::new();
    if e.lost > 0 {
        parts.push("the device went away");
    }
    if e.invalidated > 0 {
        parts.push("the stream was invalidated");
    }
    if e.rerouted > 0 {
        parts.push("the output was rerouted");
    }
    if parts.is_empty() {
        "the host reported an error".to_owned()
    } else {
        parts.join(", ")
    }
}

/// Host errors that need no reopen, for the log.
fn minor(e: &StreamErrors) -> Option<String> {
    let mut parts = Vec::new();
    if e.realtime_denied > 0 {
        parts.push(format!(
            "real-time priority denied ({}x)",
            e.realtime_denied
        ));
    }
    if e.bad_buffer > 0 {
        parts.push(format!("unusable host buffer ({}x)", e.bad_buffer));
    }
    if e.other > 0 {
        parts.push(format!("host error ({}x)", e.other));
    }
    (!parts.is_empty()).then(|| format!("audio device: {}", parts.join(", ")))
}
