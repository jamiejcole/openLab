// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage host supervisor: starts `openlab-stage` (the process that owns the video output
//! windows), speaks the stage link to it, and keeps it alive. A crash or hang there never
//! reaches sound: the stage host is a child process, everything it sends is validated
//! (`stage_link`), and its pipes are read and written by threads of their own.
//!
//! - **Health.** The stage host must answer `hello` within [`StageHostConfig::hello_within`]
//!   and every `ping` within [`StageHostConfig::answer_within`]; one that does not, that takes
//!   nothing from its input for as long (or falls [`BACKLOG_LINES`] lines or [`BACKLOG_BYTES`]
//!   behind it), or that floods its output is killed. A burst of messages waits in the
//!   supervisor's backlog meanwhile, in order; of the stand-backs waiting, only the newest.
//! - **Relaunch.** A stage host that exits or is killed is started again at once and given the
//!   last stage set, so picture comes back by itself. More than
//!   [`StageHostConfig::max_restarts`] starts within [`StageHostConfig::restart_window`] and the
//!   supervisor waits [`StageHostConfig::retry_after`] before trying again (logged).
//! - **Blend modes and effects** (VID-10) go only to a stage host whose `hello` says it draws
//!   them; any other is sent the plain pictures. Every stage host is asked to leave them out, for
//!   as long as the engine runs, after one crashed before it had built what draws them (with some
//!   sent to it, or no picture at all that could be why), or a second crashed or hung within the
//!   restart window having shown some.
//! - **Never an orphan.** The stage host exits when its stdin ends, which happens when this
//!   process ends however it ends; [`StageHost`]'s drop also asks it to quit.
//!
//! The control thread only sends commands into a channel and gets [`StageEvent`]s back through
//! its inbox: it never waits on the stage host.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, never, select};
use openlab_core::stage_link::{
    Crowd, Display, EffectsState, FileId, FromStage, LINK_VERSION, Line, LinkLevel, RouteOutput,
    RouteState, StageOutput, ToStage, decode_from_stage, encode, read_line,
};
use openlab_core::{PictureLook, StageId};

/// Where the supervisor reads the time for its deadlines and restart counts: the system's
/// monotonic clock, which stands while the computer sleeps (a ping out as it falls asleep is not
/// late when it wakes), or a test's.
#[derive(Clone)]
pub struct StageClock(Arc<dyn Fn() -> Instant + Send + Sync>);

impl StageClock {
    pub fn system() -> Self {
        Self(crate::control::devices::system_clock())
    }

    /// A clock read by `now` (tests).
    pub fn from_fn(now: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    pub(crate) fn now(&self) -> Instant {
        (self.0)()
    }
}

impl std::fmt::Debug for StageClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StageClock")
    }
}

/// How the engine runs its stage host.
#[derive(Clone, Debug)]
pub struct StageHostConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// How often a running stage host is pinged.
    pub ping_every: Duration,
    /// How long `hello` may wait for its answer: longer than a ping's, since a cold start
    /// (loading the process and its GPU device from a slow disk, on a busy machine) is not a hang.
    pub hello_within: Duration,
    /// How long each `ping` may wait for its answer.
    pub answer_within: Duration,
    /// Starts allowed within `restart_window` before the supervisor pauses.
    pub max_restarts: usize,
    pub restart_window: Duration,
    /// The pause after too many starts.
    pub retry_after: Duration,
    /// Whether the first stage host is asked to draw blend modes and effects.
    pub effects: bool,
    pub clock: StageClock,
    /// Test support: counts the pings sent, so a test on a hand-moved `clock` knows one went
    /// out before it moves the clock past its answer time.
    #[cfg(feature = "test-support")]
    pub pings_sent: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Test support: counts the supervisor's wakes, so a test sees it sleeps between checks.
    #[cfg(feature = "test-support")]
    pub wakes: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Test support: holds the writer thread of every stage host started while paused, and
    /// records the lines it writes.
    #[cfg(feature = "test-support")]
    pub writer_gate: Option<WriterGate>,
}

/// Test support: pauses the engine's writer thread to the stage host (as a busy machine that
/// does not schedule it would), and records what it writes, in order.
#[cfg(feature = "test-support")]
#[derive(Clone, Default)]
pub struct WriterGate(Arc<GateInner>);

#[cfg(feature = "test-support")]
#[derive(Default)]
struct GateInner {
    paused: std::sync::Mutex<bool>,
    /// Writers holding a line they took, waiting to write it.
    holding: std::sync::atomic::AtomicUsize,
    opened: std::sync::Condvar,
    written: std::sync::Mutex<Vec<String>>,
}

/// Test support: lines a [`WriterGate`] records; later ones are not.
#[cfg(feature = "test-support")]
const GATE_RECORDS: usize = 100_000;

#[cfg(feature = "test-support")]
impl WriterGate {
    /// The writer writes nothing more until [`Self::resume`].
    pub fn pause(&self) {
        *self
            .0
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    }

    pub fn resume(&self) {
        *self
            .0
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.0.opened.notify_all();
    }

    /// Every line written while this gate was set, in order (each without its newline).
    pub fn written(&self) -> Vec<String> {
        self.0
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// How many writers hold a line while paused. One that does takes no more, so a test that
    /// waits for this before its burst knows where every line of it waits.
    pub fn holding(&self) -> usize {
        self.0.holding.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn pass(&self) {
        let mut paused = self
            .0
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*paused {
            return;
        }
        let holding = &self.0.holding;
        holding.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        while *paused {
            paused = self
                .0
                .opened
                .wait(paused)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        holding.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn record(&self, line: &str) {
        let mut written = self
            .0
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if written.len() < GATE_RECORDS {
            written.push(line.trim_end().to_owned());
        }
    }
}

#[cfg(feature = "test-support")]
impl std::fmt::Debug for WriterGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WriterGate")
    }
}

impl StageHostConfig {
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            args: Vec::new(),
            ping_every: Duration::from_secs(1),
            hello_within: Duration::from_secs(20),
            answer_within: Duration::from_secs(5),
            max_restarts: 5,
            restart_window: Duration::from_secs(60),
            retry_after: Duration::from_secs(30),
            effects: true,
            clock: StageClock::system(),
            #[cfg(feature = "test-support")]
            pings_sent: None,
            #[cfg(feature = "test-support")]
            wakes: None,
            #[cfg(feature = "test-support")]
            writer_gate: None,
        }
    }
}

