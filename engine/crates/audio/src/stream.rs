// SPDX-License-Identifier: GPL-3.0-or-later

//! Disk streaming (AUD-05): a small pool of worker threads decodes and
//! resamples each stream into its voice's ring, about 2 s ahead of the mixer. Loops are unrolled
//! into the ring following the slice table ahead of time, so the ring never starves at a loop:
//! a loop's later plays come from its loop cache (its first play, as written), or for loops
//! beyond the cache's bounds from a seek back. Workers may block and allocate (fallibly, within
//! the cache budget, for loop caches and exit buffers); they reuse their buffers in steady state.
//!
//! [`DiskStreamer::prepare`] does no I/O on the caller's thread. A file is opened on a separate
//! small pool of opener threads, never on a fill worker: an open that hangs (a dead network
//! share, a stalled USB disk) holds up only its own stream and one opener, while every stream
//! already open keeps refilling. One volume never holds every opener, so opens on other volumes
//! go on while one hangs. Failures arrive through [`StreamHandle::error`]; an open that never
//! answers leaves its stream unprimed, which the engine reports.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::decode::{
    Media, MediaError, MediaInfo, MediaWarning, MovieTrack, Seeking, contain, open_source,
};
use crate::guests::{GUEST_BUDGET_BYTES, GUEST_STREAMS};
use crate::mixer::{VoiceId, VoiceStart};
use crate::plan::{Exit, MAX_SLICES, Plays, Slice, StreamLink, total_frames};

/// Bytes per sample in the ring, the loop caches and the exit buffers.
const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();
use crate::resample::Pipeline;
use crate::speed::Speed;
use crate::varispeed::{Feed, Gliding, Source, blend_frames};

pub const DEFAULT_WORKERS: usize = 2;
/// Opener threads. Opens on a hung volume each hold one until the volume answers, but one
/// volume holds at most all but one of them, so opens on other volumes always have one.
pub const DEFAULT_OPENERS: usize = 4;
/// Extra openers started while every opener is held and an open on a volume with nothing in
/// flight waits (opens hung on several dead volumes). Each takes only opens on volumes with
/// nothing in flight, so a dead volume holds at most one, and exits when there is none.
/// The bound means dead volumes cannot make the streamer start threads without end, as the
/// probe pool's `MAX_ABANDONED_WORKERS` does for probes; past it, such an open waits for an
/// opener to come free. Worst case, 16 or more dead volumes reach it, one per extra: a slow but
/// healthy volume can hold the base openers meanwhile, which then take second opens on those
/// same dead volumes when it answers.
pub const MAX_EXTRA_OPENERS: usize = 16;
pub const DEFAULT_BUFFER_MS: u32 = 2000;
pub const DEFAULT_MAX_STREAMS: usize = 256;
/// Loop exit buffer length. After a devamp leaves a loop the worker must, within this time:
/// notice the freed ring (its poll, 5 ms), seek (a fresh demuxer plus pre-roll: up to about
/// 10 ms on long compressed files) and decode its first chunk (4096 frames),
/// while the device still has to be fed a block ahead (up to 8192 frames = 170 ms at 48 kHz).
/// 250 ms covers that with margin.
pub const DEFAULT_EXIT_MS: u32 = 250;
/// Most memory one stream's loop exit buffers may hold (L-R2): 32 MiB is every exit of a
/// 255-slice stereo table (about 96 KB each at 48 kHz), 43 exits at 16 channels, 10 at 64.
pub const DEFAULT_EXIT_BYTES: usize = 32 << 20;
/// Longest loop one stream keeps in its loop cache: 16 MiB is about 43 s of stereo or
/// 1.3 s of 64 channels at 48 kHz. Longer loops seek once per play, which costs little next to
/// their length.
pub const DEFAULT_LOOP_CACHE_BYTES: usize = 16 << 20;
/// Memory all streams' loop caches may hold together.
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 256 << 20;
/// Memory all streams' loop exit buffers may hold together: 2730 stereo exits or 85 of 64
/// channels. Separate from the loop caches', so optional cache memory never crowds out the
/// exits that make a devamp gapless.
pub const DEFAULT_EXIT_BUDGET_BYTES: usize = 256 << 20;
/// Per-step seek decoding: 65536 frames (1.4 s at 48 kHz) take a few ms to decode, so the
/// worker gets back to its other streams long before their rings (2 s) run low.
pub const DEFAULT_STEP_FRAMES: u64 = 1 << 16;
/// Frames decoded per step; workers visit their streams round-robin, one chunk each.
const CHUNK_FRAMES: usize = 4096;
/// Most warnings kept per stream.
const MAX_STREAM_WARNINGS: usize = 256;
/// How often a worker with streams wakes to top up rings and look for devamp cuts.
const POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, Debug)]
pub struct StreamerConfig {
    /// Rate every stream is resampled to.
    pub device_rate: u32,
    pub workers: usize,
    /// Threads that open stream files, apart from the fill workers.
    pub openers: usize,
    /// Which volume a file is on, from its path text alone (a stat could hang on exactly that
    /// volume). Opens of one volume hold at most `openers - 1` openers at once. `None`: opens
    /// are not told apart by volume (the engine always sets it, to its probe gate's volumes).
    pub volume_of: Option<fn(&Path) -> String>,
    /// Ring length per stream (read-ahead).
    pub buffer_ms: u32,
    /// Streams open at once (each holds a decoder and a ring).
    pub max_streams: usize,
    /// Length of each loop exit's buffer (see [`StreamLink`]): how long the worker has, after a
    /// devamp leaves a loop, to refill the ring with the continuation.
    pub exit_ms: u32,
    /// Most source frames one stream decodes towards a seek target in one worker step, so a
    /// long seek (a damaged file decoding from its start) never holds up the worker's other
    /// streams.
    pub step_frames: u64,
    /// Most bytes of loop exit buffers per stream; exits beyond it are not built.
    pub exit_bytes: usize,
    /// Longest loop (in bytes of device-rate frames) a stream plays from its loop cache instead
    /// of seeking back for every play; 0 turns the cache off.
    pub loop_cache_bytes: usize,
    /// Most bytes all streams' loop caches hold together.
    pub cache_budget_bytes: usize,
    /// Most bytes all streams' loop exit buffers hold together.
    pub exit_budget_bytes: usize,
    /// Called by an opener with a file's path just before it opens it. Tests stand in a volume
    /// that stalls there (a FIFO no longer can: media opens never block on one, #323). Test
    /// support only: not in a shipped build.
    #[cfg(any(test, feature = "test-support"))]
    pub before_open: fn(&Path),
    /// Called by a fill worker after it published a stream's failure and before it lets go of
    /// the stream's ring: tests hold the worker there, so a voice can meet the failure at the
    /// slowest point. Test support only: not in a shipped build.
    #[cfg(any(test, feature = "test-support"))]
    pub after_failure: fn(),
    /// Called with each stream as it is made, before whoever asked for it goes on: a test that
    /// must not depend on how fast the disk workers are waits for it here. Test support only: not
    /// in a shipped build.
    #[cfg(any(test, feature = "test-support"))]
    pub after_prepare: fn(&StreamHandle),
}

impl StreamerConfig {
    pub fn new(device_rate: u32) -> Self {
        StreamerConfig {
            device_rate,
            workers: DEFAULT_WORKERS,
            openers: DEFAULT_OPENERS,
            volume_of: None,
            buffer_ms: DEFAULT_BUFFER_MS,
            max_streams: DEFAULT_MAX_STREAMS,
            exit_ms: DEFAULT_EXIT_MS,
            step_frames: DEFAULT_STEP_FRAMES,
            exit_bytes: DEFAULT_EXIT_BYTES,
            loop_cache_bytes: DEFAULT_LOOP_CACHE_BYTES,
            cache_budget_bytes: DEFAULT_CACHE_BUDGET_BYTES,
            exit_budget_bytes: DEFAULT_EXIT_BUDGET_BYTES,
            #[cfg(any(test, feature = "test-support"))]
            before_open: |_| {},
            #[cfg(any(test, feature = "test-support"))]
            after_failure: || {},
            #[cfg(any(test, feature = "test-support"))]
            after_prepare: |_| {},
        }
    }
}

/// What to stream: `info` and `seeking` are the file's probe result ([`Probed`](crate::Probed);
/// the worker checks the file still matches, and seeks as the probe found so a damaged file
/// plays on the probe's timeline), `speed` how fast it plays, `slices` its playback plan from
/// [`plan`](crate::plan()) in played frames at that speed ([`MediaInfo::frames_at_speed`]).
#[derive(Debug)]
pub struct StreamRequest {
    pub media: Media,
    pub info: MediaInfo,
    pub seeking: Seeking,
    pub speed: Speed,
    pub slices: Vec<Slice>,
}

/// A stream ready to hand to a voice. `source` fills once a worker picks the stream up.
#[derive(Debug)]
pub struct PreparedStream {
    pub source: Consumer<f32>,
    pub channels: u16,
    pub slices: Vec<Slice>,
    pub link: Arc<StreamLink>,
    pub handle: StreamHandle,
    /// A live input's ring (a Mic cue's), not a disk stream's.
    pub live: bool,
}

impl PreparedStream {
    /// A voice start playing this stream: silent routing as [`VoiceStart::new`], with the slice
    /// table and devamp link set. Keep the handle while the voice plays; dropping it cancels the
    /// stream.
    pub fn into_voice(self, voice: VoiceId, cue_outputs: usize) -> (VoiceStart, StreamHandle) {
        let mut v = VoiceStart::new(voice, self.source, self.channels, cue_outputs);
        v.slices = self.slices;
        v.held = vec![0.0; self.link.blend() * usize::from(self.channels)];
        v.link = Some(self.link);
        v.live = self.live;
        (v, self.handle)
    }
}

/// Longer than any show: what a run that loops until something stops it plays.
const FOR_EVER: u64 = 1 << 50;
/// What a live stream reads as having written: more than any voice plays.
const LIVE_WRITTEN: u64 = 1 << 52;

/// The frames a run along `table` by `gliding` plays, as one slice: up to the first one past the
/// table's end.
fn glided(table: &[Slice], gliding: &Gliding, device_rate: u32) -> Slice {
    let rate = f64::from(device_rate);
    let frames = total_frames(table).map_or(FOR_EVER, |total| {
        // A hair less, so that rounding never gives the frame at the end itself.
        let end = gliding.line.clock_at(total as f64 / rate) * rate;
        ((end - 1e-6).ceil().max(1.0) as u64).min(FOR_EVER)
    });
    Slice {
        index: 0,
        start: 0,
        frames,
        plays: Plays::Times(1),
    }
}

#[derive(Debug, Default)]
struct Status {
    primed: bool,
    finished: bool,
    error: Option<MediaError>,
    /// The worker has let go of the ring (the stream failed, or its voice or handle let go),
    /// so nothing more comes: a voice still reading it ends once the ring is empty (until then
    /// it waits for more, as on a slow disk), and a wait for more frames is over.
    released: bool,
    written: u64,
    /// Devamp cuts made: the loop's stale frames are cut off and the continuation is queued.
    cuts: u64,
    /// The latest cut (voice frame) the worker has looked at: made, or waiting for the write
    /// cursor to reach its boundary.
    cut_seen: Option<u64>,
    /// Damage met while streaming, each once (see `StreamHandle::warnings`).
    warnings: Vec<MediaWarning>,
    /// Ring position where the latest devamp's continuation starts.
    resume: Option<u64>,
    /// Ring position minus voice frame for what is written from here on: 0 until a devamp cut,
    /// which leaves stale loop frames in the ring that the voice skips.
    offset: i64,
    /// Bytes held by the loop cache and the exit buffers built so far.
    cache_bytes: usize,
    /// Frames written to the ring from the loop cache.
    cached_frames: u64,
    /// A new end for the table (`StreamHandle::set_end`) the worker has not taken yet.
    end: Option<(usize, u64)>,
}

#[derive(Debug, Default)]
struct Shared {
    status: Mutex<Status>,
    changed: Condvar,
    cancelled: AtomicBool,
    /// `Status::end` is set: the worker looks without taking the lock on every step.
    end_asked: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.lock());
        self.changed.notify_all();
    }
}

/// Control-side view of one stream. Dropping it cancels the stream.
#[derive(Debug)]
pub struct StreamHandle {
    shared: Arc<Shared>,
    link: Arc<StreamLink>,
    wake: Sender<Msg>,
}

impl StreamHandle {
    /// The first chunk is in the ring (or the whole stream, if shorter): the cue is loaded.
    pub fn is_primed(&self) -> bool {
        self.shared.lock().primed
    }

    /// Every frame of the plan is in the ring (a new end the worker has not taken yet counts as
    /// more to come).
    pub fn is_finished(&self) -> bool {
        let s = self.shared.lock();
        s.finished && s.end.is_none()
    }

    /// The plan's table ends with entry `entry`, `frames` long, from now on, as its voice is
    /// told with `CommandKind::EndAt` (its cue's end time moved while it plays): later entries
    /// are not written, and a last entry played once that grows is written on from what the
    /// ring holds of it. `frames` 0 writes nothing more. Taken on the worker's next step.
    /// Only an entry played once changes length, only the last one grows, and it grows only
    /// while the stream has written no entry after it and stays inside the file; the caller
    /// sends the voice only changes the stream can make.
    pub fn set_end(&self, entry: usize, frames: u64) {
        self.shared.update(|s| s.end = Some((entry, frames)));
        self.shared.end_asked.store(true, Ordering::Release);
        // A worker that has gone already needs no wake-up.
        let _ = self.wake.send(Msg::Wake);
    }

    /// Why the stream failed. Set before the stream lets go of its ring, so a voice's
    /// `FinishReason::EndOfStream` is never seen without it: the voice plays what was written
    /// and then ends.
    pub fn error(&self) -> Option<MediaError> {
        self.shared.lock().error.clone()
    }

    /// Damage met while streaming, each once, in the order met. It plays as the warning says
    /// (silence for missing frames), so the timeline is unchanged. Damage the probe already
    /// reported shows up here too; anything else is new (the file changed since its probe).
    pub fn warnings(&self) -> Vec<MediaWarning> {
        self.shared.lock().warnings.clone()
    }

    /// Frames written to the ring so far.
    pub fn frames_written(&self) -> u64 {
        self.shared.lock().written
    }

    /// Devamp cuts made so far (see [`StreamLink`]).
    pub fn cuts(&self) -> u64 {
        self.shared.lock().cuts
    }

    /// Ring position (frames written before it) where the latest devamp's continuation starts,
    /// after the frames the voice plays from the loop exit's buffer. For diagnostics and tests.
    pub fn last_resume(&self) -> Option<u64> {
        self.shared.lock().resume
    }

    /// Bytes this stream holds in its loop cache and loop exit buffers (counted against
    /// [`StreamerConfig::cache_budget_bytes`]).
    pub fn cache_bytes(&self) -> usize {
        self.shared.lock().cache_bytes
    }

    /// Frames written to the ring from the loop cache rather than decoded.
    pub fn cached_frames(&self) -> u64 {
        self.shared.lock().cached_frames
    }

    // The `wait_*` helpers block (with a timeout): for I/O helper threads and tests, never the
    // control thread.

    /// Blocks until the worker has looked at the latest devamp cut the voice published (made, or
    /// waiting for the write cursor to reach its boundary); at once if there is none. The
    /// worker notices a cut on its next poll, in real time, so a driver that renders faster than
    /// real time (the offline render) must wait for it before rendering on: live, the loop exit
    /// buffer covers that latency, but it is measured in rendered frames. Over once the worker
    /// has let go of the ring.
    pub fn wait_cut_seen(&self, timeout: Duration) -> Result<bool, MediaError> {
        self.wait(timeout, |s| {
            s.released
                || self
                    .link
                    .cut_requested()
                    .is_none_or(|(d, _)| s.cut_seen == Some(d))
        })
    }

    /// Blocks until at least `n` devamp cuts are made.
    pub fn wait_cuts(&self, n: u64, timeout: Duration) -> Result<bool, MediaError> {
        self.wait(timeout, |s| s.cuts >= n)
    }

    /// Blocks until primed. `Ok(false)` on timeout; the stream's error if it failed.
    pub fn wait_primed(&self, timeout: Duration) -> Result<bool, MediaError> {
        self.wait(timeout, |s| s.primed)
    }

