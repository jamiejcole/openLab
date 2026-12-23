// SPDX-License-Identifier: GPL-3.0-or-later

//! The MIDI thread: lists the machine's MIDI devices, keeps every input open, and sends what MIDI
//! cues send. Device calls never run on the control thread: it hands sends over a bounded queue
//! and hears back through its inbox (device lists, failed sends). Received bytes are read on the
//! device's own thread into a bounded queue of their own, with one inbox wake while any wait, so
//! a flood of input is cut off, counted and reported instead of growing without bound or keeping
//! the control loop from its tick.

use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use openlab_core::protocol::LogLevel;
use openlab_core::{CueId, MidiEvent, parse_midi};

use super::super::DocId;
use super::super::inbox::Inbox;

/// Packets of received MIDI that may wait for the control thread; more are dropped and counted.
/// At a few hundred a second from a fader bank, this is about a second of input.
pub const MAX_MIDI_WAITING: usize = 512;
/// Received messages the control thread acts on in one turn of its loop (a wake or a tick); the
/// rest wait for the next, so a flood never holds back the tick that runs the show. Each is
/// matched against every cue's trigger, so this bounds a turn on a large show; at a turn per
/// 5 ms tick it still takes far more than a fader bank sends.
pub const MIDI_EVENTS_PER_TURN: usize = 64;
/// Messages read from one packet; the rest of a packet holding more are dropped and counted.
pub const MAX_EVENTS_PER_PACKET: usize = 64;
/// Devices listed in each direction; a machine with more has the rest left out (and logged).
pub const MAX_MIDI_DEVICES: usize = 64;
/// Sends that may wait for the MIDI thread; more are refused (the cue warns).
pub const MAX_SENDS_WAITING: usize = 1024;

/// What the MIDI thread tells the control thread.
#[derive(Debug)]
pub enum MidiNews {
    /// The device lists changed (and the first lists, once read).
    Devices {
        inputs: Vec<String>,
        outputs: Vec<String>,
    },
    /// Received packets wait ([`MidiIo::take_input`]); sent once while any wait.
    Input,
    /// A MIDI cue's message did not reach its device.
    SendFailed {
        doc: DocId,
        cue: CueId,
        device: String,
        reason: String,
    },
    /// Something for the log: a device that cannot be opened, lists that cannot be read.
    Note { level: LogLevel, message: String },
}

/// Where the system's MIDI calls are made: the real devices, or (tests) virtual ones.
pub(crate) trait Backend: Send {
    /// The input and output device names, in the system's order.
    fn ports(&mut self) -> Result<(Vec<String>, Vec<String>), String>;
    /// Opens every input named `name`; what it returns closes them when dropped.
    fn open_input(&mut self, name: &str, sink: InputSink) -> Result<Box<dyn Send>, String>;
    fn open_output(&mut self, name: &str) -> Result<Box<dyn OutputPort>, String>;
    /// How often to read the lists; `None`: only when asked (a virtual backend asks itself).
    fn poll_every(&self) -> Option<Duration>;
    /// Names in the last lists whose device changed under the same name since the lists before
    /// (one that left and came back between looks): their open ports are stale.
    fn replaced(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Lets the system's MIDI do its work on this thread (macOS: its run loop), without waiting.
    fn pump(&mut self) {}
    /// How long the thread may wait between [`Self::pump`]s; `None`: no pumping.
    fn pump_every(&self) -> Option<Duration> {
        None
    }
}

/// Asks the MIDI thread to read the lists again; does not keep the thread alive.
#[cfg(feature = "test-support")]
pub(crate) struct Rescanner(Weak<Sender<Job>>);

#[cfg(feature = "test-support")]
impl Rescanner {
    pub(crate) fn rescan(&self) {
        if let Some(jobs) = self.0.upgrade() {
            let _ = jobs.try_send(Job::Rescan);
        }
    }
}

pub(crate) trait OutputPort: Send {
    fn send(&mut self, bytes: &[u8]) -> Result<(), String>;
}

/// Messages read from one packet from `device`; `skipped` were left out of it.
#[derive(Debug)]
pub struct Packet {
    pub device: Arc<str>,
    pub events: Vec<MidiEvent>,
    pub skipped: usize,
}

/// The received packets' queue, shared by every input and the control thread.
#[derive(Clone)]
struct Received {
    queue: Sender<Packet>,
    inbox: Sender<Inbox>,
    /// Set while a wake is on its way or being handled: at most one waits in the inbox.
    woken: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
}

/// Where an input device's bytes go: read into messages on the device's thread and queued for
/// the control thread, or dropped and counted when too many wait.
#[derive(Clone)]
pub struct InputSink {
    device: Arc<str>,
    received: Received,
}

impl InputSink {
    /// One packet of bytes from the device.
    pub fn receive(&self, bytes: &[u8]) {
        let mut events = Vec::new();
        let skipped = parse_midi(bytes, &mut events, MAX_EVENTS_PER_PACKET);
        if events.is_empty() && skipped == 0 {
            return;
        }
        let packet = Packet {
            device: Arc::clone(&self.device),
            events,
            skipped,
        };
        let r = &self.received;
        if r.queue.try_send(packet).is_err() {
            r.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if !r.woken.swap(true, Ordering::AcqRel) {
            // The control loop gone: the engine is stopping, nothing to tell.
            let _ = r.inbox.send(Inbox::Midi(MidiNews::Input));
        }
    }
}

pub(crate) enum Job {
    Send {
        doc: DocId,
        cue: CueId,
        device: String,
        bytes: Vec<u8>,
    },
    Rescan,
}

/// The control thread's handle on the MIDI thread. Dropping it ends the thread (after the job
/// it is on); nothing waits for it.
pub struct MidiIo {
    jobs: Option<Arc<Sender<Job>>>,
    received: Option<Receiver<Packet>>,
    woken: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    sends_waiting: Arc<AtomicUsize>,
}

impl MidiIo {
    /// No MIDI at all (the offline renderer, tests that do not use it): every send is refused
    /// and no device is ever listed.
    pub fn off() -> Self {
        Self {
            jobs: None,
            received: None,
            woken: Arc::default(),
            dropped: Arc::default(),
            sends_waiting: Arc::default(),
        }
    }