/// What the supervisor tells the control thread.
#[derive(Clone, Debug, PartialEq)]
pub enum StageEvent {
    /// A stage host answered `hello`. `video` is false where it has no video output.
    /// `effects`: it draws blend modes and effects, and is sent them. `memory`: the bytes of
    /// graphics memory it may use, where it could tell.
    Started {
        pid: u32,
        video: bool,
        effects: bool,
        memory: Option<u64>,
    },
    /// Whether blend modes and effects are drawn now: of every picture (`picture` `None`), or
    /// of one.
    Effects {
        picture: Option<u64>,
        state: EffectsState,
        reason: Option<String>,
    },
    /// The graphics card cannot keep up while auditions are drawn: they are to give way.
    Crowded(Crowd),
    Displays(Vec<Display>),
    Status {
        route: openlab_core::RouteId,
        state: RouteState,
    },
    /// The stage host is gone: it exited, or was killed for `reason`. `restarting`: another is
    /// being started now; otherwise video output is off until the supervisor retries.
    Stopped {
        reason: String,
        restarting: bool,
        /// It ended by itself in a crash (a fault signal, or a failing exit status), not
        /// killed by the supervisor or from outside, that is not put down to drawing effects: a
        /// picture may have caused it.
        crashed: bool,
        /// It crashed or hung where blend modes and effects may be why, so those started after
        /// it leave them out.
        effects_off: bool,
        /// It was killed as it hung.
        hung: bool,
        /// An audition drawn there may be why: a decoder of one ran ([`StageHost::set_guests`]),
        /// or one was shown with a blend mode or effects. Then nothing of the stop counts for the
        /// show: not among the starts, nor towards leaving effects out.
        by_guest: bool,
    },
    /// The stage host did the `stand_back` with this `seq` (and every one before it).
    StoodBack {
        seq: u64,
    },
    /// For the show log.
    Log {
        level: LinkLevel,
        message: String,
    },
    /// A Video cue's picture's file is open on the stage host.
    PictureOpened {
        picture: u64,
        /// Which file it is, for a movie.
        file: Option<FileId>,
    },
    /// Which of the fonts asked about (`check_fonts`) the stage host does not have.
    Fonts {
        checked: Vec<String>,
        missing: Vec<String>,
    },
    /// A Video cue's picture could not be opened, decoded or drawn; it is gone from its stage.
    PictureFailed {
        picture: u64,
        reason: String,
    },
    /// A picture on the video clock is `into` seconds into its plan (the play dated `from`) on
    /// sample `at`, by its display's clock.
    Paced {
        picture: u64,
        from: u64,
        at: u64,
        into: f64,
    },
    /// A picture on the video clock follows the engine's clock from there, for `reason`.
    PaceLost {
        picture: u64,
        from: u64,
        at: u64,
        into: f64,
        reason: String,
    },
    /// The operator closed the stage's monitor window (or it could not be drawn).
    MonitorClosed {
        stage: StageId,
    },
    /// The operator moved or resized a monitor window of the stage or ticked its Float box.
    MonitorLayout {
        stage: StageId,
        layout: openlab_core::stage_link::MonitorLayout,
    },
    /// Test support: the stage's monitor windows as the stage host holds them.
    #[cfg(feature = "test-support")]
    MonitorWindows {
        stage: StageId,
        windows: Vec<openlab_core::stage_link::MonitorWindow>,
    },
    /// The stage's mask is in use (`None`) or why it could not be (`FromStage::MaskStatus`).
    MaskStatus {
        stage: StageId,
        problem: Option<String>,
        /// The problem is that the file is not there.
        missing: bool,
    },
    /// Test support: a probe's answer.
    #[cfg(feature = "test-support")]
    Probed {
        target: Probed,
        frame: Option<u16>,
        colours: Vec<[u8; 4]>,
    },
}

/// Test support: what a probe read.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probed {
    Stage(StageId),
    Display(String),
    Monitor(StageId),
}

pub type EventSink = Arc<dyn Fn(StageEvent) + Send + Sync>;

/// The handle the control thread holds. Dropping it asks the stage host to quit.
pub struct StageHost {
    commands: Sender<Order>,
    /// See [`StageHost::set_guests`].
    guests: Arc<AtomicBool>,
}

/// Every stage and output route of every open workspace, as the stage host is given them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageSet {
    pub stages: Vec<StageOutput>,
    pub routes: Vec<RouteOutput>,
}

impl StageSet {
    fn message(&self) -> ToStage {
        ToStage::Stages {
            stages: self.stages.clone(),
            routes: self.routes.clone(),
        }
    }
}

enum Order {
    Stages(StageSet),
    /// The operator's app (`ToStage::App`): kept, and given to each stage host that starts
    /// before its stages, so a stage host started while the app is gone never puts a window up.
    App(ToStage),
    /// Whether a show runs (`ToStage::ShowOn`): kept, and given to each stage host that starts.
    ShowOn(bool),
    /// A picture message or the clock: written as it is to the running stage host.
    Picture(ToStage),
    /// A routine clock: dropped when the stage host's queue is half full (the next replaces
    /// it), so a burst of them (the engine running ahead of real time, a stage host busy for a
    /// moment) never fills the queue and gets the stage host stopped as not reading.
    Clock(ToStage),
    /// Test support: written as it is; the flag, if any, is set once it is queued for a running
    /// stage host.
    #[cfg(feature = "test-support")]
    Send(ToStage, Option<Arc<std::sync::atomic::AtomicBool>>),
    /// Test support: nothing; the supervisor looks at its (hand-moved) clock again.
    #[cfg(feature = "test-support")]
    Wake,
    /// The control thread runs: the next ping may go.
    Alive,
    Quit,
}

impl StageHost {
    /// Starts the supervisor thread, which starts the stage host.
    pub fn start(config: StageHostConfig, events: EventSink) -> std::io::Result<Self> {
        let (commands, rx) = crossbeam_channel::unbounded();
        let guests = Arc::new(AtomicBool::new(false));
        let of = Arc::clone(&guests);
        std::thread::Builder::new()
            .name("openlab-stage-link".into())
            .spawn(move || Supervisor::new(config, rx, events, of).run())?;
        Ok(Self { commands, guests })
    }

    /// Sets the stages and routes the stage host shows (every open workspace's), replacing the
    /// last set.
    pub fn set_stages(&self, set: StageSet) {
        let _ = self.commands.send(Order::Stages(set));
    }

    /// The operator's app connected (with its process id, if known) or gone: told to the
    /// running stage host and to every one started after, ahead of its stages.
    pub fn set_app(&self, connected: bool, pid: Option<u32>) {
        let _ = self
            .commands
            .send(Order::App(ToStage::App { connected, pid }));
    }

