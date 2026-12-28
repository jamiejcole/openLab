// SPDX-License-Identifier: GPL-3.0-or-later

//! Network output (CT-30, PB-10, NFR-07): the sending of Network cues' messages and the
//! look-ups of their hosts. Nothing here blocks the control thread. Each destination has a
//! worker thread with a small bounded queue, so a slow or dead one delays only its own
//! messages; a message that cannot be queued, or fails to send, comes back as a
//! [`NetAnswer::SendFailed`] and becomes a log entry and a warning, never a stall. A message
//! that waited longer than [`MAX_MESSAGE_AGE_MS`] for its destination is dropped, not sent: a
//! lighting cue that arrives seconds late, after the operator has moved on, is worse than none.
//!
//! Host names are looked up (name resolution only, nothing is sent to the host) when a
//! workspace opens or its network patches change; the addresses found are what the sender then
//! uses, so no send waits on the resolver. Whether a name resolves is **not** a cue problem
//! (QLab 5 flags only a missing or incomplete patch and a malformed message): a name that does
//! not resolve is logged once per run of failures, and a send to it resolves the name itself on
//! its worker, where a failure is a `network_send_failed` warning. A failed look-up is
//! repeated every [`RETRY_AFTER`], so a network that was not up yet when the show opened is
//! followed once it is. The retry and the look-up timeout run on sample time, which stands
//! still while the audio device is down, so during an outage a failed name is retried only once
//! audio is back. There is no probing of the destination itself: UDP has no way to know, and
//! QLab does not either.
//!
//! A name that has resolved is looked up again every [`REFRESH_AFTER`] (sample time, through
//! the same slots and limits as retries), so a host whose address changes (a DHCP lease, a
//! console that rebooted) is not sent to at its old address for the rest of the session. A
//! TCP send that fails clears the destination's addresses and asks for a look-up at once. A
//! refresh that fails for a name that resolved before keeps the last-known addresses (one log
//! line per run of failures): a DNS blip must not disturb a working show.
//!
//! Each sender owns a snapshot cache of the addresses, so a replaced sender's old worker never
//! reads the new destination's addresses.
//!
//! Look-up threads are bounded: at most [`MAX_LOOKUPS`] are alive at once, counting those that
//! timed out or whose name was forgotten until they answer, and at most one per (host, port).
//! If hung look-ups fill every slot, [`NetOut::take_limit_note`] says so once; sends to the
//! names waiting for a slot resolve the name themselves. The bound is
//! the engine's: each doc has its own `NetOut` (and send threads), but they count their live
//! look-up threads together ([`LookupThreads`]), and the PB-10 switches are the same for every
//! doc.
//!
//! With output off to one kind of destination, this computer or other devices, the worker decides:
//! only there is the address known, and only then the switches as they are as it sends. What the
//! control thread knows of the addresses is for a cue's mark ([`NetOut::held_back`]).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, TrySendError, bounded};
use openlab_core::protocol::NetworkOutputOverrides;
use openlab_core::{
    CueId, HostKind, NetworkPatch, NetworkPatchId, NetworkProtocol, OscArg, SampleTime,
    check_endpoint,
};
use rosc::{OscMessage, OscType};

use super::{DocId, Inbox};
use crate::net::{OwnAddresses, OwnCopy};
use crate::osc::{encode_message, slip_encode};

/// Messages queued for one destination; one more is refused, and told. One GO may
/// send a desk hundreds at once, faster than a worker thread starts; a worker that keeps up
/// empties them in milliseconds, and one that does not drops them as late
/// ([`MAX_MESSAGE_AGE_MS`]), so a long queue sends none later than a short one.
pub const LINK_QUEUE: usize = 1024;
/// Destinations with a worker thread at once; an idle one (empty queue) is dropped to make room.
pub const MAX_LINKS: usize = 64;
/// Host names followed at once; a show with more than this many named patches has the rest
/// taken to be reachable (no look-up, no problem).
pub const MAX_TRACKED: usize = 256;
/// Host look-up threads alive at once (including ones that timed out or were forgotten).
pub const MAX_LOOKUPS: usize = 8;
/// A failed look-up is repeated after this long (sample time).
pub const RETRY_AFTER: Duration = Duration::from_secs(10);
/// A name that resolved is looked up again after this long (sample time), to follow a host
/// whose address changed.
pub const REFRESH_AFTER: Duration = Duration::from_secs(60);
/// A look-up that has not answered by then counts as failed (its thread is not waited for).
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// A queued message older than this when its turn comes is dropped (milliseconds).
pub const MAX_MESSAGE_AGE_MS: u64 = 1000;
/// TCP connect and write time limit.
pub const TCP_TIMEOUT: Duration = Duration::from_secs(2);

