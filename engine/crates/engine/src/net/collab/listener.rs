// SPDX-License-Identifier: GPL-3.0-or-later

//! The show computer's side of the link: the socket other computers join through, who is let in,
//! and the links of those who were.
//!
//! It runs on a thread of its own with its own runtime, so neither a flood nor a fault here
//! reaches the local app, OSC or the control loop. No socket is open and no thread runs until
//! sharing is first switched on; switched off, the socket is closed.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Sender;
use openlab_core::protocol::{LogLevel, PROTOCOL_VERSION, SharedShow};
use openlab_core::{CollabCode, CollabKey};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout};
use tokio_rustls::TlsAcceptor;

use super::addresses;
use super::door::{Door, Entry, HandshakeRates, NetGuesses};
use super::find::{Finder, Sharing};
use super::guesses::{Answer, Guess, Guesses};
use super::keys::{Identity, KeyFile, PeerKey, Proof, Side, new_code};
use super::link::{Link, LinkError, host_tls};
use super::share::{self, Farewell, Shows, Who};
use super::wire::{Bye, FromGuest, FromHost, Hello, Refusal};
use crate::control::Inbox;
use crate::lock;
use crate::net::osc::bind_failure;
use crate::net::refusals::Refusals;
use crate::osc::Lockouts;
use crate::persist::BoundedThreads;

/// How long a code is good for.
const CODE_LIFE: Duration = Duration::from_secs(10 * 60);
/// Connections the system may keep for this thread (it may allow fewer: 128 on a Mac). One that
/// finds no room there tries again only after a second, then ever later.
const SYSTEM_QUEUE: i32 = 1024;
/// So many connections are taken at once, then none for [`ACCEPT_PAUSE`]. Closing one costs
/// little, not nothing. Measured on Linux with 600 sockets connecting without end: a known
/// computer joins in 0.13 s and this thread takes 7 % of a core; with no pause, 85 %.
const ACCEPT_BATCH: u32 = 32;
const ACCEPT_PAUSE: Duration = Duration::from_millis(5);
/// Accepted links.
const MAX_LINKS: usize = 16;
/// How long ending every link may take when sharing is switched off.
const BYE_WAIT: Duration = Duration::from_secs(1);
/// How long [`Listener::stop`] waits for the thread; it leaves a stuck one behind.
pub const STOP_WAIT: Duration = Duration::from_secs(2);
/// Of that, how long taking the announcements back may take.
const FAREWELL_WAIT: Duration = Duration::from_millis(500);
/// How often something that failed (a port in use, an unreadable key) is tried again.
const RETRY: Duration = Duration::from_secs(5);
/// How soon a change of network shows in what is to be typed.
const ADDRESSES_EVERY: Duration = Duration::from_secs(2);

/// What the list of computers says of one that asks to join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Not in the list: it needs a code.
    Unknown,
    /// In the list without View.
    NoAccess,
    Welcome,
}

/// The computers that joined before, kept by whoever owns this machine's settings.
///
/// To let one go, first change what `admission` answers, then call [`Listener::let_go`]: in that
/// order no link of it can slip through.
pub trait People: Send + Sync + 'static {
    /// Asked for every joining computer, on the link's thread: answer from memory.
    fn admission(&self, key: &CollabKey) -> Admission;
    /// A computer proved the code: keep it. Called on a thread that may block. An error refuses
    /// the join; its text goes to the log.
    fn remember(&self, key: &CollabKey, name: &str) -> Result<(), String>;
}

/// What the listener needs from the engine. The durations are for production; tests shorten them.
#[derive(Clone)]
pub struct ListenerConfig {
    /// This computer's key pair (`AppDirs::collab_key_path`).
    pub key_file: PathBuf,
    /// This computer's name, as the others see it.
    pub name: String,
    pub people: Arc<dyn People>,
    /// The shows a computer let in may ask for. `None`: it is only let in (tests of the link
    /// alone).
    pub shows: Option<Shows>,
    /// Announces the shows that can be joined. `None`: nothing does.
    pub finder: Option<Arc<Finder>>,
    /// For log lines.
    pub inbox: Sender<Inbox>,
    /// Called whenever [`Listener::state`] has changed, on the link's thread or that of whoever
    /// called the listener; must not block.
    pub changed: Arc<dyn Fn() + Send + Sync>,
    /// The interface to listen on: all of them, IPv4 and IPv6.
    pub bind: IpAddr,
    /// This computer's addresses that others can type. Called on a thread that may block.
    pub addresses: Arc<dyn Fn() -> io::Result<Vec<IpAddr>> + Send + Sync>,
    /// Monotonic; codes and lockouts are timed by it.
    pub clock: Arc<dyn Fn() -> Duration + Send + Sync>,
    /// From accepting a connection to having read its hello and answered.
    pub hello_timeout: Duration,
    pub ping_interval: Duration,
    /// A computer that leaves the pings of this long unanswered is gone.
    pub dead_after: Duration,
    /// One write that makes no progress for this long ends the link.
    pub write_timeout: Duration,
    /// A computer may not join again sooner than this after it last did.
    pub rejoin_after: Duration,
    pub retry: Duration,
    /// How often `addresses` is asked while others can join.
    pub addresses_every: Duration,
    /// How many handshakes others may make this computer begin.
    pub handshakes: HandshakeRates,
}

impl ListenerConfig {
    pub fn new(
        key_file: PathBuf,
        name: String,
        people: Arc<dyn People>,
        inbox: Sender<Inbox>,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let start = std::time::Instant::now();
        Self {
            key_file,
            name,
            people,
            shows: None,
            finder: None,
            inbox,
            changed,
            bind: IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            addresses: Arc::new(addresses::of_this_computer),
            clock: Arc::new(move || start.elapsed()),
            hello_timeout: Duration::from_secs(10),
            ping_interval: Duration::from_secs(10),
            dead_after: Duration::from_secs(30),
            write_timeout: Duration::from_secs(10),
            rejoin_after: Duration::from_secs(1),
            retry: RETRY,
            addresses_every: ADDRESSES_EVERY,
            handshakes: HandshakeRates::default(),
        }
    }
}

/// A computer connected now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connected {
    pub key: CollabKey,
    pub name: String,
    pub address: SocketAddr,
}

/// What the show computer's user is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostState {
    /// The port others can join on; `None`: no socket is open.
    pub listening: Option<u16>,
    /// What to type on another computer while it is open, the likeliest first.
    pub addresses: Vec<String>,
    /// Why nobody can join, or what the user should know about this computer's key.
    pub problem: Option<String>,
    /// The code to show. A secret: for the local screen only.
    pub code: Option<CollabCode>,
    pub connected: Vec<Connected>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wanted {
    Off,
    On(u16),
    Stop,
}

struct Running {
    wanted: watch::Sender<Wanted>,
    threads: BoundedThreads,
}

/// The show computer's end. Every method returns at once except [`Listener::stop`].
pub struct Listener {
    shared: Arc<Shared>,
    running: Mutex<Option<Running>>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener").finish_non_exhaustive()
    }
}

impl Listener {
    /// Opens nothing: sharing is off until [`Listener::set`] says otherwise.
    pub fn new(config: ListenerConfig) -> Self {
        Self {
            shared: Arc::new(Shared {
                refusals: Mutex::new(Refusals::new("collaboration", Duration::from_secs(10))),
                door: Mutex::new(Door::new(config.handshakes)),
                config,
                state: Mutex::default(),
                desk: Mutex::default(),
                guesses: Arc::default(),
                links: Mutex::default(),
                next_link: AtomicU64::new(0),
                announced: Mutex::default(),
                code_gone: Notify::new(),
            }),
            running: Mutex::new(None),
        }
    }

    /// Whether others may join, and on which port. `None` closes the socket and ends every link.
    pub fn set(&self, port: Option<u16>) {
        let wanted = port.map_or(Wanted::Off, Wanted::On);
        let mut running = lock(&self.running);
        // The thread is gone if a fault ended it: switching sharing on starts another.
        let alive = running.as_ref().filter(|r| !r.wanted.is_closed());
        if let Some(r) = alive {
            r.wanted
                .send_if_modified(|w| std::mem::replace(w, wanted) != wanted);
            return;
        }
        if wanted == Wanted::Off {
            return;
        }
        let (tx, rx) = watch::channel(wanted);
        let mut threads = BoundedThreads::new();
        let shared = self.shared.clone();
        match threads.spawn("openlab-collab", move || run_thread(&shared, rx)) {
            Ok(()) => {
                *running = Some(Running {
                    wanted: tx,
                    threads,
                });
            }
            Err(e) => self
                .shared
                .problem(Some(format!("collaboration could not start: {e}"))),
        }
    }

    pub fn state(&self) -> HostState {
        lock(&self.shared.state).clone()
    }

    /// The shows to announce to computers looking for some. They are announced while others can
    /// join.
    pub fn announce(&self, shows: Vec<SharedShow>) {
        self.shared.announce(|a| a.shows = shows);
    }

    /// Makes the code shown now worthless and asks for another.
    pub fn new_code(&self) {
        self.shared.withdraw_code();
    }

    /// How much longer the code shown now is good; `None`: none is shown.
    pub fn code_expires_in(&self) -> Option<Duration> {
        let until = lock(&self.shared.desk).code.as_ref()?.until;
        Some(until.saturating_sub(self.shared.now()))
    }