    /// Whether a show runs, for which the system is not to slow the stage host down: told to the
    /// running one and to every one started after.
    pub fn set_show_on(&self, on: bool) {
        let _ = self.commands.send(Order::ShowOn(on));
    }

    /// Sends a Video cue picture message or the clock (`load`, `play`, `pause`, `stop`,
    /// `unload`, `clock`) to the running stage host; with none running it is dropped (the
    /// engine sends its pictures again when one starts).
    pub fn picture(&self, message: ToStage) {
        let _ = self.commands.send(Order::Picture(message));
    }

    /// Brings the stage's monitor window to the front (opened again if the operator closed it);
    /// with no stage host running it is dropped (the stage set opens the monitors of the next).
    pub fn raise_monitor(&self, stage: StageId) {
        let _ = self
            .commands
            .send(Order::Picture(ToStage::RaiseMonitor { stage }));
    }

    /// Sends the stage host a routine clock, dropped if it is behind (see `Order::Clock`).
    pub fn routine_clock(&self, message: ToStage) {
        let _ = self.commands.send(Order::Clock(message));
    }

    /// Test support: sends `message` as it is.
    #[cfg(feature = "test-support")]
    pub fn send(&self, message: ToStage) {
        let _ = self.commands.send(Order::Send(message, None));
    }

    /// Test support: sends `message` as it is; the flag returned is set once it is queued for
    /// the running stage host. Whatever the supervisor writes after that (a ping) reaches the
    /// stage host behind it, and whatever it wrote before (a ping it may still answer) is
    /// counted by then.
    #[cfg(feature = "test-support")]
    pub fn send_queued(&self, message: ToStage) -> Arc<std::sync::atomic::AtomicBool> {
        let queued = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _ = self
            .commands
            .send(Order::Send(message, Some(Arc::clone(&queued))));
        queued
    }

    /// Whether a decoder of an audition on the show's stage host may be why it stops, if it does
    /// (`by_guest` of [`StageEvent::Stopped`]): such a stop is not counted among the starts that
    /// make the supervisor pause, so auditions never use up the show's (what makes one stop after
    /// another is refused by the control thread).
    pub fn set_guests(&self, may_crash: bool) {
        self.guests.store(may_crash, Ordering::SeqCst);
    }

    /// The control thread is running. Pings go only after this was said since the last one,
    /// so a stage host hears nothing from a hung engine (its stage on the menu bar's display
    /// then lets the operator back in) however healthy this thread is.
    pub fn alive(&self) {
        let _ = self.commands.send(Order::Alive);
    }

    /// Test support: has the supervisor look at its clock again (a test moved it by hand).
    #[cfg(feature = "test-support")]
    pub fn wake(&self) {
        let _ = self.commands.send(Order::Wake);
    }
}

impl Drop for StageHost {
    fn drop(&mut self) {
        let _ = self.commands.send(Order::Quit);
    }
}

/// When the supervisor must look again at a stage host that answered `hello`: its ping's answer
/// time, or the next ping once the control thread has said it runs. While the control thread is
/// hung no ping can go, so the next one is no deadline (it would be in the past and the supervisor
/// would never sleep); the control thread's next `Order::Alive` wakes it and the ping goes then.
/// Generic over the time so its test needs no clock.
fn ping_deadline<T: std::ops::Add<Duration, Output = T>>(
    ping_sent: Option<T>,
    next_ping: T,
    alive: bool,
    answer_within: Duration,
) -> Option<T> {
    match ping_sent {
        Some(sent) => Some(sent + answer_within),
        None => alive.then_some(next_ping),
    }
}

/// Lines the writer thread may have queued for a stage host; more wait in the supervisor's
/// backlog.
const WRITE_QUEUE: usize = 64;
/// Lines that may wait in the backlog before the stage host counts as not reading, however
/// little time has passed: far beyond a show's real bursts (a GO starting every one of
/// `MAX_PICTURES` pictures sends a few lines each; a client flipping `set_stand_back` costs
/// one, the newest).
pub const BACKLOG_LINES: usize = 4096;
/// Bytes that may wait in the backlog likewise: eight lines of the longest (`MAX_LINE_BYTES`, a
/// full stage set), so a burst of stage-set edits fits while memory stays bounded.
const BACKLOG_BYTES: usize = 8 * openlab_core::stage_link::MAX_LINE_BYTES;
/// Messages the reader may hold for the supervisor; it waits beyond that.
const READ_QUEUE: usize = 256;
/// More lines than this from a stage host within one second and it is killed as broken.
const MAX_LINES_PER_SECOND: u32 = 2_000;
/// Bad lines reported per stage host; later ones are only counted.
const MAX_BAD_LINES_LOGGED: u32 = 20;
/// `log` messages from a stage host put in the show log per second; later ones are dropped.
const MAX_LOGS_PER_SECOND: u32 = 20;
/// Lines of a stage host's stderr put in the log; later ones are dropped.
const MAX_STDERR_LINES: u32 = 50;
/// How long a quitting stage host gets before it is killed.
const QUIT_WAIT: Duration = Duration::from_secs(1);

struct Waiting {
    line: String,
    /// A `stand_back`: a newer one replaces it while it waits.
    stand_back: bool,
}

enum FromChild {
    Message(FromStage),
    Bad(String),
    End,
}

struct Running {
    child: Child,
    to_child: Sender<String>,
    from_child: Receiver<FromChild>,
    /// A token each time the writer thread has written a line, so the backlog moves on.
    wrote: Receiver<()>,
    /// Lines waiting for room in the writer's queue, oldest first.
    backlog: VecDeque<Waiting>,
    backlog_bytes: usize,
    /// While lines wait: since when the writer has taken none.
    stalled_since: Option<Instant>,
    started: Instant,
    hello: bool,
    /// Its `hello` said it draws blend modes and effects.
    effects: bool,
    /// It said what became of building what draws them.
    effects_built: bool,
    /// It has shown a picture seen with some since it last answered a ping.
    shown_since_answer: bool,
    /// The same of a picture of an audition.
    guest_since_answer: bool,
    /// The pictures it has, those that go until a moment after they are gone.
    pictures: BTreeMap<u64, Given>,
    /// The engine's clock as it was last told, if it was: the sample and its rate.
    told: Option<(u64, u32)>,
    ping: Option<(u64, Instant)>,
    next_ping: Instant,
    window: Instant,
    lines: u32,
    logs: u32,
    bad: u32,
}