/// What a worker thread tells the control thread.
#[derive(Debug)]
pub enum NetAnswer {
    /// A message could not be delivered.
    SendFailed {
        cue: CueId,
        patch: NetworkPatchId,
        destination: Destination,
        reason: String,
        /// The transport failed (as opposed to a message dropped as late): for TCP this
        /// suggests the cached addresses are stale.
        from_transport: bool,
        /// It was a text or hex message, sent once, not one of an OSC cue that may repeat.
        raw: bool,
    },
    /// Network output to where a message goes is off: it was not sent.
    HeldBack {
        cue: CueId,
        destination: Destination,
        /// It goes to this computer, not to another device.
        local: bool,
        raw: bool,
    },
    /// A host look-up finished.
    Lookup {
        patch: NetworkPatchId,
        ticket: u64,
        result: Result<Vec<SocketAddr>, String>,
    },
}

/// What became of a message handed to [`NetOut::send`].
#[derive(Debug, PartialEq, Eq)]
pub enum SendOutcome {
    /// Queued for its destination's worker.
    Queued,
    /// All network output is disabled (PB-10): nothing was sent.
    Suppressed,
    /// Refused here; the reason is for the log.
    Refused(String),
}

/// The network output switches (PB-10), one for every doc and send thread. Both are in one number,
/// so a change of the two is seen whole.
#[derive(Debug, Default)]
pub struct OutputSwitches(AtomicU8);

impl OutputSwitches {
    const EXTERNAL: u8 = 1;
    const LOCAL: u8 = 2;

    pub fn set(&self, off: NetworkOutputOverrides) {
        let external = if off.external_disabled {
            Self::EXTERNAL
        } else {
            0
        };
        let local = if off.local_disabled { Self::LOCAL } else { 0 };
        self.0.store(external | local, Ordering::SeqCst);
    }

    /// Which are off.
    pub fn off(&self) -> NetworkOutputOverrides {
        let bits = self.0.load(Ordering::SeqCst);
        NetworkOutputOverrides {
            external_disabled: bits & Self::EXTERNAL != 0,
            local_disabled: bits & Self::LOCAL != 0,
        }
    }
}

/// Whether output to `ip` is off, by `off` and what `own` says is this computer.
fn is_held_back(off: NetworkOutputOverrides, own: &OwnCopy, ip: std::net::IpAddr) -> bool {
    if own.holds(ip) {
        off.local_disabled
    } else {
        off.external_disabled
    }
}

struct Job {
    cue: CueId,
    packet: Vec<u8>,
    /// The bytes of a text or hex message: unframed.
    raw: bool,
    queued_ms: u64,
}

type Resolved = Arc<Mutex<Vec<SocketAddr>>>;

struct Link {
    to: Destination,
    tx: Sender<Job>,
    /// This link's own copy of the addresses; the control thread keeps it current while the
    /// link is the patch's current one.
    cache: Resolved,
    /// Messages queued or being handled by the worker (zero: truly idle, not mid-send).
    pending: Arc<AtomicUsize>,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    /// To be started when a look-up slot is free.
    Wanted,
    InFlight {
        ticket: u64,
        since: SampleTime,
    },
    /// Answered or timed out; looked up again at `retry_at` if set.
    Idle {
        retry_at: Option<SampleTime>,
    },
}

struct Lookup {
    host: String,
    port: u16,
    phase: Phase,
    /// When this name's last look-up started; `None` until its first. Free slots go to the
    /// longest-waiting name, so hung look-ups holding most slots cannot starve the rest.
    last_start: Option<SampleTime>,
    /// The addresses the last successful look-up found (empty before one, or after a TCP
    /// failure cleared them).
    known: Vec<SocketAddr>,
    /// A look-up has succeeded for this name: later failures keep `known` and do not break
    /// its cues.
    resolved_once: bool,
    /// The current run of failed refreshes has been logged.
    failing: bool,
}

