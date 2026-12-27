// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding shared shows on the local network, by multicast DNS service discovery: the show
//! computer announces the shows it shares, and a computer whose connect window is open lists
//! what others announce.
//!
//! It only saves typing an address. Nothing here lets anybody in, and nothing heard is believed:
//! the link still asks for the code, or checks the key. It runs on a thread of its own, started
//! when there is first something to do; if it fails, shows are joined by address as before.
//!
//! `packet`: the messages. `directory`: what is announced and heard. `lan`: the sockets. `tag`:
//! what a show is announced as.

mod directory;
mod lan;
mod packet;
mod tag;
#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use openlab_core::protocol::{LogLevel, SharedShow};
use openlab_core::{CollabKey, FindState, FoundShow};

use self::directory::{Directory, Local, Say};
pub use self::lan::Lan;
use self::lan::Net;
use self::packet::{MAX_PACKET_BYTES, answer, question, read};
pub use self::packet::{Packet, answer as write_announcement, read as read_announcement};
pub(super) use self::tag::{is_of, tag_of};
use crate::control::Inbox;
use crate::lock;
use crate::persist::BoundedThreads;

/// How long one wait for a message lasts, so the longest before something new to say is said.
const TURN: Duration = Duration::from_millis(100);
/// How often this computer's addresses are looked at.
const LOOK_AT_NETWORK: Duration = Duration::from_secs(3);
/// After a failure of the network the next try.
const RETRY: Duration = Duration::from_secs(5);
/// Messages are read at this pace, after so many at once: the rest of a flood is lost.
const READ_APART: Duration = Duration::from_micros(1500);
const READ_AT_ONCE: Duration = Duration::from_millis(100);
/// After so many faults it is left alone until the engine starts again.
const MOST_FAULTS: u32 = 3;

/// The shows this computer shares, as they are to be announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sharing {
    pub key: CollabKey,
    /// This computer's name.
    pub computer: String,
    pub port: u16,
    pub shows: Vec<SharedShow>,
}

type Found = (Vec<FoundShow>, FindState);
type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

#[derive(Default)]
struct Wanted {
    sharing: Option<Sharing>,
    /// The connect window asked since the thread last looked, and the computers joined before.
    look: Option<Vec<CollabKey>>,
    /// It asked to look again at once.
    again: bool,
    stop: bool,
}

struct Shared {
    wanted: Mutex<Wanted>,
    found: Mutex<Found>,
    running: AtomicBool,
    inbox: Sender<Inbox>,
}

struct Threads {
    threads: BoundedThreads,
    /// Said when `wanted` changed; one is enough for any number of changes.
    wake: Sender<()>,
    faults: u32,
    stopped: bool,
}

/// Announces and finds shows. Every method returns at once except [`Finder::stop`].
pub struct Finder {
    shared: Arc<Shared>,
    threads: Mutex<Threads>,
    net: Box<dyn Fn() -> Box<dyn Net> + Send + Sync>,
    clock: Clock,
}

impl std::fmt::Debug for Finder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Finder").finish_non_exhaustive()
    }
}

impl Finder {
    /// Starts nothing and opens nothing.
    pub fn new(inbox: Sender<Inbox>, lan: Lan) -> Self {
        let start = std::time::Instant::now();
        let clock: Clock = Arc::new(move || start.elapsed());
        Self::on(inbox, clock, move || Box::new(lan.again()))
    }