    /// Blocks until at least `frames` are written (or the stream finished, or its worker let go
    /// of the ring).
    pub fn wait_written(&self, frames: u64, timeout: Duration) -> Result<bool, MediaError> {
        self.wait(timeout, |s| {
            s.written >= frames || s.released || (s.finished && s.end.is_none())
        })
    }

    /// Blocks until the voice can play its first `frames` voice frames (frames of the plan
    /// played since it started) without waiting for the disk, the stream finished, or its
    /// worker let go of the ring. After a
    /// devamp cut the ring also holds the stale loop frames the voice skips, so the count of
    /// frames written runs ahead of the voice by those: a driver that renders faster than real
    /// time waits with this, not [`Self::wait_written`].
    /// A failed stream's error is returned once its worker has let go of the ring: the voice
    /// ends only then, and a render before it would play that wait as an underrun.
    pub fn wait_fed(&self, frames: u64, timeout: Duration) -> Result<bool, MediaError> {
        let frames = i64::try_from(frames).unwrap_or(i64::MAX);
        self.wait_failed(
            timeout,
            |s| {
                i64::try_from(s.written).unwrap_or(i64::MAX) >= frames.saturating_add(s.offset)
                    || s.released
                    || (s.finished && s.end.is_none())
            },
            |s| s.released,
        )
    }

    fn wait(&self, timeout: Duration, done: impl Fn(&Status) -> bool) -> Result<bool, MediaError> {
        self.wait_failed(timeout, done, |_| true)
    }