/// Look-up slots taken in the whole engine, every doc's (at most [`MAX_LOOKUPS`]). A look-up
/// holds its slot until its doc has taken its answer, as within one doc; a closed doc's
/// look-ups hold theirs until their thread ends (they may hang).
#[derive(Clone, Default)]
pub struct LookupThreads(Arc<AtomicUsize>);

impl LookupThreads {
    pub fn alive(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// One look-up's slot, given back exactly once: by its doc when the answer is taken, or, once
/// the doc is gone, by the thread when it ends (whichever of the doc's drop and the thread's
/// end comes second sees the other's flag).
struct Slot {
    count: Arc<AtomicUsize>,
    given_back: AtomicBool,
    ended: AtomicBool,
    orphaned: AtomicBool,
}

impl Slot {
    fn give_back(&self) {
        if !self.given_back.swap(true, Ordering::SeqCst) {
            self.count.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Marks a look-up thread ended (a panic in the resolver included).
struct Ended(Arc<Slot>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::SeqCst);
        if self.0.orphaned.load(Ordering::SeqCst) {
            self.0.give_back();
        }
    }
}

/// The control thread's side of one doc's network output.
pub struct NetOut {
    doc: DocId,
    transport: Arc<dyn Transport>,
    inbox: Sender<Inbox>,
    rate: u64,
    /// Shared with the workers, so turning output off also stops what is queued.
    switches: Arc<OutputSwitches>,
    own: Arc<OwnAddresses>,
    /// Raised by whatever may change what [`NetOut::held_back`] says of a patch.
    changes: u64,
    links: HashMap<NetworkPatchId, Link>,
    /// Senders that were dropped from `links` while a message was queued or being sent (their
    /// worker may be stuck in a resolver or a connect). They keep counting against
    /// [`MAX_LINKS`] until the worker is done, so replacing or evicting never piles up threads.
    retiring: Vec<Arc<AtomicUsize>>,
    lookups: HashMap<NetworkPatchId, Lookup>,
    /// This doc's look-up threads that have not answered yet, by ticket.
    running: HashMap<u64, (String, u16)>,
    /// Every doc's look-up slots taken: the bound on threads.
    alive: LookupThreads,
    /// This doc's slots, by ticket (as `running`).
    slots: HashMap<u64, Arc<Slot>>,
    limit_hit: bool,
    limit_note: bool,
    /// Log lines for the caller ([`NetOut::take_notes`]).
    notes: Vec<String>,
    next_ticket: u64,
    /// Messages queued or being sent; a worker counts one off after it has reported any
    /// failure, so zero means every answer is already in the inbox (the offline driver waits
    /// on it).
    outstanding: Arc<AtomicUsize>,
    /// By cue: when its last send problem was reported, and how many were not since then
    /// ([`NetOut::report`]).
    reported: HashMap<CueId, (SampleTime, u32)>,
}

/// Most cues [`NetOut::report`] remembers; past it the ones not reported in the last second
/// are forgotten (and then every one, which at worst lets one more report through each).
const MAX_REPORTED_CUES: usize = 256;

impl Drop for NetOut {
    /// A closed doc's look-ups in flight keep their slots until their threads end.
    fn drop(&mut self) {
        for slot in self.slots.values() {
            slot.orphaned.store(true, Ordering::SeqCst);
            if slot.ended.load(Ordering::SeqCst) {
                slot.give_back();
            }
        }
    }
}

impl NetOut {
    /// Network output with an override and a look-up bound of its own (unit tests of one).
    #[cfg(test)]
    pub fn new(transport: NetTransport, inbox: Sender<Inbox>, sample_rate: u32) -> Self {
        Self::shared(
            transport,
            inbox,
            sample_rate,
            DocId(0),
            Arc::default(),
            Arc::default(),
            LookupThreads::default(),
        )
    }

    /// Doc `doc`'s network output, under the engine's PB-10 `switches`, by which addresses are
    /// this computer's `own`, and look-up bound `alive`.
    pub fn shared(
        transport: NetTransport,
        inbox: Sender<Inbox>,
        sample_rate: u32,
        doc: DocId,
        switches: Arc<OutputSwitches>,
        own: Arc<OwnAddresses>,
        alive: LookupThreads,
    ) -> Self {
        Self {
            doc,
            transport: transport.0,
            inbox,
            rate: u64::from(sample_rate.max(1)),
            switches,
            own,
            changes: 0,
            links: HashMap::new(),
            retiring: Vec::new(),
            lookups: HashMap::new(),
            running: HashMap::new(),
            alive,
            slots: HashMap::new(),
            limit_hit: false,
            limit_note: false,
            notes: Vec::new(),
            next_ticket: 0,
            outstanding: Arc::new(AtomicUsize::new(0)),
            reported: HashMap::new(),
        }
    }

    /// Whether a send problem of `cue` at `now` is reported: at most one a second per cue, so a
    /// Network cue that sends many messages a second to a dead destination does not flood the
    /// log and the clients. `Some(n)`: report it, and `n` since the last report were not.
    pub fn report(&mut self, cue: CueId, now: SampleTime) -> Option<u32> {
        if let Some((at, skipped)) = self.reported.get_mut(&cue) {
            if now.saturating_sub(*at) < self.rate {
                *skipped = skipped.saturating_add(1);
                return None;
            }
            *at = now;
            return Some(std::mem::take(skipped));
        }
        if self.reported.len() >= MAX_REPORTED_CUES {
            let rate = self.rate;
            self.reported
                .retain(|_, (at, _)| now.saturating_sub(*at) < rate);
            if self.reported.len() >= MAX_REPORTED_CUES {
                self.reported.clear();
            }
        }
        self.reported.insert(cue, (now, 0));
        Some(0)
    }

    /// Look-ups under way plus messages queued or being sent.
    pub fn busy(&self) -> usize {
        self.running.len() + self.outstanding.load(Ordering::SeqCst)
    }

    /// PB-10: whether Network cues send nothing. Runtime state of the engine, never saved.
    pub fn disabled(&self) -> bool {
        self.switches.off().is_all()
    }

    /// Changes whenever [`Self::held_back`] may say something else of a patch.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Whether `off` holds back what is sent to `patch`, as far as its address is known here: an IP
    /// address, or a name that was looked up. The first address counts, as it is the one a message
    /// goes to. A name not looked up yet is held back only with all output off.
    pub fn held_back(
        &self,
        patch: &NetworkPatch,
        off: NetworkOutputOverrides,
        own: &OwnCopy,
    ) -> bool {
        if off.is_all() {
            return true;
        }
        let ip = literal(&patch.host).or_else(|| {
            let known = self.lookups.get(&patch.id)?;
            Some(first_address(&known.known)?.ip())
        });
        ip.is_some_and(|ip| is_held_back(off, own, ip))
    }

    /// True once each time every look-up slot was found taken by hung look-ups (the caller
    /// logs it).
    pub fn take_limit_note(&mut self) -> bool {
        std::mem::take(&mut self.limit_note)
    }

    /// Log lines (warnings) since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn samples(&self, d: Duration) -> SampleTime {
        let secs = d.as_secs().saturating_mul(self.rate);
        secs.saturating_add(u64::from(d.subsec_millis()).saturating_mul(self.rate) / 1000)
    }
}

mod drain;
mod interface;
mod lookup;
mod send;
mod transport;

pub use transport::*;

#[cfg(test)]
mod tests;

/// The OSC packet for a Network cue's message, framed for the protocol: a UDP datagram, or a
/// SLIP frame (OSC 1.1, as QLab's own TCP listener and ours read) for TCP.
pub fn packet(
    address: &str,
    args: &[OscArg],
    protocol: NetworkProtocol,
) -> Result<Vec<u8>, String> {
    let message = OscMessage {
        addr: address.to_owned(),
        args: args
            .iter()
            .map(|a| match a {
                OscArg::Int { value } => OscType::Int(*value),
                OscArg::Float { value } => OscType::Float(*value),
                OscArg::String { value } => OscType::String(value.clone()),
                OscArg::Bool { value } => OscType::Bool(*value),
            })
            .collect(),
    };
    let bytes = encode_message(&message).map_err(|e| e.to_string())?;
    Ok(match protocol {
        NetworkProtocol::Udp => bytes,
        NetworkProtocol::Tcp => slip_encode(&bytes),
    })
}