    /// On a network and a clock of the caller's.
    fn on(
        inbox: Sender<Inbox>,
        clock: Clock,
        net: impl Fn() -> Box<dyn Net> + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                wanted: Mutex::default(),
                found: Mutex::default(),
                running: AtomicBool::new(false),
                inbox,
            }),
            threads: Mutex::new(Threads {
                threads: BoundedThreads::new(),
                wake: crossbeam_channel::bounded(1).0,
                faults: 0,
                stopped: false,
            }),
            net: Box::new(net),
            clock,
        }
    }

    /// Announces these shows and no others; `None` takes every announcement back.
    pub fn share(&self, sharing: Option<Sharing>) {
        let idle = sharing.is_none();
        lock(&self.shared.wanted).sharing = sharing;
        self.wake(!idle);
    }

    /// What is found by now. It is searched for as long as this is asked. `known`: the computers
    /// joined before. `again`: the network is asked now, not when it is next due.
    pub fn look(&self, known: Vec<CollabKey>, again: bool) -> Found {
        {
            let mut wanted = lock(&self.shared.wanted);
            wanted.look = Some(known);
            wanted.again |= again;
        }
        if again {
            let mut found = lock(&self.shared.found);
            if found.1 == FindState::NothingFound {
                found.1 = FindState::Looking;
            }
        }
        self.wake(true);
        if self.shared.running.load(Ordering::Acquire) {
            lock(&self.shared.found).clone()
        } else {
            (Vec::new(), FindState::Unavailable)
        }
    }

    /// Takes every announcement back and ends the thread. Waits at most `wait`.
    pub fn stop(&self, wait: Duration) {
        lock(&self.shared.wanted).stop = true;
        self.wake(false);
        let mut threads = lock(&self.threads);
        threads.stopped = true;
        threads.threads.finish(wait);
    }

    /// Has the thread look at what is wanted; `needed`: there is something for it to do.
    fn wake(&self, needed: bool) {
        let mut threads = lock(&self.threads);
        let _ = threads.wake.try_send(());
        if !needed
            || threads.stopped
            || threads.faults >= MOST_FAULTS
            || self.shared.running.load(Ordering::Acquire)
        {
            return;
        }
        let (wake, woken) = crossbeam_channel::bounded(1);
        threads.wake = wake;
        // Counted as it starts, as it only ends by a fault or for good.
        threads.faults += 1;
        self.shared.running.store(true, Ordering::Release);
        *lock(&self.shared.found) = Found::default();
        let running = Running {
            shared: Arc::clone(&self.shared),
            told: threads.faults > 1,
        };
        let (net, clock) = ((self.net)(), Arc::clone(&self.clock));
        let body = move || {
            let running = running;
            run(&running.shared, &woken, net, &clock);
        };
        // Not started, it drops `running`, which says so.
        let _ = threads.threads.spawn("openlab-find", body);
    }
}

/// However the thread ends, that is known; after a fault it is said, once.
struct Running {
    shared: Arc<Shared>,
    told: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        *lock(&self.shared.found) = (Vec::new(), FindState::Unavailable);
        self.shared.running.store(false, Ordering::Release);
        if !self.told && !lock(&self.shared.wanted).stop {
            log(
                &self.shared.inbox,
                "finding shared shows on the network stopped after a fault",
            );
        }
    }
}

fn log(inbox: &Sender<Inbox>, what: &str) {
    let _ = inbox.send(Inbox::Log {
        level: LogLevel::Warn,
        message: format!("{what}; shows can still be joined by address"),
    });
}

fn run(shared: &Shared, woken: &Receiver<()>, net: Box<dyn Net>, clock: &Clock) {
    let mut worker = Worker::new(net, shared.inbox.clone());
    loop {
        {
            let mut wanted = lock(&shared.wanted);
            let now = clock();
            if wanted.stop {
                drop(wanted);
                return worker.farewell(now);
            }
            if worker.shares.as_ref() != Some(&wanted.sharing) {
                worker.shares = Some(wanted.sharing.clone());
                worker.directory.share(wanted.sharing.clone(), now);
            }
            if let Some(known) = wanted.look.take() {
                worker.directory.look(&known, now);
                if std::mem::take(&mut wanted.again) {
                    worker.look_again(now);
                }
            }
        }
        let next = worker.turn(clock());
        let found = worker.found(clock());
        {
            let mut shown = lock(&shared.found);
            if *shown != found {
                *shown = found;
            }
        }
        let over = match next {
            Next::Turn => woken.try_recv() == Err(TryRecvError::Disconnected),
            Next::Pause => {
                woken.recv_timeout(TURN) == Err(crossbeam_channel::RecvTimeoutError::Disconnected)
            }
            Next::Wait => woken.recv().is_err(),
        };
        if over {
            return;
        }
    }
}

/// What the thread does after a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Turn,
    /// Nothing is read for a moment: too much came, or there is no network.
    Pause,
    /// There is nothing to do until something is wanted.
    Wait,
}