    /// Ends the link of a computer that was just forgotten or lost its View ([`People`] says in
    /// which order), telling it `why`.
    pub fn let_go(&self, key: &CollabKey, why: Bye) {
        if let Some(slot) = lock(&self.shared.links).by_key.get(key) {
            let _ = slot.end.send(Some(why));
        }
    }

    /// Ends every link, telling each, and the thread, after the announcements. Waits at most
    /// [`STOP_WAIT`].
    pub fn stop(&self) {
        if let Some(finder) = &self.shared.config.finder {
            finder.stop(FAREWELL_WAIT);
        }
        let running = lock(&self.running).take();
        if let Some(mut running) = running {
            let _ = running.wanted.send(Wanted::Stop);
            running.threads.finish(STOP_WAIT - FAREWELL_WAIT);
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The code others may join with now, and who has guessed.
#[derive(Default)]
struct Desk {
    code: Option<OpenCode>,
    lockouts: Lockouts,
    nets: NetGuesses,
}

struct OpenCode {
    code: Arc<CollabCode>,
    until: Duration,
}

impl Desk {
    /// Takes a guess at the code: `ask` has it tested, which costs a stretch, so the limits come
    /// first and the guess is counted as a wrong one until it proves right. One step under one
    /// lock, so guesses sent side by side are all counted. The code it is tested against goes to
    /// [`Desk::redeem`].
    fn admit(
        &mut self,
        from: IpAddr,
        now: Duration,
        ask: impl FnOnce(Arc<CollabCode>) -> Option<Answer>,
    ) -> Result<(Arc<CollabCode>, Answer), Refusal> {
        // Refused untested, so a guess during a lockout learns nothing, right or wrong. The limits
        // for a network and for everybody hold for whoever has guessed: others' guesses must not
        // keep the operator's own computer out (it may be told to wait while eight strangers' wait). A guesser with ever new addresses gains one
        // guess for each, and no more than the door lets in: some 18 000 while a code lives, of
        // its 10^8, so one code in about 5 500 at most is found by such a flood.
        let guessed = self.lockouts.has_failed(from, now);
        if self.lockouts.own_locked(from, now)
            || guessed && (self.nets.locked(from, now) || self.lockouts.global_locked(now))
        {
            return Err(Refusal::Locked);
        }
        let open = self.code.as_ref().filter(|open| now < open.until);
        let asked = open.map(|open| (open.code.clone(), ask(open.code.clone())));
        if let Some((_, None)) = asked {
            // Not tested, so not counted.
            return Err(Refusal::Wait);
        }
        self.lockouts.record_failure(from, now);
        self.nets.wrong(from, now);
        match asked {
            Some((code, Some(answer))) => Ok((code, answer)),
            _ => Err(Refusal::WrongCode),
        }
    }

    /// Uses up the code a right guess was tested against, unless it was used, changed or expired
    /// meanwhile. One step under one lock, so of two computers with the same code only one gets in.
    fn redeem(
        &mut self,
        from: IpAddr,
        now: Duration,
        tested: &Arc<CollabCode>,
    ) -> Result<(), Refusal> {
        self.code
            .take_if(|open| Arc::ptr_eq(&open.code, tested))
            .filter(|open| now < open.until)
            .ok_or(Refusal::WrongCode)?;
        self.lockouts.forgive(from);
        self.nets.forgive(from);
        Ok(())
    }
}

struct Slot {
    id: u64,
    end: watch::Sender<Option<Bye>>,
    shown: Connected,
}

#[derive(Default)]
struct Links {
    /// False while the socket is closed: a hello still being answered then gets no link.
    open: bool,
    by_key: HashMap<CollabKey, Slot>,
    /// When each computer last joined, for as long as that matters.
    joined: HashMap<CollabKey, Duration>,
}

/// What an announcement is made of.
#[derive(Default)]
struct Announced {
    shows: Vec<SharedShow>,
    /// This computer's key and the port, while others can join.
    open: Option<(CollabKey, u16)>,
}

struct Shared {
    config: ListenerConfig,
    announced: Mutex<Announced>,
    state: Mutex<HostState>,
    desk: Mutex<Desk>,
    guesses: Arc<Guesses>,
    /// Connections that have not said who they are.
    door: Mutex<Door>,
    links: Mutex<Links>,
    next_link: AtomicU64,
    /// Wakes [`keep_code`] once the code was used or withdrawn. The wake may be an old one: what
    /// `desk` holds says whether a code is open.
    code_gone: Notify,
    refusals: Mutex<Refusals>,
}

impl Shared {
    fn now(&self) -> Duration {
        (self.config.clock)()
    }

    fn log(&self, level: LogLevel, message: String) {
        let _ = self.config.inbox.send(Inbox::Log { level, message });
    }

    /// Changes what is shown, and says so only if it did change.
    fn show(&self, change: impl FnOnce(&mut HostState)) {
        let changed = {
            let mut state = lock(&self.state);
            let before = state.clone();
            change(&mut state);
            *state != before
        };
        if changed {
            (self.config.changed)();
        }
    }

    /// Changes what is announced. Told under the lock, so the last change is the last told.
    fn announce(&self, change: impl FnOnce(&mut Announced)) {
        let mut announced = lock(&self.announced);
        change(&mut announced);
        let Some(finder) = &self.config.finder else {
            return;
        };
        let open = announced.open.clone();
        let sharing = open.filter(|_| !announced.shows.is_empty());
        finder.share(sharing.map(|(key, port)| Sharing {
            key,
            computer: self.config.name.clone(),
            port,
            shows: announced.shows.clone(),
        }));
    }

    /// Shows a problem, and logs it once however often it is met again.
    fn problem(&self, problem: Option<String>) {
        if let Some(text) = &problem
            && lock(&self.state).problem != problem
        {
            self.log(LogLevel::Warn, text.clone());
        }
        self.show(|s| s.problem = problem);
    }

    fn refused(&self, from: SocketAddr, why: &str) {
        lock(&self.refusals).refused(
            &self.config.inbox,
            format!("{} {why}", from.ip().to_canonical()),
        );
    }

    /// Opens a code and shows it, or takes both away. Under one lock, so the code on the screen
    /// is always the one that lets a computer in, whichever thread changes it last.
    fn set_code(&self, open: Option<OpenCode>) {
        let changed = {
            let mut desk = lock(&self.desk);
            let shown = open.as_ref().map(|open| (*open.code).clone());
            desk.code = open;
            let mut state = lock(&self.state);
            std::mem::replace(&mut state.code, shown) != state.code
        };
        if changed {
            (self.config.changed)();
        }
    }

    fn withdraw_code(&self) {
        self.set_code(None);
        self.code_gone.notify_one();
    }

    fn show_links(&self) {
        let mut connected: Vec<_> = lock(&self.links)
            .by_key
            .values()
            .map(|slot| slot.shown.clone())
            .collect();
        connected.sort_by(|a, b| a.key.cmp(&b.key));
        self.show(|s| s.connected = connected);
    }
}

/// When to stop taking connections for a moment ([`ACCEPT_BATCH`]).
#[derive(Default)]
struct Pace(u32);

impl Pace {
    /// One more was taken: how long to take no other.
    fn taken(&mut self) -> Option<Duration> {
        self.0 = (self.0 + 1) % ACCEPT_BATCH;
        (self.0 == 0).then_some(ACCEPT_PAUSE)
    }
}

/// A place at the door, given back when dropped.
struct AtDoor {
    shared: Arc<Shared>,
    entry: Entry,
}

impl AtDoor {
    fn take(shared: &Arc<Shared>, from: IpAddr) -> Result<Self, &'static str> {
        let entry = lock(&shared.door).enter(from, shared.now())?;
        Ok(Self {
            shared: shared.clone(),
            entry,
        })
    }
}

impl Drop for AtDoor {
    fn drop(&mut self) {
        lock(&self.shared.door).left(self.entry.id);
    }
}

/// An accepted computer's place, given back when dropped.
struct Place {
    shared: Arc<Shared>,
    key: CollabKey,
    id: u64,
    end: watch::Receiver<Option<Bye>>,
}

impl Place {
    /// Whether this computer joined a moment ago.
    fn is_too_soon(shared: &Shared, key: &CollabKey) -> bool {
        let (now, again) = (shared.now(), shared.config.rejoin_after);
        let links = lock(&shared.links);
        (links.joined.get(key)).is_some_and(|at| now.saturating_sub(*at) < again)
    }

    /// A computer that is still listed gives way to its own newer link: the network may have
    /// dropped the old one without either side having noticed.
    fn take(shared: &Arc<Shared>, who: Connected) -> Result<Self, Refusal> {
        let now = shared.now();
        let (key, id) = (
            who.key.clone(),
            shared.next_link.fetch_add(1, Ordering::Relaxed),
        );
        let (tx, end) = watch::channel(None);
        {
            let mut links = lock(&shared.links);
            let again = shared.config.rejoin_after;
            links.joined.retain(|_, at| now.saturating_sub(*at) < again);
            if !links.open || links.joined.contains_key(&key) {
                return Err(Refusal::Wait);
            }
            if !links.by_key.contains_key(&key) && links.by_key.len() >= MAX_LINKS {
                return Err(Refusal::Full);
            }
            links.joined.insert(key.clone(), now);
            let slot = Slot {
                id,
                end: tx,
                shown: who,
            };
            if let Some(old) = links.by_key.insert(key.clone(), slot) {
                let _ = old.end.send(Some(Bye::Replaced));
            }
        }
        let place = Self {
            shared: shared.clone(),
            key,
            id,
            end,
        };
        shared.show_links();
        Ok(place)
    }

    /// Waits until this link is to end.
    async fn told_to_go(&mut self) -> Bye {
        loop {
            if let Some(why) = *self.end.borrow_and_update() {
                return why;
            }
            if self.end.changed().await.is_err() {
                // The slot went without a word: everything is closing.
                return Bye::Off;
            }
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        {
            let mut links = lock(&self.shared.links);
            if links.by_key.get(&self.key).is_some_and(|s| s.id == self.id) {
                links.by_key.remove(&self.key);
            }
        }
        self.shared.show_links();
    }
}

/// However the thread ends, nothing of it is still shown.
struct Ending<'a>(&'a Shared);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        close(self.0);
        if std::thread::panicking() {
            self.0.problem(Some(
                "collaboration stopped after a fault; switch it off and on again".into(),
            ));
        }
    }
}