    /// As [`Self::wait`], a failure returned only once `failed` holds too (`Ok(false)` at the
    /// timeout before it does).
    fn wait_failed(
        &self,
        timeout: Duration,
        done: impl Fn(&Status) -> bool,
        failed: impl Fn(&Status) -> bool,
    ) -> Result<bool, MediaError> {
        let deadline = Instant::now() + timeout;
        let mut s = self.shared.lock();
        loop {
            if let Some(e) = &s.error {
                if failed(&s) {
                    return Err(e.clone());
                }
            } else if done(&s) {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            s = self
                .shared
                .changed
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn cancel(&self) {
        self.shared.cancelled.store(true, Ordering::Release);
        // A worker that has gone already needs no wake-up.
        let _ = self.wake.send(Msg::Wake);
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum Msg {
    Add(Box<Task>),
    Wake,
    Shutdown,
}

/// Whom a stream is for ([`DiskStreamer::prepare_for`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StreamFor {
    #[default]
    Show,
    /// One of the [`GUEST_STREAMS`] set aside, with a worker, an opener and loop memory
    /// ([`GUEST_BUDGET_BYTES`]) of their own: it takes nothing of the others', the disk's own time
    /// apart.
    Guest,
}

/// One slot of the open-stream limit, released when the stream's task is dropped.
struct Permit(Arc<AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A worker thread, reached through its message channel. Never joined (see `Drop`).
struct Worker {
    tx: Sender<Msg>,
}

/// The guests' part of a [`DiskStreamer`].
struct Guests {
    open: Arc<AtomicUsize>,
    worker: Worker,
    opener: Arc<OpenQueue>,
    budget: Arc<Budget>,
    exit_budget: Arc<Budget>,
}

pub struct DiskStreamer {
    config: StreamerConfig,
    workers: Vec<Worker>,
    /// The opener pool's job queue; the openers exit when the streamer is dropped.
    opener: Arc<OpenQueue>,
    next: usize,
    open: Arc<AtomicUsize>,
    guests: Guests,
    budget: Arc<Budget>,
    exit_budget: Arc<Budget>,
}

/// The memory all streams' loop caches and exit buffers may hold together.
#[derive(Debug)]
pub(crate) struct Budget {
    used: AtomicUsize,
    limit: usize,
}

/// Bytes taken from a [`Budget`]; given back when dropped (on a disk worker or the control
/// thread, never the audio thread: exit buffers are freed with their link).
#[derive(Debug)]
pub(crate) struct Reservation {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Budget {
    pub(crate) fn new(limit: usize) -> Self {
        Budget {
            used: AtomicUsize::new(0),
            limit,
        }
    }

    fn room(&self) -> usize {
        self.limit.saturating_sub(self.used.load(Ordering::Acquire))
    }
}

impl Reservation {
    pub(crate) fn take(budget: &Arc<Budget>, bytes: usize) -> Option<Self> {
        let limit = budget.limit;
        budget
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(bytes).filter(|&t| t <= limit)
            })
            .ok()?;
        Some(Reservation {
            budget: Arc::clone(budget),
            bytes,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

impl DiskStreamer {
    pub fn new(config: StreamerConfig) -> Result<Self, MediaError> {
        if config.workers == 0
            || config.openers == 0
            || config.device_rate == 0
            || config.max_streams == 0
        {
            return Err(MediaError::Worker);
        }
        let opener = OpenQueue::new(config.openers);
        let guest_opener = OpenQueue::new(1);
        let mut workers = Vec::with_capacity(config.workers + 1);
        let spawned = (|| {
            let ours = std::iter::repeat_n(&opener, config.openers);
            for queue in ours.chain([&guest_opener]) {
                queue.lock().threads += 1;
                if !queue.start(false) {
                    return Err(std::io::Error::other("opener"));
                }
            }
            // The last is the guests'.
            for i in 0..=config.workers {
                let (tx, rx) = mpsc::channel();
                #[cfg(any(test, feature = "test-support"))]
                let after_failure = config.after_failure;
                std::thread::Builder::new()
                    .name(format!("openlab-disk-{i}"))
                    .spawn(move || {
                        run_worker(
                            rx,
                            #[cfg(any(test, feature = "test-support"))]
                            after_failure,
                        );
                    })?;
                workers.push(Worker { tx });
            }
            Ok::<(), std::io::Error>(())
        })();
        if spawned.is_err() {
            // The openers started so far exit; workers end with their channel.
            opener.close();
            guest_opener.close();
            return Err(MediaError::Worker);
        }
        let worker = workers.pop().ok_or(MediaError::Worker)?;
        Ok(DiskStreamer {
            config,
            workers,
            opener,
            next: 0,
            open: Arc::new(AtomicUsize::new(0)),
            guests: Guests {
                open: Arc::new(AtomicUsize::new(0)),
                worker,
                opener: guest_opener,
                budget: Arc::new(Budget::new(GUEST_BUDGET_BYTES)),
                exit_budget: Arc::new(Budget::new(GUEST_BUDGET_BYTES)),
            },
            budget: Arc::new(Budget::new(config.cache_budget_bytes)),
            exit_budget: Arc::new(Budget::new(config.exit_budget_bytes)),
        })
    }

    pub fn config(&self) -> StreamerConfig {
        self.config
    }

    /// Streams currently open.
    pub fn open_streams(&self) -> usize {
        (self.open.load(Ordering::Acquire)).saturating_add(self.guests.open.load(Ordering::Acquire))
    }

    /// Of them the guests' ([`StreamFor::Guest`]), which take none of [`StreamerConfig::max_streams`].
    pub fn guest_streams(&self) -> usize {
        self.guests.open.load(Ordering::Acquire)
    }

    /// Opener threads alive: the base pool plus extras started while opens hang (at most
    /// [`MAX_EXTRA_OPENERS`] of them).
    pub fn opener_threads(&self) -> usize {
        self.opener.lock().threads
    }

    /// Bytes all streams hold in loop caches and exit buffers (at most
    /// [`StreamerConfig::cache_budget_bytes`] plus [`StreamerConfig::exit_budget_bytes`]).
    pub fn cache_bytes(&self) -> usize {
        self.budget.used.load(Ordering::Acquire) + self.exit_budget.used.load(Ordering::Acquire)
    }

    /// Creates the stream's ring and hands the stream to a worker. Does no I/O here; checks the
    /// slice table against `info` and the stream limit.
    pub fn prepare(&mut self, req: StreamRequest) -> Result<PreparedStream, MediaError> {
        self.prepare_at(req, self.config.device_rate)
    }

    /// [`Self::prepare`] for a voice on a device running at `device_rate` rather than
    /// [`StreamerConfig::device_rate`]: the file is resampled to that rate and `req.slices` are
    /// frames at it.
    pub fn prepare_at(
        &mut self,
        req: StreamRequest,
        device_rate: u32,
    ) -> Result<PreparedStream, MediaError> {
        self.prepare_for(StreamFor::Show, req, None, device_rate)
    }

    /// [`Self::prepare_at`] for a voice whose rate moves while it plays (a Fade cue of it):
    /// `req.speed` has the rate 1 (it says whether the pitch is kept) and `req.slices` are
    /// frames of the file, which `gliding` goes along. The voice and the stream's own table
    /// then count the frames played as one slice played once, so nothing of the table (loops,
    /// devamps, its fades) is the mixer's: to play anything else the voice is replaced.
    pub fn prepare_gliding(
        &mut self,
        req: StreamRequest,
        gliding: Gliding,
        device_rate: u32,
    ) -> Result<PreparedStream, MediaError> {
        self.prepare_for(StreamFor::Show, req, Some(gliding), device_rate)
    }

    /// [`Self::prepare_at`], or [`Self::prepare_gliding`] with `gliding`, for `holder`.
    pub fn prepare_for(
        &mut self,
        holder: StreamFor,
        req: StreamRequest,
        gliding: Option<Gliding>,
        device_rate: u32,
    ) -> Result<PreparedStream, MediaError> {
        if gliding.is_some() && !req.speed.is_one() {
            return Err(MediaError::BadSlices);
        }
        let gliding = gliding.map(Arc::new);
        if device_rate == 0 {
            return Err(MediaError::Worker);
        }
        if let Media::Live(spec) = &req.media {
            if gliding.is_some() {
                return Err(MediaError::BadSlices);
            }
            let spec = spec.clone();
            return self.live(holder, req, &spec);
        }
        let worker = match holder {
            StreamFor::Guest => &self.guests.worker,
            StreamFor::Show => {
                let turn = self.next % self.workers.len();
                self.next = self.next.wrapping_add(1);
                self.workers.get(turn).ok_or(MediaError::Worker)?
            }
        };
        let wake = worker.tx.clone();
        let (task, prepared) = self.task_at(holder, req, gliding, device_rate, wake)?;
        worker
            .tx
            .send(Msg::Add(task))
            .map_err(|_| MediaError::Worker)?;
        #[cfg(any(test, feature = "test-support"))]
        (self.config.after_prepare)(&prepared.handle);
        Ok(prepared)
    }

    /// A live voice's stream (AUD-20): a tap of an input stream, fed by its callback. No
    /// worker reads it and no open-stream slot is taken; it is primed at once and reads as
    /// written through (a driver that renders faster than real time does not wait for it: the
    /// input it reads runs on the same rendered clock).
    fn live(
        &self,
        holder: StreamFor,
        req: StreamRequest,
        spec: &crate::decode::LiveSpec,
    ) -> Result<PreparedStream, MediaError> {
        let slices = req.slices;
        let fits = |s: &Slice| s.frames > 0 && s.plays != Plays::Times(0);
        if slices.is_empty() || slices.len() > MAX_SLICES || !slices.iter().all(fits) {
            return Err(MediaError::BadSlices);
        }
        if req.info.channels != spec.channels {
            return Err(MediaError::Changed);
        }
        let wake = self
            .workers
            .first()
            .map(|w| w.tx.clone())
            .ok_or(MediaError::Worker)?;
        let source = match holder {
            StreamFor::Show => spec.taps.tap(spec.first, spec.channels, spec.ratio),
            StreamFor::Guest => (spec.taps).tap_guest(spec.first, spec.channels, spec.ratio),
        }
        .map_err(|e| match e {
            crate::input::TapError::Channels => {
                MediaError::Unsupported("the input has no such channels".into())
            }
            crate::input::TapError::Rate => MediaError::Unsupported(
                "the output device's rate is too far from the input's".into(),
            ),
            crate::input::TapError::Full => MediaError::Worker,
        })?;
        let shared = Arc::new(Shared::default());
        shared.update(|s| {
            s.primed = true;
            s.written = LIVE_WRITTEN;
        });
        let link = Arc::new(StreamLink::with_entries(slices.len(), 0));
        Ok(PreparedStream {
            source,
            channels: spec.channels,
            slices,
            handle: StreamHandle {
                shared,
                link: Arc::clone(&link),
                wake,
            },
            link,
            live: true,
        })
    }

    /// [`Self::task_at`] at the configured device rate.
    #[cfg(test)]
    fn task(
        &self,
        req: StreamRequest,
        wake: Sender<Msg>,
    ) -> Result<(Box<Task>, PreparedStream), MediaError> {
        self.task_at(StreamFor::Show, req, None, self.config.device_rate, wake)
    }

    /// The task a worker runs for `req` at `device_rate`, and the stream it fills.
    fn task_at(
        &self,
        holder: StreamFor,
        req: StreamRequest,
        gliding: Option<Arc<Gliding>>,
        device_rate: u32,
        wake: Sender<Msg>,
    ) -> Result<(Box<Task>, PreparedStream), MediaError> {
        let StreamRequest {
            media,
            info,
            seeking,
            speed,
            slices,
        } = req;
        let total = info.frames_at_speed(device_rate, speed);
        let fits = |s: &Slice| {
            s.frames > 0 && s.plays != Plays::Times(0) && s.start.saturating_add(s.frames) <= total
        };
        if slices.is_empty() || slices.len() > MAX_SLICES || !slices.iter().all(fits) {
            return Err(MediaError::BadSlices);
        }
        let (slices, gliding) = match gliding {
            None => (slices, None),
            Some(g) => (vec![glided(&slices, &g, device_rate)], Some((g, slices))),
        };
        let (open, max, opener, budget, exit_budget) = match holder {
            StreamFor::Show => (
                &self.open,
                self.config.max_streams,
                &self.opener,
                &self.budget,
                &self.exit_budget,
            ),
            StreamFor::Guest => {
                let g = &self.guests;
                (&g.open, GUEST_STREAMS, &g.opener, &g.budget, &g.exit_budget)
            }
        };
        open.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < max).then_some(n + 1)
        })
        .map_err(|_| MediaError::TooManyStreams)?;
        let permit = Permit(Arc::clone(open));

        let ch = usize::from(info.channels).max(1);
        let ring_frames = (u64::from(device_rate) * u64::from(self.config.buffer_ms) / 1000)
            .max(CHUNK_FRAMES as u64);
        let ring_frames = usize::try_from(ring_frames).unwrap_or(CHUNK_FRAMES);
        let (producer, source) = RingBuffer::new(ring_frames * ch);
        let shared = Arc::new(Shared::default());
        let blend = blend_frames(speed, device_rate);
        let link = Arc::new(StreamLink::with_entries(slices.len(), blend));
        let entries = slices.len();
        let opening = match media {
            // Already in memory: nothing to wait for, the worker builds it on its first step.
            Media::Preloaded(_) | Media::Timecode(_) => Opening::Here(media),
            media => {
                let (reply, rx) = mpsc::channel();
                let volume = match (&media, self.config.volume_of) {
                    (Media::Path(path), Some(volume_of)) => Some(volume_of(path)),
                    (Media::Track(t), Some(volume_of)) => Some(volume_of(&t.path)),
                    _ => None,
                };
                opener
                    .push(OpenJob {
                        volume,
                        media,
                        seeking: seeking.clone(),
                        info,
                        device_rate,
                        shared: Arc::clone(&shared),
                        reply,
                        wake: wake.clone(),
                        #[cfg(any(test, feature = "test-support"))]
                        before_open: self.config.before_open,
                    })
                    .ok_or(MediaError::Worker)?;
                Opening::Away(rx)
            }
        };
        let task = Box::new(Task {
            shared: Arc::clone(&shared),
            link: Arc::clone(&link),
            producer,
            opening,
            seeking,
            info,
            device_rate,
            speed,
            gliding,
            blend,
            feed: None,
            join: None,
            slices: slices.clone(),
            pipe: None,
            entry: 0,
            play: 0,
            off: 0,
            written: 0,
            origin: (0, 0),
            offset: 0,
            exit_frames: usize::try_from(
                u64::from(device_rate) * u64::from(self.config.exit_ms) / 1000,
            )
            .unwrap_or(0),
            exit_state: vec![ExitState::Unknown; entries],
            closure_ready: vec![false; entries],
            closure_from: 0,
            direct_from: 0,
            exit_cap: self.config.exit_bytes,
            exit_used: 0,
            exit_wip: None,
            work: Vec::new(),
            seen: vec![false; entries],
            cache: None,
            cache_cap: self.config.loop_cache_bytes,
            budget: Arc::clone(budget),
            exit_budget: Arc::clone(exit_budget),
            cached_frames: 0,
            step_frames: self.config.step_frames.max(1),
            handled_cut: None,
            cut: None,
            last_written: None,
            sealed: false,
            scratch: vec![0.0; CHUNK_FRAMES * ch],
            _permit: permit,
        });
        Ok((
            task,
            PreparedStream {
                source,
                channels: info.channels,
                slices,
                handle: StreamHandle {
                    shared,
                    link: Arc::clone(&link),
                    wake,
                },
                link,
                live: false,
            },
        ))
    }
}

impl Drop for DiskStreamer {
    /// Tells the workers to stop and does not wait: a worker blocked in a read on a stalled
    /// disk must not hang the caller. Each worker exits after its current step, dropping its
    /// streams (their voices then end).
    fn drop(&mut self) {
        for w in self.workers.iter().chain([&self.guests.worker]) {
            let _ = w.tx.send(Msg::Shutdown);
        }
        self.opener.close();
        self.guests.opener.close();
    }
}

/// The opener pool's queue: jobs in the order they came, the opens running per volume, and the
/// opener threads.
struct OpenQueue {
    state: Mutex<OpenState>,
    changed: Condvar,
    /// Most opens of one volume running at once.
    per_volume: usize,
    /// Openers kept running ([`StreamerConfig::openers`]); extras exit when idle.
    base: usize,
}

#[derive(Default)]
struct OpenState {
    jobs: VecDeque<OpenJob>,
    running: HashMap<String, usize>,
    closed: bool,
    /// Opener threads alive (started and not exited).
    threads: usize,
    /// Openers running an open.
    busy: usize,
}

impl OpenState {
    /// Queued jobs that would start a volume with nothing in flight (each such volume counted
    /// once), plus jobs without a volume: each must get an opener at once.
    fn fresh(&self) -> usize {
        let mut seen: Vec<&str> = Vec::new();
        self.jobs
            .iter()
            .filter(|j| !j.shared.cancelled.load(Ordering::Acquire))
            .filter(|j| match j.volume.as_deref() {
                None => true,
                Some(v) if self.running.contains_key(v) || seen.contains(&v) => false,
                Some(v) => {
                    seen.push(v);
                    true
                }
            })
            .count()
    }
}

impl OpenQueue {
    fn new(openers: usize) -> Arc<Self> {
        Arc::new(OpenQueue {
            state: Mutex::new(OpenState::default()),
            changed: Condvar::new(),
            // One volume never takes the last opener (unless there is only one).
            per_volume: openers.saturating_sub(1).max(1),
            base: openers,
        })
    }

    fn lock(&self) -> MutexGuard<'_, OpenState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts one opener thread, already counted in `threads` (called without the lock: a
    /// spawn is a system call). An extra one only opens on volumes with nothing in flight and
    /// exits when there is none. False, and uncounted, if the system refuses a thread.
    fn start(self: &Arc<Self>, extra: bool) -> bool {
        let queue = Arc::clone(self);
        let started = std::thread::Builder::new()
            .name(
                if extra {
                    "openlab-open-x"
                } else {
                    "openlab-open"
                }
                .to_owned(),
            )
            .spawn(move || run_opener(&queue, extra))
            .is_ok();
        if !started {
            let mut st = self.lock();
            st.threads = st.threads.saturating_sub(1);
        }
        started
    }

    /// How many extra openers to start, counted in `threads` here: one per queued job on a
    /// volume with nothing in flight that has no free opener (every opener is held, e.g. by
    /// opens hung on other volumes), at most [`MAX_EXTRA_OPENERS`] beyond the base pool. A job
    /// left without one waits for an opener to come free. The caller starts them
    /// ([`Self::start_extras`]) once it has let go of the lock.
    fn grow(&self, st: &mut OpenState) -> usize {
        let wanted = st
            .fresh()
            .saturating_sub(st.threads.saturating_sub(st.busy));
        let room = (self.base + MAX_EXTRA_OPENERS).saturating_sub(st.threads);
        let n = wanted.min(room);
        st.threads += n;
        n
    }

    fn start_extras(self: &Arc<Self>, n: usize) {
        for i in 0..n {
            if !self.start(true) {
                // The rest were counted too: the system has no thread for them either.
                let mut st = self.lock();
                st.threads = st.threads.saturating_sub(n - i - 1);
                return;
            }
        }
    }

    /// Queues `job`; `None` once the streamer is gone.
    fn push(self: &Arc<Self>, job: OpenJob) -> Option<()> {
        let mut st = self.lock();
        if st.closed {
            return None;
        }
        st.jobs.push_back(job);
        let extras = self.grow(&mut st);
        drop(st);
        // One job, one opener: those that wait all take the same jobs. Waking all of them for each of
        // hundreds of starts had them hold the lock against the thread that starts the cues.
        self.changed.notify_one();
        self.start_extras(extras);
        Some(())
    }

    /// The streamer is gone: every opener exits once its current open returns.
    fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }

    /// The oldest job an opener may run now: one without a volume, or whose volume has fewer
    /// than `per_volume` opens running; for an `extra` opener only one whose volume has nothing
    /// in flight, so a dead volume's queued opens never use up the extras. Jobs of streams let
    /// go of meanwhile are dropped unopened. Blocks while there is none; `None` once the
    /// streamer is gone, or for an extra opener with nothing to do (it exits).
    fn take(self: &Arc<Self>, extra: bool) -> Option<OpenJob> {
        let mut st = self.lock();
        loop {
            if st.closed {
                st.threads = st.threads.saturating_sub(1);
                return None;
            }
            st.jobs
                .retain(|j| !j.shared.cancelled.load(Ordering::Acquire));
            let limit = if extra { 1 } else { self.per_volume };
            let OpenState { jobs, running, .. } = &mut *st;
            let ready = jobs.iter().position(|j| {
                j.volume
                    .as_ref()
                    .is_none_or(|v| running.get(v).copied().unwrap_or(0) < limit)
            });
            if let Some(job) = ready.and_then(|i| jobs.remove(i)) {
                if let Some(v) = &job.volume {
                    *running.entry(v.clone()).or_insert(0) += 1;
                }
                st.busy += 1;
                // This opener may have taken an older job of a busy volume ahead of one on an
                // idle volume: that one still gets an opener.
                let extras = self.grow(&mut st);
                drop(st);
                self.start_extras(extras);
                return Some(job);
            }
            if extra {
                st.threads = st.threads.saturating_sub(1);
                return None;
            }
            st = self
                .changed
                .wait(st)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// An open of `volume` returned: its opener is free, and a job waiting for that volume may
    /// run now.
    fn done(&self, volume: Option<&str>) {
        let mut st = self.lock();
        st.busy = st.busy.saturating_sub(1);
        if let Some(v) = volume
            && let Some(n) = st.running.get_mut(v)
        {
            *n = n.saturating_sub(1);
            if *n == 0 {
                st.running.remove(v);
            }
        }
        drop(st);
        self.changed.notify_all();
    }
}

/// A stream's file to open, for the opener pool.
struct OpenJob {
    /// The volume its file is on, when known ([`StreamerConfig::volume_of`]).
    volume: Option<String>,
    media: Media,
    seeking: Seeking,
    info: MediaInfo,
    device_rate: u32,
    shared: Arc<Shared>,
    reply: Sender<Result<Pipeline, MediaError>>,
    /// The stream's fill worker, woken when the answer is in.
    wake: Sender<Msg>,
    #[cfg(any(test, feature = "test-support"))]
    before_open: fn(&Path),
}

/// An opener: takes the oldest job the per-volume cap allows and opens its file. An open that
/// hangs holds this thread only; the fill workers never wait for it. Exits when the streamer is
/// dropped.
fn run_opener(queue: &Arc<OpenQueue>, extra: bool) {
    // The queue's lock is held only while choosing a job, never during an open.
    while let Some(job) = queue.take(extra) {
        #[cfg(any(test, feature = "test-support"))]
        match &job.media {
            Media::Path(path) => (job.before_open)(path),
            Media::Track(t) => (job.before_open)(&t.path),
            Media::Reader(..) | Media::Preloaded(_) | Media::Timecode(_) | Media::Live(_) => {}
        }
        let OpenJob {
            volume,
            media,
            seeking,
            info,
            device_rate,
            reply,
            wake,
            ..
        } = job;
        let opened = contain(|| open_pipeline(media, seeking, &info, device_rate));
        queue.done(volume.as_deref());
        // The stream may have gone meanwhile; then nobody needs the answer.
        let _ = reply.send(opened);
        let _ = wake.send(Msg::Wake);
    }
}

/// Opens `media` and builds its decode pipeline, checking it still matches its probe.
fn open_pipeline(
    media: Media,
    seeking: Seeking,
    info: &MediaInfo,
    device_rate: u32,
) -> Result<Pipeline, MediaError> {
    let held = match &media {
        Media::Track(t) if t.kept.is_open() => Some(t.clone()),
        _ => None,
    };
    let opened = open_media_pipeline(media, seeking.clone(), info, device_rate);
    let gone = |t: &MovieTrack| opened.is_err() || t.kept.is_cut_short();
    let Some(mut track) = held.filter(gone) else {
        return opened;
    };
    // The file held is no longer that movie, whole: the one at its path may be (an export cut
    // short, then a whole one in its place), and is held from then on.
    let kept = std::mem::take(&mut track.kept);
    let fresh = track.kept.clone();
    match open_media_pipeline(Media::Track(track), seeking, info, device_rate) {
        Ok(p) => {
            kept.take_over(&fresh);
            Ok(p)
        }
        Err(_) => opened,
    }
}

fn open_media_pipeline(
    media: Media,
    seeking: Seeking,
    info: &MediaInfo,
    device_rate: u32,
) -> Result<Pipeline, MediaError> {
    let src = open_source(media, seeking)?;
    if src.channels() != usize::from(info.channels) || src.sample_rate() != info.sample_rate {
        return Err(MediaError::Changed);
    }
    Pipeline::new(src, info.frames, device_rate)
}

/// Where a task's decode pipeline comes from.
enum Opening {
    /// Preloaded media: built by the worker on its first step (no I/O).
    Here(Media),
    /// A file, opened on the opener pool; the answer comes back here.
    Away(Receiver<Result<Pipeline, MediaError>>),
    /// Taken into `Task::pipe`.
    Done,
}

fn run_worker(rx: Receiver<Msg>, #[cfg(any(test, feature = "test-support"))] after_failure: fn()) {
    let mut tasks: Vec<Box<Task>> = Vec::new();
    loop {
        loop {
            match rx.try_recv() {
                Ok(Msg::Add(t)) => tasks.push(t),
                Ok(Msg::Wake) => {}
                Ok(Msg::Shutdown) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => break,
            }
        }
        let mut worked = false;
        let mut i = 0;
        while let Some(t) = tasks.get_mut(i) {
            match t.step() {
                Progress::Worked => {
                    worked = true;
                    i += 1;
                }
                Progress::Idle => i += 1,
                Progress::Done => drop(tasks.swap_remove(i)),
                Progress::Failed(e) => {
                    // Published before the task (and its ring producer) is dropped: the voice
                    // ends as soon as the producer is gone and the ring empty, and control must
                    // never see that end without the error already readable (it would take the
                    // end for a clean one and never probe the file again). The task wrote
                    // nothing since its step failed, so the voice still ends after the frames
                    // already written; until the drop (right below) it merely waits for more.
                    let shared = Arc::clone(&t.shared);
                    shared.update(|s| s.error = Some(e));
                    #[cfg(any(test, feature = "test-support"))]
                    after_failure();
                    drop(tasks.swap_remove(i));
                    shared.update(|s| s.released = true);
                }
            }
        }
        if worked {
            continue;
        }
        let msg = if tasks.is_empty() {
            rx.recv().ok()
        } else {
            match rx.recv_timeout(POLL) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => Some(Msg::Wake),
                Err(RecvTimeoutError::Disconnected) => None,
            }
        };
        match msg {
            Some(Msg::Add(t)) => tasks.push(t),
            Some(Msg::Wake) => {}
            Some(Msg::Shutdown) | None => return,
        }
    }
}

/// A loop exit buffer being decoded: the table unrolled from `target`, cursor at `entry`,
/// `play`, `off`. `play0` is where in `samples` the current entry's first play starts, when it
/// starts at its beginning: later plays of a loop are copied from there instead of decoded.
struct ExitWip {
    target: usize,
    samples: Vec<f32>,
    entry: usize,
    play: u32,
    off: u64,
    play0: Option<usize>,
    /// At a speed other than 1: the run it is made from.
    feed: Option<Box<Feed>>,
    budget: Reservation,
}

/// Whether the exit buffer for leaving into an entry exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitState {
    Unknown,
    Ready,
    /// Not built: over the per-stream cap, or the memory was not available. A devamp into it
    /// waits for the disk.
    Refused,
    /// Not built yet: the global exit budget was full. Retried while the stream is idle.
    Starved,
}

/// The device-rate frames of one play of a loop entry, recorded as they were first written to
/// the ring; once `complete`, later plays are written from here.
pub(crate) struct LoopCache {
    pub(crate) entry: usize,
    pub(crate) samples: Vec<f32>,
    pub(crate) complete: bool,
    /// Samples of one whole play.
    len: usize,
    _budget: Reservation,
}

impl LoopCache {
    /// A cache for one play (`frames` of `ch` channels) of loop entry `entry`, if it fits `cap`
    /// bytes and the global budget, and the memory can be had.
    pub(crate) fn start(
        entry: usize,
        frames: u64,
        ch: usize,
        cap: usize,
        budget: &Arc<Budget>,
    ) -> Option<Self> {
        let len = usize::try_from(frames).ok()?.checked_mul(ch)?;
        let bytes = len.saturating_mul(SAMPLE_BYTES);
        if bytes > cap {
            return None;
        }
        let budget = Reservation::take(budget, bytes)?;
        let mut samples = Vec::new();
        samples.try_reserve_exact(len).ok()?;
        Some(LoopCache {
            entry,
            samples,
            complete: false,
            len,
            _budget: budget,
        })
    }

    /// Adds what was read `at` samples into the play. False when that is not one unbroken play:
    /// the cache is of no use.
    pub(crate) fn record(&mut self, at: usize, read: &[f32]) -> bool {
        if self.complete {
            return true;
        }
        if self.samples.len() != at || at.saturating_add(read.len()) > self.len {
            return false;
        }
        // Capacity was reserved for the whole play: this never reallocates.
        self.samples.extend_from_slice(read);
        self.complete = self.samples.len() == self.len;
        true
    }

    pub(crate) fn bytes(&self) -> usize {
        self.samples.capacity().saturating_mul(SAMPLE_BYTES)
    }
}

/// A devamp cut the write cursor has not reached yet.
#[derive(Clone, Copy, Debug)]
struct Cut {
    /// Ring position the write cursor stops at: the boundary, or the end of the stale frames the
    /// voice fades out of after it.
    ring: u64,
    target: usize,
    /// Voice frame of the boundary (the cut's id on the link).
    vpos: u64,
    uses_exit: bool,
}

enum Progress {
    Worked,
    Idle,
    Done,
    Failed(MediaError),
}

struct Task {
    shared: Arc<Shared>,
    link: Arc<StreamLink>,
    producer: Producer<f32>,
    opening: Opening,
    /// How seeks reach the probe's timeline.
    seeking: Seeking,
    info: MediaInfo,
    device_rate: u32,
    speed: Speed,
    /// Its rate moves as it plays: how, and the table it goes along (`slices` is then the one
    /// slice of [`glided`]).
    gliding: Option<(Arc<Gliding>, Vec<Slice>)>,
    /// Frames over which two runs at `speed` are crossfaded where they meet.
    blend: usize,
    /// At a speed other than 1: the run the ring is written from, going on from the cursor.
    feed: Option<Box<Feed>>,
    /// After an exit buffer: its entry, and the frames of its tail ([`Exit::tail`]) faded out
    /// of so far, into what is written next.
    join: Option<(usize, usize)>,
    slices: Vec<Slice>,
    pipe: Option<Pipeline>,
    /// Write cursor: slice-table entry, plays of it done, frames into the current play.
    entry: usize,
    play: u32,
    off: u64,
    /// Ring frames written so far.
    written: u64,
    /// Entry and voice frame the cursor last started from without a gap (start or a cut); voice
    /// frames of later loop points follow from the table.
    origin: (usize, u64),
    /// Ring position minus voice frame, for the frames written since `origin`: 0 from the start;
    /// after a cut the exit buffer's frames come before the ring's, so it can be negative.
    offset: i64,
    /// Frames per loop exit buffer, at the device rate.
    exit_frames: usize,
    /// Per entry: the exit buffer for leaving a loop into it.
    exit_state: Vec<ExitState>,
    /// Per entry: every exit a devamp of this loop can need is decided (built or refused).
    closure_ready: Vec<bool>,
    /// Entries before this one have their exits decided or can no longer be devamped.
    closure_from: usize,
    /// The same for each entry's own exit only.
    direct_from: usize,
    exit_cap: usize,
    exit_used: usize,
    exit_wip: Option<ExitWip>,
    /// Scratch for the exit closure walk.
    work: Vec<usize>,
    seen: Vec<bool>,
    cache: Option<LoopCache>,
    cache_cap: usize,
    budget: Arc<Budget>,
    exit_budget: Arc<Budget>,
    cached_frames: u64,
    step_frames: u64,
    handled_cut: Option<u64>,
    cut: Option<Cut>,
    /// Frames of the last entry the voice already has (in the ring, or in the exit buffer it
    /// continues from) when a new end or a cut put the cursor past it: where it is written on
    /// from if that entry grows again. `None`: as many as the table has.
    last_written: Option<u64>,
    /// A new end dropped entries the ring may already hold: the last entry can no longer grow.
    sealed: bool,
    scratch: Vec<f32>,
    _permit: Permit,
}

impl Task {
    fn step(&mut self) -> Progress {
        if self.shared.cancelled.load(Ordering::Acquire) || self.producer.is_abandoned() {
            // A new end not taken yet will never be: nothing is to come, and a driver waiting
            // for more (the voice may end before the step that marks the stream finished) must
            // not wait out its timeout.
            self.shared.update(|s| {
                s.end = None;
                s.released = true;
            });
            return Progress::Done;
        }
        contain(|| self.fill()).unwrap_or_else(Progress::Failed)
    }

    fn fill(&mut self) -> Result<Progress, MediaError> {
        if self.shared.end_asked.load(Ordering::Acquire) {
            self.take_end();
        }
        if self.pipe.is_none() {
            let pipe = match std::mem::replace(&mut self.opening, Opening::Done) {
                Opening::Here(media) => {
                    open_pipeline(media, self.seeking.clone(), &self.info, self.device_rate)?
                }
                Opening::Away(rx) => match rx.try_recv() {
                    Ok(opened) => opened?,
                    // Still opening: the worker goes on with its other streams.
                    Err(TryRecvError::Empty) => {
                        self.opening = Opening::Away(rx);
                        return Ok(Progress::Idle);
                    }
                    Err(TryRecvError::Disconnected) => return Err(MediaError::Worker),
                },
                Opening::Done => return Err(MediaError::Worker),
            };
            self.pipe = Some(pipe);
        }
        self.check_cut()?;
        // An exit buffer under way is finished first: it has the decoder's position.
        if self.exit_wip.is_some() {
            return self.build_exit_step();
        }
        // The first chunk goes into the ring before any exit is built, so a cue primes as fast
        // as one without loops. From then on no frame of a loop is written before its own exit
        // is decided (loops within the first chunk are caught up on first), so a devamp of it
        // finds the exit ready. The exits of loops that an exit buffer reaches are built
        // whenever the ring is at least two chunks ahead of the voice, so building them can
        // never starve the ring.
        let at_end = self.entry >= self.slices.len();
        if self.written >= CHUNK_FRAMES as u64 || at_end {
            if let Some(target) = self.direct_exit() {
                self.start_exit(target)?;
                return Ok(Progress::Worked);
            }
            let ch = usize::from(self.info.channels).max(1);
            let cap = self.producer.buffer().capacity() / ch;
            let lead = cap.saturating_sub(self.producer.slots() / ch);
            if (at_end || lead >= (2 * CHUNK_FRAMES).min(cap / 2))
                && let Some(target) = self.next_exit()
            {
                self.start_exit(target)?;
                return Ok(Progress::Worked);
            }
        }
        let Some(s) = self.slices.get(self.entry).copied() else {
            // Stay until the voice lets go of the ring: a devamp may still need a cut.
            if !self.shared.lock().finished {
                self.shared.update(|st| {
                    st.finished = true;
                    st.primed = true;
                });
            }
            return self.idle();
        };
        if self.cache.as_ref().is_some_and(|c| c.entry != self.entry) {
            self.drop_cache();
        }
        if self.cache.as_ref().is_some_and(|c| c.complete) {
            return self.write_cached(s);
        }
        let direct = self.direct();
        let Some(pipe) = self.pipe.as_mut() else {
            return Err(MediaError::Worker);
        };
        let ch = pipe.channels();
        let free = self.producer.slots() / ch;
        let mut n = free
            .min(CHUNK_FRAMES)
            .min(usize::try_from(s.frames - self.off).unwrap_or(usize::MAX));
        if let Some(c) = self.cut {
            n = n.min(usize::try_from(c.ring - self.written).unwrap_or(usize::MAX));
        }
        // Wait for a worthwhile gap unless a short tail or a cut point limits the write.
        let worthwhile = CHUNK_FRAMES.min(self.producer.buffer().capacity() / ch / 4);
        if n == 0 || (free < worthwhile && n == free) {
            return self.idle();
        }
        if direct {
            let at = s.start + self.off;
            if pipe.position() != at {
                pipe.seek(at)?;
            }
            // A long seek continues over several steps, between the other streams' turns.
            if !pipe.prepare(self.step_frames)? {
                return Ok(Progress::Worked);
            }
            let buf = self.scratch.get_mut(..n * ch).ok_or(MediaError::Worker)?;
            let got = pipe.read(buf)?;
            let nothing = (got == 0).then(|| pipe.short_read());
            self.note_warnings();
            if let Some(e) = nothing {
                // The slice table was checked against the probed length, so the file has
                // changed.
                return Err(e);
            }
            // Cut short or unreadable after `got` frames (the next read fails): they are
            // written, so the voice plays up to the damage before the stream fails.
            n = got;
        } else {
            n = self.read_feed(n, ch)?;
            if n == 0 {
                return Ok(Progress::Worked);
            }
        }
        let buf = self.scratch.get(..n * ch).ok_or(MediaError::Worker)?;
        let chunk = self
            .producer
            .write_chunk_uninit(n * ch)
            .map_err(|_| MediaError::Worker)?;
        chunk.fill_from_iter(buf.iter().copied());
        if direct {
            self.record(s, ch, n);
        }
        self.written += n as u64;
        self.advance_cursor(s, n as u64);
        self.after_write();
        Ok(Progress::Worked)
    }

    /// The ring is written from the decoder as it is: neither stretched nor resampled by rate.
    fn direct(&self) -> bool {
        self.speed.is_one() && self.gliding.is_none()
    }

    /// Passes on damage the decoder met since the last call.
    fn note_warnings(&mut self) {
        let new = self.pipe.as_mut().map(Pipeline::take_warnings);
        let Some(new) = new.filter(|w| !w.is_empty()) else {
            return;
        };
        self.shared.update(|st| {
            for w in new {
                if st.warnings.len() < MAX_STREAM_WARNINGS && !st.warnings.contains(&w) {
                    st.warnings.push(w);
                }
            }
        });
    }

    /// One bounded step of the run at a speed other than 1 the ring is written from, then up to
    /// `n` of its frames into `scratch`; 0 while it has none yet.
    fn read_feed(&mut self, n: usize, ch: usize) -> Result<usize, MediaError> {
        let pipe = self.pipe.as_mut().ok_or(MediaError::Worker)?;
        let (gliding, slices) = match &self.gliding {
            None => (None, &self.slices),
            Some((g, table)) => (Some(g), table),
        };
        let feed = self.feed.get_or_insert_with(|| {
            // A gliding run is never left and taken up again: it is written from its start.
            let place = match gliding {
                None => (self.entry, self.play, self.off),
                Some(_) => (0, 0, 0),
            };
            let rate = self.device_rate;
            Box::new(Feed::new(slices, place, 0, self.speed, gliding, pipe, rate))
        });
        let held = feed.cache_bytes();
        feed.step(&mut Source {
            pipe,
            slices,
            step_frames: self.step_frames,
            budget: &self.budget,
            cache_cap: self.cache_cap,
        })?;
        let n = n.min(feed.ready());
        let buf = self.scratch.get_mut(..n * ch).ok_or(MediaError::Worker)?;
        feed.take(buf);
        let changed = feed.cache_bytes() != held;
        if let Some((target, done)) = self.join.as_mut() {
            let tail = self.link.exit(*target).map_or(&[][..], |e| e.tail(ch));
            let left = tail.get(*done * ch..).unwrap_or_default();
            for (x, t) in buf.chunks_exact_mut(ch).zip(left.chunks_exact(ch)) {
                let g = (*done + 1) as f32 / (self.blend + 1) as f32;
                for (x, t) in x.iter_mut().zip(t) {
                    *x = t + (*x - t) * g;
                }
                *done += 1;
            }
            if *done * ch >= tail.len() {
                self.join = None;
            }
        }
        if changed {
            self.publish_cache_bytes();
        }
        self.note_warnings();
        Ok(n)
    }

    /// Takes a new end for the table (`StreamHandle::set_end`) as the voice takes it, and moves
    /// the write cursor to match. Cleared in the same update that says the stream has frames to
    /// write again, so a driver waiting for it never sees it finished in between.
    fn take_end(&mut self) {
        self.shared.end_asked.store(false, Ordering::Release);
        let Some(end) = self.shared.lock().end else {
            return;
        };
        let more = self.apply_end(end.0, end.1);
        let done = self.entry >= self.slices.len();
        let asked = &self.shared.end_asked;
        self.shared.update(|s| {
            if s.end == Some(end) {
                s.end = None;
            } else {
                // A newer one came meanwhile: the next step takes it.
                asked.store(true, Ordering::Release);
            }
            if more {
                s.finished = false;
            } else if done {
                // Past the new end: every frame of the plan is in the ring now.
                s.finished = true;
                s.primed = true;
            }
        });
    }

    /// Entry `k` becomes the table's last, `frames` long (0: nothing more is written). Returns
    /// whether the cursor, which had passed the old end, has frames to write again.
    fn apply_end(&mut self, k: usize, frames: u64) -> bool {
        let len = self.slices.len();
        let Some(cur) = self.slices.get(k).copied() else {
            return false;
        };
        let grows = frames > cur.frames;
        let inside = self.gliding.is_some()
            || cur.start.saturating_add(frames)
                <= self.info.frames_at_speed(self.device_rate, self.speed);
        if (frames != cur.frames && cur.plays != Plays::Times(1))
            || (grows && (k + 1 != len || self.sealed))
            || !inside
        {
            return false;
        }
        if frames == 0 {
            self.sealed = true;
            (self.entry, self.play, self.off) = (len, 0, 0);
            return false;
        }
        if k + 1 < len {
            self.sealed = true;
        }
        // What the ring holds of entry `k` once the cursor has passed it.
        let held = if self.entry > k {
            self.last_written.unwrap_or(cur.frames)
        } else {
            self.off
        };
        self.slices.truncate(k + 1);
        if let Some(e) = self.slices.get_mut(k) {
            e.frames = frames;
        }
        if let Some(w) = self.exit_wip.as_mut()
            && (w.entry > k || (w.entry == k && w.off >= frames))
        {
            (w.entry, w.play, w.off) = (k + 1, 0, 0);
        }
        let past = self.entry > k || self.off >= frames;
        if self.entry < k || !past {
            return false;
        }
        if grows && held < frames {
            // The last entry grew past what the ring holds of it: written on from there.
            self.last_written = None;
            (self.entry, self.play, self.off) = (k, 0, held);
            return true;
        }
        // Past the new end: what the ring holds of the entry is kept, in case it grows again.
        self.last_written = Some(held);
        (self.entry, self.play, self.off) = (k + 1, 0, 0);
        false
    }

    /// Records the `n` frames just written from `scratch` into the loop cache: a play of a loop
    /// entry that has more plays to come, from its first frame, if it fits the caps.
    fn record(&mut self, s: Slice, ch: usize, n: usize) {
        let more = match s.plays {
            Plays::Infinite => true,
            Plays::Times(k) => self.play.saturating_add(1) < k,
        };
        if self.off == 0 && self.cache.is_none() && more {
            // Without one its plays are decoded as before.
            let (entry, cap) = (self.entry, self.cache_cap);
            self.cache = LoopCache::start(entry, s.frames, ch, cap, &self.budget);
            self.publish_cache_bytes();
        }
        let off = usize::try_from(self.off)
            .unwrap_or(usize::MAX)
            .saturating_mul(ch);
        let read = self.scratch.get(..n * ch).unwrap_or_default();
        if self.cache.as_mut().is_some_and(|c| !c.record(off, read)) {
            // Not one unbroken play (cannot happen: a cut drops the cache).
            self.drop_cache();
        }
    }

    fn drop_cache(&mut self) {
        if self.cache.take().is_some() {
            self.publish_cache_bytes();
        }
    }

    fn publish_cache_bytes(&self) {
        let bytes = (self.exit_used)
            .saturating_add(self.cache.as_ref().map_or(0, LoopCache::bytes))
            .saturating_add(self.feed.as_ref().map_or(0, |f| f.cache_bytes()));
        self.shared.update(|st| st.cache_bytes = bytes);
    }

    /// Writes the next frames of the current loop entry from its cache: several plays in one
    /// step if the loop is short, up to one chunk, the end of the entry or a cut point.
    fn write_cached(&mut self, s: Slice) -> Result<Progress, MediaError> {
        let ch = usize::from(self.info.channels).max(1);
        let free = self.producer.slots() / ch;
        let in_entry = match s.plays {
            Plays::Infinite => u64::MAX,
            Plays::Times(k) => u64::from(k.saturating_sub(self.play))
                .saturating_mul(s.frames)
                .saturating_sub(self.off),
        };
        let mut n = free
            .min(CHUNK_FRAMES)
            .min(usize::try_from(in_entry).unwrap_or(usize::MAX));
        if let Some(c) = self.cut {
            n = n.min(usize::try_from(c.ring - self.written).unwrap_or(usize::MAX));
        }
        let worthwhile = CHUNK_FRAMES.min(self.producer.buffer().capacity() / ch / 4);
        if n == 0 || (free < worthwhile && n == free) {
            return self.idle();
        }
        let first = usize::try_from(self.off)
            .unwrap_or(usize::MAX)
            .saturating_mul(ch);
        let (producer, cache) = (&mut self.producer, &self.cache);
        let Some(c) = cache.as_ref() else {
            return Err(MediaError::Worker);
        };
        let head = c.samples.get(first..).ok_or(MediaError::Worker)?;
        let chunk = producer
            .write_chunk_uninit(n * ch)
            .map_err(|_| MediaError::Worker)?;
        chunk.fill_from_iter(head.iter().chain(c.samples.iter().cycle()).copied());
        self.written += n as u64;
        self.cached_frames += n as u64;
        self.advance_cursor(s, n as u64);
        self.after_write();
        Ok(Progress::Worked)
    }

    /// Moves the write cursor `n` frames on within entry `s` (never past its last play).
    fn advance_cursor(&mut self, s: Slice, n: u64) {
        let per = s.frames.max(1);
        let total = self.off + n;
        self.play = self
            .play
            .saturating_add(u32::try_from(total / per).unwrap_or(u32::MAX));
        self.off = total % per;
        if let Plays::Times(k) = s.plays
            && self.play >= k
        {
            self.entry += 1;
            self.play = 0;
            self.off = 0;
        }
    }

    /// After a ring write: carries out a cut the cursor reached and publishes progress.
    fn after_write(&mut self) {
        if let Some(c) = self.cut
            && c.ring == self.written
        {
            self.jump(c.target, c.vpos, c.uses_exit);
        }
        let (written, cached) = (self.written, self.cached_frames);
        self.shared.update(|st| {
            st.primed = true;
            st.written = written;
            st.cached_frames = cached;
        });
    }

    /// Handles a devamp cut the voice published: find the loop entry it ends and the slice to
    /// continue with, then cut now (stale frames already in the ring) or when the write cursor
    /// reaches the boundary. A cut that matches no loop of the table fails the stream, so the
    /// voice waiting for the continuation ends instead of waiting forever.
    fn check_cut(&mut self) -> Result<(), MediaError> {
        let Some((d, uses_exit)) = self.link.cut_requested() else {
            return Ok(());
        };
        if self.cut.is_some() || self.handled_cut == Some(d) {
            return Ok(());
        }
        self.handled_cut = Some(d);
        let (mut k, origin) = self.origin;
        let mut pos = i64::try_from(origin).unwrap_or(i64::MAX);
        let dv = i64::try_from(d).unwrap_or(i64::MAX);
        let found = loop {
            let Some(s) = self.slices.get(k) else {
                break None;
            };
            let end = match s.plays {
                Plays::Times(n) => pos.saturating_add(
                    i64::try_from(s.frames.saturating_mul(u64::from(n))).unwrap_or(i64::MAX),
                ),
                Plays::Infinite => i64::MAX,
            };
            if dv <= end {
                break Some((k, pos));
            }
            pos = end;
            k += 1;
        };
        // The voice only cuts at the end of a play of a loop. Anything else means the voice and
        // the stream disagree about where it is: fail loudly rather than cut somewhere else.
        let per = |k: usize| self.slices.get(k).map_or(0, |s| s.frames);
        let on_play_end = |(k, pos): (usize, i64)| {
            let per = i64::try_from(per(k)).unwrap_or(i64::MAX).max(1);
            let loops = self.slices.get(k).is_some_and(|s| {
                s.plays != Plays::Times(1)
                    || self.slices.get(k + 1).is_some_and(|n| n.index == s.index)
            });
            dv > pos && (dv - pos) % per == 0 && loops
        };
        let Some((k, _)) = found.filter(|&f| on_play_end(f)) else {
            return Err(MediaError::BadSlices);
        };
        let index = self.slices.get(k).map(|s| s.index);
        let target = (k + 1..self.slices.len())
            .find(|&i| self.slices.get(i).map(|s| s.index) != index)
            .unwrap_or(self.slices.len());
        // Ring position of the boundary: before what is written already when the voice cuts
        // out of frames it plays from an earlier exit buffer (or the ring is ahead of it).
        // Where two runs meet the voice fades the loop going on (these stale frames, when it
        // played the loop from the ring) into what follows: the exit's first frames, or with
        // no exit the continuation's, so they are kept whether or not the voice uses one.
        let after = self.blend as u64;
        match u64::try_from(dv.saturating_add(self.offset)).map(|r| r.saturating_add(after)) {
            Ok(ring) if self.written < ring => {
                self.cut = Some(Cut {
                    ring,
                    target,
                    vpos: d,
                    uses_exit,
                });
            }
            _ => self.jump(target, d, uses_exit),
        }
        // After the cut (or its wait for the cursor), so a driver that waits for this renders
        // on only once the voice can follow it.
        self.shared.update(|s| s.cut_seen = Some(d));
        Ok(())
    }

    /// Continues with entry `target` from the current ring position, after the frames the
    /// voice plays from that exit's buffer (if it said it would), and tells the voice where.
    fn jump(&mut self, target: usize, vpos: u64, uses_exit: bool) {
        let e = if uses_exit {
            self.link.exit(target).map_or(0, |e| e.frames)
        } else {
            0
        };
        let (entry, play, off) = self.advance(target, e as u64);
        self.restart_feed(target, e);
        // What was written of the last entry before the cut is stale now. Where the exit buffer
        // reaches the table's end, the last entry's frames in it are the ones the voice has: a
        // buffer made before the end moved earlier holds more of it than the table does.
        self.last_written = (entry >= self.slices.len()).then(|| {
            let before = self.slices.get(target..).and_then(|s| s.split_last());
            let before = before.map_or(0, |(_, b)| crate::plan::total_frames(b).unwrap_or(0));
            (e as u64).saturating_sub(before)
        });
        self.cut = None;
        self.entry = entry;
        self.play = play;
        self.off = off;
        self.origin = (target, vpos);
        let written = i64::try_from(self.written).unwrap_or(i64::MAX);
        let start = i64::try_from(vpos.saturating_add(e as u64)).unwrap_or(i64::MAX);
        self.offset = written.saturating_sub(start);
        self.drop_cache();
        self.closure_from = self.closure_from.max(target);
        self.direct_from = self.direct_from.max(target);
        self.link.resume(vpos, self.written);
        let (written, offset) = (self.written, self.offset);
        self.shared.update(|s| {
            s.resume = Some(written);
            s.offset = offset;
            s.cuts += 1;
            s.finished = false;
        });
    }

    /// At a speed other than 1: the ring is written from a new run, which starts at entry
    /// `target` and goes on after the `e` frames its exit buffer has.
    fn restart_feed(&mut self, target: usize, e: usize) {
        self.join = None;
        let Some(pipe) = self.pipe.as_ref().filter(|_| !self.speed.is_one()) else {
            return;
        };
        let (slices, rate) = (&self.slices, self.device_rate);
        let place = (target, 0, 0);
        let feed = Feed::new(slices, place, e as u64, self.speed, None, pipe, rate);
        self.feed = Some(Box::new(feed));
        if e > 0 {
            self.join = Some((target, 0));
        }
    }
}

impl Task {
    /// Cursor position `frames` into the table unrolled from entry `from`.
    fn advance(&self, from: usize, mut frames: u64) -> (usize, u32, u64) {
        let mut k = from;
        while let Some(s) = self.slices.get(k) {
            let per = s.frames.max(1);
            match s.plays {
                Plays::Infinite => {
                    return (
                        k,
                        u32::try_from(frames / per).unwrap_or(u32::MAX),
                        frames % per,
                    );
                }
                Plays::Times(n) => {
                    let all = per.saturating_mul(u64::from(n));
                    if frames < all {
                        return (
                            k,
                            u32::try_from(frames / per).unwrap_or(u32::MAX),
                            frames % per,
                        );
                    }
                    frames -= all;
                    k += 1;
                }
            }
        }
        (k, 0, 0)
    }

    /// The entry a devamp of entry `k` continues into, if `k` is a loop (plays again, or is the
    /// first play of a slice split by a start offset) with a slice after it. Matches the voice.
    fn loop_target(&self, k: usize) -> Option<usize> {
        let s = self.slices.get(k)?;
        let next_same = self.slices.get(k + 1).is_some_and(|n| n.index == s.index);
        if matches!(s.plays, Plays::Times(1)) && !next_same {
            return None;
        }
        (k + 1..self.slices.len()).find(|&i| self.slices.get(i).map(|x| x.index) != Some(s.index))
    }

    /// The entry the voice is playing, at the latest: from the ring frames it has taken so far
    /// (it takes none while it plays an exit buffer, so this lags rather than leads). Exits of
    /// loops before it can no longer be devamped.
    fn voice_entry(&self) -> usize {
        let ch = usize::from(self.info.channels).max(1);
        let cap = self.producer.buffer().capacity() / ch;
        let lead = cap.saturating_sub(self.producer.slots() / ch);
        let consumed = self.written.saturating_sub(lead as u64);
        let vframe = i64::try_from(consumed)
            .unwrap_or(i64::MAX)
            .saturating_sub(self.offset);
        let rel = vframe.saturating_sub(i64::try_from(self.origin.1).unwrap_or(i64::MAX));
        match u64::try_from(rel) {
            Ok(rel) => self.advance(self.origin.0, rel).0,
            Err(_) => self.origin.0,
        }
    }

    /// With nothing else to do: starts an exit put off for the global budget, if the budget now
    /// has room, nearest first among the loops the voice can still reach.
    fn idle(&mut self) -> Result<Progress, MediaError> {
        let ch = usize::from(self.info.channels).max(1);
        let bytes = self
            .exit_frames
            .saturating_mul(ch)
            .saturating_mul(SAMPLE_BYTES);
        if self.exit_budget.room() >= bytes {
            let from = self.voice_entry();
            let starved = (from..self.exit_state.len())
                .find(|&t| self.exit_state.get(t) == Some(&ExitState::Starved));
            if let Some(t) = starved {
                self.start_exit(t)?;
                if self.exit_wip.is_some() {
                    return Ok(Progress::Worked);
                }
            }
        }
        Ok(Progress::Idle)
    }

    /// The undecided exit of the nearest loop from the latest cut's target up to the write
    /// cursor: the voice can reach that loop through the ring.
    fn direct_exit(&mut self) -> Option<usize> {
        let upto = self.entry.min(self.slices.len().saturating_sub(1));
        while self.direct_from <= upto {
            if let Some(t) = self.loop_target(self.direct_from)
                && self.exit_state.get(t) == Some(&ExitState::Unknown)
            {
                return Some(t);
            }
            self.direct_from += 1;
        }
        None
    }

    /// The next exit to build for the entries the voice can be in (from the latest cut's target
    /// up to the write cursor), nearest loop first.
    fn next_exit(&mut self) -> Option<usize> {
        let upto = self.entry.min(self.slices.len().saturating_sub(1));
        while self.closure_from <= upto {
            if let Some(t) = self.exit_needed(self.closure_from) {
                return Some(t);
            }
            self.closure_from += 1;
        }
        None
    }

    /// The nearest undecided exit a devamp of entry `k` can need: its own, and those of the
    /// loops its exit buffer reaches (the voice can be in them, and devamp them, before the ring
    /// has any of their frames). `None` once all are decided. Nearest first, so a cap keeps the
    /// exits the voice reaches first.
    fn exit_needed(&mut self, k: usize) -> Option<usize> {
        if self.closure_ready.get(k) != Some(&false) {
            return None;
        }
        self.seen.fill(false);
        self.work.clear();
        self.work.extend(self.loop_target(k));
        let mut want: Option<usize> = None;
        while let Some(t) = self.work.pop() {
            match self.seen.get_mut(t) {
                Some(seen) if !*seen => *seen = true,
                _ => continue,
            }
            if self.exit_state.get(t) == Some(&ExitState::Unknown) {
                want = Some(want.map_or(t, |w| w.min(t)));
            }
            let mut left = self.exit_frames as u64;
            let mut j = t;
            while left > 0
                && let Some(s) = self.slices.get(j).copied()
            {
                if let Some(next) = self.loop_target(j) {
                    self.work.push(next);
                }
                match s.plays {
                    Plays::Infinite => break,
                    Plays::Times(n) => {
                        left = left.saturating_sub(s.frames.saturating_mul(u64::from(n)));
                        j += 1;
                    }
                }
            }
        }
        if want.is_none()
            && let Some(r) = self.closure_ready.get_mut(k)
        {
            *r = true;
        }
        want
    }

    /// Starts the exit buffer for entry `target`, or refuses it when it would pass the
    /// per-stream cap or the memory cannot be had, or puts it off while the global exit budget
    /// is full.
    fn start_exit(&mut self, target: usize) -> Result<(), MediaError> {
        let ch = self.pipe.as_ref().ok_or(MediaError::Worker)?.channels();
        let want = (self.exit_frames.saturating_add(self.blend)).saturating_mul(ch);
        let bytes = want.saturating_mul(SAMPLE_BYTES);
        let fits = want > 0 && self.exit_used.saturating_add(bytes) <= self.exit_cap;
        let refuse = |task: &mut Self, state| {
            if let Some(st) = task.exit_state.get_mut(target) {
                *st = state;
            }
        };
        if !fits {
            refuse(self, ExitState::Refused);
            return Ok(());
        }
        let Some(budget) = Reservation::take(&self.exit_budget, bytes) else {
            refuse(self, ExitState::Starved);
            return Ok(());
        };
        let mut samples = Vec::new();
        if samples.try_reserve_exact(want).is_err() {
            refuse(self, ExitState::Refused);
            return Ok(());
        }
        self.exit_used += bytes;
        self.exit_wip = Some(ExitWip {
            target,
            samples,
            entry: target,
            play: 0,
            off: 0,
            play0: Some(0),
            feed: None,
            budget,
        });
        self.publish_cache_bytes();
        Ok(())
    }

    /// One bounded step of decoding an exit buffer (the first `exit_frames` after leaving a
    /// loop into its target): at most one chunk, or `step_frames` of seek decoding. Published
    /// on the link when complete.
    fn build_exit_step(&mut self) -> Result<Progress, MediaError> {
        let Some(mut wip) = self.exit_wip.take() else {
            return Ok(Progress::Idle);
        };
        if !self.speed.is_one() {
            return self.feed_exit_step(wip);
        }
        let Some(pipe) = self.pipe.as_mut() else {
            return Err(MediaError::Worker);
        };
        let ch = pipe.channels();
        let want = self.exit_frames * ch;
        let slice = self.slices.get(wip.entry).copied();
        let Some(s) = slice.filter(|_| wip.samples.len() < want) else {
            self.publish_exit(wip, ch, self.exit_frames);
            return Ok(Progress::Worked);
        };
        let n = CHUNK_FRAMES
            .min(usize::try_from(s.frames - wip.off).unwrap_or(usize::MAX))
            .min((want - wip.samples.len()) / ch);
        let per = usize::try_from(s.frames)
            .unwrap_or(usize::MAX)
            .saturating_mul(ch);
        let off = usize::try_from(wip.off).unwrap_or(usize::MAX) * ch;
        match wip.play0 {
            // A later play of a loop whose first play is in the buffer: copy it.
            Some(p0) if wip.play > 0 && p0.saturating_add(per) <= wip.samples.len() => {
                let from = p0 + off;
                wip.samples.extend_from_within(from..from + n * ch);
            }
            _ => {
                let at = s.start + wip.off;
                if pipe.position() != at {
                    pipe.seek(at)?;
                }
                if !pipe.prepare(self.step_frames)? {
                    self.exit_wip = Some(wip);
                    return Ok(Progress::Worked);
                }
                let buf = self.scratch.get_mut(..n * ch).ok_or(MediaError::Worker)?;
                if pipe.read(buf)? < n {
                    return Err(pipe.short_read());
                }
                wip.samples.extend_from_slice(buf);
            }
        }
        wip.off += n as u64;
        Self::exit_cursor(&mut wip, s);
        self.exit_wip = Some(wip);
        Ok(Progress::Worked)
    }

    /// Hands a complete exit buffer to the voice.
    fn publish_exit(&mut self, wip: ExitWip, ch: usize, frames: usize) {
        let target = wip.target;
        self.link.set_exit(
            target,
            Exit {
                frames: (wip.samples.len() / ch).min(frames),
                samples: wip.samples.into_boxed_slice(),
                _budget: wip.budget,
            },
        );
        if let Some(st) = self.exit_state.get_mut(target) {
            *st = ExitState::Ready;
        }
    }

    /// Moves an exit buffer's cursor on at the end of a play of `s`.
    fn exit_cursor(wip: &mut ExitWip, s: Slice) {
        if wip.off == s.frames {
            wip.off = 0;
            wip.play = wip.play.saturating_add(1);
            if let Plays::Times(m) = s.plays
                && wip.play >= m
            {
                wip.entry += 1;
                wip.play = 0;
                wip.play0 = Some(wip.samples.len());
            }
        }
    }

    /// [`Self::build_exit_step`] at a speed other than 1: from a run of its own, which goes on
    /// `blend` frames past the buffer for the run that will follow it.
    fn feed_exit_step(&mut self, mut wip: ExitWip) -> Result<Progress, MediaError> {
        let pipe = self.pipe.as_mut().ok_or(MediaError::Worker)?;
        let ch = pipe.channels();
        let want = self.exit_frames * ch;
        // Up to here the table's frames; after it, the run reads on in the file.
        while let Some(s) = self.slices.get(wip.entry).copied() {
            let n = wip.feed.as_ref().map_or(0, |f| f.ready());
            let room = (want + self.blend * ch).saturating_sub(wip.samples.len()) / ch;
            let n = (n.min(room)).min(usize::try_from(s.frames - wip.off).unwrap_or(usize::MAX));
            if n == 0 {
                break;
            }
            let from = wip.samples.len();
            wip.samples.resize(from + n * ch, 0.0);
            if let (Some(feed), Some(out)) = (wip.feed.as_mut(), wip.samples.get_mut(from..)) {
                feed.take(out);
            }
            wip.off += n as u64;
            Self::exit_cursor(&mut wip, s);
        }
        if wip.samples.len() >= want + self.blend * ch || self.slices.get(wip.entry).is_none() {
            self.publish_exit(wip, ch, want / ch);
            return Ok(Progress::Worked);
        }
        let mut feed = wip.feed.take().unwrap_or_else(|| {
            let place = (wip.target, 0, 0);
            let (slices, rate) = (&self.slices, self.device_rate);
            Box::new(Feed::new(slices, place, 0, self.speed, None, pipe, rate))
        });
        feed.step(&mut Source {
            pipe,
            slices: &self.slices,
            step_frames: self.step_frames,
            budget: &self.budget,
            cache_cap: self.cache_cap,
        })?;
        self.note_warnings();
        wip.feed = Some(feed);
        self.exit_wip = Some(wip);
        Ok(Progress::Worked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_config_and_bad_slices() {
        let mut c = StreamerConfig::new(48_000);
        c.workers = 0;
        assert!(DiskStreamer::new(c).is_err());
        let mut d = DiskStreamer::new(StreamerConfig::new(48_000)).unwrap();
        let info = MediaInfo {
            channels: 1,
            sample_rate: 48_000,
            frames: 100,
            duration: Duration::from_millis(2),
        };
        let req = |slices| StreamRequest {
            media: Media::Path("/nonexistent".into()),
            info,
            seeking: Seeking::Direct,
            speed: Speed::ONE,
            slices,
        };
        let slice = |start, frames, plays| Slice {
            index: 0,
            start,
            frames,
            plays,
        };
        for bad in [
            vec![],
            vec![slice(0, 0, Plays::Times(1))],
            vec![slice(0, 10, Plays::Times(0))],
            vec![slice(50, 51, Plays::Times(1))],
        ] {
            assert_eq!(d.prepare(req(bad)).err(), Some(MediaError::BadSlices));
        }
        assert_eq!(d.open_streams(), 0);
    }

    #[test]
    fn missing_file_fails_the_stream_not_the_caller() {
        let mut d = DiskStreamer::new(StreamerConfig::new(48_000)).unwrap();
        let info = MediaInfo {
            channels: 1,
            sample_rate: 48_000,
            frames: 100,
            duration: Duration::from_millis(2),
        };
        let p = d
            .prepare(StreamRequest {
                media: Media::Path("/nonexistent/x.wav".into()),
                info,
                seeking: Seeking::Direct,
                speed: Speed::ONE,
                slices: vec![Slice {
                    index: 0,
                    start: 0,
                    frames: 100,
                    plays: Plays::Times(1),
                }],
            })
            .unwrap();
        let r = p.handle.wait_primed(Duration::from_secs(10));
        assert_eq!(r, Err(MediaError::NotFound("/nonexistent/x.wav".into())));
    }

    #[test]
    fn a_cut_outside_the_table_fails_the_stream() {
        let mut d = DiskStreamer::new(StreamerConfig::new(48_000)).unwrap();
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, vec![0.25; 1000]);
        let info = pre.info();
        let media = Media::Preloaded(pre);
        let p = d
            .prepare(StreamRequest {
                media,
                info,
                seeking: Seeking::Direct,
                speed: Speed::ONE,
                slices: vec![Slice {
                    index: 0,
                    start: 0,
                    frames: 1000,
                    plays: Plays::Times(1),
                }],
            })
            .unwrap();
        assert!(
            p.handle
                .wait_written(u64::MAX, Duration::from_secs(10))
                .unwrap()
        );
        // Past the end of the table: there is no loop to leave.
        p.link.request_cut(5_000, false);
        let r = p.handle.wait_cuts(1, Duration::from_secs(10));
        assert_eq!(r, Err(MediaError::BadSlices));
        // The stream lets go of the ring, so the voice playing it ends. The worker publishes the
        // error just before it drops the task (see `run_worker`), so the drop may still be on its
        // way: give the worker turns until it has (a sanitizer run is slow there), a bounded count.
        for _ in 0..10_000_000 {
            if p.source.is_abandoned() {
                break;
            }
            std::thread::yield_now();
        }
        assert!(p.source.is_abandoned());
    }

    /// Review H-R1: a seek that decodes a long way (here a damaged file seeking by decoding from
    /// its start) is split across worker steps, so the other streams on the worker get their
    /// turns while it runs. Steps are driven by hand: no threads, no clocks.
    #[test]
    fn a_long_seek_never_holds_up_the_other_streams_on_its_worker() {
        let mut c = StreamerConfig::new(44_100);
        c.step_frames = 4_096;
        let d = DiskStreamer::new(c).unwrap();
        let (tx, rx) = mpsc::channel();
        let flac =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
        let info = crate::decode::probe(&flac).unwrap().info;
        let one = |range: std::ops::Range<u64>| {
            vec![Slice {
                index: 0,
                start: range.start,
                frames: range.end - range.start,
                plays: Plays::Times(1),
            }]
        };
        // B starts 20000 frames in and has to decode all of them first.
        let (mut b, pb) = d
            .task(
                StreamRequest {
                    media: Media::Path(flac),
                    info,
                    seeking: Seeking::FromStart,
                    speed: Speed::ONE,
                    slices: one(20_000..22_050),
                },
                tx.clone(),
            )
            .unwrap();
        let pre = crate::decode::Preloaded::from_samples(2, 44_100, vec![0.25; 2 * 10_000]);
        let (mut a, pa) = d
            .task(
                StreamRequest {
                    media: Media::Preloaded(pre.clone()),
                    info: pre.info(),
                    seeking: Seeking::Direct,
                    speed: Speed::ONE,
                    slices: one(0..10_000),
                },
                tx,
            )
            .unwrap();
        // B's file is opened on the opener pool, which wakes the worker when it is done.
        assert!(rx.recv_timeout(Duration::from_secs(10)).is_ok());
        // Round-robin, as the worker does: B, A, B, A, ...
        let mut b_steps = 0;
        while !pb.handle.is_primed() {
            assert!(
                matches!(b.step(), Progress::Worked),
                "{:?}",
                pb.handle.error()
            );
            b_steps += 1;
            assert!(matches!(a.step(), Progress::Worked | Progress::Idle));
            assert!(b_steps < 100, "B never got there");
        }
        // A was served from its first turn, long before B reached its target.
        assert!(pa.handle.frames_written() >= 4_096);
        // At least 20000 / 4096 bounded seek steps.
        assert!(b_steps >= 5, "B's seek took only {b_steps} steps");
        assert_eq!(pb.handle.error(), None);
    }

    #[test]
    fn stream_limit_is_enforced_and_released() {
        let mut c = StreamerConfig::new(48_000);
        c.max_streams = 1;
        let mut d = DiskStreamer::new(c).unwrap();
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, vec![0.25; 100]);
        let info = pre.info();
        let req = |media| StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: Speed::ONE,
            slices: vec![Slice {
                index: 0,
                start: 0,
                frames: 100,
                plays: Plays::Times(1),
            }],
        };
        // A healthy stream holds its slot until its handle and ring are dropped.
        let a = d.prepare(req(Media::Preloaded(pre.clone()))).unwrap();
        assert!(
            a.handle
                .wait_written(u64::MAX, Duration::from_secs(10))
                .unwrap()
        );
        assert_eq!(
            d.prepare(req(Media::Preloaded(pre.clone()))).err(),
            Some(MediaError::TooManyStreams)
        );
        drop(a);
        crate::spin::spin_until("the stream's slot to be released", || d.open_streams() == 0);
        // A failed stream releases its slot too.
        let b = d
            .prepare(req(Media::Path("/nonexistent/x.wav".into())))
            .unwrap();
        assert!(b.handle.wait_primed(Duration::from_secs(10)).is_err());
        crate::spin::spin_until("the stream's slot to be released", || d.open_streams() == 0);
        // The guests have their own: the show's one stream is there whatever they hold.
        let for_guest = |d: &mut DiskStreamer| {
            let req = req(Media::Preloaded(pre.clone()));
            d.prepare_for(StreamFor::Guest, req, None, 48_000)
        };
        let guests: Vec<_> = (0..GUEST_STREAMS)
            .map(|_| for_guest(&mut d).unwrap())
            .collect();
        assert_eq!(for_guest(&mut d).err(), Some(MediaError::TooManyStreams));
        let show = d.prepare(req(Media::Preloaded(pre.clone()))).unwrap();
        assert!(d.prepare(req(Media::Preloaded(pre.clone()))).is_err());
        drop(guests);
        crate::spin::spin_until("the guests' slots to be released", || d.open_streams() == 1);
        assert!(for_guest(&mut d).is_ok());
        drop(show);
    }

    fn mark(i: u64) -> f32 {
        ((i % 60_000) + 1) as f32 / 65_536.0
    }

    /// A worker task for `pre` (driven by hand: no threads, no clocks) and its stream.
    fn hand_task(
        cfg: StreamerConfig,
        pre: Arc<crate::decode::Preloaded>,
        slices: Vec<Slice>,
    ) -> (DiskStreamer, Box<Task>, PreparedStream) {
        hand_task_at(cfg, pre, slices, Speed::ONE)
    }

    /// [`hand_task`] at `speed` (`slices` in played frames).
    fn hand_task_at(
        cfg: StreamerConfig,
        pre: Arc<crate::decode::Preloaded>,
        slices: Vec<Slice>,
        speed: Speed,
    ) -> (DiskStreamer, Box<Task>, PreparedStream) {
        let d = DiskStreamer::new(cfg).unwrap();
        let (tx, _rx) = mpsc::channel();
        let (t, p) = d
            .task(
                StreamRequest {
                    media: Media::Preloaded(pre.clone()),
                    info: pre.info(),
                    seeking: Seeking::Direct,
                    speed,
                    slices,
                },
                tx,
            )
            .unwrap();
        (d, t, p)
    }

    /// Steps the task until it has nothing to do (bounded).
    fn settle(t: &mut Task) {
        for _ in 0..10_000 {
            match t.step() {
                Progress::Worked => {}
                Progress::Idle => return,
                Progress::Done | Progress::Failed(_) => panic!("stream ended"),
            }
        }
        panic!("never settled");
    }

    fn mixer() -> (crate::MixerController, crate::OfflineRenderer) {
        let (ctl, m) = crate::Mixer::new(crate::MixerConfig {
            output_channels: 1,
            max_block_frames: 256,
            max_voices: 4,
            ..crate::MixerConfig::default()
        })
        .unwrap();
        (ctl, crate::OfflineRenderer::new(m))
    }

    fn play(ctl: &mut crate::MixerController, p: PreparedStream) -> StreamHandle {
        let (mut v, h) = p.into_voice(VoiceId(1), 1);
        v.set_crosspoint(0, 0, 1.0);
        ctl.send(0, crate::CommandKind::StartVoice(Box::new(v)));
        h
    }

    /// Renders up to voice frame `to` in 64-frame blocks; with `worker`, steps it until idle
    /// before each block, as a disk thread that always keeps up.
    fn render_to(
        r: &mut crate::OfflineRenderer,
        out: &mut Vec<f32>,
        to: usize,
        mut worker: Option<&mut Task>,
    ) {
        while out.len() < to {
            if let Some(t) = worker.as_deref_mut() {
                settle(t);
            }
            let n = 64.min(to - out.len());
            let mut buf = vec![0.0; n];
            crate::no_alloc_for_tests(|| r.render_into(&mut buf, &[n]));
            out.extend(buf);
        }
    }

    fn devamp(ctl: &mut crate::MixerController, at: u64) {
        ctl.send(
            at,
            crate::CommandKind::Devamp {
                voice: VoiceId(1),
                stop: false,
            },
        );
    }

    /// Review H1: a cut that is not on the end of a play of a loop (the voice and the stream
    /// would disagree about where it is) fails the stream instead of cutting elsewhere.
    #[test]
    fn a_cut_off_a_loop_boundary_fails_the_stream() {
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, (0..3_000).map(mark).collect());
        let slices = || {
            crate::plan(
                0..3_000,
                &[1_000, 2_000],
                &[Plays::Times(1), Plays::Infinite, Plays::Times(1)],
                0,
            )
            .unwrap()
        };
        // Mid-play of the infinite loop; the end of the intro (not a loop); a play end: fine.
        for (cut, ok) in [(2_500, false), (1_000, false), (4_000, true)] {
            let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre.clone(), slices());
            settle(&mut t);
            p.link.request_cut(cut, false);
            let r = t.step();
            assert_eq!(
                matches!(r, Progress::Failed(MediaError::BadSlices)),
                !ok,
                "cut {cut}"
            );
        }
    }

    /// L-R2: the first ring write comes before any exit is built, so a cue that starts in a loop
    /// with many exits primes in one step. Exits stay within the per-stream cap (64 channels:
    /// 3 MB each, 10 of the 40 fit in 32 MiB); the rest are refused, and no frame of a loop is
    /// written past the first chunk before its exits are decided.
    #[test]
    fn exits_are_built_after_priming_and_kept_within_the_cap() {
        const CH: usize = 64;
        const LEN: u64 = 480;
        const PAIRS: u64 = 40;
        let frames = PAIRS * 2 * LEN + 2_000;
        let pre = crate::decode::Preloaded::from_samples(
            CH as u16,
            48_000,
            vec![0.25; frames as usize * CH],
        );
        let marks: Vec<u64> = (1..=2 * PAIRS).map(|k| k * LEN).collect();
        let plays: Vec<Plays> = (0..=2 * PAIRS)
            .map(|k| {
                if k % 2 == 0 && k < 2 * PAIRS {
                    Plays::Times(2)
                } else {
                    Plays::Times(1)
                }
            })
            .collect();
        let slices = crate::plan(0..frames, &marks, &plays, 0).unwrap();
        let (d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices);
        assert!(matches!(t.step(), Progress::Worked));
        assert!(p.handle.is_primed(), "primed in the first step");
        assert!(p.link.exit(1).is_none());
        let exit = 12_000 * CH * 4;
        let loop_cache = LEN as usize * CH * 4;
        let mut steps = 0;
        loop {
            let before = t.written;
            match t.step() {
                Progress::Worked => {}
                Progress::Idle => break,
                _ => panic!("{:?}", p.handle.error()),
            }
            steps += 1;
            assert!(steps < 100_000);
            assert!(t.exit_used <= DEFAULT_EXIT_BYTES);
            assert!(d.cache_bytes() <= DEFAULT_EXIT_BYTES + loop_cache);
            // A write past the first chunk inside a loop: its exits were decided first.
            if t.written > before && before >= CHUNK_FRAMES as u64 {
                let k = if t.off == 0 && t.play == 0 {
                    t.entry.saturating_sub(1)
                } else {
                    t.entry
                };
                if let Some(target) = t.loop_target(k) {
                    assert_ne!(t.exit_state[target], ExitState::Unknown, "entry {k}");
                }
            }
        }
        assert!(p.handle.is_finished());
        let ready = t
            .exit_state
            .iter()
            .filter(|s| **s == ExitState::Ready)
            .count();
        let refused = t
            .exit_state
            .iter()
            .filter(|s| **s == ExitState::Refused)
            .count();
        assert_eq!((ready, refused), (DEFAULT_EXIT_BYTES / exit, 40 - ready));
        assert_eq!(t.exit_used, ready * exit);
        assert!(
            (1..2 * PAIRS as usize)
                .step_by(2)
                .take(ready)
                .all(|k| p.link.exit(k).is_some())
        );
        assert!(p.link.exit(2 * PAIRS as usize - 1).is_none());
        // The memory goes back with the stream (the link holds the exits).
        drop((t, p));
        assert_eq!(d.cache_bytes(), 0);
    }

    /// At the worker: with the loop cache, even a one-frame loop (which `plan` accepts;
    /// `plan_at_rate` does not) is written a whole chunk per step, not a seek per play.
    #[test]
    fn a_one_frame_loop_fills_the_ring_in_whole_chunks() {
        let pre = crate::decode::Preloaded::from_samples(2, 48_000, (0..2_000).map(mark).collect());
        let plays = [Plays::Times(1), Plays::Infinite, Plays::Times(1)];
        let slices = crate::plan(0..1_000, &[100, 101], &plays, 0).unwrap();
        let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices);
        let mut steps = 0;
        while !matches!(t.step(), Progress::Idle) {
            steps += 1;
            assert!(steps < 100, "{steps} steps");
        }
        // 96000 frames: the intro, one decoded play, the rest from the cache.
        assert!(t.written > 96_000 - 4_096, "{}", t.written);
        assert_eq!(p.handle.cached_frames(), t.written - 101);
    }