struct Worker {
    net: Box<dyn Net>,
    inbox: Sender<Inbox>,
    directory: Directory,
    /// What it was last told to announce.
    shares: Option<Option<Sharing>>,
    /// The networks listened on; `None`: the socket is closed.
    open: Option<Vec<Local>>,
    look_at: Duration,
    /// When the messages read so far are paid for, at one for [`READ_APART`].
    paid: Duration,
    /// The network failed, which was said, and has not worked since.
    told: bool,
    buffer: Vec<u8>,
}

impl Worker {
    fn new(net: Box<dyn Net>, inbox: Sender<Inbox>) -> Self {
        Self {
            net,
            inbox,
            directory: Directory::default(),
            shares: None,
            open: None,
            look_at: Duration::ZERO,
            paid: Duration::ZERO,
            told: false,
            buffer: vec![0; MAX_PACKET_BYTES],
        }
    }

    fn turn(&mut self, now: Duration) -> Next {
        if self.directory.is_busy() && self.look_at <= now {
            self.follow_network(now);
        }
        for say in self.directory.due(now) {
            self.say(&say);
        }
        if !self.directory.is_busy() {
            self.close();
            self.look_at = Duration::ZERO;
            return Next::Wait;
        }
        if self.open.as_ref().is_none_or(Vec::is_empty) {
            return Next::Pause;
        }
        let mut wait = TURN;
        self.paid = self.paid.max(now);
        while self.paid < now + READ_AT_ONCE {
            match self.net.receive(&mut self.buffer, wait) {
                Ok(Some((length, from))) => {
                    self.told = false;
                    self.paid += READ_APART;
                    if let Some(packet) = self.buffer.get(..length).and_then(read) {
                        self.directory.take(packet, from, now);
                    }
                    wait = Duration::ZERO;
                }
                Ok(None) => {
                    self.told = false;
                    return Next::Turn;
                }
                Err(e) => {
                    self.failed(&e, now);
                    return Next::Pause;
                }
            }
        }
        Next::Pause
    }

    fn found(&self, now: Duration) -> Found {
        let (shows, state) = self.directory.found(now);
        let state = if self.told {
            FindState::Unavailable
        } else {
            state
        };
        (shows, state)
    }

    /// The user wants to know now: asked anew over a socket just opened, which joins the networks'
    /// groups afresh. One that was refused or forgotten by the network works again so.
    fn look_again(&mut self, now: Duration) {
        self.open = None;
        self.look_at = now;
        self.directory.look_again(now);
    }

    /// Everything announced is taken back, now or never.
    fn farewell(&mut self, now: Duration) {
        self.directory.share(None, now);
        for say in self.directory.due(now) {
            self.say(&say);
        }
        self.close();
    }

    fn say(&mut self, say: &Say) {
        for local in self.open.iter().flatten() {
            let to: Ipv4Addr = local.address;
            match say {
                Say::Ask => self.net.send(to, &question()),
                Say::Show(said) => {
                    let message = answer(said, to);
                    self.net.send(to, &message);
                    // The last word on a show: nobody asks for it again if it is lost.
                    if said.life.is_zero() {
                        self.net.send(to, &message);
                    }
                }
            }
        }
    }

    /// Listens on the networks there are now.
    fn follow_network(&mut self, now: Duration) {
        self.look_at = now + LOOK_AT_NETWORK;
        let listening = self.net.locals().and_then(|locals| {
            if self.open.as_ref() != Some(&locals) {
                self.net.listen(&locals)?;
            }
            Ok(locals)
        });
        match listening {
            Ok(locals) => {
                // With a network it works only once something could be received.
                self.told &= !locals.is_empty();
                self.directory.network(&locals, now);
                self.open = Some(locals);
            }
            Err(e) => self.failed(&e, now),
        }
    }

    fn failed(&mut self, error: &std::io::Error, now: Duration) {
        if !std::mem::replace(&mut self.told, true) {
            log(
                &self.inbox,
                &format!("shared shows cannot be found or announced on the network ({error})"),
            );
        }
        self.close();
        self.look_at = now + RETRY;
        self.directory.network(&[], now);
    }

    fn close(&mut self) {
        if self.open.take().is_some() {
            let _ = self.net.listen(&[]);
        }
    }
}