/// A picture a stage host was given.
#[derive(Clone, Copy, Default)]
struct Given {
    /// It is seen with a blend mode or effects.
    seen: bool,
    /// It is an audition's, beside the show's.
    guest: bool,
    /// It was played.
    played: bool,
    /// It is gone from its stage, and from the graphics card's work, by then.
    gone: Option<Instant>,
}

/// How long after a picture is gone a crash may still be its last frame's.
const GONE_FOR: Duration = Duration::from_millis(250);

/// Stage hosts in a row that crashed or hung before they had built what draws effects, whatever
/// they showed, after which none builds it: a graphics driver that cannot would take the video
/// of a show without effects with it.
const MAX_UNBUILT: u32 = 3;

impl Running {
    /// The pictures it has at `now`.
    fn pictures(&self, now: Instant) -> impl Iterator<Item = &Given> {
        (self.pictures.values()).filter(move |p| p.gone.is_none_or(|gone| now < gone))
    }

    /// Whether it draws effects and has yet to say that it built what draws them.
    fn is_building(&self) -> bool {
        self.effects && !self.effects_built
    }

    /// Whether it shows a picture seen with a blend mode or effects.
    fn shows_effects(&self, now: Instant) -> bool {
        self.pictures(now).any(|p| p.seen && p.played)
    }

    /// The same of a picture of an audition.
    fn guest_shows_effects(&self, now: Instant) -> bool {
        self.pictures(now).any(|p| p.guest && p.seen && p.played)
    }

    /// Notes what `message` makes of the pictures it has.
    fn follow(&mut self, message: &ToStage, now: Instant) {
        self.pictures
            .retain(|_, p| p.gone.is_none_or(|gone| now < gone));
        match message {
            ToStage::Load {
                picture,
                look,
                guest,
                ..
            } => {
                let seen = look.is_seen();
                let given = Given {
                    seen,
                    guest: *guest,
                    ..Given::default()
                };
                self.pictures.insert(*picture, given);
            }
            ToStage::Geometry { picture, look, .. } => {
                if let Some(p) = self.pictures.get_mut(picture) {
                    p.seen = look.is_seen();
                }
            }
            ToStage::Play { picture, .. } => {
                if let Some(p) = self.pictures.get_mut(picture) {
                    p.played = true;
                }
            }
            ToStage::Stop {
                picture,
                at,
                fade,
                cut,
            } => {
                let end = at.saturating_add(*fade).min(cut.unwrap_or(u64::MAX));
                let left = self.told.map_or(0.0, |(sample, rate)| {
                    end.saturating_sub(sample) as f64 / f64::from(rate.max(1))
                });
                // A fade longer than any cue's is as good as no end.
                let left = Duration::from_secs_f64(left.min(openlab_core::MAX_TIME));
                self.goes(*picture, now + left);
            }
            ToStage::Unload { picture } => self.goes(*picture, now),
            // One that must arrive, before a play and what a new stage host is sent again.
            ToStage::Clock { sample, rate } => self.told = Some((*sample, *rate)),
            _ => {}
        }
        self.shown_since_answer |= self.shows_effects(now);
        self.guest_since_answer |= self.guest_shows_effects(now);
    }

    /// Picture `picture` leaves its stage at `at`.
    fn goes(&mut self, picture: u64, at: Instant) {
        if let Some(p) = self.pictures.get_mut(&picture) {
            p.gone = Some(at + GONE_FOR);
        }
    }

    /// Moves waiting lines into the writer's queue while it has room. Any moved means the
    /// writer took some since the last look (only this fills its queue), so the stall clock
    /// starts again; none waiting stops it.
    fn flush(&mut self, now: Instant) {
        let mut moved = false;
        while let Some(w) = self.backlog.pop_front() {
            let len = w.line.len();
            match self.to_child.try_send(w.line) {
                Ok(()) => {
                    self.backlog_bytes -= len;
                    moved = true;
                }
                Err(TrySendError::Full(line)) => {
                    self.backlog.push_front(Waiting { line, ..w });
                    break;
                }
                // The writer thread ended (its input broke): its output's end follows.
                Err(TrySendError::Disconnected(_)) => {
                    self.backlog.clear();
                    self.backlog_bytes = 0;
                    break;
                }
            }
        }
        if self.backlog.is_empty() {
            self.stalled_since = None;
        } else if moved || self.stalled_since.is_none() {
            self.stalled_since = Some(now);
        }
    }
}

struct Supervisor {
    config: StageHostConfig,
    commands: Receiver<Order>,
    events: EventSink,
    stages: Option<StageSet>,
    /// The last `ToStage::App`, given to each stage host before its stages.
    app: Option<ToStage>,
    /// The last [`Order::ShowOn`].
    show_on: bool,
    running: Option<Running>,
    starts: VecDeque<Instant>,
    paused_until: Option<Instant>,
    /// A stage host of another link version: never started again.
    incompatible: bool,
    seq: u64,
    /// The control thread said it runs since the last ping went (`Order::Alive`).
    alive: bool,
    /// Stage hosts are to draw blend modes and effects: until one crashed over them.
    effects: bool,
    /// When a stage host last crashed or hung with effects shown.
    last_failure: Option<Instant>,
    /// Stage hosts in a row that crashed or hung before they had built what draws effects.
    unbuilt: u32,
    /// See [`StageHost::set_guests`].
    guests: Arc<AtomicBool>,
}

impl Supervisor {
    fn new(
        config: StageHostConfig,
        commands: Receiver<Order>,
        events: EventSink,
        guests: Arc<AtomicBool>,
    ) -> Self {
        Self {
            effects: config.effects,
            config,
            commands,
            events,
            stages: None,
            app: None,
            show_on: false,
            running: None,
            starts: VecDeque::new(),
            paused_until: None,
            incompatible: false,
            seq: 0,
            alive: false,
            last_failure: None,
            unbuilt: 0,
            guests,
        }
    }