    /// The exit flag travels with the cut: a devamp accepted before its exit buffer was built
    /// continues from the ring, even though the exit is published before the voice reaches the
    /// boundary.
    #[test]
    fn a_devamp_before_its_exit_is_built_continues_from_the_ring() {
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, (0..3_000).map(mark).collect());
        let plays = [Plays::Infinite, Plays::Times(1)];
        let slices = crate::plan(0..3_000, &[1_000], &plays, 0).unwrap();
        let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices);
        let link = Arc::clone(&p.link);
        // Open and prime (one play), a chunk from the loop cache, then the exit is started.
        for _ in 0..3 {
            assert!(matches!(t.step(), Progress::Worked));
        }
        assert!(t.exit_wip.is_some() && link.exit(1).is_none());
        let (mut ctl, mut r) = mixer();
        let h = play(&mut ctl, p);
        let mut out = Vec::new();
        render_to(&mut r, &mut out, 100, None);
        devamp(&mut ctl, 100);
        render_to(&mut r, &mut out, 164, None);
        assert_eq!(link.cut_requested(), Some((1_000, false)));
        // The cut is handled first; the exit is published right after it.
        assert!(matches!(t.step(), Progress::Worked));
        assert_eq!(h.cuts(), 1);
        settle(&mut t);
        assert!(link.exit(1).is_some());
        render_to(&mut r, &mut out, 3_200, Some(&mut t));
        let want: Vec<f32> = (0..3_000).map(mark).collect();
        assert_eq!(&out[..3_000], &want[..]);
        assert!(out[3_000..].iter().all(|&s| s == 0.0));
        assert_eq!(ctl.underrun_frames(), 0);
    }

    /// A driver that renders faster than the worker polls waits for it to see the cut before
    /// rendering on (the offline render; flaked `devamp_leaves_the_loop_and_the_cue_ends`).
    #[test]
    fn a_driver_can_wait_for_the_worker_to_see_a_cut() {
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, (0..3_000).map(mark).collect());
        let plays = [Plays::Infinite, Plays::Times(1)];
        let slices = crate::plan(0..3_000, &[1_000], &plays, 0).unwrap();
        let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices);
        for _ in 0..3 {
            assert!(matches!(t.step(), Progress::Worked));
        }
        let (mut ctl, mut r) = mixer();
        let h = play(&mut ctl, p);
        let none = Duration::ZERO;
        let mut out = Vec::new();
        render_to(&mut r, &mut out, 100, None);
        // No cut asked yet: nothing to wait for.
        assert_eq!(h.wait_cut_seen(none), Ok(true));
        devamp(&mut ctl, 100);
        render_to(&mut r, &mut out, 164, None);
        // Asked, and the worker has not polled: rendering on would outrun it.
        assert_eq!(h.wait_cut_seen(none), Ok(false));
        assert!(matches!(t.step(), Progress::Worked));
        assert_eq!(h.wait_cut_seen(none), Ok(true));
        assert_eq!(h.cuts(), 1);
    }

    /// After a devamp cut the ring still holds the loop frames written ahead, which the voice
    /// skips: the frames written run ahead of the voice by those. A driver that waited for the
    /// count of frames written rendered on with the continuation still to come, and the voice
    /// ran dry part-way through the next slice; `wait_fed` waits for the continuation itself.
    #[test]
    fn a_driver_waits_for_the_frames_after_a_cut_not_the_stale_ones_before_it() {
        let pre =
            crate::decode::Preloaded::from_samples(1, 48_000, (0..60_000).map(mark).collect());
        let plays = [Plays::Infinite, Plays::Times(1)];
        let slices = crate::plan(0..60_000, &[1_000], &plays, 0).unwrap();
        let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices);
        let link = Arc::clone(&p.link);
        // The loop is written far ahead of the voice, as a disk worker does.
        while t.written < 30_000 {
            assert!(matches!(t.step(), Progress::Worked));
        }
        let (mut ctl, mut r) = mixer();
        let h = play(&mut ctl, p);
        let none = Duration::ZERO;
        let mut out = Vec::new();
        render_to(&mut r, &mut out, 100, None);
        devamp(&mut ctl, 100);
        render_to(&mut r, &mut out, 164, None);
        assert!(matches!(t.step(), Progress::Worked));
        assert_eq!(h.cuts(), 1);
        let resume = h.last_resume().unwrap();
        assert!(resume >= 30_000, "{resume}");
        // The voice leaves the loop on frame 1000, plays the exit buffer if it said it would,
        // and then the continuation from the ring: 10000 frames of that.
        let (cut, uses_exit) = link.cut_requested().unwrap();
        let exit = if uses_exit {
            link.exit(1).unwrap().frames as u64
        } else {
            0
        };
        let need = cut + exit + 10_000;
        // The stale loop frames alone are more than that.
        assert_eq!(h.wait_written(need, none), Ok(true));
        while t.written < resume + 10_000 {
            assert_eq!(h.wait_fed(need, none), Ok(false), "{} written", t.written);
            assert!(matches!(t.step(), Progress::Worked));
        }
        assert_eq!(h.wait_fed(need, none), Ok(true));
        // Before any cut the two agree.
        assert_eq!(h.wait_fed(cut, none), Ok(true));
    }

    /// L-R5: a devamp while the voice still waits for the disk's answer to the previous cut (it
    /// plays that exit's buffer meanwhile) is kept and its cut sent once the answer is in:
    /// before its boundary, and after it (the voice then plays the next exit buffer).
    /// Intro 0..1000, vamp A, a 100-frame bridge, vamp C, outro D; one play of each vamp.
    #[test]
    fn a_devamp_while_the_previous_cut_is_unanswered_is_deferred() {
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, (0..6_000).map(mark).collect());
        let (once, inf) = (Plays::Times(1), Plays::Infinite);
        let slices = crate::plan(
            0..6_000,
            &[1_000, 2_000, 2_100, 3_100],
            &[once, inf, once, inf, once],
            0,
        )
        .unwrap();
        // 20 ms exits: B's (2000..2960) ends inside C, so C's boundary comes from the ring;
        // 250 ms: C's boundary (3100) comes while B's exit still plays.
        for (exit_ms, passed) in [(20, false), (250, false), (250, true)] {
            let mut cfg = StreamerConfig::new(48_000);
            cfg.exit_ms = exit_ms;
            let (_d, mut t, p) = hand_task(cfg, pre.clone(), slices.clone());
            let link = Arc::clone(&p.link);
            settle(&mut t);
            let (mut ctl, mut r) = mixer();
            let h = play(&mut ctl, p);
            let mut out = Vec::new();
            render_to(&mut r, &mut out, 1_900, Some(&mut t));
            devamp(&mut ctl, 1_900);
            // Past A's boundary with the worker held: the voice plays B's exit buffer.
            render_to(&mut r, &mut out, 2_300, None);
            assert_eq!(link.cut_requested(), Some((2_000, true)));
            assert_eq!(h.cuts(), 0);
            devamp(&mut ctl, 2_300);
            render_to(&mut r, &mut out, if passed { 3_200 } else { 2_364 }, None);
            // Still the first cut: the second waits for its answer.
            assert_eq!(
                link.cut_requested(),
                Some((2_000, true)),
                "{exit_ms} {passed}"
            );
            render_to(&mut r, &mut out, 6_200, Some(&mut t));
            assert_eq!(
                link.cut_requested(),
                Some((3_100, true)),
                "{exit_ms} {passed}"
            );
            assert_eq!(h.cuts(), 2);
            let want: Vec<f32> = (0..6_000).map(mark).collect();
            assert_eq!(&out[..6_000], &want[..], "{exit_ms} {passed}");
            assert!(out[6_000..].iter().all(|&s| s == 0.0));
            assert_eq!(ctl.underrun_frames(), 0, "{exit_ms} {passed}");
            let ev: Vec<crate::Event> = std::iter::from_fn(|| ctl.poll_event()).collect();
            for at in [2_000, 3_100] {
                assert!(
                    ev.contains(&crate::Event::DevampScheduled {
                        voice: VoiceId(1),
                        at
                    }),
                    "{ev:?}"
                );
            }
            assert!(ev.contains(&crate::Event::VoiceFinished {
                voice: VoiceId(1),
                at: 6_000,
                reason: crate::FinishReason::OutPoint
            }));
        }
    }

    /// Review H1: at a rate with the pitch kept, a devamp fades the loop going on into what
    /// follows whichever comes first, the disk worker's cut or the voice's boundary. A 440 Hz
    /// tone at 2 with the pitch kept, in passes of 12000 frames: three of A, B and C looping, D.
    /// - No exit buffers (refused): the worker cuts first and the boundary is crossfaded; held
    ///   over the boundary, the voice waits (counted) and then plays the very same frames.
    /// - Exit buffers as long as a pass: leaving C on the last frame of its own exit buffer
    ///   while the worker has not answered the cut out of B (and so has not refilled the ring)
    ///   fades out of that exit's tail, the same as when it has.
    #[test]
    fn a_devamp_with_the_pitch_kept_crossfades_in_either_order() {
        const SMOOTH: f32 = 0.03;
        // C starts a quarter period of the tone on from B and D, so the loop going on and what
        // follows it are a step of 0.5 apart where they meet.
        let tone = (0..96_000)
            .map(|i| {
                let phase = std::f64::consts::TAU * 440.0 * f64::from(i) / 48_000.0;
                let turn = if (48_000..72_000).contains(&i) {
                    1.0
                } else {
                    0.0
                };
                (0.5 * (phase + turn * std::f64::consts::FRAC_PI_2).sin()) as f32
            })
            .collect();
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, tone);
        let plays = [
            Plays::Times(3),
            Plays::Infinite,
            Plays::Infinite,
            Plays::Times(1),
        ];
        let slices = crate::plan(0..48_000, &[12_000, 24_000, 36_000], &plays, 0).unwrap();
        let speed = Speed::new(2.0, true);
        let bend = |x: &[f32]| {
            x.windows(3)
                .map(|w| (w[0] - 2.0 * w[1] + w[2]).abs())
                .fold(0.0, f32::max)
        };
        // Devamps on `at` (voice frames); the worker is held from frame `held.0` until
        // `held.1`, stepped until idle before every other 64-frame block.
        let run = |exits: bool, at: &[u64], held: (usize, usize)| {
            let mut cfg = StreamerConfig::new(48_000);
            if !exits {
                cfg.exit_bytes = 0;
            }
            let (_d, mut t, p) = hand_task_at(cfg, pre.clone(), slices.clone(), speed);
            settle(&mut t);
            let (mut ctl, mut r) = mixer();
            let _h = play(&mut ctl, p);
            let mut out = Vec::new();
            while out.len() < 76_800 {
                let n = out.len();
                if !(held.0..held.1).contains(&n) {
                    settle(&mut t);
                }
                if at.contains(&(n as u64)) {
                    devamp(&mut ctl, n as u64);
                }
                render_to(&mut r, &mut out, n + 64, None);
            }
            (out, ctl.underrun_frames())
        };

        let (first, gap) = run(false, &[40_000], (0, 0));
        assert_eq!(gap, 0);
        let worst = bend(&first[47_000..50_000]);
        assert!(worst < SMOOTH, "worker first: {worst}");
        let (late, gap) = run(false, &[40_000], (39_936, 49_024));
        assert!(gap > 0);
        let gap = gap as usize;
        assert_eq!(&late[..48_000], &first[..48_000]);
        assert!(late[48_000..48_000 + gap].iter().all(|&x| x == 0.0));
        assert_eq!(&late[48_000 + gap..], &first[48_000..76_800 - gap]);

        let (settled, gap) = run(true, &[40_000, 52_032], (0, 0));
        assert_eq!(gap, 0);
        let (held, gap) = run(true, &[40_000, 52_032], (39_936, 61_056));
        assert_eq!(gap, 0);
        for (out, what) in [(&settled, "settled"), (&held, "held")] {
            for b in [48_000, 60_000] {
                let worst = bend(&out[b - 500..b + 500]);
                assert!(worst < SMOOTH, "{what} at {b}: {worst}");
            }
        }
        assert_eq!(settled, held);
    }

    /// Reference model: the frames a voice plays for `slices` (frame `i` of the source holds
    /// `mark(i)`), leaving the loop under way at the end of the play that ends on each voice
    /// frame in `leaves` (`true`: ending there), `n` frames, silence after the end. From voice
    /// frame `at` of each of `ends` on, the table ends with entry `k`, `frames` long. Panics if
    /// a leave is not on the end of a loop's play.
    fn model(slices: &[Slice], leaves: &[(u64, bool)], ends: &[End], n: usize) -> Vec<f32> {
        let mut slices = slices.to_vec();
        let mut out = Vec::new();
        let (mut entry, mut play, mut off, mut t) = (0usize, 0u32, 0u64, 0u64);
        let mut used = 0;
        'play: while out.len() < n {
            for &(_, (k, frames)) in ends.iter().filter(|(at, _)| *at == t) {
                if entry > k || (entry == k && off >= frames) {
                    // Over here: a devamp given on this very frame leaves nothing.
                    used += leaves.iter().filter(|(at, _)| *at == t).count();
                    break 'play;
                }
                slices.truncate(k + 1);
                slices[k].frames = frames;
            }
            let Some(s) = slices.get(entry) else { break };
            if off > 0 && entry + 1 == slices.len() && s.plays == Plays::Times(1) {
                // A leave announced for the end this slice, the last, had before it moved.
                used += leaves.iter().filter(|(at, _)| *at == t).count();
            }
            out.push(mark(s.start + off));
            off += 1;
            t += 1;
            if off < s.frames {
                continue;
            }
            off = 0;
            if let Some(&(_, stop)) = leaves.iter().find(|(at, _)| *at == t) {
                used += 1;
                if stop {
                    break 'play;
                }
                let index = s.index;
                entry = (entry + 1..slices.len())
                    .find(|&i| slices[i].index != index)
                    .unwrap_or(slices.len());
                play = 0;
                continue;
            }
            play += 1;
            if let Plays::Times(k) = s.plays
                && play >= k
            {
                entry += 1;
                play = 0;
            }
        }
        let due = leaves.iter().filter(|(at, _)| *at <= t).count();
        assert_eq!(used, due, "a devamp boundary is not a play end: {leaves:?}");
        out.resize(n, 0.0);
        out
    }

    /// A new end: the voice frame it is given on, and the table's last entry and its frames.
    type End = (u64, (usize, u64));

    /// Equal, or the first frame that differs.
    fn same(out: &[f32], want: &[f32]) -> Result<(), String> {
        match out.iter().zip(want).position(|(a, b)| a != b) {
            None if out.len() == want.len() => Ok(()),
            None => Err(format!("lengths {} {}", out.len(), want.len())),
            Some(i) => Err(format!(
                "frame {i}: {} (source {}) want {}",
                out[i],
                out[i] * 65_536.0 - 1.0,
                want[i] * 65_536.0 - 1.0
            )),
        }
    }

    /// Plays `slices` from a hand-stepped worker, sending a devamp (stop?) at the start of the
    /// blocks in `devamps` and holding the worker for the blocks in `held` (64-frame block
    /// indices); otherwise the worker settles before each block. Each of `ends` (on a block's
    /// first frame) is given to the voice and the stream; the worker takes one that grows the
    /// table at once, as the voice may need its frames. Returns the output and the leaves the
    /// mixer announced, for `model`.
    fn drive(
        slices: &[Slice],
        exit_ms: u32,
        devamps: &[(usize, bool)],
        ends: &[End],
        held: &dyn Fn(usize) -> bool,
        n: usize,
    ) -> (Vec<f32>, Vec<(u64, bool)>, crate::MixerController) {
        drive_at(Speed::ONE, slices, exit_ms, devamps, ends, held, n)
    }

    /// [`drive`] at `speed` (`slices` in played frames; the file is 60 000 frames long).
    fn drive_at(
        speed: Speed,
        slices: &[Slice],
        exit_ms: u32,
        devamps: &[(usize, bool)],
        ends: &[End],
        held: &dyn Fn(usize) -> bool,
        n: usize,
    ) -> (Vec<f32>, Vec<(u64, bool)>, crate::MixerController) {
        let frames = if speed.is_one() {
            slices.iter().map(|s| s.start + s.frames).max().unwrap()
        } else {
            60_000
        };
        let pre =
            crate::decode::Preloaded::from_samples(1, 48_000, (0..frames).map(mark).collect());
        let mut cfg = StreamerConfig::new(48_000);
        cfg.exit_ms = exit_ms;
        cfg.buffer_ms = 200;
        let (_d, mut t, p) = hand_task_at(cfg, pre, slices.to_vec(), speed);
        settle(&mut t);
        let (mut ctl, mut r) = mixer();
        let h = play(&mut ctl, p);
        let mut table = slices.to_vec();
        let mut out = Vec::new();
        let mut leaves: Vec<(u64, bool)> = Vec::new();
        let mut block = 0;
        let mut ended = false;
        while out.len() < n {
            let mut grown = false;
            for &(at, (entry, frames)) in ends.iter().filter(|(at, _)| *at == out.len() as u64) {
                let voice = VoiceId(1);
                ctl.send(
                    at,
                    crate::CommandKind::EndAt {
                        voice,
                        entry,
                        frames,
                    },
                );
                h.set_end(entry, frames);
                grown = frames > table[entry].frames;
                table.truncate(entry + 1);
                table[entry].frames = frames;
            }
            // Steps until idle; a stream whose voice has let go of the ring is done.
            for _ in 0..10_000 {
                if ended || (held(block) && !grown) {
                    break;
                }
                match t.step() {
                    Progress::Worked => {}
                    Progress::Idle => break,
                    Progress::Done => ended = true,
                    Progress::Failed(e) => panic!(
                        "stream failed: {e:?} cut {:?} origin {:?} {slices:?}",
                        t.link.cut_requested(),
                        t.origin
                    ),
                }
            }
            let stop = devamps.iter().find(|(b, _)| *b == block).map(|(_, s)| *s);
            if let Some(stop) = stop {
                ctl.send(
                    out.len() as u64,
                    crate::CommandKind::Devamp {
                        voice: VoiceId(1),
                        stop,
                    },
                );
            }
            let mut buf = vec![0.0; 64];
            crate::no_alloc_for_tests(|| r.render_into(&mut buf, &[64]));
            out.extend(buf);
            ctl.pump();
            while let Some(e) = ctl.poll_event() {
                if let crate::Event::DevampScheduled { at, .. } = e
                    && !leaves.iter().any(|(l, _)| *l == at)
                {
                    leaves.push((at, stop.unwrap_or(false)));
                }
            }
            block += 1;
        }
        (out, leaves, ctl)
    }

    /// Review H1: a third devamp while the second one's cut still waits to be sent (the worker
    /// has not answered the first) must not replace it: it is ignored, and the voice plays
    /// exactly what it announced. Intro | A inf | bridge | C inf | bridge | E inf | F.
    #[test]
    fn a_devamp_while_a_deferred_cut_waits_is_ignored_not_lost() {
        let (once, inf) = (Plays::Times(1), Plays::Infinite);
        let slices = crate::plan(
            0..30_000,
            &[1_000, 2_000, 2_100, 3_100, 3_200, 4_200],
            &[once, inf, once, inf, once, inf, once],
            0,
        )
        .unwrap();
        // Devamps in blocks starting 1920 (A), 2304 (C, inside B's exit), 3264 (E, after C's
        // boundary); the worker is held from the first devamp until block 60 (3840).
        let devamps = [(30, false), (36, false), (51, false)];
        let held = |b: usize| (30..60).contains(&b);
        let (out, leaves, ctl) = drive(&slices, 250, &devamps, &[], &held, 20_000);
        assert_eq!(leaves, vec![(2_000, false), (3_100, false)]);
        same(&out, &model(&slices, &leaves, &[], out.len())).unwrap();
        assert_eq!(ctl.underrun_frames(), 0);
    }

    /// An end moved earlier, a devamp out of the loop before it, then the end moved later: the
    /// stream goes on from what it wrote (or its loop exit has) of the last slice since the
    /// devamp, so no frame of it is missed or played twice.
    #[test]
    fn an_end_moved_later_after_a_devamp_goes_on_from_what_was_written_since() {
        let slices = crate::plan(0..8_000, &[1_000], &[Plays::Times(8), Plays::Times(1)], 0);
        let slices = slices.unwrap();
        // The ring holds the whole plan at the start. The last slice ends inside the 960-frame
        // exit; past it; and as it did, but shorter than its exit.
        for (exit_ms, ends) in [
            (20, vec![(64, (1, 500)), (2_304, (1, 6_000))]),
            (20, vec![(64, (1, 3_000)), (2_304, (1, 6_000))]),
            (250, vec![(64, (1, 3_000)), (2_304, (1, 6_000))]),
        ] {
            let (out, leaves, ctl) =
                drive(&slices, exit_ms, &[(20, false)], &ends, &|_| false, 12_032);
            assert_eq!(leaves, vec![(2_000, false)]);
            let want = model(&slices, &leaves, &ends, out.len());
            same(&out, &want).unwrap_or_else(|e| panic!("exit {exit_ms} {ends:?}: {e}"));
            assert_eq!(ctl.underrun_frames(), 0);
            // At another rate: as the table that ended at the last end all along.
            let mut long = slices.clone();
            long[1].frames = 6_000;
            for keep_pitch in [false, true] {
                let speed = Speed::new(1.5, keep_pitch);
                let play = |table: &[Slice], ends: &[End]| {
                    drive_at(
                        speed,
                        table,
                        exit_ms,
                        &[(20, false)],
                        ends,
                        &|_| false,
                        12_032,
                    )
                    .0
                };
                same(&play(&slices, &ends), &play(&long, &[]))
                    .unwrap_or_else(|e| panic!("{speed:?} exit {exit_ms} {ends:?}: {e}"));
            }
        }
    }

    /// The order behind a wait that sat out its timeout on a loaded machine: the worker writes
    /// the last frames, and before its next step (which marks the stream finished) the end is
    /// moved earlier and the voice ends there and lets go of the ring. That step drops the
    /// stream, so it must also end every wait for frames.
    #[test]
    fn a_voice_that_ends_before_its_stream_is_marked_finished_leaves_no_wait() {
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, (0..6_000).map(mark).collect());
        let slices = crate::plan(0..6_000, &[], &[], 0).unwrap();
        let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices);
        for _ in 0..10 {
            if t.written < 6_000 {
                assert!(matches!(t.step(), Progress::Worked));
            }
        }
        let (mut ctl, mut r) = mixer();
        let h = play(&mut ctl, p);
        assert_eq!((h.frames_written(), h.is_finished()), (6_000, false));
        let end = crate::CommandKind::EndAt {
            voice: VoiceId(1),
            entry: 0,
            frames: 1_000,
        };
        ctl.send(640, end);
        h.set_end(0, 1_000);
        let mut out = Vec::new();
        render_to(&mut r, &mut out, 1_024, None);
        ctl.pump();
        // Nothing has told a waiter yet that no more is coming.
        assert!(!h.wait_written(6_001, Duration::ZERO).unwrap());
        assert!(matches!(t.step(), Progress::Done));
        assert!(h.wait_written(6_001, Duration::ZERO).unwrap());
        assert!(h.wait_fed(6_001, Duration::ZERO).unwrap());
        assert!(h.wait_cut_seen(Duration::ZERO).unwrap());
        let want: Vec<f32> = (0..1_000).map(mark).chain([0.0; 24]).collect();
        same(&out, &want).unwrap();
    }

    /// Random tables, devamp sequences and moved ends against the reference model, with the
    /// worker held for stretches shorter than an exit buffer after some devamps.
    #[test]
    fn random_devamp_sequences_play_as_the_model() {
        let mut x = 0x9e37_79b9_u32;
        let mut rnd = move |n: u32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x % n
        };
        for case in 0..500 {
            let count = 2 + rnd(8) as usize;
            let mut marks = Vec::new();
            let mut at = 0u64;
            for _ in 0..count {
                let span = if rnd(2) == 0 { 400 } else { 1_400 };
                at += 100 + u64::from(rnd(span));
                marks.push(at);
            }
            // A long last slice, so that the ring (not only an exit buffer) plays it.
            let end = marks.pop().unwrap() + 30_000;
            let plays: Vec<Plays> = (0..count)
                .map(|_| match rnd(5) {
                    0 | 1 => Plays::Infinite,
                    2 => Plays::Times(2 + rnd(3)),
                    _ => Plays::Times(1),
                })
                .collect();
            let start = if rnd(3) == 0 { u64::from(rnd(100)) } else { 0 };
            let slices = crate::plan(0..end, &marks, &plays, start).unwrap();
            let exit_ms = if rnd(3) == 0 { 20 } else { 250 };
            // Hold at most half an exit buffer (in 64-frame blocks) after a devamp.
            let max_hold = (48 * exit_ms as usize / 64 / 2).max(1);
            let mut devamps = Vec::new();
            let mut b = 0;
            while b < 600 {
                b += 1 + rnd(12) as usize;
                devamps.push((b, rnd(30) == 0));
            }
            // Holds start anywhere (devamps fall inside them) and are at least a block apart.
            let mut holds = Vec::new();
            let mut b = 0;
            while b < 600 {
                b += 1 + rnd(30) as usize;
                let h = 1 + rnd(max_hold as u32) as usize;
                holds.push(b..b + h);
                b += h;
            }
            let held = |blk: usize| holds.iter().any(|h| h.contains(&blk));
            // In half the cases the end moves now and then, as the engine moves it: in a slice
            // played once, and later only while no slice after it was dropped.
            let mut ends: Vec<End> = Vec::new();
            let mut table = slices.clone();
            let whole = table.last().map_or(0, |s| s.frames);
            let mut dropped = false;
            let mut b = 1;
            while case % 2 == 1 && b < 600 {
                b += 1 + rnd(60) as usize;
                let last = table.len() - 1;
                let k = if rnd(12) == 0 {
                    rnd(last as u32 + 1) as usize
                } else {
                    last
                };
                let split = k > 0 && table[k - 1].index == table[k].index;
                if table[k].plays != Plays::Times(1)
                    || split
                    || table.get(k + 1).is_some_and(|n| n.index == table[k].index)
                {
                    continue;
                }
                let drops = dropped || k < last;
                let most = if drops { table[k].frames } else { whole };
                let most = if rnd(2) == 0 { most.min(9_000) } else { most };
                // An exit buffer holds no more than the table had: a last slice cut shorter
                // than the worker is held (and then lengthened) is an underrun, not a fault.
                let least = (max_hold as u64 + 1) * 64;
                if most <= least {
                    continue;
                }
                let frames = least + u64::from(rnd((most - least) as u32));
                dropped = drops;
                table.truncate(k + 1);
                table[k].frames = frames;
                ends.push((b as u64 * 64, (k, frames)));
            }
            let (out, leaves, ctl) = drive(&slices, exit_ms, &devamps, &ends, &held, 600 * 64);
            assert_eq!(
                ctl.underrun_frames(),
                0,
                "case {case}: {slices:?} {ends:?} {leaves:?}"
            );
            let want = std::panic::catch_unwind(|| model(&slices, &leaves, &ends, out.len()))
                .unwrap_or_else(|_| panic!("case {case}: {slices:?} exit {exit_ms} {devamps:?}"));
            if let Err(e) = same(&out, &want) {
                panic!(
                    "case {case}: {e}: {slices:?} exit {exit_ms} leaves {leaves:?} ends {ends:?}"
                );
            }
        }
    }

    /// Review M2: a cue started as soon as it is primed, on a dense table (60 slices of 100 ms,
    /// every other one looping, so every exit buffer reaches further loops), with one worker
    /// step per 64-frame block: exit building never lets the ring run dry.
    #[test]
    fn a_cue_started_at_priming_on_a_dense_table_never_underruns() {
        const LEN: u64 = 4_800;
        let frames = 60 * LEN;
        let pre =
            crate::decode::Preloaded::from_samples(1, 48_000, (0..frames).map(mark).collect());
        let marks: Vec<u64> = (1..60).map(|k| k * LEN).collect();
        let plays: Vec<Plays> = (0..60)
            .map(|k| {
                if k % 2 == 0 {
                    Plays::Times(2)
                } else {
                    Plays::Times(1)
                }
            })
            .collect();
        let slices = crate::plan(0..frames, &marks, &plays, 0).unwrap();
        let (_d, mut t, p) = hand_task(StreamerConfig::new(48_000), pre, slices.clone());
        while !p.handle.is_primed() {
            assert!(matches!(t.step(), Progress::Worked));
        }
        let (mut ctl, mut r) = mixer();
        let _h = play(&mut ctl, p);
        let mut out = Vec::new();
        while out.len() < 200_000 {
            assert!(matches!(t.step(), Progress::Worked | Progress::Idle));
            let mut buf = vec![0.0; 64];
            crate::no_alloc_for_tests(|| r.render_into(&mut buf, &[64]));
            out.extend(buf);
            assert_eq!(ctl.underrun_frames(), 0, "underrun by frame {}", out.len());
        }
        same(&out, &model(&slices, &[], &[], out.len())).unwrap();
        // Every exit was still built along the way.
        assert!(
            (1..59)
                .step_by(2)
                .all(|k| t.exit_state[k] == ExitState::Ready)
        );
    }

    /// Loops re-review L1: the retry of an exit put off for the budget skips the loops the voice
    /// has played past (their exits can no longer be needed).
    #[test]
    fn the_exit_retry_skips_loops_behind_the_voice() {
        let mut cfg = StreamerConfig::new(48_000);
        cfg.exit_ms = 20; // 960 frames
        let exit = 960 * SAMPLE_BYTES;
        cfg.exit_budget_bytes = exit; // one mono exit
        let pre = crate::decode::Preloaded::from_samples(1, 48_000, vec![0.25; 12_000]);
        // Entries: A, B (loop), C, D (loop), E; the exits of C and E are the loops' targets.
        let slices = crate::plan(
            0..12_000,
            &[1_000, 3_000, 4_000, 6_000],
            &[
                Plays::Times(1),
                Plays::Times(2),
                Plays::Times(1),
                Plays::Times(2),
                Plays::Times(1),
            ],
            0,
        )
        .unwrap();
        let (d, mut t, mut p) = hand_task(cfg, pre, slices);
        // Another stream holds the exit budget, so both exits are put off.
        let hold = Reservation::take(&d.exit_budget, exit).unwrap();
        settle(&mut t);
        assert_eq!(t.exit_state[2], ExitState::Starved);
        assert_eq!(t.exit_state[4], ExitState::Starved);
        // The voice plays into the second loop (entry 3 starts at voice frame 6000).
        for _ in 0..7_000 {
            p.source.pop().unwrap();
        }
        assert_eq!(t.voice_entry(), 3);
        drop(hold);
        settle(&mut t);
        assert_eq!(t.exit_state[4], ExitState::Ready, "the loop ahead");
        assert_eq!(t.exit_state[2], ExitState::Starved, "the loop behind");
    }

    /// Review M1: loop caches cannot crowd out exit buffers (separate budgets), and an exit
    /// refused because other streams held the exit budget is built once they let it go.
    #[test]
    fn exits_get_their_own_budget_and_are_retried_when_it_frees() {
        let exit = 12_000 * 2 * SAMPLE_BYTES;
        let mut cfg = StreamerConfig::new(48_000);
        cfg.exit_budget_bytes = exit; // one stereo exit
        cfg.cache_budget_bytes = 4_800 * 2 * SAMPLE_BYTES; // one 4800-frame loop
        let d = DiskStreamer::new(cfg).unwrap();
        let pre = crate::decode::Preloaded::from_samples(2, 48_000, vec![0.25; 2 * 20_000]);
        let slices = crate::plan(
            0..20_000,
            &[1_000, 5_800],
            &[Plays::Times(1), Plays::Infinite, Plays::Times(1)],
            0,
        )
        .unwrap();
        let task = || {
            let (tx, _rx) = mpsc::channel();
            d.task(
                StreamRequest {
                    media: Media::Preloaded(pre.clone()),
                    info: pre.info(),
                    seeking: Seeking::Direct,
                    speed: Speed::ONE,
                    slices: slices.clone(),
                },
                tx,
            )
            .unwrap()
        };
        // A takes the whole cache budget and the exit budget.
        let (mut a, pa) = task();
        settle(&mut a);
        assert!(pa.link.exit(2).is_some());
        assert!(pa.handle.cached_frames() > 0);
        // B: its exit does not fit now; its ring is filled all the same.
        let (mut b, pb) = task();
        settle(&mut b);
        assert!(pb.link.exit(2).is_none());
        assert!(pb.handle.frames_written() > 90_000);
        // A ends: B builds its exit while idle.
        drop((a, pa));
        settle(&mut b);
        assert!(pb.link.exit(2).is_some(), "exit not retried");
        assert_eq!(d.cache_bytes(), exit);
    }
}