    /// Starts the MIDI thread on `backend`, made on that thread (a system MIDI client belongs to
    /// the thread that made it). A thread that cannot start is logged and MIDI is off.
    pub(crate) fn start(
        backend: impl FnOnce() -> Result<Box<dyn Backend>, String> + Send + 'static,
        inbox: Sender<Inbox>,
    ) -> Self {
        let (tx, rx) = crossbeam_channel::bounded(MAX_SENDS_WAITING);
        let (queue, received) = crossbeam_channel::bounded(MAX_MIDI_WAITING);
        let dropped = Arc::new(AtomicU64::new(0));
        let woken = Arc::new(AtomicBool::new(false));
        let sends_waiting = Arc::new(AtomicUsize::new(0));
        let worker = Worker {
            inbox: inbox.clone(),
            received: Received {
                queue,
                inbox: inbox.clone(),
                woken: Arc::clone(&woken),
                dropped: Arc::clone(&dropped),
            },
            sends_waiting: Arc::clone(&sends_waiting),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            listed: None,
            unopened: BTreeMap::new(),
            list_failed: false,
        };
        let started = std::thread::Builder::new()
            .name("openlab-midi".into())
            .spawn(move || match backend() {
                Ok(backend) => worker.run(backend, &rx),
                Err(e) => {
                    let _ = worker.inbox.send(Inbox::Midi(MidiNews::Note {
                        level: LogLevel::Warn,
                        message: format!("MIDI is off: the system's MIDI did not start: {e}"),
                    }));
                }
            });
        if let Err(e) = started {
            let _ = inbox.send(Inbox::Midi(MidiNews::Note {
                level: LogLevel::Warn,
                message: format!("MIDI is off: its thread did not start: {e}"),
            }));
            return Self::off();
        }
        Self {
            jobs: Some(Arc::new(tx)),
            received: Some(received),
            woken,
            dropped,
            sends_waiting,
        }
    }

    /// Received packets, oldest first, until they hold [`MIDI_EVENTS_PER_TURN`] messages (one
    /// packet more than that is never split). Any left wait for the next call.
    pub fn take_input(&self) -> Vec<Packet> {
        let Some(received) = &self.received else {
            return Vec::new();
        };
        // Cleared first: a packet queued from here on wakes the loop again.
        self.woken.store(false, Ordering::Release);
        let mut out = Vec::new();
        let mut events = 0;
        while events < MIDI_EVENTS_PER_TURN {
            let Ok(packet) = received.try_recv() else {
                break;
            };
            events += packet.events.len().max(1);
            out.push(packet);
        }
        out
    }

    /// Received packets waiting.
    pub fn waiting(&self) -> usize {
        self.received.as_ref().map_or(0, Receiver::len)
    }

    /// Whether received packets wait.
    pub fn input_waiting(&self) -> bool {
        self.received.as_ref().is_some_and(|r| !r.is_empty())
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn rescanner(&self) -> Option<Rescanner> {
        self.jobs
            .as_ref()
            .map(|jobs| Rescanner(Arc::downgrade(jobs)))
    }

    /// Hands `bytes` to the MIDI thread for `device`. Never blocks: a full queue or no MIDI
    /// thread is an error to report.
    pub fn send(
        &self,
        doc: DocId,
        cue: CueId,
        device: &str,
        bytes: Vec<u8>,
    ) -> Result<(), &'static str> {
        let Some(jobs) = &self.jobs else {
            return Err("MIDI is off on this machine");
        };
        self.sends_waiting.fetch_add(1, Ordering::AcqRel);
        let job = Job::Send {
            doc,
            cue,
            device: device.to_owned(),
            bytes,
        };
        match jobs.try_send(job) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.sends_waiting.fetch_sub(1, Ordering::AcqRel);
                Err(match e {
                    TrySendError::Full(_) => "too many MIDI messages are waiting to be sent",
                    TrySendError::Disconnected(_) => "the MIDI thread has stopped",
                })
            }
        }
    }