    fn run(mut self) {
        loop {
            #[cfg(feature = "test-support")]
            if let Some(count) = &self.config.wakes {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let now = self.config.clock.now();
            if self.running.is_none() && self.may_start(now) {
                self.start(now);
            }
            let from_child = self
                .running
                .as_ref()
                .map_or_else(never, |r| r.from_child.clone());
            // Only while lines wait: a token left from before is harmless (the backlog is looked
            // at again), and none is needed to see a stall (the deadline looks again).
            let wrote = (self.running.as_ref())
                .filter(|r| !r.backlog.is_empty())
                .map_or_else(never, |r| r.wrote.clone());
            let wait = self
                .next_deadline(now)
                .map_or(Duration::from_secs(3600), |d| {
                    d.saturating_duration_since(now)
                });
            select! {
                recv(self.commands) -> command => match command {
                    Ok(Order::Stages(set)) => {
                        if self.running.as_ref().is_some_and(|r| r.hello) {
                            self.write(&set.message());
                        }
                        self.stages = Some(set);
                    }
                    Ok(Order::App(message)) => {
                        if self.running.as_ref().is_some_and(|r| r.hello) {
                            self.write(&message);
                        }
                        self.app = Some(message);
                    }
                    Ok(Order::ShowOn(on)) => {
                        if self.running.as_ref().is_some_and(|r| r.hello) {
                            self.write(&ToStage::ShowOn { on });
                        }
                        self.show_on = on;
                    }
                    #[cfg(feature = "test-support")]
                    Ok(Order::Send(message, queued)) => {
                        self.write(&message);
                        if let Some(queued) = queued.filter(|_| self.running.is_some()) {
                            queued.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                    #[cfg(feature = "test-support")]
                    Ok(Order::Wake) => {}
                    Ok(Order::Alive) => self.alive = true,
                    // Only once it has its stages: the engine sends every picture again when
                    // a stage host starts.
                    Ok(Order::Picture(message)) => self.picture(message),
                    Ok(Order::Clock(message)) => {
                        if let (Some(r), ToStage::Clock { sample, rate }) =
                            (self.running.as_mut(), &message)
                        {
                            r.told = Some((*sample, *rate));
                        }
                        if self
                            .running
                            .as_ref()
                            .is_some_and(|r| {
                                r.hello
                                    && r.backlog.is_empty()
                                    && r.to_child.len() < WRITE_QUEUE / 2
                            })
                        {
                            self.write(&message);
                        }
                    }
                    Ok(Order::Quit) | Err(_) => {
                        self.quit();
                        return;
                    }
                },
                recv(from_child) -> line => match line {
                    Ok(line) => self.heard(line),
                    Err(_) => self.stop("its output closed".into()),
                },
                recv(wrote) -> token => {
                    // The writer thread ended (its input broke): nothing more can be written,
                    // and its output's end follows.
                    if token.is_err() && let Some(r) = self.running.as_mut() {
                        r.backlog.clear();
                        r.backlog_bytes = 0;
                        r.stalled_since = None;
                    }
                }
                default(wait) => {}
            }
            let now = self.config.clock.now();
            self.check_health(now);
        }
    }

    fn may_start(&mut self, now: Instant) -> bool {
        if self.incompatible {
            return false;
        }
        match self.paused_until {
            Some(until) if now < until => false,
            Some(_) => {
                self.paused_until = None;
                self.starts.clear();
                true
            }
            None => true,
        }
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let stall = (self.running.as_ref())
            .and_then(|r| r.stalled_since)
            .map(|since| since + self.config.answer_within);
        let health = match &self.running {
            Some(r) if !r.hello => Some(r.started + self.config.hello_within),
            Some(r) => ping_deadline(
                r.ping.map(|(_, sent)| sent),
                r.next_ping,
                self.alive,
                self.config.answer_within,
            ),
            None => self.paused_until.or(Some(now + self.config.retry_after)),
        };
        match (stall, health) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Forgets starts older than the restart window, so only recent ones count.
    fn forget_old_starts(&mut self, now: Instant) {
        while self
            .starts
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > self.config.restart_window)
        {
            self.starts.pop_front();
        }
    }

    fn start(&mut self, now: Instant) {
        self.forget_old_starts(now);
        self.starts.push_back(now);
        match spawn(&self.config, &self.events) {
            Ok((child, to_child, from_child, wrote)) => {
                self.running = Some(Running {
                    child,
                    to_child,
                    from_child,
                    wrote,
                    backlog: VecDeque::new(),
                    backlog_bytes: 0,
                    stalled_since: None,
                    started: now,
                    hello: false,
                    effects: false,
                    effects_built: false,
                    shown_since_answer: false,
                    guest_since_answer: false,
                    pictures: BTreeMap::new(),
                    told: None,
                    ping: None,
                    next_ping: now + self.config.ping_every,
                    window: now,
                    lines: 0,
                    logs: 0,
                    bad: 0,
                });
                self.write(&ToStage::Hello {
                    version: LINK_VERSION,
                    effects: self.effects,
                });
            }
            Err(e) => self.stopped(format!("could not be started ({e})")),
        }
    }

    /// Writes a picture message to the stage host, if one answered `hello`: without the
    /// picture's blend mode and effects to one that does not draw them. Here, not where the
    /// messages are made, as only here is it known which stage host one goes to.
    fn picture(&mut self, mut message: ToStage) {
        let Some(r) = self.running.as_mut().filter(|r| r.hello) else {
            return;
        };
        if let ToStage::Load { look, .. } | ToStage::Geometry { look, .. } = &mut message
            && !r.effects
        {
            *look = PictureLook::default();
        }
        if matches!(message, ToStage::EffectRamp { .. }) && !r.effects {
            return;
        }
        r.follow(&message, self.config.clock.now());
        self.write(&message);
    }

    fn write(&mut self, message: &ToStage) {
        if self.running.is_none() {
            return;
        }
        let line = match encode(message) {
            Ok(line) => line,
            Err(e) => {
                (self.events)(StageEvent::Log {
                    level: LinkLevel::Error,
                    message: format!("could not send the stage host a message: {e}"),
                });
                return;
            }
        };
        let now = self.config.clock.now();
        let Some(r) = self.running.as_mut() else {
            return;
        };
        let stand_back = matches!(message, ToStage::StandBack { .. });
        if stand_back && let Some(old) = r.backlog.iter().position(|w| w.stand_back) {
            // Only where the window should be now matters; its answer covers every older one.
            if let Some(old) = r.backlog.remove(old) {
                r.backlog_bytes -= old.line.len();
            }
        }
        r.backlog_bytes += line.len();
        r.backlog.push_back(Waiting { line, stand_back });
        r.flush(now);
        if r.backlog.len() > BACKLOG_LINES || r.backlog_bytes > BACKLOG_BYTES {
            let behind = r.backlog.len();
            self.stop_hung(format!(
                "it stopped reading its input ({behind} messages waiting for it)"
            ));
        }
    }

    fn heard(&mut self, line: FromChild) {
        let now = self.config.clock.now();
        let Some(r) = self.running.as_mut() else {
            return;
        };
        if now.duration_since(r.window) >= Duration::from_secs(1) {
            r.window = now;
            r.lines = 0;
            r.logs = 0;
        }
        r.lines += 1;
        if r.lines > MAX_LINES_PER_SECOND {
            return self.stop("it sent more than it may".into());
        }
        let message = match line {
            FromChild::End => return self.ended(),
            FromChild::Bad(why) => {
                r.bad += 1;
                if r.bad <= MAX_BAD_LINES_LOGGED {
                    (self.events)(StageEvent::Log {
                        level: LinkLevel::Warn,
                        message: format!("stage host: ignored a line: {why}"),
                    });
                }
                return;
            }
            FromChild::Message(message) => message,
        };
        let event = match message {
            FromStage::Hello {
                version,
                pid,
                video,
                effects,
                memory,
            } => {
                if version != LINK_VERSION {
                    self.incompatible = true;
                    return self.stop(format!(
                        "it speaks stage link version {version}; this engine speaks {LINK_VERSION}"
                    ));
                }
                r.hello = true;
                r.effects = effects && self.effects;
                let effects = r.effects;
                (self.events)(StageEvent::Started {
                    pid,
                    video,
                    effects,
                    memory,
                });
                if let Some(app) = self.app.clone() {
                    self.write(&app);
                }
                // One just started takes it for off.
                if self.show_on {
                    self.write(&ToStage::ShowOn { on: true });
                }
                if let Some(message) = self.stages.as_ref().map(StageSet::message) {
                    self.write(&message);
                }
                return;
            }
            FromStage::Pong { seq } => {
                if r.ping.is_some_and(|(s, _)| s == seq) {
                    r.ping = None;
                    r.shown_since_answer = r.shows_effects(now);
                    r.guest_since_answer = r.guest_shows_effects(now);
                }
                return;
            }
            FromStage::StoodBack { seq } => StageEvent::StoodBack { seq },
            FromStage::EffectsStatus {
                picture,
                state,
                reason,
            } => {
                if picture.is_none() {
                    r.effects_built = true;
                    self.unbuilt = 0;
                }
                StageEvent::Effects {
                    picture,
                    state,
                    reason,
                }
            }
            FromStage::Crowded { crowd } => StageEvent::Crowded(crowd),
            FromStage::Displays { displays } => StageEvent::Displays(displays),
            // Only the routes it was given: an id it made up is dropped, so what it sends cannot
            // grow the engine's memory.
            FromStage::RouteStatus { route, .. }
                if !self
                    .stages
                    .as_ref()
                    .is_some_and(|s| s.routes.iter().any(|o| o.id == route)) =>
            {
                return;
            }
            FromStage::RouteStatus { route, state } => StageEvent::Status { route, state },
            FromStage::MonitorClosed { stage }
                if !self
                    .stages
                    .as_ref()
                    .is_some_and(|s| s.stages.iter().any(|o| o.id == stage)) =>
            {
                return;
            }
            FromStage::MonitorClosed { stage } => StageEvent::MonitorClosed { stage },
            FromStage::MonitorLayout { stage, .. }
                if !self
                    .stages
                    .as_ref()
                    .is_some_and(|s| s.stages.iter().any(|o| o.id == stage)) =>
            {
                return;
            }
            FromStage::MonitorLayout { stage, layout } => {
                StageEvent::MonitorLayout { stage, layout }
            }
            #[cfg(feature = "test-support")]
            FromStage::MonitorWindows { stage, windows } => {
                StageEvent::MonitorWindows { stage, windows }
            }
            FromStage::MaskStatus { stage, .. }
                if !self
                    .stages
                    .as_ref()
                    .is_some_and(|s| s.stages.iter().any(|o| o.id == stage)) =>
            {
                return;
            }
            FromStage::MaskStatus {
                stage,
                problem,
                missing,
            } => StageEvent::MaskStatus {
                stage,
                problem,
                missing,
            },
            FromStage::PictureOpened { picture, file } => {
                StageEvent::PictureOpened { picture, file }
            }
            FromStage::PictureFailed { picture, reason } => {
                r.goes(picture, now);
                StageEvent::PictureFailed { picture, reason }
            }
            FromStage::Paced {
                picture,
                from,
                at,
                into,
            } => StageEvent::Paced {
                picture,
                from,
                at,
                into,
            },
            FromStage::PaceLost {
                picture,
                from,
                at,
                into,
                reason,
            } => StageEvent::PaceLost {
                picture,
                from,
                at,
                into,
                reason,
            },
            FromStage::Fonts { checked, missing } => StageEvent::Fonts { checked, missing },
            FromStage::Log { .. } if r.logs >= MAX_LOGS_PER_SECOND => return,
            FromStage::Log { level, message } => {
                r.logs += 1;
                StageEvent::Log {
                    level,
                    message: format!("stage host: {message}"),
                }
            }
            #[cfg(feature = "test-support")]
            FromStage::Probed {
                stage,
                frame,
                colours,
            } => StageEvent::Probed {
                target: Probed::Stage(stage),
                frame,
                colours,
            },
            #[cfg(feature = "test-support")]
            FromStage::DisplayProbed {
                display,
                frame,
                colours,
            } => StageEvent::Probed {
                target: Probed::Display(display),
                frame,
                colours,
            },
            #[cfg(feature = "test-support")]
            FromStage::MonitorProbed {
                stage,
                frame,
                colours,
            } => StageEvent::Probed {
                target: Probed::Monitor(stage),
                frame,
                colours,
            },
        };
        (self.events)(event);
    }

    fn check_health(&mut self, now: Instant) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        r.flush(now);
        if r.stalled_since
            .is_some_and(|since| now.saturating_duration_since(since) > self.config.answer_within)
        {
            return self.stop_hung("it stopped reading its input".into());
        }
        if !r.hello {
            if now.duration_since(r.started) > self.config.hello_within {
                self.stop("it did not answer hello".into());
            }
            return;
        }
        match r.ping {
            Some((_, sent)) if now.duration_since(sent) > self.config.answer_within => {
                self.stop_hung("it stopped answering".into());
            }
            Some(_) => {}
            None if now >= r.next_ping && self.alive => {
                self.alive = false;
                self.seq = self.seq.wrapping_add(1);
                r.ping = Some((self.seq, now));
                r.next_ping = now + self.config.ping_every;
                let seq = self.seq;
                self.write(&ToStage::Ping { seq });
                #[cfg(feature = "test-support")]
                if let Some(count) = &self.config.pings_sent {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            None => {}
        }
    }

    /// Kills the running stage host and reports it: it broke the link's rules, which nothing it
    /// draws makes it do.
    fn stop(&mut self, reason: String) {
        if let Some(r) = self.running.take() {
            reap(r.child, true);
        }
        self.stopped(reason);
    }

    /// Kills the running stage host, which hangs, and reports it.
    fn stop_hung(&mut self, reason: String) {
        let Some(r) = self.running.take() else {
            return self.stopped(reason);
        };
        // It hung at some time since it last answered, whatever it has been sent since.
        let by_guest = self.guests.swap(false, Ordering::SeqCst) || r.guest_since_answer;
        let (effects_off, _) = match by_guest {
            true => (false, false),
            false => self.effects_off(r.is_building(), r.shown_since_answer, false),
        };
        reap(r.child, true);
        self.stopped_how(Stop {
            reason,
            effects_off,
            hung: true,
            by_guest,
            ..Stop::default()
        });
    }

    /// The stage host's output ended: it exited by itself (or closed its output, and is then
    /// killed). How it exited says whether it crashed.
    fn ended(&mut self) {
        let Some(mut r) = self.running.take() else {
            return self.stopped("it exited".into());
        };
        let now = self.config.clock.now();
        let shown = r.shows_effects(now);
        let by_guest = self.guests.swap(false, Ordering::SeqCst) || r.guest_shows_effects(now);
        // With pictures up and none of them seen with any, a crash is a picture's as ever. One of an
        // audition that cannot be why says nothing of it.
        let blamed = {
            let mut own = r.pictures(now).filter(|p| !p.guest);
            own.next().is_none_or(|p| p.seen || own.any(|p| p.seen))
        };
        let building = r.is_building();
        let status = exit_status(&mut r.child);
        reap(r.child, status.is_none());
        match status {
            Some(status) if crashed(status) => {
                let (effects_off, theirs) = match by_guest {
                    true => (false, false),
                    false => self.effects_off(building, shown, blamed),
                };
                self.stopped_how(Stop {
                    reason: format!("it crashed ({status})"),
                    crashed: !theirs,
                    effects_off,
                    by_guest,
                    ..Stop::default()
                });
            }
            Some(status) => self.stopped_beside(format!("it exited ({status})"), by_guest),
            None => self.stopped_beside("it closed its output".into(), by_guest),
        }
    }

    /// A stage host crashed or hung, with effects `shown` or not: whether they are off from now
    /// on for it. They are after the second within the restart window that showed some, and at
    /// once after one still `building` what draws them if that is to be `blamed`. One that showed
    /// plain pictures alone counts for nothing, but for [`MAX_UNBUILT`]. Then whether the crash
    /// is theirs and no picture's: after `MAX_UNBUILT` it may be either's. Not asked of a stop an
    /// audition may be why of: the show's effects never go for one, and a fault of the show's own
    /// comes again without the audition, which ends with the stop.
    fn effects_off(&mut self, building: bool, shown: bool, blamed: bool) -> (bool, bool) {
        let now = self.config.clock.now();
        let window = self.config.restart_window;
        let again = shown
            && (self.last_failure.replace(now))
                .is_some_and(|last| now.saturating_duration_since(last) <= window);
        self.unbuilt = if building { self.unbuilt + 1 } else { 0 };
        let theirs = self.effects && (again || (building && blamed));
        let off = theirs || (self.effects && self.unbuilt >= MAX_UNBUILT);
        self.effects &= !off;
        (off, theirs)
    }

    fn stopped(&mut self, reason: String) {
        let by_guest = self.guests.swap(false, Ordering::SeqCst);
        self.stopped_beside(reason, by_guest);
    }

    fn stopped_beside(&mut self, reason: String, by_guest: bool) {
        self.stopped_how(Stop {
            reason,
            by_guest,
            ..Stop::default()
        });
    }

    fn stopped_how(&mut self, stop: Stop) {
        // Starts long ago (a crash loop at load-in, then an hour's healthy run) do not count
        // against a crash now: it is relaunched at once.
        let now = self.config.clock.now();
        // The auditions there end with it: the next stop is the show's until another is opened.
        if stop.by_guest {
            self.starts.pop_back();
        }
        self.forget_old_starts(now);
        let restarting = !self.incompatible && self.starts.len() < self.config.max_restarts;
        if !restarting && !self.incompatible {
            self.paused_until = Some(now + self.config.retry_after);
        }
        (self.events)(StageEvent::Stopped {
            reason: stop.reason,
            restarting,
            crashed: stop.crashed,
            effects_off: stop.effects_off,
            hung: stop.hung,
            by_guest: stop.by_guest,
        });
    }

    /// Asks the stage host to quit, then kills what is left.
    fn quit(&mut self) {
        self.write(&ToStage::Quit);
        if let Some(r) = self.running.take() {
            // Closing its input ends it too, even if `quit` was not read.
            drop(r.to_child);
            reap(r.child, false);
        }
    }
}

/// How a stage host stopped, as [`StageEvent::Stopped`] says it.
#[derive(Default)]
struct Stop {
    reason: String,
    crashed: bool,
    effects_off: bool,
    hung: bool,
    by_guest: bool,
}

/// How long the supervisor waits, once a stage host's output has closed, for it to have
/// exited: a process exiting closes its output as it goes.
const EXIT_WAIT: Duration = Duration::from_millis(200);

/// `child`'s exit status, if it exits within [`EXIT_WAIT`].
fn exit_status(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + EXIT_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) | Err(_) => return None,
        }
    }
}

/// Whether a stage host that exited with `status` crashed: a fault signal (a bad memory
/// access, an abort, an illegal instruction, an arithmetic or trap fault) or a failing exit
/// status (a panic). A kill from outside (SIGKILL, SIGTERM: an operator, the system freeing
/// memory) is not a crash of its own. On Windows a kill from outside ends the process with a
/// status of 1, so only a panic's status (101) and a fault's (an exception code, from
/// 0xC0000000) are crashes there.
fn crashed(status: ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            // SIGILL, SIGTRAP, SIGABRT, SIGFPE, SIGSEGV, then SIGBUS and SIGSYS, whose numbers
            // differ between macOS and Linux.
            let bus_sys: [i32; 2] = if cfg!(target_os = "linux") {
                [7, 31]
            } else {
                [10, 12]
            };
            return [4, 5, 6, 8, 11].contains(&signal) || bus_sys.contains(&signal);
        }
    }
    if cfg!(windows) {
        (status.code()).is_some_and(|c| c == 101 || c.cast_unsigned() >= 0xC000_0000)
    } else {
        status.code().is_some_and(|c| c != 0)
    }
}