fn close(shared: &Shared) {
    shared.announce(|a| a.open = None);
    {
        let mut links = lock(&shared.links);
        links.open = false;
        links.by_key.clear();
    }
    shared.guesses.close();
    lock(&shared.desk).code = None;
    shared.show(|s| {
        s.listening = None;
        s.addresses.clear();
        s.code = None;
        s.connected.clear();
    });
}

fn run_thread(shared: &Arc<Shared>, mut wanted: watch::Receiver<Wanted>) {
    let ending = Ending(shared);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .thread_name("openlab-collab-aux")
        // Reading the key, keeping a new computer.
        .max_blocking_threads(4)
        .enable_io()
        .enable_time()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(e) => return shared.problem(Some(format!("collaboration could not start: {e}"))),
    };
    runtime.block_on(async {
        loop {
            if wanted.has_changed().is_err() {
                return;
            }
            let now = *wanted.borrow_and_update();
            match now {
                Wanted::Stop => return,
                Wanted::On(port) => open(shared, port, &mut wanted).await,
                Wanted::Off => {
                    shared.problem(None);
                    if wanted.changed().await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    // Not waited for: a disk that hangs must not hold up quitting.
    runtime.shutdown_background();
    drop(ending);
}

/// Listens on `port` until something else is wanted. Returns too after a failure and a pause,
/// to be called again.
async fn open(shared: &Arc<Shared>, port: u16, wanted: &mut watch::Receiver<Wanted>) {
    let (listener, host, note) = match prepare(shared, port).await {
        Ok(ready) => ready,
        Err(problem) => {
            shared.problem(Some(problem));
            tokio::select! {
                _ = wanted.changed() => {}
                () = sleep(shared.config.retry) => {}
            }
            return;
        }
    };
    shared.problem(note);
    shared.guesses.open();
    lock(&shared.links).open = true;
    let listening = listener.local_addr().map_or(port, |a| a.port());
    shared.show(|s| s.listening = Some(listening));
    shared.announce(|a| a.open = Some((host.key.name(), listening)));
    shared.log(
        LogLevel::Info,
        format!("collaboration is on: other computers can join on port {listening}"),
    );

    let mut tasks = JoinSet::new();
    let mut next_accept = Instant::now();
    let mut pace = Pace::default();
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    {
        let codes = keep_code(shared);
        let networks = follow_addresses(shared, listening);
        tokio::pin!(codes, networks);
        loop {
            tokio::select! {
                _ = wanted.changed() => break,
                () = &mut codes => {}
                () = &mut networks => {}
                Some(ended) = tasks.join_next() => {
                    if ended.is_err_and(|e| e.is_panic()) {
                        shared.log(
                            LogLevel::Error,
                            "a fault ended one collaboration link; the others go on".into(),
                        );
                    }
                }
                _ = tick.tick() => {
                    let mut refusals = lock(&shared.refusals);
                    if refusals.due().is_some_and(|t| t <= Instant::now()) {
                        refusals.flush(&shared.config.inbox);
                    }
                }
                accepted = async {
                    sleep_until(next_accept).await;
                    listener.accept().await
                } => match accepted {
                    Ok((tcp, from)) => {
                        if let Some(pause) = pace.taken() {
                            next_accept = Instant::now() + pause;
                        }
                        match AtDoor::take(shared, from.ip().to_canonical()) {
                            Ok(door) => {
                                tasks.spawn(serve(shared.clone(), host.clone(), tcp, from, door));
                            }
                            // Dropped, so closed, before anything is spent on it.
                            Err(why) => shared.refused(from, why),
                        }
                    }
                    // Out of descriptors, say: do not spin.
                    Err(_) => next_accept = Instant::now() + Duration::from_millis(50),
                }
            }
        }
    }
    drop(listener);
    shared.announce(|a| a.open = None);
    // Whoever waits for its code to be tested is answered now, and nobody new is let in.
    shared.guesses.close();
    shared.set_code(None);
    {
        let mut links = lock(&shared.links);
        links.open = false;
        for slot in links.by_key.values() {
            let _ = slot.end.send(Some(Bye::Off));
        }
    }
    let _ = timeout(BYE_WAIT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    tasks.shutdown().await;
    close(shared);
    shared.log(LogLevel::Info, "collaboration is off".into());
}

/// This computer, as it answers others.
#[derive(Clone)]
struct Host {
    tls: TlsAcceptor,
    key: PeerKey,
}

type Ready = (TcpListener, Host, Option<String>);

async fn prepare(shared: &Arc<Shared>, port: u16) -> Result<Ready, String> {
    let path = shared.config.key_file.clone();
    let (identity, found) = spawn_blocking(move || Identity::load_or_make(&path))
        .await
        .map_err(|_| "this computer's key could not be read".to_owned())?
        .map_err(|e| format!("collaboration is not available: {e}"))?;
    let note = (found == KeyFile::Replaced).then(|| {
        "this computer's collaboration key was damaged and has been replaced: every computer \
         that joined before must join again with a code"
            .to_owned()
    });
    let tls = host_tls(&identity)
        .map_err(|e| format!("this computer's collaboration key cannot be used: {e}"))?;
    let listener = listen(shared.config.bind, port).map_err(|e| {
        let why = bind_failure(&e, cfg!(windows));
        format!("other computers cannot join: port {port} cannot be used: {why}")
    })?;
    let key = identity.public();
    Ok((listener, Host { tls, key }, note))
}

/// All interfaces means IPv6 and, on the same socket, IPv4; IPv4 alone where there is no IPv6.
fn listen(bind: IpAddr, port: u16) -> io::Result<TcpListener> {
    let open = |bind: IpAddr| {
        let address = SocketAddr::new(bind, port);
        let socket = Socket::new(
            Domain::for_address(address),
            Type::STREAM,
            Some(Protocol::TCP),
        )?;
        if address.is_ipv6() {
            socket.set_only_v6(false)?;
        }
        // On Unix, so that switching off and on again finds the port free at once. On Windows it
        // would let two programs share the port.
        #[cfg(unix)]
        socket.set_reuse_address(true)?;
        socket.bind(&address.into())?;
        socket.listen(SYSTEM_QUEUE)?;
        socket.set_nonblocking(true)?;
        TcpListener::from_std(socket.into())
    };
    match open(bind) {
        Err(e) if bind == IpAddr::V6(Ipv6Addr::UNSPECIFIED) && no_ipv6(&e) => {
            open(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        }
        opened => opened,
    }
}

/// The machine has IPv6 switched off, as opposed to the port being in use.
fn no_ipv6(error: &io::Error) -> bool {
    !matches!(
        error.kind(),
        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
    )
}

/// Has a code open at all times: a new one after each is used, withdrawn or [`CODE_LIFE`] old.
/// Never returns.
async fn keep_code(shared: &Shared) {
    loop {
        let Ok(code) = new_code() else {
            shared.problem(Some("no code could be made for a new computer".into()));
            sleep(shared.config.retry).await;
            continue;
        };
        let until = shared.now().saturating_add(CODE_LIFE);
        let code = Arc::new(code);
        shared.set_code(Some(OpenCode { code, until }));
        while shared.now() < until && lock(&shared.desk).code.is_some() {
            // Looked at every second, as this clock may stand still while the machine sleeps.
            let left = until
                .saturating_sub(shared.now())
                .min(Duration::from_secs(1));
            tokio::select! {
                () = shared.code_gone.notified() => {}
                () = sleep(left) => {}
            }
        }
        shared.set_code(None);
    }
}

/// Keeps the addresses shown those this computer has now, as its networks change. One that the
/// system does not tell leaves the last ones.
async fn follow_addresses(shared: &Shared, port: u16) {
    loop {
        let read = shared.config.addresses.clone();
        if let Ok(Ok(now)) = spawn_blocking(move || read()).await {
            let now = now.into_iter().map(|ip| addresses::written(ip, port));
            let now = now.collect();
            shared.show(|s| s.addresses = now);
        }
        sleep(shared.config.addresses_every).await;
    }
}

async fn serve(shared: Arc<Shared>, host: Host, tcp: TcpStream, from: SocketAddr, door: AtDoor) {
    // One deadline over all of it, so a peer that sends a byte a second gains nothing.
    let admitted = tokio::select! {
        admitted = timeout(
            shared.config.hello_timeout,
            admit(&shared, &host, tcp, from),
        ) => admitted,
        () = door.entry.leave.notified() => {
            return shared.refused(from, "gave up its place at the door to a newer one");
        }
    };
    drop(door);
    let (link, mut place, name) = match admitted {
        Ok(Ok(admitted)) => admitted,
        Ok(Err(why)) => return shared.refused(from, &why),
        Err(_) => return shared.refused(from, "did not say who it is in time"),
    };
    let who = Who {
        key: place.key.clone(),
        name,
        from: from.ip().to_canonical(),
    };
    let mut wires = link.into_wires(shared.config.write_timeout);
    let (over, farewell) = tokio::select! {
        // The show's own end first: closing the last shared show also closes the listener, and
        // the guest is to be told that the show was closed.
        biased;
        over = share::run(&mut wires, &shared.config, &who) => (over.why, over.farewell),
        // Whatever the link was doing, a stuck write included.
        why = place.told_to_go() => ("was told to go".to_owned(), Farewell::Bye(why)),
    };
    let last = match farewell {
        Farewell::None => None,
        Farewell::Close => Some(None),
        Farewell::Bye(why) => Some(Some(FromHost::Bye(why).encode())),
    };
    if let Some(last) = last {
        let _ = timeout(BYE_WAIT, wires.end(last)).await;
    }
    shared.log(
        LogLevel::Info,
        format!("collaboration: {} ({}) left: {over}", who.name, who.from),
    );
    drop(place);
}

/// From an accepted socket to a computer that may stay, or why not (for the log).
async fn admit(
    shared: &Arc<Shared>,
    host: &Host,
    tcp: TcpStream,
    from: SocketAddr,
) -> Result<(Link, Place, String), String> {
    let broken = |e: LinkError| format!("is not another openLab, or the link broke ({e})");
    let mut link = Link::accept(&host.tls, tcp).await.map_err(broken)?;
    let peer = link.peer().map_err(broken)?;
    let body = link.body().await.map_err(broken)?;
    let hello = match FromGuest::decode(&body) {
        Ok(FromGuest::Hello(hello)) => hello,
        _ => return Err("did not begin with a hello".into()),
    };
    match judge(shared, host.key, &link, peer, &hello, from).await {
        Ok((place, proof)) => {
            link.trust();
            lock(&shared.door).joined(from.ip().to_canonical());
            let welcome = FromHost::Welcome(Hello {
                proof,
                ..me(shared)
            });
            link.send(&welcome.encode()).await.map_err(broken)?;
            shared.log(
                LogLevel::Info,
                format!(
                    "collaboration: {} ({}) joined",
                    hello.name,
                    from.ip().to_canonical()
                ),
            );
            Ok((link, place, hello.name))
        }
        Err(why) => {
            let refused = FromHost::Refused {
                why,
                protocol: PROTOCOL_VERSION,
                version: me(shared).version,
            };
            if link.send(&refused.encode()).await.is_ok() {
                link.close().await;
            }
            Err(match why {
                Refusal::Version => "runs another version of openLab".into(),
                Refusal::CodeNeeded => "is not known here and gave no code".into(),
                Refusal::WrongCode => "gave a wrong code".into(),
                Refusal::Locked => "gave too many wrong codes and must wait".into(),
                Refusal::Wait => {
                    "must wait: it joined a moment ago, or other codes are being tested".into()
                }
                Refusal::NoAccess => "may not watch the show".into(),
                Refusal::Full => "found every place taken".into(),
                Refusal::NotKept => "could not be added to the list of computers".into(),
            })
        }
    }
}

fn me(shared: &Shared) -> Hello {
    Hello {
        protocol: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").into(),
        name: shared.config.name.clone(),
        proof: None,
    }
}

/// Whether a computer may stay, and the proof to answer its own with.
async fn judge(
    shared: &Arc<Shared>,
    own: PeerKey,
    link: &Link,
    peer: PeerKey,
    hello: &Hello,
    from: SocketAddr,
) -> Result<(Place, Option<Proof>), Refusal> {
    // First, so that a try with another version neither costs the code nor tests it.
    if hello.protocol != PROTOCOL_VERSION {
        return Err(Refusal::Version);
    }
    let (people, key) = (&shared.config.people, peer.name());
    let allowed = || match people.admission(&key) {
        Admission::Welcome => Ok(()),
        Admission::NoAccess => Err(Refusal::NoAccess),
        Admission::Unknown => Err(Refusal::CodeNeeded),
    };
    // Before the code is tested: it would be used up for nothing.
    if Place::is_too_soon(shared, &key) {
        return Err(Refusal::Wait);
    }
    let proof = match &hello.proof {
        None => None,
        // Also for a computer that is known: it may have lost its own list, and it must be shown
        // that this one knows the code.
        Some(proof) => {
            let session = link.session(peer, own).map_err(|_| Refusal::WrongCode)?;
            let ip = from.ip().to_canonical();
            let known = people.admission(&key) != Admission::Unknown;
            let (tested, answer) = lock(&shared.desk).admit(ip, shared.now(), |code| {
                shared.guesses.ask(Guess {
                    from: ip,
                    known,
                    code,
                    session,
                    proof: *proof,
                })
            })?;
            // Closed without an answer: sharing is being switched off.
            let right = answer.await.map_err(|_| Refusal::Wait)?;
            let right = right.ok_or(Refusal::WrongCode)?;
            lock(&shared.desk).redeem(ip, shared.now(), &tested)?;
            shared.withdraw_code();
            let (people, key, name) = (people.clone(), key.clone(), hello.name.clone());
            let kept = spawn_blocking(move || people.remember(&key, &name)).await;
            if let Err(e) = kept.unwrap_or_else(|_| Err("a fault".into())) {
                shared.log(
                    LogLevel::Error,
                    format!("collaboration: a new computer could not be kept: {e}"),
                );
                return Err(Refusal::NotKept);
            }
            Some(right.prove(Side::Host, &session))
        }
    };
    allowed()?;
    let place = Place::take(
        shared,
        Connected {
            key: key.clone(),
            name: hello.name.clone(),
            address: SocketAddr::new(from.ip().to_canonical(), from.port()),
        },
    )?;
    // Again, now that `let_go` can find the link: a removal in between is not missed.
    allowed()?;
    Ok((place, proof))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;
    use std::sync::{OnceLock, Weak};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::super::door::UNPACED;
    use super::super::keys::stretch;
    use super::super::link::{Credential, Ended, JoinError, Joined, connect};
    use super::super::testing::{LONG, guard};
    use super::super::wire::MAX_FRAME_BYTES;
    use super::*;

    /// The list of admitted computers, in memory.
    #[derive(Default)]
    struct Book {
        known: Mutex<HashSet<CollabKey>>,
        blind: AtomicBool,
        full: AtomicBool,
        /// Everybody is removed right after the next question.
        removing: AtomicBool,
        faulty: AtomicBool,
    }

    impl People for Book {
        fn admission(&self, key: &CollabKey) -> Admission {
            assert!(!self.faulty.load(Ordering::SeqCst), "a fault in the list");
            let mut known = lock(&self.known);
            let knows = known.contains(key);
            if self.removing.swap(false, Ordering::SeqCst) {
                known.clear();
            }
            match knows {
                false => Admission::Unknown,
                true if self.blind.load(Ordering::SeqCst) => Admission::NoAccess,
                true => Admission::Welcome,
            }
        }

        fn remember(&self, key: &CollabKey, _name: &str) -> Result<(), String> {
            if self.full.load(Ordering::SeqCst) {
                return Err("disk full".into());
            }
            lock(&self.known).insert(key.clone());
            Ok(())
        }
    }

    /// A show computer on the loopback, with a clock the test moves.
    struct Host {
        dir: tempfile::TempDir,
        listener: Listener,
        book: Arc<Book>,
        clock: Arc<Mutex<Duration>>,
        changed: Arc<Notify>,
        log: crossbeam_channel::Receiver<Inbox>,
    }

    impl Host {
        /// Built, and still off.
        fn new(tune: impl FnOnce(&mut ListenerConfig)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let book = Arc::new(Book::default());
            let (inbox, log) = crossbeam_channel::unbounded();
            let changed = Arc::new(Notify::new());
            let wake = changed.clone();
            let clock = Arc::new(Mutex::new(Duration::ZERO));
            let hands = clock.clone();
            let mut config = ListenerConfig::new(
                dir.path().join("collab.key"),
                "Booth".into(),
                book.clone(),
                inbox,
                Arc::new(move || wake.notify_one()),
            );
            config.bind = IpAddr::V4(Ipv4Addr::LOCALHOST);
            config.clock = Arc::new(move || *lock(&hands));
            config.rejoin_after = Duration::ZERO;
            // The clock stands still, so an allowance never comes back.
            config.handshakes = UNPACED;
            // Not what a test is about unless it says so: a machine that stands still a while.
            config.hello_timeout = LONG;
            config.write_timeout = LONG;
            config.retry = Duration::from_millis(10);
            config.addresses_every = Duration::from_millis(10);
            tune(&mut config);
            Self {
                dir,
                listener: Listener::new(config),
                book,
                clock,
                changed,
                log,
            }
        }

        /// On, with a code to show.
        async fn on(tune: impl FnOnce(&mut ListenerConfig)) -> Self {
            let host = Self::new(tune);
            host.listener.set(Some(0));
            host.until("a code", |s| s.code.is_some()).await;
            host
        }

        async fn until(&self, what: &str, is: impl Fn(&HostState) -> bool) -> HostState {
            guard(what, async {
                loop {
                    let state = self.listener.state();
                    if is(&state) {
                        return state;
                    }
                    self.changed.notified().await;
                }
            })
            .await
        }

        async fn code(&self) -> CollabCode {
            self.until("a code", |s| s.code.is_some())
                .await
                .code
                .unwrap()
        }

        fn port(&self) -> u16 {
            self.listener.state().listening.unwrap()
        }

        fn advance(&self, by: Duration) {
            *lock(&self.clock) += by;
        }

        async fn join(&self, who: &Identity, with: Credential) -> Result<Joined, JoinError> {
            join(self.port(), who, with).await
        }

        async fn first_join(&self, who: &Identity) -> Joined {
            let code = self.code().await;
            self.join(who, Credential::Code(code)).await.unwrap()
        }

        fn log_text(&self) -> String {
            self.log
                .try_iter()
                .map(|m| match m {
                    Inbox::Log { message, .. } => message + "\n",
                    _ => panic!("the listener sent something other than a log line"),
                })
                .collect()
        }
    }

    fn laptop() -> Hello {
        Hello {
            protocol: PROTOCOL_VERSION,
            version: "0.1.0".into(),
            name: "Laptop".into(),
            proof: None,
        }
    }

    async fn join(port: u16, who: &Identity, with: Credential) -> Result<Joined, JoinError> {
        guard(
            "joining",
            connect("127.0.0.1", port, who, &with, &laptop(), LONG),
        )
        .await
    }

    fn someone() -> Identity {
        Identity::generate().unwrap()
    }

    fn refusal(result: Result<Joined, JoinError>) -> Refusal {
        match result {
            Err(JoinError::Refused { why, .. }) => why,
            other => panic!("not refused: {other:?}"),
        }
    }

    async fn ended(joined: &mut Joined) -> Ended {
        guard("the link to end", joined.follow(LONG)).await
    }

    /// Reads until the other side closes.
    async fn closed(tcp: &mut TcpStream) {
        let mut sink = [0; 256];
        guard("the socket to close", async {
            while tcp.read(&mut sink).await.is_ok_and(|n| n > 0) {}
        })
        .await;
    }

    #[tokio::test]
    async fn off_means_no_socket_and_switching_off_ends_every_link() {
        let host = Host::new(|_| {});
        host.listener.set(None);
        assert_eq!(host.listener.state(), HostState::default());
        assert!(lock(&host.listener.running).is_none(), "a thread runs");
        assert!(!host.dir.path().join("collab.key").exists());

        host.listener.set(Some(0));
        host.code().await;
        let port = host.port();
        let mut joined = host.first_join(&someone()).await;
        let mut stranger = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        host.listener.set(None);
        assert!(matches!(ended(&mut joined).await, Ended::Bye(Bye::Off)));
        closed(&mut stranger).await;
        host.until("off", |s| *s == HostState::default()).await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

        host.listener.set(Some(0));
        host.code().await;
    }

    #[tokio::test]
    async fn a_code_lets_one_computer_in_once_and_its_key_does_from_then_on() {
        let host = Host::on(|_| {}).await;
        let (anna, ben) = (someone(), someone());
        let code = host.code().await;
        let mut joined = host
            .join(&anna, Credential::Code(code.clone()))
            .await
            .unwrap();
        assert_eq!(joined.host.name, "Booth");
        let state = host.listener.state();
        assert_eq!(
            (&state.connected[0].key, state.connected[0].name.as_str()),
            (&anna.key(), "Laptop")
        );

        // Used: worth nothing to the next, who gets in with the one that replaced it.
        assert_ne!(host.code().await, code);
        let used = host.join(&ben, Credential::Code(code)).await;
        assert_eq!(refusal(used), Refusal::WrongCode);
        host.first_join(&ben).await;

        // The network drops Anna's link and she comes back before the show computer noticed.
        let known = Credential::Known(joined.host.key.clone());
        let again = host.join(&anna, known.clone()).await.unwrap();
        assert!(matches!(
            ended(&mut joined).await,
            Ended::Bye(Bye::Replaced)
        ));
        again.leave().await;
        host.until("Anna gone", |s| {
            s.connected.iter().all(|c| c.key != anna.key())
        })
        .await;
        host.join(&anna, known.clone()).await.unwrap();

        // Known to Anna, unknown there.
        let stranger = host.join(&someone(), known).await;
        assert_eq!(refusal(stranger), Refusal::CodeNeeded);
    }

    #[tokio::test]
    async fn an_expired_or_withdrawn_code_is_a_wrong_one() {
        let host = Host::on(|_| {}).await;
        let old = host.code().await;
        assert_eq!(host.listener.code_expires_in(), Some(CODE_LIFE));
        host.advance(CODE_LIFE);
        assert_eq!(host.listener.code_expires_in(), Some(Duration::ZERO));
        let late = host.join(&someone(), Credential::Code(old.clone())).await;
        assert_eq!(refusal(late), Refusal::WrongCode);
        let next = host
            .until("the next code", |s| {
                s.code.as_ref().is_some_and(|c| *c != old)
            })
            .await
            .code
            .unwrap();
        host.listener.new_code();
        let withdrawn = host.join(&someone(), Credential::Code(next)).await;
        assert_eq!(refusal(withdrawn), Refusal::WrongCode);
        host.first_join(&someone()).await;
    }

    /// A code is good from the moment it is shown. A new one was asked for while none was open,
    /// which is what is left over too when sharing stops right after a join used a code up.
    #[tokio::test]
    async fn the_first_code_shown_is_not_taken_back() {
        let first = Arc::new(Mutex::new(None));
        let (seen, shared) = (first.clone(), Arc::new(OnceLock::<Weak<Shared>>::new()));
        let of = shared.clone();
        let host = Host::new(|c| {
            let changed = c.changed.clone();
            c.changed = Arc::new(move || {
                let shared = of.get().and_then(Weak::upgrade).unwrap();
                let shown = lock(&shared.state).code.clone();
                let mut first = lock(&seen);
                *first = first.take().or(shown);
                changed();
            });
        });
        let _ = shared.set(Arc::downgrade(&host.listener.shared));
        host.listener.new_code();
        host.listener.set(Some(0));
        // A code is in the state a moment before that is told.
        host.until("a code told", |_| lock(&first).is_some()).await;
        let code = host.code().await;
        assert!(
            lock(&first).as_ref() == Some(&code),
            "a code was taken back"
        );
        host.first_join(&someone()).await;

        // Asked for while others can join, the one shown gives way.
        let shown = host.code().await;
        host.listener.new_code();
        assert_ne!(host.code().await, shown);
    }

    #[tokio::test]
    async fn guessing_locks_the_address_out_but_not_a_computer_that_is_known() {
        let host = Host::on(|_| {}).await;
        let anna = someone();
        let key = host.first_join(&anna).await.host.key;
        let right = host.code().await;
        for _ in 0..5 {
            let guess = new_code().unwrap();
            let wrong = host.join(&someone(), Credential::Code(guess)).await;
            assert_eq!(refusal(wrong), Refusal::WrongCode);
        }
        let ben = someone();
        let locked = host.join(&ben, Credential::Code(right.clone())).await;
        assert_eq!(refusal(locked), Refusal::Locked, "even with the right code");
        host.join(&anna, Credential::Known(key)).await.unwrap();
        host.advance(crate::osc::LOCKOUT);
        host.join(&ben, Credential::Code(right)).await.unwrap();
    }

    /// The code's stretch is made in the session: a proof heard in one says nothing in another,
    /// and what was made from the code in one opens nothing in the other.
    #[tokio::test]
    async fn the_same_code_is_another_secret_in_each_connection() {
        let trap = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = trap.local_addr().unwrap().port();
        let (booth, anna) = (someone(), someone());
        let code = new_code().unwrap();
        let hear = async || {
            let (tcp, _) = trap.accept().await.unwrap();
            let mut link = Link::accept(&host_tls(&booth).unwrap(), tcp).await.unwrap();
            let session = link.session(link.peer().unwrap(), booth.public()).unwrap();
            let Ok(FromGuest::Hello(hello)) = FromGuest::decode(&link.body().await.unwrap()) else {
                panic!("not a hello");
            };
            (session, hello.proof.unwrap())
        };
        let mut heard = Vec::new();
        for _ in 0..2 {
            let with = Credential::Code(code.clone());
            let (one, _) = tokio::join!(hear(), join(port, &anna, with));
            heard.push(one);
        }
        let [(first, one), (second, two)] = heard[..] else {
            panic!("two were heard")
        };
        assert!(first.salt != second.salt && first.salt != first.exporter);
        assert!(one != two);
        let made = [&first, &second].map(|session| stretch(&code, session));
        assert!(made[0].check(Side::Joining, &first, &one));
        assert!(made[1].check(Side::Joining, &second, &two));
        assert!(!made[1].check(Side::Joining, &second, &one));
        assert!(
            !made[0].check(Side::Joining, &second, &two),
            "a key made before"
        );
    }

    #[tokio::test]
    async fn the_right_code_joins_with_and_without_its_hyphen() {
        let host = Host::on(|_| {}).await;
        for hyphen in ["", "-"] {
            let code = host.code().await;
            let (front, back) = code.as_str().split_at(4);
            let typed = CollabCode::parse(&format!("{front}{hyphen}{back}")).unwrap();
            host.join(&someone(), Credential::Code(typed))
                .await
                .unwrap();
        }
    }

    /// The next step of a stretch that is held (`Guesses::hold`).
    async fn step(gate: &crossbeam_channel::Sender<()>) {
        let gate = gate.clone();
        let sent = spawn_blocking(move || gate.send(()));
        guard("the stretch", sent).await.unwrap().unwrap();
    }

    /// While a stranger's code is being tested, others that guess are told to wait, or that they
    /// are locked out, and cost nothing; a computer that is known joins as if nobody were there.
    #[tokio::test]
    async fn guesses_cost_few_stretches_and_a_known_computer_does_not_wait_for_them() {
        let host = Host::on(|_| {}).await;
        let guesses = host.listener.shared.guesses.clone();
        let anna = someone();
        let known = Credential::Known(host.first_join(&anna).await.host.key);
        let guess = || async {
            let with = Credential::Code(new_code().unwrap());
            refusal(host.join(&someone(), with).await)
        };
        assert_eq!(guesses.stretches(), 1);

        let gate = guesses.hold();
        let crowd = async {
            // One is tested and one waits, whichever they are; the others are turned away.
            let all: [_; 5] = std::array::from_fn(|_| guess());
            let [a, b, c, d, e] = all;
            <[Refusal; 5]>::from(tokio::join!(a, b, c, d, e))
        };
        let meanwhile = async {
            step(&gate).await;
            host.join(&anna, known.clone()).await.unwrap();
            assert_eq!(guesses.stretches(), 1 + 1);
            drop(gate);
        };
        let (told, ()) = tokio::join!(crowd, meanwhile);
        let wrong = told.iter().filter(|r| **r == Refusal::WrongCode).count();
        let waits = told.iter().filter(|r| **r == Refusal::Wait).count();
        assert_eq!(wrong + waits, told.len(), "{told:?}");
        assert_eq!(guesses.stretches(), 1 + wrong);

        // An address has five in all, however long it goes on.
        for _ in 0..12 {
            guess().await;
        }
        assert_eq!(guess().await, Refusal::Locked);
        assert_eq!(guesses.stretches(), 1 + 5);
        host.join(&anna, known).await.unwrap();
    }

    /// The code is right when its test begins and is taken back, or runs out, before it ends.
    #[tokio::test]
    async fn a_code_changed_or_expired_while_it_is_tested_lets_nobody_in() {
        let host = Host::on(|_| {}).await;
        let change: [&dyn Fn(); 2] = [&|| host.listener.new_code(), &|| host.advance(CODE_LIFE)];
        for change in change {
            let gate = host.listener.shared.guesses.hold();
            let code = host.code().await;
            let ben = someone();
            let (late, ()) = tokio::join!(host.join(&ben, Credential::Code(code.clone())), async {
                step(&gate).await;
                change();
                drop(gate);
            });
            assert_eq!(refusal(late), Refusal::WrongCode);
            assert!(lock(&host.book.known).is_empty());
            host.until("the next code", |s| {
                s.code.as_ref().is_some_and(|c| *c != code)
            })
            .await;
        }
        host.first_join(&someone()).await;
    }

    /// Sharing is switched off while a code is tested: nobody is let in, and nothing waits for
    /// the test to end.
    #[tokio::test]
    async fn switching_off_does_not_wait_for_a_code_being_tested() {
        let host = Host::on(|_| {}).await;
        let gate = host.listener.shared.guesses.hold();
        let code = host.code().await;
        let ben = someone();
        let (late, ()) = tokio::join!(host.join(&ben, Credential::Code(code)), async {
            step(&gate).await;
            host.listener.set(None);
            host.until("off", |s| *s == HostState::default()).await;
        });
        assert!(late.is_err());
        host.listener.stop();
        drop(gate);
        assert!(lock(&host.book.known).is_empty());
    }

    fn a_desk() -> Desk {
        Desk {
            code: Some(an_open_code()),
            ..Desk::default()
        }
    }

    fn an_open_code() -> OpenCode {
        OpenCode {
            code: Arc::new(new_code().unwrap()),
            until: CODE_LIFE,
        }
    }

    /// Stands for the thread that tests a guess, which answers later.
    fn tested(_: Arc<CollabCode>) -> Option<Answer> {
        Some(tokio::sync::oneshot::channel().1)
    }

    fn admit(desk: &mut Desk, from: IpAddr, now: Duration) -> Result<Arc<CollabCode>, Refusal> {
        desk.admit(from, now, tested).map(|(code, _)| code)
    }

    /// Guesses from many addresses run into the limit for all of them together, which keeps out
    /// nobody who has not guessed: the operator's own new computer gets in with the right code
    /// whoever guesses. Past a limit nothing is tested. A code proved by two computers at once
    /// lets in one.
    #[test]
    fn guesses_are_limited_in_all_and_a_code_is_taken_once() {
        let mut desk = a_desk();
        let from = |n: u32| IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + n));
        let now = Duration::from_secs(1);
        let untested = |desk: &mut Desk, from| {
            let refused = desk.admit(from, now, |_| panic!("a stretch was asked for"));
            assert_eq!(refused.err(), Some(Refusal::Locked), "it has guessed");
        };
        for n in 0..crate::osc::GLOBAL_MAX_FAILURES {
            // No room: it may try again, and has not guessed.
            let full = desk.admit(from(n), now, |_| None);
            assert_eq!(full.err(), Some(Refusal::Wait));
            assert!(admit(&mut desk, from(n), now).is_ok());
        }
        untested(&mut desk, from(1));
        // Those of one IPv6 network, too, for everybody else in it.
        let near = |n: u128| IpAddr::V6(Ipv6Addr::from((0xfe80 << 112) + n));
        for n in 0..super::super::door::MAX_GUESSES_PER_NET {
            let _ = admit(&mut desk, near(n.into()), now);
        }
        untested(&mut desk, near(1));
        for (fresh, other) in [(from(1000), from(1001)), (near(1000), from(1002))] {
            desk.code = Some(an_open_code());
            let first = admit(&mut desk, fresh, now).unwrap();
            let second = admit(&mut desk, other, now).unwrap();
            assert!(desk.redeem(fresh, now, &first).is_ok());
            let late = desk.redeem(other, now, &second);
            assert_eq!(late.err(), Some(Refusal::WrongCode));
            // Nor with the code that comes next.
            desk.code = Some(an_open_code());
            assert!(desk.redeem(other, now, &second).is_err());
            assert!(desk.code.is_some(), "that one is still good");
        }
    }

    /// A neighbour on the same IPv6 network, which is every computer of a LAN, locks out itself.
    /// A right code is not held against an address.
    #[test]
    fn a_neighbour_s_wrong_codes_lock_nobody_else_out() {
        let mut desk = a_desk();
        let (neighbour, anna) = ("fe80::1".parse().unwrap(), "fe80::2".parse().unwrap());
        for _ in 0..5 {
            assert!(admit(&mut desk, neighbour, Duration::ZERO).is_ok());
        }
        let locked = admit(&mut desk, neighbour, Duration::ZERO);
        assert_eq!(locked.err(), Some(Refusal::Locked));
        for _ in 0..30 {
            desk.code = Some(an_open_code());
            let code = admit(&mut desk, anna, Duration::ZERO).unwrap();
            assert!(desk.redeem(anna, Duration::ZERO, &code).is_ok());
        }
    }

    /// Somebody in the middle with a key of their own: what they hear opens nothing at the real
    /// show computer, and what they say is not believed.
    #[tokio::test]
    async fn a_man_in_the_middle_gets_in_nowhere() {
        let host = Host::on(|_| {}).await;
        let mallory = someone();
        let trap = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = trap.local_addr().unwrap().port();
        let anna = someone();
        let code = host.code().await;

        // What the trap does with a caller: hear the hello, then answer as told.
        let hear = async |answer: &dyn Fn(Proof) -> Option<Proof>| {
            let tls = host_tls(&mallory).unwrap();
            let (tcp, _) = trap.accept().await.unwrap();
            let mut link = Link::accept(&tls, tcp).await.ok()?;
            let FromGuest::Hello(hello) = FromGuest::decode(&link.body().await.ok()?).unwrap()
            else {
                panic!("not a hello");
            };
            let heard = hello.proof.unwrap();
            let welcome = Hello {
                proof: answer(heard),
                ..laptop()
            };
            link.send(&FromHost::Welcome(welcome).encode())
                .await
                .unwrap();
            Some(heard)
        };

        // "Welcome" with no proof, and with the caller's own proof sent back.
        for answer in [(|_| None) as fn(Proof) -> Option<Proof>, Some] {
            let (heard, fooled) = tokio::join!(
                hear(&answer),
                join(port, &anna, Credential::Code(code.clone()))
            );
            assert!(matches!(fooled, Err(JoinError::HostUnproven)), "{fooled:?}");

            // The proof, carried on to the real show computer while the code is still good.
            let relayed = Hello {
                proof: heard,
                ..laptop()
            };
            let tcp = TcpStream::connect(("127.0.0.1", host.port()))
                .await
                .unwrap();
            let mut link = Link::open_for_test(&mallory, tcp).await;
            link.send(&FromGuest::Hello(relayed).encode())
                .await
                .unwrap();
            let reply = FromHost::decode(&link.body().await.unwrap()).unwrap();
            assert!(
                matches!(
                    reply,
                    FromHost::Refused {
                        why: Refusal::WrongCode,
                        ..
                    }
                ),
                "{reply:?}"
            );
        }

        // Once Anna knows the show computer, she says nothing at all to another.
        let known = host
            .join(&anna, Credential::Code(code))
            .await
            .unwrap()
            .host
            .key;
        let (heard, refused) =
            tokio::join!(hear(&|_| None), join(port, &anna, Credential::Known(known)));
        assert!(heard.is_none());
        assert!(
            matches!(refused, Err(JoinError::NotTheKnownComputer)),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn a_removed_computer_is_cut_off_and_needs_a_new_code() {
        let host = Host::on(|_| {}).await;
        let anna = someone();
        let mut joined = host.first_join(&anna).await;
        lock(&host.book.known).clear();
        host.listener.let_go(&anna.key(), Bye::Forgotten);
        assert!(matches!(
            ended(&mut joined).await,
            Ended::Bye(Bye::Forgotten)
        ));
        let known = Credential::Known(joined.host.key.clone());
        assert_eq!(refusal(host.join(&anna, known).await), Refusal::CodeNeeded);
        host.first_join(&anna).await;

        // Known, and not allowed to watch any more.
        host.book.blind.store(true, Ordering::SeqCst);
        let known = Credential::Known(joined.host.key.clone());
        assert_eq!(refusal(host.join(&anna, known).await), Refusal::NoAccess);
        host.book.blind.store(false, Ordering::SeqCst);

        // Removed while her hello is being answered, before there is a link to end.
        host.book.removing.store(true, Ordering::SeqCst);
        let known = Credential::Known(joined.host.key.clone());
        assert_eq!(refusal(host.join(&anna, known).await), Refusal::CodeNeeded);
    }

    #[tokio::test]
    async fn another_protocol_version_is_told_ours_and_costs_no_code() {
        let host = Host::on(|_| {}).await;
        let code = host.code().await;
        let me = Hello {
            protocol: PROTOCOL_VERSION + 1,
            ..laptop()
        };
        let with = Credential::Code(code.clone());
        let other = connect("127.0.0.1", host.port(), &someone(), &with, &me, LONG).await;
        assert!(
            matches!(
                &other,
                Err(JoinError::Refused { why: Refusal::Version, protocol: PROTOCOL_VERSION, version })
                    if version == env!("CARGO_PKG_VERSION")
            ),
            "{other:?}"
        );
        host.join(&someone(), Credential::Code(code)).await.unwrap();
    }

    /// Silent, a byte at a time, a huge frame, too much, not TLS, no key: each is closed, and a
    /// computer that is connected notices nothing.
    #[tokio::test]
    async fn hostile_strangers_are_closed_and_a_connected_computer_stays() {
        let host = Host::on(|c| {
            // Long enough for the join below on a busy computer: both ends stretch the code.
            c.hello_timeout = Duration::from_secs(6);
            c.ping_interval = Duration::from_millis(20);
            c.dead_after = LONG;
        })
        .await;
        // What is closed for what it sent, not for being late.
        let patient = Host::on(|_| {}).await;
        let mut anna = host.first_join(&someone()).await;
        let knock = async |at: &Host| TcpStream::connect(("127.0.0.1", at.port())).await.unwrap();
        // The start of a TLS record that promises 16 KiB.
        let record = [0x16, 3, 1, 0x40, 0];

        let attacks = async {
            let silent = async {
                let mut silent = knock(&host).await;
                closed(&mut silent).await;
            };
            let mut slow = knock(&host).await;
            let mut bytes = record.iter().copied().chain(std::iter::repeat(0));
            let mut sink = [0; 16];
            let slow = guard("a byte at a time to be cut off", async {
                loop {
                    if slow.write_all(&[bytes.next().unwrap()]).await.is_err() {
                        break;
                    }
                    // Paced by a read that ends when the other side has had enough.
                    match timeout(Duration::from_millis(5), slow.read(&mut sink)).await {
                        Err(_) => {}
                        Ok(Ok(n)) if n > 0 => {}
                        Ok(_) => break,
                    }
                }
            });
            // Side by side, as each takes the whole time a stranger has.
            tokio::join!(silent, slow);

            let mut flood = knock(&patient).await;
            let _ = flood.write_all(&record).await;
            let _ = flood.write_all(&vec![0; 1 << 20]).await;
            closed(&mut flood).await;

            let mut web = knock(&patient).await;
            web.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
            closed(&mut web).await;

            let length = u32::try_from(MAX_FRAME_BYTES).unwrap() + 1;
            for frame in [
                length.to_be_bytes().to_vec(),
                u32::MAX.to_be_bytes().to_vec(),
            ] {
                let mut huge = Link::open_for_test(&someone(), knock(&patient).await).await;
                huge.send(&frame).await.unwrap();
                assert!(
                    guard("a huge frame to be cut off", huge.body())
                        .await
                        .is_err()
                );
            }

            // No key of its own.
            let tls = super::super::link::keyless_tls_for_test();
            let name = rustls::pki_types::ServerName::try_from("x").unwrap();
            if let Ok(mut keyless) = tls.connect(name, knock(&patient).await).await {
                let read = guard("a caller with no key", keyless.read(&mut sink)).await;
                assert!(!read.is_ok_and(|n| n > 0));
            }
        };
        tokio::select! {
            () = guard("the attacks", attacks) => {}
            over = anna.follow(LONG) => panic!("the connected computer lost its link: {over:?}"),
        }
        assert_eq!(host.listener.state().connected.len(), 1);
    }

    /// Somebody at `from` who connects and says nothing.
    #[cfg(target_os = "linux")]
    async fn silent_from(from: Ipv4Addr, port: u16) -> TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind((from, 0).into()).unwrap();
        socket
            .connect((Ipv4Addr::LOCALHOST, port).into())
            .await
            .unwrap()
    }

    /// Hundreds of silent connections, from the known computer's own address and (on Linux, where
    /// the loopback has more than one) from a crowd of others: a known computer still gets in,
    /// and one that is connected notices nothing.
    #[tokio::test]
    async fn silent_connections_never_keep_a_known_computer_out() {
        let host = Host::on(|_| {}).await;
        let anna = someone();
        let key = host.first_join(&anna).await.host.key;
        let mut ben = host.first_join(&someone()).await;
        let mut crowd = std::collections::VecDeque::new();
        for _ in 0..300 {
            crowd.push_back(
                TcpStream::connect(("127.0.0.1", host.port()))
                    .await
                    .unwrap(),
            );
            // A Mac's process may have only 256 files open.
            if crowd.len() > 100 {
                crowd.pop_front();
            }
        }
        host.join(&anna, Credential::Known(key.clone()))
            .await
            .unwrap();
        #[cfg(target_os = "linux")]
        {
            for n in 0..60 {
                crowd.push_back(silent_from(Ipv4Addr::new(127, 0, 1, n), host.port()).await);
            }
            host.join(&anna, Credential::Known(key)).await.unwrap();
        }
        assert!(
            timeout(Duration::ZERO, ben.follow(LONG)).await.is_err(),
            "the connected computer lost its link"
        );
        // One line for the first; the rest are counted until ten seconds have passed.
        assert_eq!(host.log_text().matches("refused").count(), 1);
    }

    /// A known computer behind a full queue waits for the pauses of those before it.
    #[test]
    fn a_crowd_in_the_system_s_queue_costs_a_tenth_of_a_second() {
        let mut pace = Pace::default();
        let waited: Duration = (0..600).filter_map(|_| pace.taken()).sum();
        assert!(waited <= Duration::from_millis(100), "{waited:?}");
        // And a flood is still held back, to 6400 a second.
        assert!(waited >= Duration::from_millis(90), "{waited:?}");
    }

    /// Eight strangers connecting as fast as they can: only so many handshakes are begun for them,
    /// and a known computer gets in meanwhile. (Linux: the loopback has more than one address.)
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn looping_strangers_are_held_to_a_few_handshakes() {
        let host = Host::on(|c| c.handshakes = HandshakeRates::default()).await;
        let anna = someone();
        let key = host.first_join(&anna).await.host.key;
        let port = host.port();
        let before = lock(&host.listener.shared.door).entered();
        let mut loops = JoinSet::new();
        for _ in 0..8 {
            loops.spawn(async move {
                for _ in 0..25 {
                    let mut tcp = silent_from(Ipv4Addr::new(127, 0, 0, 2), port).await;
                    let _ = tcp.write_all(b"not a handshake").await;
                    closed(&mut tcp).await;
                }
            });
        }
        host.join(&anna, Credential::Known(key)).await.unwrap();
        while let Some(done) = guard("the loops", loops.join_next()).await {
            done.unwrap();
        }
        let begun = lock(&host.listener.shared.door).entered() - before;
        assert_eq!(begun, 8 + 1, "the strangers' burst, and Anna");
    }

    /// Everybody can reach it: over IPv4, and over IPv6 where the machine has it. On Linux only: a
    /// Mac's or a PC's firewall may ask the user about a test that listens to the network.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn it_listens_on_every_interface() {
        let host = Host::on(|c| c.bind = IpAddr::V6(Ipv6Addr::UNSPECIFIED)).await;
        let _held = host.first_join(&someone()).await;
        let from = host.listener.state().connected[0].address.ip();
        assert_eq!(from, IpAddr::V4(Ipv4Addr::LOCALHOST), "as IPv4 is written");
        if std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            let with = Credential::Code(host.code().await);
            connect("::1", host.port(), &someone(), &with, &laptop(), LONG)
                .await
                .unwrap();
        }
    }

    #[test]
    fn links_are_limited_and_a_computer_has_one() {
        let host = Host::new(|c| c.rejoin_after = Duration::from_secs(1));
        let shared = &host.listener.shared;
        let who = |key| Connected {
            key,
            name: String::new(),
            address: SocketAddr::from(([10, 0, 0, 1], 1)),
        };
        let first = someone().key();
        assert_eq!(
            Place::take(shared, who(first.clone())).err(),
            Some(Refusal::Wait),
            "closed"
        );
        lock(&shared.links).open = true;
        let places: Vec<_> = std::iter::once(first.clone())
            .chain((1..MAX_LINKS).map(|_| someone().key()))
            .map(|key| Place::take(shared, who(key)).unwrap())
            .collect();
        let extra = Place::take(shared, who(someone().key()));
        assert_eq!(extra.err(), Some(Refusal::Full));
        let soon = Place::take(shared, who(first.clone()));
        assert_eq!(soon.err(), Some(Refusal::Wait), "again within a second");
        host.advance(Duration::from_secs(1));
        // Its own place, though all are taken; the old link going does not take the new one's.
        let _again = Place::take(shared, who(first.clone())).unwrap();
        drop(places);
        assert_eq!(host.listener.state().connected.len(), 1);
    }

    /// What is to be typed follows the networks: a cable plugged in, one pulled out, a look that
    /// failed; and it goes as sharing ends.
    #[tokio::test]
    async fn the_addresses_shown_follow_the_networks_and_go_with_the_sharing() {
        type Networks = io::Result<Vec<IpAddr>>;
        let now: Arc<Mutex<Networks>> = Arc::new(Mutex::new(Ok(Vec::new())));
        let networks = now.clone();
        let host = Host::on(|c| {
            c.addresses = Arc::new(move || match &*lock(&networks) {
                Ok(ips) => Ok(ips.clone()),
                Err(e) => Err(e.kind().into()),
            });
        })
        .await;
        let port = host.port();
        let plug = |ips: &[&str]| {
            *lock(&now) = Ok(ips.iter().map(|ip| ip.parse().unwrap()).collect());
            ips.iter()
                .map(|ip| format!("{ip}:{port}"))
                .collect::<Vec<_>>()
        };
        for ips in [
            &["10.0.0.5"][..],
            &["192.168.0.3", "10.0.0.5"],
            &["192.168.0.3"],
        ] {
            let typed = plug(ips);
            host.until("the networks", |s| s.addresses == typed).await;
        }
        *lock(&now) = Err(io::ErrorKind::Other.into());
        for _ in 0..3 {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(host.listener.state().addresses.len(), 1, "the last stay");
        host.listener.set(None);
        host.until("it is off", |s| s.addresses.is_empty()).await;
    }

    #[tokio::test]
    async fn a_port_in_use_is_reported_once_and_tried_until_it_is_free() {
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let host = Host::new(|_| {});
        host.listener.set(Some(port));
        let state = host.until("the problem", |s| s.problem.is_some()).await;
        assert_eq!(state.listening, None);
        // The apps read the port and "in use" out of it, on every system.
        let problem = state.problem.unwrap();
        assert!(
            problem.ends_with(&format!("port {port} cannot be used: it is already in use")),
            "{problem}"
        );
        drop(taken);
        let state = host.until("the port", |s| s.listening.is_some()).await;
        assert_eq!((state.listening, state.problem), (Some(port), None));
        assert_eq!(host.log_text().matches("cannot be used").count(), 1);
    }

    /// The network goes: neither side hears the other. Each finds out by itself, and the computer
    /// gets back in with its key.
    #[tokio::test]
    async fn both_sides_notice_a_dead_network_and_the_computer_comes_back() {
        let host = Host::on(|c| {
            c.ping_interval = Duration::from_millis(10);
            c.dead_after = Duration::from_millis(30);
        })
        .await;
        let anna = someone();
        // Held and never read: as good as unplugged.
        let unplugged = host.first_join(&anna).await;
        host.until("Anna given up", |s| s.connected.is_empty())
            .await;
        assert!(host.log_text().contains("unanswered"));
        let known = Credential::Known(unplugged.host.key);
        host.join(&anna, known).await.unwrap();

        // A show computer that says nothing any more.
        let quiet = Host::on(|c| c.ping_interval = LONG).await;
        let mut joined = quiet.first_join(&anna).await;
        let over = guard("silence", joined.follow(Duration::from_millis(20))).await;
        assert!(matches!(over, Ended::Silent), "{over:?}");
    }

    #[tokio::test]
    async fn quitting_tells_connected_computers_and_waits_for_nobody() {
        let host = Host::on(|_| {}).await;
        let mut anna = host.first_join(&someone()).await;
        let _never_reads = host.first_join(&someone()).await;
        let mut stranger = TcpStream::connect(("127.0.0.1", host.port()))
            .await
            .unwrap();
        assert_eq!(host.listener.state().connected.len(), 2);
        let Host {
            listener, changed, ..
        } = host;
        let shared = listener.shared.clone();
        let stopped = spawn_blocking(move || listener.stop());
        assert!(matches!(ended(&mut anna).await, Ended::Bye(Bye::Off)));
        closed(&mut stranger).await;
        guard("the listener to stop", stopped).await.unwrap();
        // On a machine that stood still, `stop` may have given its thread up first.
        guard("nothing to be shown", async {
            while *lock(&shared.state) != HostState::default() {
                changed.notified().await;
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_damaged_key_is_replaced_and_said_and_an_unreadable_one_stops_sharing() {
        let host = Host::on(|_| {}).await;
        let anna = someone();
        let known = host.first_join(&anna).await.host.key;
        host.listener.set(None);
        host.until("off", |s| s.listening.is_none()).await;
        let file = host.dir.path().join("collab.key");
        std::fs::write(&file, b"not a key").unwrap();
        host.listener.set(Some(0));
        let state = host.until("on", |s| s.listening.is_some()).await;
        assert!(state.problem.unwrap().contains("damaged"));
        // To Anna this is another computer until she uses a code again.
        let refused = host.join(&anna, Credential::Known(known)).await;
        assert!(matches!(refused, Err(JoinError::NotTheKnownComputer)));
        host.first_join(&anna).await;

        host.listener.set(None);
        host.until("off", |s| s.listening.is_none()).await;
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        host.listener.set(Some(0));
        let state = host
            .until("the problem", |s| {
                s.problem
                    .as_ref()
                    .is_some_and(|p| p.contains("not available"))
            })
            .await;
        assert_eq!(state.listening, None);
        std::fs::remove_dir(&file).unwrap();
        host.until("on again", |s| s.listening.is_some()).await;
    }

    #[tokio::test]
    async fn a_fault_or_a_full_disk_costs_one_join_only() {
        let host = Host::on(|_| {}).await;
        let mut anna = host.first_join(&someone()).await;
        host.book.full.store(true, Ordering::SeqCst);
        let code = host.code().await;
        let not_kept = host.join(&someone(), Credential::Code(code)).await;
        assert_eq!(refusal(not_kept), Refusal::NotKept);
        host.book.full.store(false, Ordering::SeqCst);

        host.book.faulty.store(true, Ordering::SeqCst);
        let known = Credential::Known(anna.host.key.clone());
        let fault = host.join(&someone(), known).await;
        assert!(matches!(fault, Err(JoinError::Link(_))), "{fault:?}");
        host.book.faulty.store(false, Ordering::SeqCst);

        host.first_join(&someone()).await;
        assert!(timeout(Duration::ZERO, anna.follow(LONG)).await.is_err());
        assert!(host.log_text().contains("a fault ended one"));
    }

    /// Everything the link logs, shows in an error or prints for debugging, over joins that fail
    /// and succeed, against the codes that were used.
    #[tokio::test]
    async fn no_code_is_ever_written_anywhere() {
        let host = Host::on(|_| {}).await;
        let mut written = String::new();
        let mut codes = Vec::new();
        for (who, right) in [(someone(), true), (someone(), false)] {
            let code = if right {
                host.code().await
            } else {
                new_code().unwrap()
            };
            written += &format!("{:?}", host.listener.state());
            let with = Credential::Code(code.clone());
            written += &format!("{with:?} {who:?}");
            match host.join(&who, with).await {
                Ok(joined) => written += &format!("{joined:?}"),
                Err(e) => written += &format!("{e} {e:?}"),
            }
            codes.push(code);
        }
        host.listener.stop();
        written += &host.log_text();
        assert!(written.contains("wrong code") && written.contains("Laptop"));
        for code in codes {
            assert!(!written.contains(code.as_str()));
        }
    }
}