    /// Asks the MIDI thread to read the device lists now.
    pub fn rescan(&self) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.try_send(Job::Rescan);
        }
    }

    /// Received packets dropped because too many waited, since start.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Sends handed over and not yet done (tests wait for 0).
    pub fn busy(&self) -> usize {
        self.sends_waiting.load(Ordering::Acquire)
    }
}

struct Worker {
    inbox: Sender<Inbox>,
    received: Received,
    sends_waiting: Arc<AtomicUsize>,
    inputs: BTreeMap<String, Box<dyn Send>>,
    outputs: BTreeMap<String, Box<dyn OutputPort>>,
    listed: Option<(Vec<String>, Vec<String>)>,
    /// Inputs that could not be opened, and why: told once, tried again at each look.
    unopened: BTreeMap<String, String>,
    list_failed: bool,
}

impl Worker {
    fn run(mut self, mut backend: Box<dyn Backend>, jobs: &Receiver<Job>) {
        self.rescan(backend.as_mut());
        let pump = backend.pump_every();
        let mut next = backend.poll_every().map(|d| Instant::now() + d);
        loop {
            let until_poll = next.map(|at| at.saturating_duration_since(Instant::now()));
            let wait = match (until_poll, pump) {
                (Some(poll), Some(pump)) => Some(poll.min(pump)),
                (wait, None) | (None, wait) => wait,
            };
            let job = match wait {
                Some(wait) => jobs.recv_timeout(wait),
                None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match job {
                Ok(Job::Send {
                    doc,
                    cue,
                    device,
                    bytes,
                }) => {
                    self.send(backend.as_mut(), doc, cue, device, &bytes);
                    self.sends_waiting.fetch_sub(1, Ordering::AcqRel);
                }
                Ok(Job::Rescan) => self.rescan(backend.as_mut()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            backend.pump();
            if let Some(at) = next
                && Instant::now() >= at
            {
                self.rescan(backend.as_mut());
                next = backend.poll_every().map(|d| Instant::now() + d);
            }
        }
    }

    fn note(&self, level: LogLevel, message: String) {
        let _ = self
            .inbox
            .send(Inbox::Midi(MidiNews::Note { level, message }));
    }

    /// Reads the lists; tells the control thread when they changed; closes the inputs that went
    /// and opens the ones that came. An output that went is closed, so it opens afresh when it
    /// comes back; a device replaced between looks is closed and opened afresh at once.
    fn rescan(&mut self, backend: &mut dyn Backend) {
        let (mut inputs, mut outputs) = match backend.ports() {
            Ok(lists) => {
                self.list_failed = false;
                lists
            }
            Err(e) => {
                if !std::mem::replace(&mut self.list_failed, true) {
                    self.note(
                        LogLevel::Warn,
                        format!("the MIDI devices cannot be listed: {e}"),
                    );
                }
                return;
            }
        };
        for name in backend.replaced() {
            self.inputs.remove(&name);
            self.outputs.remove(&name);
        }
        for list in [&mut inputs, &mut outputs] {
            let mut seen = std::collections::BTreeSet::new();
            list.retain(|name| seen.insert(name.clone()));
            list.truncate(MAX_MIDI_DEVICES);
        }
        self.outputs.retain(|name, _| outputs.contains(name));
        self.inputs.retain(|name, _| inputs.contains(name));
        self.unopened.retain(|name, _| inputs.contains(name));
        for name in &inputs {
            if self.inputs.contains_key(name) {
                continue;
            }
            let sink = InputSink {
                device: Arc::from(name.as_str()),
                received: self.received.clone(),
            };
            match backend.open_input(name, sink) {
                Ok(port) => {
                    self.unopened.remove(name);
                    self.inputs.insert(name.clone(), port);
                }
                Err(e) => {
                    if self.unopened.get(name) != Some(&e) {
                        self.note(
                            LogLevel::Warn,
                            format!("MIDI input \"{name}\" cannot be opened: {e}"),
                        );
                        self.unopened.insert(name.clone(), e);
                    }
                }
            }
        }
        let lists = (inputs, outputs);
        if self.listed.as_ref() != Some(&lists) {
            let (inputs, outputs) = lists.clone();
            self.listed = Some(lists);
            let _ = self
                .inbox
                .send(Inbox::Midi(MidiNews::Devices { inputs, outputs }));
        }
    }

    fn send(
        &mut self,
        backend: &mut dyn Backend,
        doc: DocId,
        cue: CueId,
        device: String,
        bytes: &[u8],
    ) {
        let result = match self.outputs.get_mut(&device) {
            Some(port) => port.send(bytes),
            None => backend.open_output(&device).and_then(|mut port| {
                let sent = port.send(bytes);
                self.outputs.insert(device.clone(), port);
                sent
            }),
        };
        if let Err(reason) = result {
            // Opened afresh next time: a port that failed may be stale.
            self.outputs.remove(&device);
            let _ = self.inbox.send(Inbox::Midi(MidiNews::SendFailed {
                doc,
                cue,
                device,
                reason,
            }));
        }
    }
}