/// Waits for `child` on a thread of its own (a process stuck in the kernel must not hold the
/// supervisor), killing it first or after [`QUIT_WAIT`].
fn reap(mut child: Child, kill_now: bool) {
    if kill_now {
        let _ = child.kill();
    }
    let reaper = std::thread::Builder::new()
        .name("openlab-stage-reap".into())
        .spawn(move || {
            let deadline = Instant::now() + QUIT_WAIT;
            while !kill_now && Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    // Without a thread the child is reaped when this process ends; it has already been told to
    // end (killed, or its input closed).
    drop(reaper);
}

type Spawned = (Child, Sender<String>, Receiver<FromChild>, Receiver<()>);

/// Starts the stage host with its stdin written by a writer thread, its stdout read by a reader
/// thread and its stderr forwarded (bounded) to the log.
fn spawn(config: &StageHostConfig, events: &EventSink) -> std::io::Result<Spawned> {
    let mut command = Command::new(&config.program);
    command
        .args(&config.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group: a terminal's Ctrl-C reaches the engine, which decides.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = crate::platform::spawn::spawn(&mut command)?;
    let (stdin, stdout, stderr) =
        match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
            (Some(i), Some(o), Some(e)) => (i, o, e),
            _ => {
                reap(child, true);
                return Err(std::io::Error::other("the stage host's pipes are missing"));
            }
        };
    let (to_child, lines_out) = bounded(WRITE_QUEUE);
    let (lines_in, from_child) = bounded(READ_QUEUE);
    let (wrote_tx, wrote) = bounded(1);
    #[cfg(feature = "test-support")]
    let gate = config.writer_gate.clone();
    let started = std::thread::Builder::new()
        .name("openlab-stage-write".into())
        .spawn(move || {
            write_lines(
                stdin,
                &lines_out,
                &wrote_tx,
                #[cfg(feature = "test-support")]
                gate.as_ref(),
            )
        })
        .and_then(|_| {
            std::thread::Builder::new()
                .name("openlab-stage-read".into())
                .spawn(move || read_lines(stdout, &lines_in))
        })
        .and_then(|_| {
            let events = Arc::clone(events);
            std::thread::Builder::new()
                .name("openlab-stage-stderr".into())
                .spawn(move || forward_stderr(stderr, &events))
        });
    if let Err(e) = started {
        reap(child, true);
        return Err(e);
    }
    Ok((child, to_child, from_child, wrote))
}

/// Writes each line to the stage host, and says so on `wrote` (one token is enough).
fn write_lines(
    mut stdin: ChildStdin,
    lines: &Receiver<String>,
    wrote: &Sender<()>,
    #[cfg(feature = "test-support")] gate: Option<&WriterGate>,
) {
    while let Ok(line) = lines.recv() {
        #[cfg(feature = "test-support")]
        if let Some(gate) = gate {
            gate.pass();
        }
        if stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .is_err()
        {
            return;
        }
        #[cfg(feature = "test-support")]
        if let Some(gate) = gate {
            gate.record(&line);
        }
        let _ = wrote.try_send(());
    }
}

fn read_lines(stdout: impl std::io::Read, out: &Sender<FromChild>) {
    let mut input = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let item = match read_line(&mut input, &mut line) {
            Ok(Line::End) | Err(_) => {
                let _ = out.send(FromChild::End);
                return;
            }
            Ok(Line::TooLong(bytes)) => FromChild::Bad(format!("a line of {bytes} bytes")),
            Ok(Line::Read) => match decode_from_stage(&line) {
                Ok(message) => FromChild::Message(message),
                Err(e) => FromChild::Bad(e.to_string()),
            },
        };
        if out.send(item).is_err() {
            return;
        }
    }
}

fn forward_stderr(stderr: impl std::io::Read, events: &EventSink) {
    let mut input = BufReader::new(stderr);
    let mut line = Vec::new();
    let mut sent = 0u32;
    loop {
        line.clear();
        match read_line(&mut input, &mut line) {
            Ok(Line::End) | Err(_) => return,
            Ok(Line::TooLong(_)) => {}
            Ok(Line::Read) if sent < MAX_STDERR_LINES => {
                sent += 1;
                let text = String::from_utf8_lossy(&line);
                let text: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
                events(StageEvent::Log {
                    level: LinkLevel::Warn,
                    message: format!("stage host: {text}"),
                });
            }
            Ok(Line::Read) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #789: with the control thread hung (no alive mark since the last ping) the next ping is
    /// not a deadline, however far in the past it is, so the supervisor sleeps; a ping waiting
    /// for its answer keeps its answer time, and an alive mark makes the next ping due again.
    #[test]
    fn a_ping_waits_for_the_control_thread_without_being_a_deadline() {
        // Times as offsets from the supervisor's start: now is 60 s, the next ping 30 s overdue.
        let now = Duration::from_secs(60);
        let overdue = Duration::from_secs(30);
        let answer = Duration::from_secs(5);
        assert_eq!(ping_deadline(None, overdue, false, answer), None);
        assert_eq!(ping_deadline(None, overdue, true, answer), Some(overdue));
        assert_eq!(
            ping_deadline(Some(now), overdue, false, answer),
            Some(now + answer)
        );
    }

    /// A fault or a panic is a crash; a kill from outside or a clean exit is not.
    #[cfg(windows)]
    #[test]
    fn only_a_fault_or_a_panic_is_a_crash() {
        use std::os::windows::process::ExitStatusExt;
        for code in [0xC000_0005u32, 0xC000_0409, 0xC000_001D, 101] {
            assert!(crashed(ExitStatus::from_raw(code)), "{code:#x}");
        }
        for code in [0, 1] {
            assert!(!crashed(ExitStatus::from_raw(code)), "{code}");
        }
    }

    /// A fault signal or a failing exit is a crash; a kill from outside or a clean exit is not.
    #[cfg(unix)]
    #[test]
    fn only_a_fault_or_a_failing_exit_is_a_crash() {
        use std::os::unix::process::ExitStatusExt;
        // Raw wait statuses: a signal in the low bits, an exit code in the next byte.
        for signal in [4, 5, 6, 8, 11] {
            assert!(crashed(ExitStatus::from_raw(signal)), "signal {signal}");
        }
        assert!(crashed(ExitStatus::from_raw(101 << 8)), "a panic's exit");
        for signal in [9, 15, 2] {
            assert!(!crashed(ExitStatus::from_raw(signal)), "signal {signal}");
        }
        assert!(!crashed(ExitStatus::from_raw(0)));
    }
}
