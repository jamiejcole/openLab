// SPDX-License-Identifier: GPL-3.0-or-later

//! The OSC listeners: UDP and TCP sockets on the network
//! runtime, feeding the socket-free [`crate::osc::Osc`] layer.
//!
//! One **actor task** owns everything stateful: the `Osc` sessions, the copy of the workspace
//! ([`Mirror`]) and the table of TCP connections. The sockets' tasks only move bytes to it
//! through bounded queues, so a slow or hostile peer is held back (TCP) or dropped (UDP) at its
//! own socket and never delays another peer, the actor or the control thread. The actor reaches
//! the control thread only through the control inbox (an unbounded send, never blocking) and
//! hears back on its own reply channel and the hub's broadcasts ([`super::hub::Tap`]); it never
//! asks the control thread a question it must wait for. What acts on a playhead or the active list goes
//! there as it was asked ([`OscInput::Here`]) and is worked out in its turn.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener as StdListener, UdpSocket as StdUdp};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Sender;
use openlab_core::protocol::{
    ClientMessage, DocId, ErrorCode, LogLevel, Outcome, Request, RequestId, ServerMessage,
    TransportAction, WorkspaceInfo,
};
use openlab_core::{CueId, OscAccess, WorkspaceId, may_only_stop};
use rosc::{OscMessage, OscType};
use socket2::{Domain, Socket, Type};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout};

use super::hub::{Tap, TapSlot};
use super::osc_mirror::{
    Applied, Followed, GoWindows, LatestProgress, Mirror, MirrorShow, PlaylistCurrents, Update,
    UpdateId,
};
use super::own_addresses::OwnAddresses;
use super::refusals::Refusals;
use crate::control::ahead::{CALLED_OFF, CalledOff, NOT_ALLOWED, StopCounts, called_off};
use crate::control::hush::stops_all;
use crate::control::{
    Inbox, OscAnswer, OscJudged, OscLogTicket, OutboundRx, Outgoing, ReplyRx, ReplyTx, Sent,
    reply_channel,
};
use crate::diag::health::Throttle;
use crate::osc::events::{CueEvent, Facts, Happened, Listening, ShowEvent, is_urgent, messages};
use crate::osc::{
    Asking, DocShow, HeavyQueries, Here, INPUT_OFF, Listener, MAX_PACKET_BYTES, OSC_PORT,
    OSC_REPLY_PORT, Osc, OscInput, OscShow, OscStats, Outcome as OscOutcome, OverrideSwitch, Pace,
    Peer, ServerInfo, SlipDecoder, Turn, decode_packet, encode_message, holds_a_stop,
    named_workspaces, parse_text, slip_encode, stops_everything, upper,
};
use openlab_core::protocol::OscTextState;

/// OSC request ids start here, well away from the small numbers clients count up from, and
/// never reach `u64::MAX` (the WebSocket server's own id). The control loop answers each
/// request on the channel it came from, so ids could not clash with a WebSocket client's anyway;
/// the range only keeps logs readable.
const ID_BASE: u64 = 1 << 63;
/// TCP events (data, open, close) waiting for the actor; each connection waits in its own read
/// loop beyond this, which holds that sender back through TCP.
const EVENT_QUEUE: usize = 256;
/// Datagrams waiting for the actor. A queue of their own, taken first (see `next_input`): a TCP peer that floods (it waits, holding its place in line) must not make
/// the datagrams of a console find the queue full.
const UDP_QUEUE: usize = 256;
/// How long an accepted connection waits for the actor to close an idle one when the table is
/// full, before it is refused.
const EVICT_WAIT: Duration = Duration::from_millis(500);
/// Eviction requests waiting for the actor: one for the table plus a few hosts at their cap.
/// More are dropped (the connection that asked is refused after `EVICT_WAIT`).
const EVICT_QUEUE: usize = 8;
/// TCP keepalive on accepted connections: a peer that vanished without a FIN or RST (a console
/// whose Wi-Fi dropped) is noticed after this much silence plus the system's probes (about
/// 10 s apart, 8 to 10 of them), and its connection closed, so it does not hold its slot.
const TCP_KEEPALIVE_TIME: Duration = Duration::from_secs(30);
const TCP_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// Messages of events that are not urgent sent to all listeners together, a second and at once after a
/// quiet time: some tens of milliseconds of sending, which is what input waits for at most.
const ALL_EVENTS_PER_SEC: u64 = 2000;
const ALL_EVENT_BURST: u64 = 4000;
/// Broadcasts waiting for the actor; more marks the copy lagged and it is rebuilt. The actor
/// holds as many again for docs whose copy is not ready (`MAX_HELD_BROADCASTS`), so a lag is
/// certain only past twice this. Public so a test can overflow both whatever their size.
pub const TAP_QUEUE: usize = 1024;
/// Input the actor holds while a doc's copy is not ready (see `Actor::take`), in pieces and in
/// bytes; past either, input waits in the queues above.
/// Public so a test can fill it whatever its size.
pub const MAX_HELD_INPUTS: usize = UDP_QUEUE + EVENT_QUEUE;
const MAX_HELD_INPUT_BYTES: usize = 16 * 1024 * 1024;
/// Bytes of frames (each with its [`HELD_FRAME_COST`]) the actor holds for one TCP connection while a copy is not ready, not
/// counting its largest frame (which may be a whole 1 MiB message); the frames past it are
/// dropped, counted as `inputs_dropped`, and the connection closed. Held input is handled in
/// order once the copy is in, so a peer that floods while it waits would otherwise put every
/// console's datagram behind tens of thousands of its messages.
pub const MAX_HELD_BYTES_PER_PEER: usize = 64 * 1024;
/// What a held frame costs besides its bytes: it is its own allocation (a `Vec` header and the
/// allocator's rounding), so counting payload alone would let 65,536 one-byte frames hold
/// megabytes against a counted 64 KiB. Charged to every frame in the per-connection cap and in
/// the 16 MiB total, so both bounds hold for memory.
pub const HELD_FRAME_COST: usize = 48;
/// Broadcasts the actor holds for docs whose copy is not ready; more is a lag, as a full tap.
const MAX_HELD_BROADCASTS: usize = TAP_QUEUE;
/// Messages waiting to be written to one TCP connection.
const TCP_WRITE_QUEUE: usize = 256;
/// Show-log batches of received messages (`Inbox::OscReceived`, each at most
/// `MAX_RECEIVED_LISTED_PER_CALL` lines) waiting for the control thread. Past it the messages are
/// counted as not logged instead: a flood must not queue work for the control thread faster
/// than it does it.
pub const MAX_OSC_LOG_BATCHES_WAITING: usize = 32;
/// Bytes waiting to be written to one TCP connection, and to all of them together. A reply may
/// be large (a 1 MiB note, `/cueLists`), and a peer that sends queries and does not read must not
/// make us hold gigabytes before the write timeout closes it: past either cap the reply is
/// dropped and counted as `send_failed`.
const MAX_TCP_PENDING_BYTES: usize = 4 * 1024 * 1024;
const MAX_TCP_PENDING_TOTAL: usize = 64 * 1024 * 1024;
/// Bytes read from a TCP connection at a time.
const READ_CHUNK: usize = 4096;
/// Reads thrown away when a TCP connection is closed (4 MiB at most).
const CLOSE_READS: usize = 1024;

/// Where and how the OSC server listens. The defaults are QLab's ports on every interface;
/// tests use port 0 and the loopback address.
#[derive(Clone, Debug)]
pub struct OscConfig {
    /// The local address for both sockets. QLab listens on every interface, so remotes on the
    /// network reach it: set a passcode on a network you do not control.
    pub bind: IpAddr,
    /// UDP and TCP listening port (0: the OS picks one for each).
    pub port: u16,
    /// The UDP port replies and updates go to, on the sender's IP address.
    pub reply_port: u16,
    /// Open TCP connections. Each costs a task, a decoder (its buffer grows with the frame it
    /// holds, up to 1 MiB once the peer may ask, 4 KiB before) and a write queue. 256 lets a
    /// large installation's controllers and scripts connect (QLab took 1000 in the capture); the
    /// worst case of a hostile network is 256 half-sent 1 MiB frames, 256 MiB, from peers that
    /// may ask: with a passcode that needs one that connected. More are closed at accept, with a
    /// (rate-limited) log entry.
    pub max_tcp_connections: usize,
    /// Open TCP connections from one remote host (IP address). At it, the host's next
    /// connection asks the actor to close that same host's longest-idle connection (by the
    /// `tcp_idle_evict` rules: never another host's) and waits `EVICT_WAIT` for its slot; with
    /// none to close it is refused (logged, counted in `tcp_refused`). So one host, even one
    /// whose connections keep alive with `/updates` or a message every minute, cannot hold
    /// every slot and lock out the other consoles, and a console that reconnected many times
    /// over a flaky network is not locked out by its own dead connections.
    pub max_tcp_connections_per_host: usize,
    /// Requests to the control loop that have not been answered. Past it new inputs are dropped
    /// and counted: the actor never blocks, so this (with [`MAX_OSC_LOG_BATCHES_WAITING`] for
    /// the show log's received messages, sent only while a workspace logs OSC input) is what
    /// keeps a UDP flood from piling up in the control inbox. The default is above the 1024
    /// inputs one datagram can make (a wildcard action), so one message is not cut short while
    /// the control loop is keeping up.
    pub max_inflight: usize,
    /// One write to a TCP peer that takes longer than this closes the connection.
    pub write_timeout: Duration,
    /// Test seam: the first this many UDP sends are failed without touching the socket, as an
    /// operating system does for a datagram it cannot send (no portable destination makes the
    /// real call fail on every system). They are counted like any other failed send.
    pub fail_udp_sends: u32,
    /// Test support: the copies fall behind the show for as long as a test says.
    #[cfg(feature = "test-support")]
    pub behind: Arc<Behind>,
    /// A TCP connection that has sent nothing for this long, and has not asked for updates, may
    /// be closed to make room when the table is full (a peer that vanished without a FIN or
    /// RST would otherwise hold its slot for good). Connections that are subscribed to
    /// updates, or listen to events, are never closed for this.
    pub tcp_idle_evict: Duration,
    /// Input (not replies) that waited longer than this for the actor, because the copy of the
    /// workspace was not ready or the actor was behind, is dropped and counted: a console
    /// mashing GO while the engine starts must not have every press replayed at once.
    pub max_input_age: Duration,
    /// An identical message from the same peer within this long of the previous one is dropped
    /// (QLab does: about 100 ms; zero drops nothing).
    pub duplicate_window: Duration,
    /// The Override Controls switches that are off, as the control loop publishes them
    /// ([`crate::osc::OverrideSwitch::bit`]); every listener made from this config shares it.
    pub overrides_off: Arc<AtomicU16>,
    /// The peers of every listener that ask for events.
    pub listeners: Arc<Listeners>,
    /// Until when double-GO protection takes no GO, as the control loop publishes it.
    pub go_windows: Arc<GoWindows>,
    /// The cue each playlist is on, as the control loop publishes it.
    pub playlist_currents: Arc<PlaylistCurrents>,
    /// This computer's addresses, which [`OscServer::start`] keeps up to date.
    pub own_addresses: Arc<OwnAddresses>,
    /// The stops of everything so far, those of the listeners noted as they are sent.
    pub stops: Arc<StopCounts>,
    /// The window in milliseconds, shared by every listener of the server so a change (the
    /// duplicate-message preference) reaches the running ones. A listener starts with
    /// `duplicate_window` and follows this from the first change to it.
    pub window_ms: Arc<AtomicU64>,
    /// Serves only these workspaces: the listener of a port workspaces set for themselves. Its
    /// un-prefixed messages reach each of them (QLab: every workspace listening on a port acts on
    /// a message to it), and it lists no other (`None`: the app-wide listener, which serves every
    /// open workspace). Shared with the server, which changes it in place as workspaces join or
    /// leave the port (see [`Running::relist`]).
    pub only_workspaces: Option<Arc<Members>>,
    /// Refused connections are logged at most this often, with a count.
    pub refusal_log_interval: Duration,
    /// Dropped or malformed input is logged (once, with counts) this often, if there was any.
    pub stats_log_interval: Duration,
    /// The UDP port that takes plain text lines as OSC messages; `None`: none. One that cannot
    /// be bound leaves the OSC port serving, with the reason in [`Running::text_error`].
    pub text_port: Option<u16>,
    /// Whether the listener opens `port` for OSC (UDP and TCP). Off for a workspace that has a
    /// plain-text port of its own and the app-wide OSC port: its listener has the plain-text
    /// socket alone (and answers nothing read there).
    pub serve_osc: bool,
}

impl Default for OscConfig {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: OSC_PORT,
            reply_port: OSC_REPLY_PORT,
            max_tcp_connections: 256,
            max_tcp_connections_per_host: 16,
            max_inflight: 2048,
            write_timeout: Duration::from_secs(10),
            fail_udp_sends: 0,
            #[cfg(feature = "test-support")]
            behind: Arc::default(),
            tcp_idle_evict: Duration::from_secs(60),
            max_input_age: Duration::from_secs(2),
            duplicate_window: crate::osc::DUPLICATE_WINDOW,
            overrides_off: Arc::default(),
            listeners: Arc::default(),
            go_windows: Arc::default(),
            playlist_currents: Arc::default(),
            own_addresses: Arc::default(),
            stops: Arc::default(),
            window_ms: Arc::new(AtomicU64::new(
                u64::try_from(crate::osc::DUPLICATE_WINDOW.as_millis()).unwrap_or(100),
            )),
            only_workspaces: None,
            refusal_log_interval: Duration::from_secs(10),
            stats_log_interval: Duration::from_secs(10),
            text_port: None,
            serve_osc: true,
        }
    }
}

/// Whether any peer listens to events, for the control loop to know without asking; and how many
/// events never reached the listeners' side.
#[derive(Debug, Default)]
pub struct Listeners {
    peers: AtomicUsize,
    left_out: AtomicU64,
}

impl Listeners {
    pub fn any(&self) -> bool {
        self.peers.load(Ordering::Acquire) > 0
    }

    pub fn leave_out(&self, events: u64) {
        self.left_out.fetch_add(events, Ordering::Relaxed);
    }
}

/// One listener's part of [`Listeners::peers`], taken back when it goes.
struct Counted {
    all: Arc<Listeners>,
    peers: usize,
}

impl Counted {
    fn set(&mut self, peers: usize) {
        // Added first, so that nobody sees none in between.
        self.all.peers.fetch_add(peers, Ordering::AcqRel);
        self.all.peers.fetch_sub(self.peers, Ordering::AcqRel);
        self.peers = peers;
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.set(0);
    }
}

/// Test support: while `on`, a listener takes no broadcast, and its input comes as while it follows a
/// long line of them.
#[cfg(feature = "test-support")]
#[derive(Debug, Default)]
pub struct Behind {
    pub on: AtomicBool,
    /// How many inputs were taken by the last look at them while `on`.
    pub inputs: AtomicU64,
}

/// The workspaces a listener of a port workspaces set for themselves serves. The server changes
/// it in place when a workspace joins or leaves the port, so the sockets, the TCP peers and the
/// `/connect` sessions of the workspaces that stay are kept; the actor reads it each time it
/// decides which docs it serves.
#[derive(Debug, Default)]
pub struct Members(Mutex<Vec<WorkspaceId>>);

impl Members {
    pub fn new(ids: Vec<WorkspaceId>) -> Self {
        Self(Mutex::new(ids))
    }

    pub fn contains(&self, workspace: WorkspaceId) -> bool {
        crate::lock(&self.0).contains(&workspace)
    }

    fn get(&self) -> Vec<WorkspaceId> {
        crate::lock(&self.0).clone()
    }

    fn set(&self, ids: Vec<WorkspaceId>) {
        *crate::lock(&self.0) = ids;
    }
}

/// The ports the OSC sockets are bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OscPorts {
    pub udp: u16,
    pub tcp: u16,
}

/// Counters of the listeners and the OSC layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OscListenerStats {
    pub osc: OscStats,
    /// Datagrams dropped because the actor was behind.
    pub udp_dropped: u64,
    /// TCP connections closed at accept for want of a free slot.
    pub tcp_refused: u64,
    /// Accepted messages not sent to the control loop (too many unanswered).
    pub inputs_dropped: u64,
    /// Replies and updates not sent: a full socket buffer or write queue.
    pub send_failed: u64,
    /// Inputs the control loop answered with an error.
    pub control_refused: u64,
    /// Received messages left out of the show log while a workspace logs OSC input: the
    /// control thread had [`MAX_OSC_LOG_BATCHES_WAITING`] batches still to take.
    pub received_not_logged: u64,
    /// Messages of events that were not sent to a peer that listens: it had had as many as it may.
    pub events_left_out: u64,
    /// Open TCP connections.
    pub tcp_connections: usize,
    /// Bytes of replies and updates queued for TCP connections and not yet written.
    pub tcp_pending_bytes: usize,
    /// Input waiting for a doc's copy (taken from the queues, not handled yet).
    pub held_inputs: usize,
    /// The bytes of that input.
    pub held_input_bytes: usize,
}

#[derive(Default)]
struct Shared {
    stats: Mutex<OscListenerStats>,
    udp_dropped: AtomicU64,
    tcp_refused: AtomicU64,
    /// Bytes queued for every TCP connection and not yet written.
    pending_total: Arc<AtomicUsize>,
    /// The addresses the open workspaces gave their panics and resets (Controls, OSC).
    custom_stops: Mutex<Vec<String>>,
}

/// The running OSC server, as seen from outside.
pub struct Running {
    /// The OSC ports (both 0 on a listener with the plain-text port alone).
    pub ports: OscPorts,
    /// The plain-text port it reads, if it has one.
    pub text_port: Option<u16>,
    /// Why the plain-text port it was given could not be opened.
    pub text_error: Option<String>,
    stats: Arc<Shared>,
    /// The queues no socket task feeds on this listener, kept open: the actor stops when its
    /// input queues close.
    _idle: Vec<mpsc::Sender<Event>>,
    /// The actor's rebuild flag and its wake, as the tap has them.
    lagged: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl Running {
    /// Makes the actor ask for the list of open docs again and rebuild its copies, as after a
    /// tap that overflowed: after a change of [`OscConfig::only_workspaces`] it drops the docs
    /// of workspaces that left (their sessions end) and takes in the ones that joined. Input
    /// that may reach a doc waits meanwhile, so none is handled by the old list.
    fn relist(&self) {
        self.lagged.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    pub fn stats(&self) -> OscListenerStats {
        let mut stats = *crate::lock(&self.stats.stats);
        stats.udp_dropped = self.stats.udp_dropped.load(Ordering::Relaxed);
        stats.tcp_refused = self.stats.tcp_refused.load(Ordering::Relaxed);
        stats.tcp_pending_bytes = self.stats.pending_total.load(Ordering::Relaxed);
        stats
    }
}

/// The bound, not yet running sockets.
pub struct Bound {
    udp: Option<StdUdp>,
    tcp: Option<StdListener>,
    ports: OscPorts,
    text: Option<StdUdp>,
    text_error: Option<String>,
}

/// Buffer size asked for on the UDP socket. A datagram may be up to 65507 bytes, and macOS
/// refuses (`EMSGSIZE`) one larger than the send buffer, whose default there is 9216
/// (`net.inet.udp.maxdgram`); on Windows a receive buffer that is too small truncates one. The
/// kernel may grant less, or double it.
const UDP_BUFFER: usize = 1 << 20;

/// Binds the UDP socket with buffers big enough for the largest reply. Failing to set them is not
/// an error: the socket still works, only large replies might not.
fn bind_udp(addr: SocketAddr) -> io::Result<StdUdp> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, None)?;
    let _ = socket.set_send_buffer_size(UDP_BUFFER);
    let _ = socket.set_recv_buffer_size(UDP_BUFFER);
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

/// Binds the OSC sockets and the plain-text one. Done before the tasks start so the caller knows
/// whether OSC is up. A plain-text port that cannot be bound beside an OSC port leaves the OSC
/// port up (`text_error` says why); on a listener with the plain-text port alone it is the error.
pub fn bind(config: &OscConfig) -> Result<Bound, String> {
    let (udp, tcp, ports) = if config.serve_osc {
        let addr = SocketAddr::new(config.bind, config.port);
        let failed = |e: io::Error| {
            format!(
                "could not listen on {}:{}: {}",
                config.bind,
                config.port,
                bind_failure(&e, cfg!(windows))
            )
        };
        let udp = bind_udp(addr).map_err(failed)?;
        let tcp = StdListener::bind(addr).map_err(failed)?;
        udp.set_nonblocking(true).map_err(failed)?;
        tcp.set_nonblocking(true).map_err(failed)?;
        let ports = OscPorts {
            udp: udp.local_addr().map_err(failed)?.port(),
            tcp: tcp.local_addr().map_err(failed)?.port(),
        };
        (Some(udp), Some(tcp), ports)
    } else {
        (None, None, OscPorts { udp: 0, tcp: 0 })
    };
    let (text, text_error) = match config.text_port {
        Some(port) => match bind_text(config, port) {
            Ok(socket) => (Some(socket), None),
            Err(why) if udp.is_none() => return Err(why),
            Err(why) => (None, Some(why)),
        },
        None => (None, None),
    };
    if udp.is_none() && text.is_none() {
        return Err("there is no port to listen on".into());
    }
    Ok(Bound {
        udp,
        tcp,
        ports,
        text,
        text_error,
    })
}

/// Starts the tasks on `runtime`. `inbox` is the control inbox. The [`Tap`] goes to the hub's
/// fan-out task. `None` (and a log entry): the sockets could not be registered, OSC is off.
pub fn start(
    runtime: &tokio::runtime::Runtime,
    bound: Bound,
    config: OscConfig,
    inbox: Sender<Inbox>,
) -> Option<(Running, Tap)> {
    let shared = Arc::new(Shared::default());
    let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
    let (udp_tx, udp_rx) = mpsc::channel(UDP_QUEUE);
    let (evict_tx, evict_rx) = mpsc::channel(EVICT_QUEUE);
    let (tap_tx, tap_rx) = mpsc::channel(TAP_QUEUE);
    let lagged = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Notify::new());
    let progress = Arc::new(LatestProgress::default());
    let tap = Tap {
        progress: progress.clone(),
        tx: tap_tx,
        listeners: Arc::clone(&config.listeners),
        lagged: lagged.clone(),
        wake: wake.clone(),
    };
    let relist = (lagged.clone(), wake.clone());
    let ports = bound.ports;
    let (reply_tx, reply_rx) = reply_channel();
    let log_interval = config.refusal_log_interval;
    let config = Arc::new(config);
    let pending_total = shared.pending_total.clone();

    let (udp, tcp, text) = {
        // `from_std` needs the runtime's context.
        let _guard = runtime.enter();
        (
            bound.udp.map(UdpSocket::from_std).transpose(),
            bound.tcp.map(TcpListener::from_std).transpose(),
            bound.text.map(UdpSocket::from_std).transpose(),
        )
    };
    let registered = match (udp, tcp, text) {
        (Ok(udp), Ok(tcp), Ok(text)) => {
            let (udp, text) = (udp.map(Arc::new), text.map(Arc::new));
            // Replies and updates leave from the OSC socket, or from the plain-text one on a
            // listener that has no OSC port (plain text itself is never answered).
            udp.clone()
                .or_else(|| text.clone())
                .map(|out| (udp, tcp, text, out))
        }
        _ => None,
    };
    let Some((udp, tcp, text, out)) = registered else {
        let _ = inbox.send(Inbox::Log {
            level: LogLevel::Warn,
            message: "OSC server could not register its sockets and is off".into(),
        });
        return None;
    };
    let text_port = text
        .as_ref()
        .and_then(|t| t.local_addr().ok())
        .map(|a| a.port());

    let mut osc = Osc::with_info(ServerInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        port: if udp.is_some() {
            ports.udp
        } else {
            text_port.unwrap_or(0)
        },
        reply_port: config.reply_port,
    });
    osc.set_heavy_queries(HeavyQueries::Waiting);
    osc.set_duplicate_window(config.duplicate_window);
    let actor = Actor {
        osc,
        docs: Vec::new(),
        listeners: Counted {
            all: Arc::clone(&config.listeners),
            peers: 0,
        },
        events_pace: Pace::full(Duration::ZERO, ALL_EVENT_BURST),
        events_told: 0,
        left_out: Throttle::default(),
        listed: false,
        pending_total: pending_total.clone(),
        shared: shared.clone(),
        config: config.clone(),
        inbox: inbox.clone(),
        udp: out,
        tcp: HashMap::new(),
        reply_tx,
        counter: 0,
        waits: HashMap::new(),
        window_seen: config.window_ms.load(Ordering::Relaxed),
        held: None,
        lagged: false,
        held_input: VecDeque::new(),
        held_input_bytes: 0,
        progress,
        cut: HashSet::new(),
        closing: HashSet::new(),
        held_tap: VecDeque::new(),
        release_due: false,
        arrived: VecDeque::new(),
        arrived_bytes: 0,
        arrived_datagrams: 0,
        taken: Taken::default(),
        hushed_here: Arc::default(),
        answered: true,
        inputs: 0,
        stopped_at: HashMap::new(),
        own_stops: BTreeMap::new(),
        called_off: Throttle::default(),
        inflight: HashMap::new(),
        words: HashSet::new(),
        reads: HashSet::new(),
        done: VecDeque::new(),
        overrides_waiting: Vec::new(),
        fail_udp_sends: config.fail_udp_sends,
        start: Instant::now(),
        listener: OscListenerStats::default(),
        reported: Problems::default(),
        log_waiting: Arc::new(AtomicUsize::new(0)),
    };
    runtime.spawn(actor.run(
        Queues {
            events: events_rx,
            udp: udp_rx,
            evict: evict_rx,
            tap: tap_rx,
            replies: reply_rx,
        },
        lagged,
        wake,
    ));
    let mut idle = Vec::new();
    if let Some(text) = text {
        runtime.spawn(text_loop(
            text,
            udp_tx.clone(),
            inbox.clone(),
            log_interval,
            shared.clone(),
        ));
    }
    if let Some(udp) = udp {
        runtime.spawn(udp_loop(udp, udp_tx, shared.clone()));
    } else {
        idle.push(udp_tx);
    }
    if let Some(tcp) = tcp {
        runtime.spawn(accept_loop(
            tcp,
            events_tx,
            evict_tx,
            config,
            inbox,
            shared.clone(),
            pending_total,
        ));
    } else {
        idle.push(events_tx);
    }
    let running = Running {
        ports,
        text_port,
        text_error: bound.text_error,
        stats: shared,
        _idle: idle,
        lagged: relist.0,
        wake: relist.1,
    };
    Some((running, tap))
}

/// Reads plain text datagrams and puts each, as the OSC datagram it spells, on the queue the OSC
/// UDP socket feeds: from there it is the same message as one sent to the OSC port. What is not
/// a line is ignored and counted, and logged (the reason, never the text: it may carry a
/// passcode) at most once per `interval`.
async fn text_loop(
    socket: Arc<UdpSocket>,
    events: mpsc::Sender<Event>,
    inbox: Sender<Inbox>,
    interval: Duration,
    shared: Arc<Shared>,
) {
    let mut buf = vec![0u8; MAX_PACKET_BYTES + 1];
    let mut ignored = IgnoredLog::new(interval);
    loop {
        let due = ignored.due();
        let received = tokio::select! {
            () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                ignored.flush(&inbox);
                continue;
            }
            received = socket.recv_from(&mut buf) => received,
        };
        match received {
            Ok((len, from)) => {
                let line = buf.get(..len).unwrap_or_default();
                let bytes = parse_text(line)
                    .map_err(|e| e.describe())
                    .and_then(|m| encode_message(&m).map_err(|_| "a message that cannot be sent"));
                match bytes {
                    Ok(bytes) => {
                        let event = Event::Datagram {
                            ip: from.ip(),
                            bytes,
                            at: Instant::now(),
                            text: true,
                        };
                        match queue_datagram(&events, event, &shared).await {
                            Ok(true) => {}
                            // The actor is behind: dropped as an OSC datagram would be.
                            Ok(false) => ignored.ignored("the OSC queue was full", &inbox),
                            Err(_) => return,
                        }
                    }
                    Err(why) => ignored.ignored(why, &inbox),
                }
            }
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Counts the datagrams the plain-text port ignored and logs them at most once per interval.
struct IgnoredLog {
    interval: Duration,
    count: u64,
    last_reason: &'static str,
    last_log: Option<Instant>,
}

impl IgnoredLog {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            count: 0,
            last_reason: "",
            last_log: None,
        }
    }

    fn ignored(&mut self, reason: &'static str, inbox: &Sender<Inbox>) {
        self.count += 1;
        self.last_reason = reason;
        if self.due().is_some_and(|t| t <= Instant::now()) {
            self.flush(inbox);
        }
    }

    fn due(&self) -> Option<Instant> {
        if self.count == 0 {
            return None;
        }
        Some(
            self.last_log
                .map_or_else(Instant::now, |t| t + self.interval),
        )
    }

    fn flush(&mut self, inbox: &Sender<Inbox>) {
        if self.count == 0 {
            return;
        }
        let _ = inbox.send(Inbox::Log {
            level: LogLevel::Warn,
            message: format!(
                "OSC plain-text port ignored {} datagram(s); the last was {}",
                self.count, self.last_reason
            ),
        });
        self.count = 0;
        self.last_log = Some(Instant::now());
    }
}

enum Event {
    Datagram {
        ip: IpAddr,
        bytes: Vec<u8>,
        at: Instant,
        /// Read from the plain-text port: acted on as the OSC datagram, never answered (QLab sends
        /// no replies to plain text).
        text: bool,
    },
    TcpOpen {
        conn: u64,
        ip: IpAddr,
        out: mpsc::Sender<Vec<u8>>,
        /// Bytes queued in `out` and not yet written.
        pending: Arc<AtomicUsize>,
        /// Closes the connection.
        close: Arc<Notify>,
    },
    TcpData {
        conn: u64,
        bytes: Vec<u8>,
        at: Instant,
    },
    /// The frames the actor decoded from one `TcpData` (never queued).
    TcpFrames {
        conn: u64,
        frames: Vec<Vec<u8>>,
        at: Instant,
    },
    TcpClosed {
        conn: u64,
        /// The peer ended its side and may still read: the queries it sent before are answered
        /// first.
        half: bool,
    },
}

/// Datagrams taken in a row before a TCP event gets a turn.
const MAX_UDP_STREAK: u32 = 32;

/// The next event from either queue. Datagrams go first: a TCP event is much more work (a
/// 4 KiB read can hold a hundred messages), so taking the queues in turn left an operator's
/// datagram waiting behind a whole read of a flooding peer's frames, long enough under load
/// for it to age out. After [`MAX_UDP_STREAK`] datagrams in a row the queues are taken at
/// random, so a flood of datagrams (bounded: the queue is 256 and rate-limited by the
/// kernel's buffer) cannot starve TCP peers. `None`: a queue closed.
async fn next_input(
    udp: &mut mpsc::Receiver<Event>,
    tcp: &mut mpsc::Receiver<Event>,
    streak: &mut u32,
) -> Option<Event> {
    if *streak < MAX_UDP_STREAK
        && let Ok(event) = udp.try_recv()
    {
        *streak += 1;
        return Some(event);
    }
    *streak = 0;
    tokio::select! {
        event = udp.recv() => event,
        event = tcp.recv() => event,
    }
}

/// Puts a datagram on the actor's queue. With the queue full it is dropped (`false`), unless a message
/// of it stops cues: that one waits its turn, whatever floods the port, behind what came before it. The
/// socket is not read meanwhile, so the system's buffer is what can still lose one.
async fn queue_datagram(
    events: &mpsc::Sender<Event>,
    event: Event,
    shared: &Shared,
) -> Result<bool, mpsc::error::SendError<Event>> {
    let event = match events.try_send(event) {
        Ok(()) => return Ok(true),
        Err(mpsc::error::TrySendError::Closed(event)) => return Err(mpsc::error::SendError(event)),
        Err(mpsc::error::TrySendError::Full(event)) => event,
    };
    let stops = matches!(&event, Event::Datagram { bytes, .. }
        if holds_a_stop(bytes, &crate::lock(&shared.custom_stops)));
    if !stops {
        return Ok(false);
    }
    events.send(event).await.map(|()| true)
}

async fn udp_loop(socket: Arc<UdpSocket>, events: mpsc::Sender<Event>, shared: Arc<Shared>) {
    let mut buf = vec![0u8; MAX_PACKET_BYTES + 1];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((len, from)) => {
                let bytes = buf.get(..len).unwrap_or_default().to_vec();
                let event = Event::Datagram {
                    ip: from.ip(),
                    bytes,
                    at: Instant::now(),
                    text: false,
                };
                match queue_datagram(&events, event, &shared).await {
                    Ok(true) => {}
                    Ok(false) => {
                        shared.udp_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => return,
                }
            }
            // Windows reports an ICMP "port unreachable" for an earlier reply as a receive
            // error (ConnectionReset): nothing is wrong with the socket. Any other error may
            // repeat at once: do not spin.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn accept_loop(
    listener: TcpListener,
    events: mpsc::Sender<Event>,
    evict: mpsc::Sender<Option<IpAddr>>,
    config: Arc<OscConfig>,
    inbox: Sender<Inbox>,
    shared: Arc<Shared>,
    pending_total: Arc<AtomicUsize>,
) {
    let slots = Arc::new(Semaphore::new(
        config.max_tcp_connections.min(Semaphore::MAX_PERMITS),
    ));
    let hosts = Arc::new(HostSlots::default());
    let mut refusals = Refusals::new("OSC server", config.refusal_log_interval);
    // Refusals decided in a host's waiting task, logged here with the rest.
    let (refused_tx, mut refused_rx) = mpsc::unbounded_channel::<String>();
    let next_conn = Arc::new(AtomicU64::new(0));
    loop {
        let due = refusals.due();
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            Some(reason) = refused_rx.recv() => {
                refusals.refused(&inbox, reason);
                continue;
            }
            // The last refusals of a burst are logged even if no connection follows.
            () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                refusals.flush(&inbox);
                continue;
            }
        };
        let Ok((stream, from)) = accepted else {
            // A transient accept failure (descriptor exhaustion): do not spin.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        keep_alive(&stream);
        let admit = Admit {
            events: events.clone(),
            config: Arc::clone(&config),
            pending_total: Arc::clone(&pending_total),
            next_conn: Arc::clone(&next_conn),
        };
        // The host's own cap first.
        let ip = from.ip().to_canonical();
        let max = config.max_tcp_connections_per_host;
        let Some(host_slot) = hosts.try_take(ip, max) else {
            // At its cap: the actor may close one of this host's own idle connections (one it
            // left behind when its network dropped). That wait runs in a task of its own, so
            // a host that keeps its connections busy cannot slow the accept loop for others,
            // and one at a time per host.
            let Some(waiting) = hosts.start_waiting(ip) else {
                refusals.refused(&inbox, host_refusal(max, ip));
                shared.tcp_refused.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let (hosts, slots, evict, refused, shared) = (
                Arc::clone(&hosts),
                Arc::clone(&slots),
                evict.clone(),
                refused_tx.clone(),
                Arc::clone(&shared),
            );
            // Counted before the stream is closed, so a peer that sees the close sees the count.
            let refuse = move |reason: String| {
                shared.tcp_refused.fetch_add(1, Ordering::Relaxed);
                let _ = refused.send(reason);
            };
            tokio::spawn(async move {
                let _ = evict.try_send(Some(ip));
                let host_slot = hosts.take_waiting(ip, max, EVICT_WAIT).await;
                drop(waiting);
                let Some(host_slot) = host_slot else {
                    refuse(host_refusal(max, ip));
                    return;
                };
                match table_slot(&slots, &evict).await {
                    Some(slot) => admit.serve(stream, from.ip(), slot, host_slot).await,
                    None => refuse("connection limit reached".to_owned()),
                }
            });
            continue;
        };
        let Some(slot) = table_slot(&slots, &evict).await else {
            shared.tcp_refused.fetch_add(1, Ordering::Relaxed);
            refusals.refused(&inbox, "connection limit reached");
            continue;
        };
        tokio::spawn(admit.serve(stream, from.ip(), slot, host_slot));
    }
}

fn host_refusal(max: usize, ip: IpAddr) -> String {
    format!("per-host connection limit ({max}) reached by {ip}")
}

/// Asks the system to probe a silent peer (`TCP_KEEPALIVE_TIME`): one that vanished is then
/// closed like one that reset. Best effort: without it such a peer holds its slot until an
/// eviction closes it.
fn keep_alive(stream: &TcpStream) {
    let params = socket2::TcpKeepalive::new()
        .with_time(TCP_KEEPALIVE_TIME)
        .with_interval(TCP_KEEPALIVE_INTERVAL);
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&params);
}

/// One of the table's `max_tcp_connections`. Full: the actor may close an idle connection (a
/// vanished peer); waits `EVICT_WAIT` for the slot. The request is its own signal, not the
/// event queue: that one may be full (a flood) or unread (a snapshot is out), and this must
/// not wait on it.
async fn table_slot(
    slots: &Arc<Semaphore>,
    evict: &mpsc::Sender<Option<IpAddr>>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    if let Ok(slot) = Arc::clone(slots).try_acquire_owned() {
        return Some(slot);
    }
    let _ = evict.try_send(None);
    match timeout(EVICT_WAIT, Arc::clone(slots).acquire_owned()).await {
        Ok(Ok(slot)) => Some(slot),
        _ => None,
    }
}

/// What serving an admitted connection needs.
struct Admit {
    events: mpsc::Sender<Event>,
    config: Arc<OscConfig>,
    pending_total: Arc<AtomicUsize>,
    next_conn: Arc<AtomicU64>,
}

impl Admit {
    async fn serve(
        self,
        stream: TcpStream,
        ip: IpAddr,
        slot: tokio::sync::OwnedSemaphorePermit,
        host_slot: HostSlot,
    ) {
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        tcp_connection(
            stream,
            ip,
            conn,
            self.events,
            self.config.write_timeout,
            self.pending_total,
        )
        .await;
        drop(slot);
        drop(host_slot);
    }
}

/// Open TCP connections per remote host, for `max_tcp_connections_per_host`.
#[derive(Default)]
struct HostSlots {
    open: Mutex<HashMap<IpAddr, usize>>,
    /// Hosts with a connection waiting for one of their slots (at most one each).
    waiting: Mutex<HashSet<IpAddr>>,
    /// Rung when a slot is given back.
    freed: Notify,
}

impl HostSlots {
    /// One of `ip`'s `max` slots, or `None` if it holds them all. The slot is given back when
    /// the returned guard is dropped.
    fn try_take(self: &Arc<Self>, ip: IpAddr, max: usize) -> Option<HostSlot> {
        let mut open = crate::lock(&self.open);
        let n = open.entry(ip).or_insert(0);
        if *n >= max {
            if *n == 0 {
                open.remove(&ip);
            }
            return None;
        }
        *n += 1;
        Some(HostSlot {
            hosts: self.clone(),
            ip,
        })
    }

    /// Marks `ip` as having a connection waiting for its slot; `None` if one already is.
    fn start_waiting(self: &Arc<Self>, ip: IpAddr) -> Option<Waiting> {
        let mut waiting = crate::lock(&self.waiting);
        waiting.insert(ip).then(|| Waiting {
            hosts: self.clone(),
            ip,
        })
    }

    /// [`try_take`](Self::try_take), waiting up to `wait` for one of `ip`'s slots to be given
    /// back.
    async fn take_waiting(
        self: &Arc<Self>,
        ip: IpAddr,
        max: usize,
        wait: Duration,
    ) -> Option<HostSlot> {
        let deadline = Instant::now() + wait;
        loop {
            // Registered before the check, so a slot given back in between is not missed.
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if let Some(slot) = self.try_take(ip, max) {
                return Some(slot);
            }
            if tokio::time::timeout_at(deadline, freed).await.is_err() {
                return self.try_take(ip, max);
            }
        }
    }
}

/// A host's waiting connection; dropping it lets the host's next one wait.
struct Waiting {
    hosts: Arc<HostSlots>,
    ip: IpAddr,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waiting = crate::lock(&self.hosts.waiting);
        waiting.remove(&self.ip);
    }
}

struct HostSlot {
    hosts: Arc<HostSlots>,
    ip: IpAddr,
}

impl Drop for HostSlot {
    fn drop(&mut self) {
        let mut open = crate::lock(&self.hosts.open);
        if let Some(n) = open.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&self.ip);
            }
        }
        drop(open);
        self.hosts.freed.notify_waiters();
    }
}

async fn tcp_connection(
    stream: TcpStream,
    ip: IpAddr,
    conn: u64,
    events: mpsc::Sender<Event>,
    write_timeout: Duration,
    pending_total: Arc<AtomicUsize>,
) {
    let _ = stream.set_nodelay(true);
    let stream = Arc::new(stream);
    let (out, out_rx) = mpsc::channel(TCP_WRITE_QUEUE);
    // Rung by the writer when the peer stops reading, and by the actor to close the connection.
    let dead = Arc::new(Notify::new());
    let pending = Arc::new(AtomicUsize::new(0));
    let open = Event::TcpOpen {
        conn,
        ip,
        out,
        pending: pending.clone(),
        close: dead.clone(),
    };
    if events.send(open).await.is_err() {
        return;
    }
    let writer = tokio::spawn(tcp_writer(
        stream.clone(),
        out_rx,
        write_timeout,
        dead.clone(),
        [pending, pending_total],
    ));
    let mut buf = vec![0u8; READ_CHUNK];
    let mut half = false;
    loop {
        tokio::select! {
            () = dead.notified() => break,
            readable = stream.readable() => {
                if readable.is_err() {
                    break;
                }
                match stream.try_read(&mut buf) {
                    Ok(0) => {
                        half = true;
                        break;
                    }
                    Ok(n) => {
                        let bytes = buf.get(..n).unwrap_or_default().to_vec();
                        // Waits when the actor is behind: this connection stops reading and
                        // TCP holds the peer back.
                        let data = Event::TcpData { conn, bytes, at: Instant::now() };
                        // A connection the writer gave up on must not wait in line behind a
                        // flood to hear it.
                        let sent = tokio::select! {
                            sent = events.send(data) => sent.is_ok(),
                            () = dead.notified() => false,
                        };
                        if !sent {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
        }
    }
    // Told in a task of its own: the queue may be full, and this connection's slot must not
    // be held until there is room.
    tokio::spawn(async move {
        let _ = events.send(Event::TcpClosed { conn, half }).await;
    });
    // The actor drops the queue's sender on `TcpClosed`, which ends the writer once what it
    // was given is written.
    let _ = timeout(write_timeout, writer).await;
    // The end is said, and what came after the last read is thrown away, before the socket is
    // dropped: on macOS a socket closed with unread input in it can leave the peer with a
    // connection that looks open until it next writes. Bounded, as a peer may go on sending.
    let _ = socket2::SockRef::from(&*stream).shutdown(std::net::Shutdown::Write);
    for _ in 0..CLOSE_READS {
        if !matches!(stream.try_read(&mut buf), Ok(n) if n > 0) {
            break;
        }
    }
}

async fn tcp_writer(
    stream: Arc<TcpStream>,
    mut queue: mpsc::Receiver<Vec<u8>>,
    limit: Duration,
    dead: Arc<Notify>,
    pending: [Arc<AtomicUsize>; 2],
) {
    // Bytes count as pending from the moment the actor queues them until they are written, or the
    // connection is given up on.
    let release = |bytes: usize| {
        for counter in &pending {
            counter.fetch_sub(bytes, Ordering::Relaxed);
        }
    };
    while let Some(bytes) = queue.recv().await {
        let written = timeout(limit, async {
            let mut rest = bytes.as_slice();
            while !rest.is_empty() {
                stream.writable().await?;
                match stream.try_write(rest) {
                    Ok(n) => rest = rest.split_at(n.min(rest.len())).1,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            Ok::<(), io::Error>(())
        })
        .await;
        release(bytes.len());
        if !matches!(written, Ok(Ok(()))) {
            // A peer that does not read: close the connection.
            dead.notify_one();
            break;
        }
    }
    // What is still queued will never be written. One that has its place but is not in the queue
    // yet is waited for; the actor's sender living on holds nothing up.
    queue.close();
    while let Some(rest) = queue.recv().await {
        release(rest.len());
    }
}

/// The counters that mean input was dropped or refused, for the periodic log entry.
#[derive(Clone, Copy, Default)]
struct Problems {
    malformed: u64,
    oversize: u64,
    bad_address: u64,
    throttled: u64,
    capped: u64,
    overload: u64,
    queries: u64,
    writes: u64,
    unlogged: u64,
}

impl Problems {
    fn of(s: &OscListenerStats) -> Self {
        Self {
            malformed: s.osc.malformed,
            oversize: s.osc.oversize_frames,
            bad_address: s.osc.bad_address,
            throttled: s.osc.replies_throttled + s.osc.updates_dropped,
            capped: s.osc.matches_capped + s.osc.inputs_capped,
            overload: s.udp_dropped + s.inputs_dropped + s.send_failed,
            queries: s.osc.queries_refused,
            writes: s.osc.writes_refused,
            unlogged: s.received_not_logged,
        }
    }

    fn since(self, before: Self) -> Option<String> {
        let parts: Vec<String> = [
            (self.malformed.saturating_sub(before.malformed), "malformed"),
            (self.oversize.saturating_sub(before.oversize), "oversize"),
            (
                self.bad_address.saturating_sub(before.bad_address),
                "with a bad address",
            ),
            (
                self.throttled.saturating_sub(before.throttled),
                "replies held back by the byte budget or updates not encodable",
            ),
            (
                self.capped.saturating_sub(before.capped),
                "wildcard messages cut short by the match limits",
            ),
            (
                self.overload.saturating_sub(before.overload),
                "dropped under load",
            ),
            (
                self.queries.saturating_sub(before.queries),
                "queries refused (too many at once)",
            ),
            (
                self.writes.saturating_sub(before.writes),
                "changes to a cue refused (a wrong value, or a cue that does not take it)",
            ),
            (
                self.unlogged.saturating_sub(before.unlogged),
                "received but not in the show log (the engine was busy)",
            ),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        (!parts.is_empty()).then(|| format!("OSC input problems: {}", parts.join(", ")))
    }
}

struct TcpConn {
    ip: IpAddr,
    decoder: SlipDecoder,
    out: mpsc::Sender<Vec<u8>>,
    pending: Arc<AtomicUsize>,
    close: Arc<Notify>,
    /// When it last sent anything (when it opened, before that).
    last_rx: Instant,
}

/// What the actor waits on.
struct Queues {
    events: mpsc::Receiver<Event>,
    udp: mpsc::Receiver<Event>,
    /// Close an idle connection to make room: of this host (at its cap), or of any (`None`:
    /// the table is full).
    evict: mpsc::Receiver<Option<IpAddr>>,
    tap: OutboundRx,
    replies: ReplyRx,
}

/// One open doc as the actor knows it.
struct DocCopy {
    doc: DocId,
    /// `None` until its first snapshot: input that may reach it waits until then.
    mirror: Option<Mirror>,
    /// Its id and name in the last list of open docs that named it: what `/workspace/{id}` may
    /// call it before its first snapshot is in.
    listed_as: Option<(WorkspaceId, String)>,
    /// The cues GOs have started whose change of state is still to come.
    gone: Vec<CueId>,
}

impl DocCopy {
    /// Whether `/workspace/{id}` may name this doc, by what its list entry or its copy says.
    fn may_be_named(&self, id: &str) -> bool {
        let named = |ws: WorkspaceId, name: &str| upper(ws) == id || name == id;
        self.listed_as
            .as_ref()
            .is_some_and(|(ws, name)| named(*ws, name))
            || self.mirror.as_ref().is_some_and(|m| {
                let show = MirrorShow(m);
                named(show.workspace_id(), &show.workspace_name())
            })
    }
}

/// The docs a piece of input can reach.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reach {
    /// Every open doc: an un-prefixed message (QLab sends it to every workspace), `/version`
    /// or `/workspaces`, anything while the list is out, or a TCP read not decoded yet.
    All,
    /// These docs only (none: it reaches no doc, as a packet that does not decode).
    Docs(Vec<DocId>),
}

impl Reach {
    /// The docs both reach together.
    fn and(self, other: Reach) -> Reach {
        match (self, other) {
            (Reach::Docs(mut docs), Reach::Docs(more)) => {
                for doc in more {
                    if !docs.contains(&doc) {
                        docs.push(doc);
                    }
                }
                Reach::Docs(docs)
            }
            _ => Reach::All,
        }
    }

    fn overlaps(&self, other: &Reach) -> bool {
        match (self, other) {
            (Reach::Docs(a), Reach::Docs(b)) => a.iter().any(|d| b.contains(d)),
            (Reach::All, Reach::Docs(d)) | (Reach::Docs(d), Reach::All) => !d.is_empty(),
            (Reach::All, Reach::All) => true,
        }
    }
}

/// Whether the input stops cues, one or all.
fn stops_cues(input: &OscInput) -> bool {
    if let OscInput::Here(here) = input {
        return here.stops_a_cue();
    }
    matches!(
        input,
        OscInput::Transport(
            TransportAction::StopAll
                | TransportAction::HardStopAll
                | TransportAction::Panic { .. }
                | TransportAction::ResetAll
                | TransportAction::Stop { .. }
                | TransportAction::HardStop { .. }
                | TransportAction::PanicCue { .. }
                | TransportAction::Reset { .. }
        )
    )
}

/// Whether the input has as much room again among those unanswered, so that no flood of anything else
/// takes its place: what stops cues, and the pauses and releases, which age and a full queue drop.
fn has_room_kept(input: &OscInput) -> bool {
    stops_cues(input) || matches!(input, OscInput::Transport(action) if may_only_stop(action))
}

/// Most edits and saves of a show ([`crate::osc::ShowWord`]) sent on and not answered yet: a GO behind
/// them waits for each. As many as queries may wait. As many reads of live values again.
const MAX_WORDS_WAITING: usize = crate::osc::MAX_QUERIES_WAITING;
/// What the sender of one more is told.
const TOO_MANY_WORDS: &str = "too many edits and saves are waiting: send it again";
const TOO_MANY_READS: &str = "too many reads of live values are waiting: ask again";

/// Most inputs waiting here whose stops of cues are heard already: the control loop looks each cue up.
const MAX_HUSHED_HERE: usize = 64;

/// Whether `event` may take a cue away or give it another number, its peer other rights, or switch input
/// off.
fn unsettles(event: &Event) -> bool {
    let frames = match event {
        Event::Datagram { bytes, .. } => std::slice::from_ref(bytes),
        Event::TcpFrames { frames, .. } => frames,
        _ => return false,
    };
    let named = |w: &[u8]| {
        ([b"numb", b"conn", b"forg", b"over"].iter())
            .chain([b"/new", b"/mov", b"/del", b"/und", b"/red"].iter())
            .any(|n| w.eq_ignore_ascii_case(*n))
    };
    frames.iter().any(|frame| frame.windows(4).any(named))
}

/// What a held frame is charged: its bytes and [`HELD_FRAME_COST`].
fn held_cost(frame: &[u8]) -> usize {
    frame.len().saturating_add(HELD_FRAME_COST)
}

/// What an input that waits is charged.
fn cost_of(event: &Event) -> usize {
    match event {
        Event::Datagram { bytes, .. } | Event::TcpData { bytes, .. } => bytes.len(),
        Event::TcpFrames { frames, .. } => frames.iter().map(|f| held_cost(f)).sum(),
        Event::TcpOpen { .. } | Event::TcpClosed { .. } => 0,
    }
}

/// Input taken from the queues that waits for a doc's copy (see [`Actor::take`]); handled as
/// if just taken once it may go.
struct HeldInput {
    peer: Peer,
    reach: Reach,
    event: Event,
    taken: Taken,
    /// What it holds in memory, counted against [`MAX_HELD_INPUT_BYTES`].
    bytes: usize,
}

/// When an input was taken, among the stops of everything: what it starts where everything was stopped
/// since is called off.
#[derive(Default)]
struct Taken {
    /// Its place among the inputs of this listener.
    place: u64,
    /// The stops of others there had been then, and how many were resets.
    stops: BTreeMap<DocId, (u64, u64)>,
    /// The hush of the stops of cues in it, if it had to wait here.
    hush: Option<HushedHere>,
    /// Something in it may change what a stop behind it is for, or whether it is allowed.
    unsettles: bool,
    /// Set once the dropping of repeats heard of it as it arrived ([`Listener::note_sent`]).
    run: Option<u64>,
}

/// Stops of cues that wait here and are heard already ([`Inbox::OscHush`]). Dropping it ends that, so it
/// ends whatever becomes of them: sent on, too late, or their connection gone.
struct HushedHere {
    inbox: Sender<Inbox>,
    id: RequestId,
    docs: Vec<DocId>,
    /// How many there are.
    out: Arc<AtomicUsize>,
}

impl Drop for HushedHere {
    fn drop(&mut self) {
        self.out.fetch_sub(1, Ordering::Relaxed);
        for doc in &self.docs {
            let _ = self.inbox.send(Inbox::OscHushOver {
                doc: *doc,
                id: self.id,
            });
        }
    }
}

/// A request of the actor's own whose answer it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// The list of open docs (an app connection's `snapshot`).
    List,
    /// A doc's snapshot.
    Snapshot(DocId),
}

struct Actor {
    osc: Osc,
    /// The open docs in open order (doc ids rise in open order). Empty before the first list
    /// and while no doc is open: an un-prefixed message then errors, nothing answers from a
    /// closed doc's copy.
    docs: Vec<DocCopy>,
    listeners: Counted,
    /// What all listeners together may still be sent of events that are not urgent.
    events_pace: Pace,
    /// The [`OscListenerStats::events_left_out`] the log has been told of.
    events_told: u64,
    left_out: Throttle,
    /// The first list of open docs has been heard.
    listed: bool,
    /// How far the cues of each doc are.
    progress: Arc<LatestProgress>,
    shared: Arc<Shared>,
    config: Arc<OscConfig>,
    inbox: Sender<Inbox>,
    udp: Arc<UdpSocket>,
    tcp: HashMap<u64, TcpConn>,
    /// Bytes queued for every TCP connection together.
    pending_total: Arc<AtomicUsize>,
    reply_tx: ReplyTx,
    counter: u64,
    /// Requests of ours not answered yet. While a doc's snapshot is out its copy is not ready:
    /// its broadcasts wait (as in the WebSocket connections: one made after the answer was taken
    /// must not be applied before it, and one made before is dropped as stale once it is in),
    /// and so does input that may reach it. While the list is out, nothing is ready.
    waits: HashMap<RequestId, Wait>,
    /// The shared duplicate window ([`OscConfig::window_ms`]) as last looked at.
    window_seen: u64,
    /// The answer that came ahead of its `result` (a `snapshot` or `workspaces` message names no
    /// request; the `result` right after it on the channel does).
    held: Option<ServerMessage>,
    /// The copies missed broadcasts and are to be rebuilt (as of the top of this turn): nothing
    /// is ready.
    lagged: bool,
    /// Input that waits for a copy, in arrival order (see [`Actor::take`]).
    held_input: VecDeque<HeldInput>,
    held_input_bytes: usize,
    /// TCP connections closed because a read of theirs was dropped while input waited: what
    /// follows the gap in their byte stream is never decoded (it would join the frames on either
    /// side of it into one the peer did not send). Until the close is handled in `event`.
    cut: HashSet<u64>,
    /// TCP connections whose peer ended its side with queries waiting: closed once those are
    /// answered.
    closing: HashSet<u64>,
    /// Broadcasts for a doc whose copy is not ready (or the list, while ours is out), in order.
    held_tap: VecDeque<Sent>,
    /// A request of ours was answered since held work was last looked at.
    release_due: bool,
    /// Input that came while broadcasts waited, with when it was: taken behind them.
    arrived: VecDeque<(Event, Taken)>,
    /// What those hold in memory, up to [`MAX_HELD_INPUT_BYTES`].
    arrived_bytes: usize,
    arrived_datagrams: usize,
    /// When the input under way was taken, and whether it is answered (plain text never is).
    taken: Taken,
    answered: bool,
    /// Inputs taken so far.
    inputs: u64,
    /// The last stop of everything sent for each doc, and the last reset, by the place of its input;
    /// and how many of the stops counted in [`OscConfig::stops`] those were.
    stopped_at: HashMap<DocId, (u64, u64)>,
    own_stops: BTreeMap<DocId, (u64, u64)>,
    called_off: Throttle,
    /// How many [`HushedHere`] there are, at most [`MAX_HUSHED_HERE`].
    hushed_here: Arc<AtomicUsize>,
    /// Who waits for the answer, for what may be called off: to be told if it was.
    inflight: HashMap<RequestId, Option<Asker>>,
    /// Those of them that are edits and saves ([`crate::osc::ShowWord`]).
    words: HashSet<RequestId>,
    /// Those that read a live value, apart from the edits: who only reads takes no edit's room.
    reads: HashSet<RequestId>,
    /// Those done and not answered yet, in order.
    done: VecDeque<Done>,
    /// Override sets forwarded and not yet answered, in order: the published state does not
    /// have them yet, and a read or toggle must.
    overrides_waiting: Vec<(RequestId, OverrideSwitch, bool)>,
    /// UDP sends still to be failed on purpose (see [`OscConfig::fail_udp_sends`]).
    fail_udp_sends: u32,
    start: Instant,
    listener: OscListenerStats,
    reported: Problems,
    /// `Inbox::OscReceived` batches the control thread has not taken yet.
    log_waiting: Arc<AtomicUsize>,
}

/// Who waits for the answer to an input.
struct Asker {
    peer: Peer,
    doc: DocId,
    asked: Asking,
    /// For an edit, a save or a switch of the show, and a read of a live value: it is told why one was
    /// refused too.
    word: Option<OscAnswer>,
}

/// An edit, a save or a read of a live value that is done and has an answer.
struct Done {
    peer: Peer,
    doc: DocId,
    asked: Asking,
    data: serde_json::Value,
    /// The model revision it made.
    revision: u64,
    /// It is a read.
    asks: bool,
}

impl Actor {
    async fn run(mut self, queues: Queues, lagged: Arc<AtomicBool>, wake: Arc<Notify>) {
        let Queues {
            mut events,
            mut udp,
            mut evict,
            mut tap,
            mut replies,
        } = queues;
        // `interval_at` panics on a zero period.
        let period = self.config.stats_log_interval.max(Duration::from_millis(1));
        let mut ticker = interval_at(Instant::now() + period, period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut streak = 0u32;
        if !self.ask(Wait::List) {
            return;
        }
        loop {
            let window = self.config.window_ms.load(Ordering::Relaxed);
            if window != self.window_seen {
                self.window_seen = window;
                self.osc.set_duplicate_window(Duration::from_millis(window));
            }
            self.lagged = lagged.load(Ordering::Acquire);
            if self.waits.is_empty() && self.lagged {
                // The copies missed broadcasts: the list, then every doc's snapshot. Cleared
                // before asking, so a broadcast made after the answers are taken is queued again
                // and filtered against them. Held broadcasts are older still. Held input waits
                // for the new copies.
                while tap.try_recv().is_ok() {}
                self.held_tap.clear();
                lagged.store(false, Ordering::Release);
                self.lagged = false;
                if !self.ask(Wait::List) {
                    return;
                }
                continue;
            }
            if !self.release() {
                return;
            }
            self.tell_done();
            // Only refusals, so they take no time from the input.
            while self.osc.query_overdue(self.now()) {
                self.answer_query();
            }
            let room = self.held_input.len() < MAX_HELD_INPUTS
                && self.held_input_bytes < MAX_HELD_INPUT_BYTES;
            #[cfg(feature = "test-support")]
            let behind = self.config.behind.on.load(Ordering::Acquire);
            #[cfg(not(feature = "test-support"))]
            let behind = false;
            if tap.is_empty() && room && !behind {
                // Behind the broadcasts made before it, as from the queues.
                if let Some((event, taken)) = self.arrived.pop_front() {
                    self.arrived_bytes = self.arrived_bytes.saturating_sub(cost_of(&event));
                    self.arrived_datagrams -= usize::from(matches!(event, Event::Datagram { .. }));
                    self.take(event, taken);
                    continue;
                }
            } else {
                // Following a burst of edits takes long, and so does a new copy: a stop does not wait.
                while self.arrived_bytes < MAX_HELD_INPUT_BYTES
                    && let Ok(event) = udp.try_recv().or_else(|_| events.try_recv())
                {
                    self.look_at(event);
                }
            }
            #[cfg(feature = "test-support")]
            if behind {
                let inputs = &self.config.behind.inputs;
                inputs.store(self.inputs, Ordering::Release);
                tokio::time::sleep(Duration::from_millis(1)).await;
                continue;
            }
            tokio::select! {
                biased;
                reply = replies.recv() => match reply {
                    Some(message) => {
                        if !self.reply(message) {
                            return;
                        }
                    }
                    None => return,
                },
                // Only wakes the loop; the lag is handled at the top of the next turn.
                () = wake.notified() => {}
                // Needs neither the copies nor the event queues.
                Some(host) = evict.recv() => {
                    self.evict(host);
                    self.publish();
                }
                // Not while the copies are to be rebuilt: what is queued is dropped then.
                message = tap.recv(), if !self.lagged => match message {
                    Some(message) => {
                        if !self.take_broadcast(message) {
                            return;
                        }
                        if self.held_tap.len() >= MAX_HELD_BROADCASTS {
                            // As if the tap had overflowed: the held ones go, and the copies
                            // are rebuilt once the answers are in.
                            self.held_tap.clear();
                            lagged.store(true, Ordering::Release);
                        }
                    }
                    None => return,
                },
                // Input that may reach a doc whose copy is not ready waits, within the age
                // limit (`take`): a `/cue/5` or a trigger address must not be resolved against
                // a copy just found to be wrong (it could start the cue that used to be 5), and
                // an un-prefixed message must reach every doc. Past the room for held input it
                // waits in the queues.
                event = next_input(&mut udp, &mut events, &mut streak),
                    if self.arrived_bytes < MAX_HELD_INPUT_BYTES => match event {
                    Some(event) if room => {
                        let taken = self.take_note();
                        self.take(event, taken);
                    }
                    Some(event) => self.look_at(event),
                    None => return,
                },
                _ = ticker.tick() => self.report(),
                // One heavy query's answer, and only while no input waits: building it takes
                // milliseconds in a big show, and a GO must not queue behind a console's
                // queries. Yielding lets the socket tasks hand over what has arrived first, and
                // the branches above are looked at again before the answer is built.
                () = tokio::task::yield_now(),
                    if self.osc.has_queries() && !self.any_pending() => self.answer_query(),
            }
        }
    }

    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    /// Sends to the control loop. `Err`: it is gone.
    fn post(&self, msg: Inbox) -> Result<(), ()> {
        self.inbox.send(msg).map_err(drop)
    }

    fn next_id(&mut self) -> RequestId {
        let id = RequestId(ID_BASE + self.counter);
        // Never `u64::MAX`, which is the WebSocket server's.
        self.counter = (self.counter + 1) % (u64::MAX - ID_BASE);
        id
    }

    /// Asks for the list of open docs (as an app connection does) or a doc's snapshot. `false`:
    /// the control loop is gone.
    fn ask(&mut self, wait: Wait) -> bool {
        let id = self.next_id();
        self.waits.insert(id, wait);
        let doc = match wait {
            Wait::List => None,
            Wait::Snapshot(doc) => Some(doc),
        };
        self.post(Inbox::Conn {
            doc,
            message: ClientMessage::Request {
                id,
                request: Request::Snapshot,
            },
            timing: None,
            reply: self.reply_tx.clone(),
        })
        .is_ok()
    }

    fn publish(&mut self) {
        self.listener.osc = *self.osc.stats();
        self.listener.tcp_connections = self.tcp.len();
        self.listener.held_inputs = self.held_input.len();
        self.listener.held_input_bytes = self.held_input_bytes;
        *crate::lock(&self.shared.stats) = self.listener;
    }

    fn report(&mut self) {
        let now_ms = i64::try_from(self.now().as_millis()).unwrap_or(i64::MAX);
        if let Some(count) = self.called_off.due(now_ms) {
            self.say_called_off(count);
        }
        self.count_listeners();
        self.tell_left_out(now_ms);
        let mut now = self.listener;
        now.udp_dropped = self.shared.udp_dropped.load(Ordering::Relaxed);
        now.osc = *self.osc.stats();
        let problems = Problems::of(&now);
        if let Some(message) = problems.since(self.reported) {
            let _ = self.post(Inbox::Log {
                level: LogLevel::Warn,
                message,
            });
        }
        self.reported = problems;
    }

    /// Has the control loop know whether anyone listens.
    fn count_listeners(&mut self) {
        let peers = self.osc.listeners(self.now()).count();
        self.listeners.set(peers);
    }

    /// Tells the log how many messages listeners were not sent, at most once a minute.
    fn tell_left_out(&mut self, now_ms: i64) {
        let lost = self.listeners.all.left_out.swap(0, Ordering::Relaxed);
        self.listener.events_left_out = self.listener.events_left_out.saturating_add(lost);
        let new = (self.listener.events_left_out).saturating_sub(self.events_told);
        self.events_told = self.listener.events_left_out;
        if let Some(count) = self.left_out.hit(now_ms, new) {
            let _ = self.post(Inbox::Log {
                level: LogLevel::Warn,
                message: format!(
                    "{count} OSC messages of events were not sent to remotes that listen: too many at once"
                ),
            });
        }
    }

    /// An answer on our reply channel. `false`: the control loop is gone.
    fn reply(&mut self, message: ServerMessage) -> bool {
        match message {
            ServerMessage::Snapshot { .. } | ServerMessage::Workspaces { .. } => {
                self.held = Some(message);
            }
            ServerMessage::Result { id, outcome } => {
                let denied = matches!(&outcome, Outcome::Error(why) if why.message == NOT_ALLOWED);
                self.words.remove(&id);
                let asks = self.reads.remove(&id);
                let waited = self.inflight.remove(&id).flatten();
                let asker = waited.as_ref().map(|waited| waited.peer);
                if let Some(Asker {
                    peer,
                    doc,
                    asked,
                    word,
                }) = waited
                {
                    match &outcome {
                        Outcome::Ok(ok) => {
                            if let Some(data) = word.as_ref().and_then(|answer| answer.get()) {
                                self.done.push_back(Done {
                                    peer,
                                    doc,
                                    asked,
                                    data: data.clone(),
                                    revision: ok.revision.unwrap_or(0),
                                    asks,
                                });
                            }
                        }
                        Outcome::Error(_) if denied => self.tell_denied(peer, doc, &asked),
                        Outcome::Error(why) => {
                            let known = [CALLED_OFF, INPUT_OFF].into_iter().find(|known| {
                                why.code == ErrorCode::CommandRefused && why.message == *known
                            });
                            let known = known.or(word.is_some().then_some(why.message.as_str()));
                            self.tell_refused(peer, doc, &asked, known);
                        }
                    }
                }
                if let Some(peer) = asker {
                    self.end_if_closing(peer);
                }
                self.overrides_waiting.retain(|w| w.0 != id);
                let held = self.held.take();
                let ok = matches!(outcome, Outcome::Ok(_));
                let wait = self.waits.remove(&id);
                self.release_due |= wait.is_some();
                match wait {
                    Some(Wait::List) => {
                        if let (true, Some(ServerMessage::Workspaces { workspaces })) = (ok, held) {
                            return self.listed(&workspaces);
                        }
                        // Cannot happen (an app snapshot always answers); the tap's lists
                        // still tell which docs open.
                        self.listed = true;
                    }
                    Some(Wait::Snapshot(doc)) => match (ok, held) {
                        (true, Some(ServerMessage::Snapshot { snapshot })) => {
                            self.install(doc, Mirror::from_snapshot(*snapshot));
                        }
                        // `no_workspace`: it closed meanwhile.
                        _ => self.drop_doc(doc),
                    },
                    None => {
                        if !ok {
                            self.listener.control_refused += 1;
                            self.publish();
                        }
                    }
                }
            }
            _ => {}
        }
        true
    }

    /// The answer to our own list request: exactly the docs open when it was taken. Docs not in
    /// it closed; every doc in it gets a fresh snapshot (the copies are rebuilt). `false`: the
    /// control loop is gone.
    fn listed(&mut self, workspaces: &[WorkspaceInfo]) -> bool {
        self.listed = true;
        let workspaces: Vec<WorkspaceInfo> = workspaces
            .iter()
            .filter(|w| self.in_scope(w))
            .cloned()
            .collect();
        let gone: Vec<DocId> = self
            .docs
            .iter()
            .map(|d| d.doc)
            .filter(|doc| !workspaces.iter().any(|w| w.doc == *doc))
            .collect();
        for doc in gone {
            self.drop_doc(doc);
        }
        for info in &workspaces {
            self.add_doc(info);
            if !self.ask(Wait::Snapshot(info.doc)) {
                return false;
            }
        }
        true
    }

    /// Whether this listener serves the workspace: all of them, or the ones it was opened for.
    fn in_scope(&self, info: &WorkspaceInfo) -> bool {
        serves(self.config.only_workspaces.as_deref(), info.workspace_id)
    }

    /// Knows the doc from now on (no copy yet), in open order; a doc it knows notes what the
    /// list calls it.
    fn add_doc(&mut self, info: &WorkspaceInfo) {
        let doc = info.doc;
        let listed_as = Some((info.workspace_id, info.name.clone()));
        if let Some(copy) = self.copy_mut(doc) {
            copy.listed_as = listed_as;
            return;
        }
        let at = self.docs.partition_point(|d| d.doc < doc);
        self.docs.insert(
            at,
            DocCopy {
                doc,
                mirror: None,
                listed_as,
                gone: Vec::new(),
            },
        );
    }

    /// `doc` closed: its copy goes and its sessions end.
    fn drop_doc(&mut self, doc: DocId) {
        self.docs.retain(|d| d.doc != doc);
        self.osc.close_doc(doc);
        self.note_custom_stops();
    }

    fn copy_mut(&mut self, doc: DocId) -> Option<&mut DocCopy> {
        self.docs.iter_mut().find(|d| d.doc == doc)
    }

    /// Replaces `doc`'s copy. Its sessions end when the workspace is not the same as before, or
    /// the passcode table lost or changed something (`access_changed`): a console that connected
    /// with a passcode that is gone, or rights that are now smaller, must not keep control.
    fn install(&mut self, doc: DocId, mut new: Mirror) {
        let Some(copy) = self.docs.iter_mut().find(|d| d.doc == doc) else {
            // Closed since we asked.
            return;
        };
        if let Some(old) = &copy.mirror {
            new.inherit(old);
        }
        new.follow(Followed {
            doc,
            progress: self.progress.clone(),
            overrides_off: self.config.overrides_off.clone(),
            go_windows: self.config.go_windows.clone(),
            playlist_currents: self.config.playlist_currents.clone(),
        });
        let (updates, reset, end) = match &copy.mirror {
            Some(old) => (
                old.updates_to(&new),
                old.workspace_id() != new.workspace_id(),
                access_changed(old.access(), new.access()),
            ),
            None => (Vec::new(), false, false),
        };
        copy.mirror = Some(new);
        if reset {
            self.osc.reset_doc(doc);
        } else if end {
            self.osc.end_doc_sessions(doc);
        }
        self.fan_out(doc, &updates);
        self.note_custom_stops();
    }

    /// Tells the sockets the addresses the workspaces gave what stops cues ([`queue_datagram`]).
    fn note_custom_stops(&self) {
        use openlab_core::OscControlAction::{PanicAll, PanicSelected, ResetAll};
        let mirrors = self.docs.iter().filter_map(|d| d.mirror.as_ref());
        let stops = mirrors.flat_map(|m| {
            [PanicAll, PanicSelected, ResetAll]
                .into_iter()
                .filter_map(|action| m.custom_address(action))
        });
        *crate::lock(&self.shared.custom_stops) = stops.collect();
    }

    /// `false`: the control loop is gone.
    fn broadcast(&mut self, sent: Sent) -> bool {
        let Outgoing { doc, message } = match sent {
            Sent::News(out) => out,
            Sent::Event { doc, event } => {
                self.show_event(doc, event);
                return true;
            }
        };
        let Some(doc) = doc else {
            // The list: a doc we do not know has opened. A list read here may be older than
            // what we know (our own list request's answer can overtake it), so it never removes
            // a doc: `closed` and our own list do. A closed doc it names again answers our
            // snapshot request with `no_workspace` and is dropped.
            if let ServerMessage::Workspaces { workspaces } = message {
                let only = self.config.only_workspaces.clone();
                for info in workspaces
                    .iter()
                    .filter(|w| serves(only.as_deref(), w.workspace_id))
                {
                    let known = self.docs.iter().any(|d| d.doc == info.doc);
                    self.add_doc(info);
                    if !known && !self.ask(Wait::Snapshot(info.doc)) {
                        return false;
                    }
                }
            }
            return true;
        };
        if let ServerMessage::Closed { .. } = message {
            self.drop_doc(doc);
            return true;
        }
        // The doc sent its whole state again (a save-as moved it): the copy is replaced (sessions
        // end if the workspace or its passcode changed). The stale rule of the WebSocket
        // connections: a snapshot at or below what the copy holds is the one it already has.
        // This only runs while no list or snapshot of this doc we asked for is out (held until
        // then: `take_broadcast`), so it cannot be a stale answer to one.
        if let ServerMessage::Snapshot { snapshot } = message {
            let stale = self
                .docs
                .iter()
                .find(|d| d.doc == doc)
                .and_then(|d| d.mirror.as_ref())
                .is_some_and(|m| {
                    snapshot.revision <= m.revision() && snapshot.runtime_seq <= m.runtime_seq()
                });
            if !stale {
                self.install(doc, Mirror::from_snapshot(*snapshot));
            }
            return true;
        }
        let listened = self.listeners.peers > 0;
        // A doc we do not know yet: its snapshot, when its list arrives, holds this.
        let Some(copy) = self.copy_mut(doc) else {
            return true;
        };
        let gone = match &message {
            ServerMessage::Runtime { .. } => std::mem::take(&mut copy.gone),
            _ => Vec::new(),
        };
        let Some(mirror) = copy.mirror.as_mut() else {
            return true;
        };
        let access = mirror.access().clone();
        let events = match &message {
            ServerMessage::Runtime { seq, changes } if listened => {
                mirror.events(*seq, changes, gone)
            }
            _ => Vec::new(),
        };
        let applied = match &message {
            ServerMessage::ModelChanged {
                revision,
                upserts,
                deletes,
            } => mirror.model_changed(*revision, upserts, deletes),
            ServerMessage::Runtime { seq, changes } => mirror.runtime(*seq, changes),
            ServerMessage::Document { document } => mirror.document(document),
            ServerMessage::VideoOutputs { video, stages, .. } => {
                mirror.video_outputs(*video, stages)
            }
            _ => return true,
        };
        // A settings edit that changed the passcode table ends the doc's sessions, as a snapshot
        // with another table does. Checked whatever the outcome: an edit that failed part-way
        // may have applied its settings first.
        if access_changed(&access, mirror.access()) {
            self.osc.end_doc_sessions(doc);
        }
        if matches!(message, ServerMessage::ModelChanged { .. }) {
            self.note_custom_stops();
        }
        match applied {
            Applied::Stale => true,
            Applied::Updates(updates) => {
                self.tell_events(doc, &events);
                self.fan_out(doc, &updates);
                true
            }
            Applied::Resync => self.ask(Wait::Snapshot(doc)),
        }
    }

    /// Nothing is ready: the first list is not in, our list request is out, or the copies are to
    /// be rebuilt.
    fn list_out(&self) -> bool {
        !self.listed || self.lagged || self.waits.values().any(|w| *w == Wait::List)
    }

    /// Whether `doc`'s copy is not ready: it has none yet, or a snapshot we asked for is out.
    fn doc_pending(&self, doc: DocId) -> bool {
        self.list_out()
            || self.waits.values().any(|w| *w == Wait::Snapshot(doc))
            || self.docs.iter().any(|d| d.doc == doc && d.mirror.is_none())
    }

    fn any_pending(&self) -> bool {
        self.list_out() || !self.waits.is_empty() || self.docs.iter().any(|d| d.mirror.is_none())
    }

    /// The copies that are ready, in open order.
    fn ready_shows(&self) -> Vec<(DocId, MirrorShow<'_>)> {
        self.docs
            .iter()
            .filter(|d| !self.doc_pending(d.doc))
            .filter_map(|d| d.mirror.as_ref().map(|m| (d.doc, MirrorShow(m))))
            .collect()
    }

    /// The docs `/workspace/{id}` may name: every doc whose copy or list entry goes by that id
    /// or name (more than the dispatcher picks, never fewer); when none does, every doc whose
    /// copy is not ready, as its name may not be known yet. A doc renamed to `id` in a snapshot
    /// not in yet is not counted: the input then goes as it would have a moment earlier, before
    /// the rename reached us. `None`: the docs themselves are not known (the list is out).
    fn docs_named(&self, id: &str) -> Option<Vec<DocId>> {
        if self.list_out() {
            return None;
        }
        let named: Vec<DocId> = self
            .docs
            .iter()
            .filter(|d| d.may_be_named(id))
            .map(|d| d.doc)
            .collect();
        if !named.is_empty() {
            return Some(named);
        }
        Some(
            self.docs
                .iter()
                .filter(|d| self.doc_pending(d.doc))
                .map(|d| d.doc)
                .collect(),
        )
    }

    /// The docs a packet (a datagram or a frame) can reach as the copies stand: by its
    /// prefixes ([`Actor::docs_named`]); every doc for an un-prefixed message.
    fn reach_of(&self, packet: &[u8]) -> Reach {
        let Some(named) = named_workspaces(packet) else {
            return Reach::All;
        };
        let mut docs = Vec::new();
        for id in &named {
            let Some(more) = self.docs_named(id) else {
                return Reach::All;
            };
            for doc in more {
                if !docs.contains(&doc) {
                    docs.push(doc);
                }
            }
        }
        Reach::Docs(docs)
    }

    /// Whether a doc in `reach` has no copy that is ready.
    fn not_ready(&self, reach: &Reach) -> bool {
        match reach {
            Reach::All => self.any_pending(),
            Reach::Docs(docs) => docs.iter().any(|d| self.doc_pending(*d)),
        }
    }

    fn reach_of_all(&self, packets: &[Vec<u8>]) -> Reach {
        (packets.iter()).fold(Reach::Docs(Vec::new()), |reach, packet| {
            reach.and(self.reach_of(packet))
        })
    }

    /// Whether input from `peer` that reaches `reach` must wait: a doc it reaches is not ready,
    /// or input before it (`earlier`) waits that came from the same peer or reaches a doc it
    /// reaches. A peer's input stays in order (its session, its stream decoder and its replies
    /// depend on that), and so does each doc's.
    fn must_wait<'a>(
        &self,
        peer: Peer,
        reach: &Reach,
        mut earlier: impl Iterator<Item = &'a HeldInput>,
    ) -> bool {
        self.not_ready(reach) || earlier.any(|h| h.peer == peer || h.reach.overlaps(reach))
    }

    /// Input that came while broadcasts wait: a stop of everything is carried out, the rest is taken
    /// once they have been.
    fn look_at(&mut self, event: Event) {
        if let Event::TcpOpen { .. } = event {
            return self.event(event);
        }
        let Some(event) = self.read(event, true) else {
            return;
        };
        let taken = self.take_note();
        let rest = self.without_stops(event, taken);
        for (event, mut taken) in rest {
            if let Event::Datagram { bytes, .. } = &event {
                // As when the queue is full ([`queue_datagram`]).
                if self.arrived_datagrams >= UDP_QUEUE
                    && !holds_a_stop(bytes, &crate::lock(&self.shared.custom_stops))
                {
                    self.shared.udp_dropped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                self.arrived_datagrams += 1;
            }
            taken.unsettles = unsettles(&event);
            taken.hush = self.hush_waiting(&event);
            self.arrived_bytes = self.arrived_bytes.saturating_add(cost_of(&event));
            self.arrived.push_back((event, taken));
        }
    }

    /// `event` with the frames of a TCP read, decoded in the order they came in (the decoder takes its
    /// reads in order). `waits`: at the full frame limit, as what waits has the smaller one of a peer that
    /// may not ask yet applied as it is handled, with the copies of that moment. `None`: from a
    /// connection that is gone or cut off.
    fn read(&mut self, event: Event, waits: bool) -> Option<Event> {
        let (conn, bytes, at) = match event {
            Event::TcpFrames { conn, .. } if self.cut.contains(&conn) => return None,
            Event::TcpData { conn, bytes, at } => (conn, bytes, at),
            event => return Some(event),
        };
        if self.cut.contains(&conn) {
            return None;
        }
        let ip = self.tcp.get(&conn)?.ip;
        let whole = waits || {
            let ready = self.ready_shows();
            let peer = Peer::Tcp { conn, ip };
            self.osc.may_ask_any(peer, &doc_shows(&ready))
        };
        let connection = self.tcp.get_mut(&conn)?;
        connection.last_rx = Instant::now();
        let frames = (self.osc).read_frames(&mut connection.decoder, &bytes, whole);
        Some(Event::TcpFrames { conn, frames, at })
    }

    /// Carries out the stops of everything in `event`, and gives back the rest of it, what came before
    /// one apart from what came after it. `taken`: when it came.
    fn without_stops(&mut self, event: Event, mut taken: Taken) -> Vec<(Event, Taken)> {
        let Some(peer) = self.peer_of(&event) else {
            return vec![(event, taken)];
        };
        match event {
            Event::Datagram { ref bytes, .. } if self.stops_all_now(peer, bytes) => {
                self.stop_now(event);
                Vec::new()
            }
            Event::TcpFrames { conn, frames, at } => {
                let read = |frames| Event::TcpFrames { conn, frames, at };
                let (mut parts, mut part) = (Vec::new(), Vec::new());
                for frame in frames {
                    if self.stops_all_now(peer, &frame) {
                        let mut before = read(std::mem::take(&mut part));
                        self.note_sent(peer, &mut before, &mut taken);
                        parts.push((before, taken));
                        self.stop_now(read(vec![frame]));
                        taken = self.take_note();
                    } else {
                        part.push(frame);
                    }
                }
                let mut rest = read(part);
                self.note_sent(peer, &mut rest, &mut taken);
                parts.push((rest, taken));
                parts
            }
            mut event => {
                self.note_sent(peer, &mut event, &mut taken);
                vec![(event, taken)]
            }
        }
    }

    /// Tells what `event` holds to the dropping of repeats as it arrives, once: it is to wait.
    fn note_sent(&mut self, peer: Peer, event: &mut Event, taken: &mut Taken) {
        if taken.run.is_some() {
            return;
        }
        let (frames, at) = match event {
            Event::Datagram { bytes, at, .. } => (std::slice::from_ref(bytes), *at),
            Event::TcpFrames { frames, at, .. } => (frames.as_slice(), *at),
            _ => return,
        };
        let arrived = at.saturating_duration_since(self.start);
        for frame in frames {
            let run = self.osc.note_sent(peer, arrived, frame);
            taken.run = run.or(taken.run);
        }
    }

    /// Input, in its turn: handled now, or held while it may reach a doc whose copy is not ready (only
    /// then is a packet looked at before it is handled). `taken`: when it came.
    fn take(&mut self, event: Event, taken: Taken) {
        let waits = self.any_pending() || !self.held_input.is_empty();
        let Some(event) = self.read(event, waits) else {
            return;
        };
        if !waits {
            return self.begin(event, taken);
        }
        let (peer, reach) = match &event {
            Event::TcpOpen { .. } | Event::TcpData { .. } => return self.begin(event, taken),
            Event::Datagram { ip, bytes, .. } => (Peer::Udp(*ip), self.reach_of(bytes)),
            Event::TcpClosed { conn, .. } | Event::TcpFrames { conn, .. } => {
                let Some(ip) = self.tcp.get(conn).map(|c| c.ip) else {
                    return self.begin(event, taken);
                };
                let peer = Peer::Tcp { conn: *conn, ip };
                // The reach is read from the frames only when nothing of the peer's waits and it may
                // ask in a ready copy; otherwise they wait for every copy.
                let early = !self.held_input.iter().any(|h| h.peer == peer) && {
                    let ready = self.ready_shows();
                    self.osc.may_ask_any(peer, &doc_shows(&ready))
                };
                let reach = match &event {
                    Event::TcpFrames { frames, .. } if early => self.reach_of_all(frames),
                    Event::TcpFrames { .. } => Reach::All,
                    _ => Reach::Docs(Vec::new()),
                };
                (peer, reach)
            }
        };
        if !self.must_wait(peer, &reach, self.held_input.iter()) {
            return self.begin(event, taken);
        }
        for (event, taken) in self.without_stops(event, taken) {
            self.hold(peer, reach.clone(), event, taken);
        }
    }

    /// Whether `packet` does nothing but stop everything, and `peer` may: that needs no copy of a show
    /// that is ready, only one that says who may, so it waits for none.
    fn stops_all_now(&self, peer: Peer, packet: &[u8]) -> bool {
        if !self.listed || self.docs.iter().any(|d| d.mirror.is_none()) {
            return false;
        }
        let shows = shows(&self.docs);
        let docs = doc_shows(&shows);
        let stops = |m: &OscMessage| {
            stops_everything(m, |path| {
                shows.iter().any(|(_, show)| {
                    use openlab_core::OscControlAction::{PanicAll, ResetAll};
                    matches!(show.osc_control(path), Some(PanicAll | ResetAll))
                })
            })
        };
        let messages = decode_packet(packet).unwrap_or_default();
        !messages.is_empty()
            && (messages.iter()).all(|m| stops(m) && self.osc.may_do(peer, m, &docs))
    }

    fn stop_now(&mut self, event: Event) {
        self.taken = self.take_note();
        self.osc.set_turn(Turn::Passing);
        self.event(event);
    }

    /// Has the control loop silence what the stops of cues in `event`, which must wait here, are for. It
    /// looks the cues up itself, as a copy that is not ready may have their numbers wrong.
    fn hush_waiting(&mut self, event: &Event) -> Option<HushedHere> {
        let peer = self.peer_of(event)?;
        let frames = match event {
            Event::Datagram { bytes, .. } => std::slice::from_ref(bytes),
            Event::TcpFrames { frames, .. } => frames,
            _ => return None,
        };
        // A flood of anything else costs no more for it.
        let may_stop = |frame: &Vec<u8>| {
            let named = |w: &[u8]| w == b"stop" || w == b"Stop" || w == b"pani";
            frame.windows(4).any(named)
        };
        self.osc.follow_own(&self.config.own_addresses);
        if self.overrides_off() & self.input_of(peer).bit() != 0
            || self.hushed_here.load(Ordering::Relaxed) >= MAX_HUSHED_HERE
            || !frames.iter().any(may_stop)
            // It may stop something else then, or nothing: it is heard in its turn.
            || unsettles(event)
            || (self.held_input.iter()).any(|h| h.taken.unsettles)
            || self.arrived.iter().any(|(_, taken)| taken.unsettles)
        {
            return None;
        }
        let shows = shows(&self.docs);
        let docs = doc_shows(&shows);
        let mut stops: BTreeMap<DocId, Vec<Here>> = BTreeMap::new();
        let messages = frames
            .iter()
            .flat_map(|f| decode_packet(f).unwrap_or_default());
        for message in messages.take(MAX_HUSHED_HERE) {
            for (doc, stop) in self.osc.stops_of_named(peer, &message, &docs) {
                stops.entry(doc).or_default().push(stop);
            }
        }
        if stops.is_empty() {
            return None;
        }
        let id = self.next_id();
        self.hushed_here.fetch_add(1, Ordering::Relaxed);
        let hushed = HushedHere {
            inbox: self.inbox.clone(),
            id,
            docs: stops.keys().copied().collect(),
            out: Arc::clone(&self.hushed_here),
        };
        for (doc, stops) in stops {
            let judged = self.judged(peer, doc);
            let _ = self.post(Inbox::OscHush {
                doc,
                id,
                stops,
                judged,
            });
        }
        Some(hushed)
    }

    /// Keeps `event` until the copies it may reach are ready.
    fn hold(&mut self, peer: Peer, reach: Reach, mut event: Event, mut taken: Taken) {
        if let Event::TcpFrames { frames, .. } = &mut event {
            // A read that ended no frame changes nothing when handled.
            if frames.is_empty() {
                return;
            }
            let kept = self.frames_within_cap(peer, frames);
            if kept < frames.len() {
                frames.truncate(kept);
                self.listener.inputs_dropped += 1;
                self.cut_off(peer);
                if frames.is_empty() {
                    self.publish();
                    return;
                }
            }
        }
        taken.unsettles = unsettles(&event);
        if taken.hush.is_none() {
            taken.hush = self.hush_waiting(&event);
        }
        let bytes = cost_of(&event);
        self.held_input_bytes = self.held_input_bytes.saturating_add(bytes);
        self.held_input.push_back(HeldInput {
            peer,
            reach,
            event,
            taken,
            bytes,
        });
        self.publish();
    }

    /// How many of `frames`, read from `peer`'s TCP connection, may join what it has waiting:
    /// its waiting frames, all but the largest, stay within [`MAX_HELD_BYTES_PER_PEER`]. So one
    /// message up to the frame limit is held whole, and what the peer sends after it too, while
    /// a peer that floods holds at most that many bytes of small ones.
    fn frames_within_cap(&self, peer: Peer, frames: &[Vec<u8>]) -> usize {
        let mut total = 0usize;
        let mut largest = 0usize;
        for held in self.held_input.iter().filter(|h| h.peer == peer) {
            if let Event::TcpFrames { frames, .. } = &held.event {
                for frame in frames {
                    total = total.saturating_add(held_cost(frame));
                    largest = largest.max(held_cost(frame));
                }
            }
        }
        for (i, frame) in frames.iter().enumerate() {
            total = total.saturating_add(held_cost(frame));
            largest = largest.max(held_cost(frame));
            if total.saturating_sub(largest) > MAX_HELD_BYTES_PER_PEER {
                return i;
            }
        }
        frames.len()
    }

    /// Closes the TCP connection of `peer`, whose frames were just dropped: its input held
    /// before them stays and is handled, nothing after them is, so the peer learns of the loss
    /// from the close instead of missing messages on a stream it trusts.
    fn cut_off(&mut self, peer: Peer) {
        let Peer::Tcp { conn, ip } = peer else { return };
        if !self.cut.insert(conn) {
            return;
        }
        if let Some(c) = self.tcp.get(&conn) {
            c.close.notify_one();
        }
        let _ = self.post(Inbox::Log {
            level: LogLevel::Warn,
            message: format!(
                "OSC server closed a TCP connection from {ip}: besides its largest message it sent more than {} KiB while a workspace's state was being read, and the rest was dropped",
                MAX_HELD_BYTES_PER_PEER / 1024
            ),
        });
    }

    /// Whether a broadcast about `doc` (`None`: the list) must wait for a copy.
    fn tap_waits(&self, doc: Option<DocId>) -> bool {
        match doc {
            None => self.list_out(),
            Some(doc) => self.doc_pending(doc),
        }
    }

    /// A broadcast from the tap: applied now, or held, behind any held before it for the same
    /// doc, while that doc's copy is not ready. `false`: the control loop is gone.
    fn take_broadcast(&mut self, out: Sent) -> bool {
        let doc = out.doc();
        if self.tap_waits(doc) || self.held_tap.iter().any(|h| h.doc() == doc) {
            self.held_tap.push_back(out);
            return true;
        }
        self.broadcast(out)
    }

    /// Hands on, in order, what was held and may go now that a request of ours was answered:
    /// broadcasts first, so that input that waited is resolved against what was made before it,
    /// then input. `false`: the control loop is gone.
    fn release(&mut self) -> bool {
        if !std::mem::take(&mut self.release_due) {
            return true;
        }
        let mut kept = VecDeque::new();
        let mut blocked: Vec<Option<DocId>> = Vec::new();
        while let Some(out) = self.held_tap.pop_front() {
            let doc = out.doc();
            if blocked.contains(&doc) || self.tap_waits(doc) {
                if !blocked.contains(&doc) {
                    blocked.push(doc);
                }
                kept.push_back(out);
            } else if !self.broadcast(out) {
                return false;
            }
        }
        self.held_tap = kept;
        let mut kept: VecDeque<HeldInput> = VecDeque::new();
        while let Some(held) = self.held_input.pop_front() {
            if self.must_wait(held.peer, &held.reach, kept.iter()) {
                kept.push_back(held);
            } else {
                self.held_input_bytes = self.held_input_bytes.saturating_sub(held.bytes);
                self.begin(held.event, held.taken);
            }
        }
        self.held_input = kept;
        self.publish();
        true
    }

    /// Answers the oldest heavy query waiting (`Osc::answer_query`).
    fn answer_query(&mut self) {
        self.follow_switches();
        let now = self.now();
        let shows = shows(&self.docs);
        let answer = self.osc.answer_query(now, &doc_shows(&shows));
        if let Some((peer, outcome)) = answer {
            // Nothing read as plain text gets here.
            self.answered = true;
            // One refused for want of room is told so; the rest of its pattern would be too, each at the
            // cost of a reply.
            let asked = outcome.input_docs.into_iter().zip(outcome.input_asked);
            for ((doc, asked), input) in asked.zip(outcome.inputs) {
                if !self.forward(peer, doc, input, asked) {
                    break;
                }
            }
            self.send_replies(peer, &outcome.replies);
        }
        for conn in self.closing.clone() {
            self.close_if_answered(conn);
        }
        self.publish();
    }

    /// After an answer to `peer`: ends its connection if it was only kept for that.
    fn end_if_closing(&mut self, peer: Peer) {
        if let Peer::Tcp { conn, .. } = peer
            && self.closing.contains(&conn)
        {
            self.close_if_answered(conn);
        }
    }

    /// Forgets TCP connection `conn`, whose peer has ended its side, unless a query, an edit or a read of a
    /// live value of its waits for its answer: then once it has it. A GO has none when it goes well.
    fn close_if_answered(&mut self, conn: u64) {
        let waits = self.tcp.get(&conn).is_some_and(|c| {
            let peer = Peer::Tcp { conn, ip: c.ip };
            self.osc.has_queries_of(peer)
                || self.done.iter().any(|done| done.peer == peer)
                || (self.inflight.values().flatten())
                    .any(|asker| asker.word.is_some() && asker.peer == peer)
        });
        if waits {
            self.closing.insert(conn);
            return;
        }
        self.closing.remove(&conn);
        self.close(conn);
    }

    fn close(&mut self, conn: u64) {
        if let Some(connection) = self.tcp.remove(&conn) {
            self.osc.disconnect(Peer::Tcp {
                conn,
                ip: connection.ip,
            });
        }
    }

    /// Handles `event`, which was `taken` then.
    fn begin(&mut self, event: Event, mut taken: Taken) {
        // Over once its stops have been sent on.
        let _hushed = taken.hush.take();
        self.taken = taken;
        let turn = self.taken.run.map_or(Turn::Arriving, Turn::Waited);
        self.osc.set_turn(turn);
        self.event(event);
    }

    /// Notes when an input is taken.
    fn take_note(&mut self) -> Taken {
        self.inputs += 1;
        Taken {
            place: self.inputs,
            stops: self.others_stops(),
            hush: None,
            unsettles: false,
            run: None,
        }
    }

    /// The stops of everything so far that this listener did not send.
    fn others_stops(&self) -> BTreeMap<DocId, (u64, u64)> {
        let mut stops = self.config.stops.all();
        for (doc, (all, resets)) in &mut stops {
            let (own, own_resets) = self.own_stops.get(doc).copied().unwrap_or_default();
            *all = all.saturating_sub(own);
            *resets = resets.saturating_sub(own_resets);
        }
        stops
    }

    /// Whether everything in `doc` was stopped since the input under way was taken: `Some(true)` by a
    /// reset.
    fn stopped_since(&self, doc: DocId) -> Option<bool> {
        let (all, reset) = self.stopped_at.get(&doc).copied().unwrap_or_default();
        let now = (self.others_stops().get(&doc).copied()).unwrap_or_default();
        let then = self.taken.stops.get(&doc).copied().unwrap_or_default();
        let place = self.taken.place;
        (all > place || now.0 > then.0).then_some(reset > place || now.1 > then.1)
    }

    /// Notes a stop of everything on its way to `doc`.
    fn note_stop(&mut self, doc: DocId, reset: bool) {
        self.config.stops.add(doc, reset);
        let own = self.own_stops.entry(doc).or_default();
        *own = (own.0 + 1, own.1 + u64::from(reset));
        let at = self.stopped_at.entry(doc).or_default();
        at.0 = at.0.max(self.taken.place);
        if reset {
            at.1 = at.1.max(self.taken.place);
        }
    }

    /// What `peer`'s rights in `doc` are, and by which table, for the control loop to judge a stop by.
    fn judged(&self, peer: Peer, doc: DocId) -> Option<Box<OscJudged>> {
        let mirror = (self.docs.iter())
            .find(|d| d.doc == doc)
            .and_then(|d| d.mirror.as_ref())?;
        Some(Box::new(OscJudged {
            access: mirror.access().clone(),
            rights: self.osc.rights_of(doc, peer, &MirrorShow(mirror)),
        }))
    }

    /// Says now and then how many messages were not carried out, for a stop that came after them.
    fn log_called_off(&mut self) {
        self.listener.inputs_dropped += 1;
        let now = i64::try_from(self.now().as_millis()).unwrap_or(i64::MAX);
        if let Some(count) = self.called_off.hit(now, 1) {
            self.say_called_off(count);
        }
    }

    fn say_called_off(&self, count: u64) {
        let _ = self.post(Inbox::Log {
            level: LogLevel::Info,
            message: format!("{count} GOs or starts over OSC were dropped: {CALLED_OFF}"),
        });
    }

    /// Answers a message of `peer`'s that was not carried out; `why`: worth telling it.
    fn tell_refused(&mut self, peer: Peer, doc: DocId, asked: &Asking, why: Option<&str>) {
        self.follow_switches();
        let now = self.now();
        let shows = shows(&self.docs);
        let docs = doc_shows(&shows);
        let Some(show) = docs.into_iter().find(|d| d.doc == doc) else {
            return;
        };
        let replies = self.osc.refused(peer, now, show, asked, why);
        self.send_replies(peer, &replies);
    }

    /// Answers what is done, once the copy has it: a remote told of a new cue names it at once.
    fn tell_done(&mut self) {
        while let Some(done) = self.done.front() {
            let copy = self.docs.iter().find(|d| d.doc == done.doc);
            let behind = |d: &DocCopy| {
                (d.mirror.as_ref()).is_none_or(|copy| copy.revision() < done.revision)
            };
            if copy.is_some_and(behind) {
                return;
            }
            let Some(done) = self.done.pop_front() else {
                return;
            };
            self.follow_switches();
            let now = self.now();
            let shows = shows(&self.docs);
            if let Some(show) = doc_shows(&shows).into_iter().find(|d| d.doc == done.doc) {
                let replies = (self.osc).done(done.peer, now, show, &done.asked, &done.data);
                self.send_replies(done.peer, &replies);
            }
            self.end_if_closing(done.peer);
        }
    }

    /// As [`Self::tell_refused`], for a peer that may not send it any more.
    fn tell_denied(&mut self, peer: Peer, doc: DocId, asked: &Asking) {
        self.follow_switches();
        let now = self.now();
        let shows = shows(&self.docs);
        let docs = doc_shows(&shows);
        let Some(show) = docs.into_iter().find(|d| d.doc == doc) else {
            return;
        };
        let replies = self.osc.denied(peer, now, show, asked);
        self.send_replies(peer, &replies);
    }

    fn peer_of(&self, event: &Event) -> Option<Peer> {
        match event {
            Event::Datagram { ip, .. } => Some(Peer::Udp(*ip)),
            Event::TcpFrames { conn, .. } => {
                let ip = self.tcp.get(conn)?.ip;
                Some(Peer::Tcp { conn: *conn, ip })
            }
            _ => None,
        }
    }

    /// The Override Controls switches that are off, those set over OSC on their way included.
    fn overrides_off(&self) -> u16 {
        let published = self.config.overrides_off.load(Ordering::SeqCst);
        (self.overrides_waiting.iter())
            .fold(published, |off, &(_, switch, on)| switch.apply(off, on))
    }

    /// Has the OSC layer judge by the switches and this computer's addresses as they are now. Before
    /// anything is answered or told.
    fn follow_switches(&mut self) {
        self.osc.follow_own(&self.config.own_addresses);
        self.osc.set_overrides_off(self.overrides_off());
    }

    /// The input switch `peer` comes under, by its address alone.
    fn input_of(&self, peer: Peer) -> OverrideSwitch {
        OverrideSwitch::of_sender(self.osc.is_own(peer))
    }

    fn event(&mut self, event: Event) {
        self.follow_switches();
        self.answered = !matches!(event, Event::Datagram { text: true, .. });
        let stale = match &event {
            Event::Datagram { at, .. } | Event::TcpFrames { at, .. } => {
                at.elapsed() >= self.config.max_input_age
            }
            _ => false,
        };
        // Received messages are listed for the show log only while an open workspace logs OSC
        // input (its copy's setting): off, no text is built and nothing goes to the inbox.
        let log = self
            .docs
            .iter()
            .any(|d| d.mirror.as_ref().is_some_and(Mirror::logs_osc_in));
        self.osc.set_log_received(log);
        self.osc
            .set_input(self.peer_of(&event).map(|peer| self.input_of(peer)));
        match event {
            Event::Datagram {
                ip,
                bytes,
                at,
                text,
            } => {
                let peer = Peer::Udp(ip);
                let now = self.now();
                let arrived = at.saturating_duration_since(self.start);
                let shows = shows(&self.docs);
                let docs = doc_shows(&shows);
                // Nothing read as plain text is answered, now or later.
                self.osc.set_heavy_queries(if text {
                    HeavyQueries::Ignored
                } else {
                    HeavyQueries::Waiting
                });
                let mut outcome = self
                    .osc
                    .handle_datagram_docs(peer, now, arrived, &bytes, &docs);
                self.osc.set_heavy_queries(HeavyQueries::Waiting);
                if text {
                    outcome.replies.clear();
                }
                self.carry_out(peer, outcome, stale);
            }
            Event::TcpOpen {
                conn,
                ip,
                out,
                pending,
                close,
            } => {
                self.tcp.insert(
                    conn,
                    TcpConn {
                        ip,
                        decoder: SlipDecoder::default(),
                        out,
                        pending,
                        close,
                        last_rx: Instant::now(),
                    },
                );
            }
            // Read into frames in `read`.
            Event::TcpData { .. } => {}
            Event::TcpFrames { conn, frames, at } => {
                let now = self.now();
                let arrived = at.saturating_duration_since(self.start);
                let Some(connection) = self.tcp.get(&conn) else {
                    return;
                };
                let peer = Peer::Tcp {
                    conn,
                    ip: connection.ip,
                };
                let shows = shows(&self.docs);
                let docs = doc_shows(&shows);
                let outcome = self
                    .osc
                    .handle_frames_docs(peer, now, arrived, &frames, &docs);
                self.carry_out(peer, outcome, stale);
            }
            Event::TcpClosed { conn, half } => {
                self.cut.remove(&conn);
                if half {
                    self.close_if_answered(conn);
                } else {
                    self.close(conn);
                }
            }
        }
        self.publish();
    }

    /// Closes the connection that has been silent longest, if it has been silent for
    /// `tcp_idle_evict` and asked neither for updates nor events, to make room for a new one. A
    /// connection that completed `/connect` to a doc with a passcode is never closed this way:
    /// it is a console that was let in, and a stranger's connections must not be able to push
    /// it out (the cost: a console that vanished without closing holds its slot until a write
    /// to it fails, or keepalive notices it). With `host`, only that host's connections are
    /// candidates (it is at its own cap); the rules are the same.
    fn evict(&mut self, host: Option<IpAddr>) {
        let idle = self.config.tcp_idle_evict;
        let subscribed: HashSet<u64> = self
            .osc
            .update_subscribers(self.now())
            .into_iter()
            .chain(self.osc.listeners(self.now()))
            .filter_map(|p| match p {
                Peer::Tcp { conn, .. } => Some(conn),
                Peer::Udp(_) => None,
            })
            .collect();
        let let_in = |peer: Peer| {
            self.docs.iter().any(|d| {
                d.mirror
                    .as_ref()
                    .is_some_and(|m| m.access().requires_passcode())
                    && self.osc.is_connected_in(d.doc, peer)
            })
        };
        let victim = self
            .tcp
            .iter()
            .filter(|(conn, c)| {
                let peer = Peer::Tcp {
                    conn: **conn,
                    ip: c.ip,
                };
                host.is_none_or(|h| c.ip.to_canonical() == h)
                    && !subscribed.contains(conn)
                    && c.last_rx.elapsed() >= idle
                    && !let_in(peer)
            })
            .min_by_key(|(_, c)| c.last_rx)
            .map(|(conn, _)| *conn);
        let Some(conn) = victim else { return };
        if let Some(c) = self.tcp.remove(&conn) {
            self.osc.disconnect(Peer::Tcp { conn, ip: c.ip });
            self.closing.remove(&conn);
            c.close.notify_one();
            let _ = self.post(Inbox::Log {
                level: LogLevel::Warn,
                message: format!(
                    "OSC server closed an idle TCP connection from {} to make room",
                    c.ip
                ),
            });
        }
    }

    /// Sends what an input produced: the inputs to the control loop (each to its doc), the
    /// replies to the peer.
    fn carry_out(&mut self, peer: Peer, outcome: OscOutcome, stale: bool) {
        let OscOutcome {
            inputs,
            input_docs,
            input_asked,
            warnings,
            received,
            received_more,
            replies,
            captured,
        } = outcome;
        // Before the inputs: what they do is told to a peer that has just asked to be told.
        if self.osc.take_listening_changed() {
            self.count_listeners();
        }
        // Before the inputs, so the show log reads message, then what it did. One inbox entry
        // per datagram or read; the control loop applies the per-source limit.
        if !received.is_empty() || received_more > 0 {
            match OscLogTicket::take(&self.log_waiting, MAX_OSC_LOG_BATCHES_WAITING) {
                Some(ticket) => {
                    let ip = match peer {
                        Peer::Udp(ip) | Peer::Tcp { ip, .. } => ip,
                    };
                    let _ = self.post(Inbox::OscReceived {
                        source: format!("osc {ip}"),
                        messages: received,
                        more: received_more,
                        ticket,
                    });
                }
                None => {
                    self.listener.received_not_logged = self
                        .listener
                        .received_not_logged
                        .saturating_add(received.len() as u64)
                        .saturating_add(received_more);
                }
            }
        }
        for message in warnings {
            let _ = self.post(Inbox::Log {
                level: LogLevel::Warn,
                message,
            });
        }
        // Stale input is dropped, not replayed; a capture is no different.
        if !stale {
            for (doc, capture, address) in captured {
                let _ = self.post(Inbox::OscCaptured {
                    doc,
                    capture,
                    address,
                });
            }
        }
        for ((doc, asked), input) in input_docs.into_iter().zip(input_asked).zip(inputs) {
            let off = self.stopped_since(doc).and_then(|reset| match &input {
                OscInput::Transport(action) => called_off(action, reset),
                OscInput::Here(here) => here.called_off(reset),
                _ => None,
            });
            if let Some(off) = off {
                if off == CalledOff::Refused {
                    self.log_called_off();
                    if self.answered {
                        self.tell_refused(peer, doc, &asked, Some(CALLED_OFF));
                    }
                }
                continue;
            }
            // What stops cues is wanted however late it is: whatever held it up (the control loop
            // behind) held the show's other input up too.
            if stale && !stops_cues(&input) {
                self.listener.inputs_dropped += 1;
            } else {
                let _ = self.forward(peer, doc, input, asked);
            }
        }
        self.send_replies(peer, &replies);
    }

    fn send_replies(&mut self, peer: Peer, replies: &[OscMessage]) {
        match peer {
            Peer::Udp(_) => {
                for reply in replies {
                    if let Ok(bytes) = encode_message(reply) {
                        self.send(peer, bytes);
                    }
                }
            }
            // One queue entry for all of a read's replies: a wildcard can make a thousand.
            Peer::Tcp { conn, .. } => {
                let mut framed = Vec::new();
                for reply in replies {
                    if let Ok(bytes) = encode_message(reply) {
                        framed.extend_from_slice(&slip_encode(&bytes));
                    }
                }
                if !framed.is_empty() {
                    self.queue_tcp(conn, framed);
                }
            }
        }
    }

    /// `false`: there was no room for it.
    fn forward(&mut self, peer: Peer, doc: DocId, input: OscInput, asked: Asking) -> bool {
        let room =
            (self.config.max_inflight).saturating_mul(1 + usize::from(has_room_kept(&input)));
        if self.inflight.len() >= room {
            self.listener.inputs_dropped += 1;
            return false;
        }
        let (word, asks) = match &input {
            OscInput::Here(here) => (here.word(), here.asks_live()),
            _ => (None, false),
        };
        // A switch to Show Mode is not what a flood of edits may keep out.
        let edits = word.is_some_and(|word| !word.switches_mode());
        let answer = (asks || word.is_some()).then(OscAnswer::default);
        let done = self.done.iter().filter(|done| done.asks == asks).count();
        let (counted, why) = if asks {
            (&mut self.reads, TOO_MANY_READS)
        } else {
            (&mut self.words, TOO_MANY_WORDS)
        };
        if (asks || edits) && counted.len() + done >= MAX_WORDS_WAITING {
            self.listener.inputs_dropped += 1;
            if self.answered {
                self.tell_refused(peer, doc, &asked, Some(why));
            }
            return false;
        }
        let id = self.next_id();
        let may_fail = match &input {
            OscInput::Transport(action) => called_off(action, false) == Some(CalledOff::Refused),
            // An edit too: only the engine knows some of what is wrong with one (an end before the start, a
            // number in use).
            input => matches!(input, OscInput::Here(_) | OscInput::Command(_)),
        };
        let stops = matches!(&input, OscInput::Transport(action) if stops_all(action));
        let judged = stops.then(|| self.judged(peer, doc)).flatten();
        let waiting = ((may_fail || stops) && self.answered).then(|| Asker {
            peer,
            doc,
            asked,
            word: answer.clone(),
        });
        self.inflight.insert(id, waiting);
        if asks {
            self.reads.insert(id);
        } else if edits {
            self.words.insert(id);
        }
        let ip = match peer {
            Peer::Udp(ip) | Peer::Tcp { ip, .. } => ip,
        };
        if let OscInput::Override { switch, enabled } = input {
            let sent = self.post(Inbox::Override {
                id,
                switch,
                enabled,
                reply: self.reply_tx.clone(),
            });
            if sent.is_err() {
                self.inflight.remove(&id);
            } else {
                self.overrides_waiting.push((id, switch, enabled));
            }
            return true;
        }
        if let OscInput::Here(here) = input {
            let sent = self.post(Inbox::OscHere {
                doc,
                input: self.input_of(peer),
                id,
                here,
                source: format!("osc {ip}"),
                answer: answer.unwrap_or_default(),
                reply: self.reply_tx.clone(),
            });
            if sent.is_err() {
                self.inflight.remove(&id);
                self.words.remove(&id);
                self.reads.remove(&id);
            }
            return true;
        }
        let Some(message) = input.into_client_message(id) else {
            self.inflight.remove(&id);
            return true;
        };
        // Just before the input, so the show log says where a GO came from and which workspace
        // it was for: an un-prefixed GO is one input per open doc (DX-02). Only transport
        // actions are triggers: a command is an edit, and a chatty controller sending those
        // must not double the inbox traffic. The doc goes in the detail, not the source, which
        // the log's per-source rate limit counts by.
        if matches!(message, ClientMessage::Transport { .. }) {
            let name = self
                .docs
                .iter()
                .find(|d| d.doc == doc)
                .and_then(|d| d.mirror.as_ref())
                .map(|m| MirrorShow(m).workspace_name().into_owned())
                .unwrap_or_default();
            let _ = self.post(Inbox::Trigger {
                source: format!("osc {ip}"),
                detail: super::osc_trigger(&message, &name, doc),
            });
        }
        if let ClientMessage::Transport { action, .. } = &message
            && stops_all(action)
        {
            self.note_stop(doc, matches!(action, TransportAction::ResetAll));
        }
        // To the doc it is for, as on a connection bound to it.
        let sent = self.post(Inbox::Osc {
            doc,
            input: self.input_of(peer),
            message,
            judged,
            reply: self.reply_tx.clone(),
        });
        if sent.is_err() {
            self.inflight.remove(&id);
        }
        true
    }

    /// Sends one encoded OSC message to `peer`: UDP to its address on the reply port (its own, if it set one with `/udpReplyPort`), TCP
    /// SLIP-framed on its connection. Never waits: a full buffer or queue loses the message
    /// (counted).
    fn send(&mut self, peer: Peer, bytes: Vec<u8>) {
        let sent = match peer {
            Peer::Udp(ip) => {
                let port = self
                    .osc
                    .reply_port(peer, self.now())
                    .unwrap_or(self.config.reply_port);
                if self.fail_udp_sends > 0 {
                    self.fail_udp_sends -= 1;
                    false
                } else {
                    self.udp
                        .try_send_to(&bytes, SocketAddr::new(ip, port))
                        .is_ok()
                }
            }
            Peer::Tcp { conn, .. } => {
                self.queue_tcp(conn, slip_encode(&bytes));
                return;
            }
        };
        if !sent {
            self.listener.send_failed += 1;
        }
    }

    /// Queues already framed bytes for a TCP connection, unless it or all connections together
    /// hold too much unwritten data already (counted as `send_failed`).
    fn queue_tcp(&mut self, conn: u64, framed: Vec<u8>) -> bool {
        let len = framed.len();
        let queued = self.tcp.get(&conn).is_some_and(|c| {
            let over = c.pending.load(Ordering::Relaxed).saturating_add(len)
                > MAX_TCP_PENDING_BYTES
                || self
                    .pending_total
                    .load(Ordering::Relaxed)
                    .saturating_add(len)
                    > MAX_TCP_PENDING_TOTAL;
            if over {
                return false;
            }
            c.pending.fetch_add(len, Ordering::Relaxed);
            self.pending_total.fetch_add(len, Ordering::Relaxed);
            if c.out.try_send(framed).is_ok() {
                return true;
            }
            c.pending.fetch_sub(len, Ordering::Relaxed);
            self.pending_total.fetch_sub(len, Ordering::Relaxed);
            false
        });
        if !queued {
            self.listener.send_failed += 1;
        }
        queued
    }

    /// Tells every peer subscribed to `doc` what changed in it (NET-05).
    fn fan_out(&mut self, doc: DocId, updates: &[Update]) {
        if updates.is_empty() {
            return;
        }
        self.follow_switches();
        let now = self.now();
        let Some(mirror) = self
            .docs
            .iter()
            .find(|d| d.doc == doc)
            .and_then(|d| d.mirror.as_ref())
        else {
            return;
        };
        // A doc no packet has reached yet still has subscribers: those who asked before it opened.
        self.osc.open_doc(doc, now, mirror.access());
        // Updates carry cue data, so only subscribers that may view this doc get them (judged
        // now, so a table edit takes effect at once).
        let subscribers: Vec<_> = self
            .osc
            .update_subscribers_in(doc, now)
            .into_iter()
            .filter(|&p| self.osc.may_receive_updates(doc, p, mirror.access()))
            .filter(|&p| !self.osc.is_output_off(p))
            .collect();
        if subscribers.is_empty() {
            return;
        }
        let workspace = upper(mirror.workspace_id());
        let passcode_set = mirror.access().requires_passcode();
        for update in updates {
            let message = update_message(&workspace, update);
            let Some(bytes) = self.osc.encode_update(&message) else {
                continue;
            };
            for &peer in &subscribers {
                if self
                    .osc
                    .update_allowed(doc, peer, now, bytes.len(), passcode_set)
                {
                    self.send(peer, bytes.clone());
                }
            }
        }
        self.publish();
    }
}

impl Actor {
    /// What the control loop tells of `doc` for those who listen.
    fn show_event(&mut self, doc: DocId, event: ShowEvent) {
        let event = match event {
            ShowEvent::Whole(whole) => Happened::Whole(whole),
            ShowEvent::Went { cue, audition } => {
                if let Some(copy) = self.copy_mut(doc) {
                    copy.gone.push(cue);
                }
                let event = match audition {
                    true => CueEvent::AuditionGo,
                    false => CueEvent::Go,
                };
                Happened::Cue(event, Some(cue))
            }
        };
        self.tell_events(doc, &[event]);
    }

    /// Sends `events` of `doc` to the peers that listen to them and may view it. Each has a number of
    /// messages it may be sent, and all together have one: a burst must not keep this task from the
    /// input behind it. An event that does not fit is left out whole and counted.
    fn tell_events(&mut self, doc: DocId, events: &[Happened]) {
        if events.is_empty() {
            return;
        }
        self.follow_switches();
        let now = self.now();
        let mirror = self.docs.iter().find(|d| d.doc == doc);
        let Some(mirror) = mirror.and_then(|d| d.mirror.as_ref()) else {
            return;
        };
        // Judged now, as for updates.
        let mut listeners: Vec<(Listener, Vec<u8>, u64)> = (self.osc.listeners_in(doc, now))
            .filter(|l| (self.osc).may_receive_updates(doc, l.peer, mirror.access()))
            .filter(|l| !self.osc.is_output_off(l.peer))
            .map(|l| (l, Vec::new(), 0))
            .collect();
        if listeners.is_empty() {
            return;
        }
        (self.events_pace).refill(now, ALL_EVENT_BURST, ALL_EVENTS_PER_SEC);
        let passcode_set = mirror.access().requires_passcode();
        let mut datagrams: Vec<(Peer, Vec<u8>)> = Vec::new();
        let mut left_out = 0;
        for event in events {
            let of_event = Listening::of(*event);
            let urgent = is_urgent(*event);
            let mut messages = None;
            for (listener, framed, queued) in &mut listeners {
                let wanted = listener.listening.both(of_event);
                let count = wanted.count();
                if count == 0 {
                    continue;
                }
                let before = (listener.pace, self.events_pace);
                if !listener.pace.take(count, urgent)
                    || !(urgent || self.events_pace.take(count, true))
                {
                    (listener.pace, self.events_pace) = before;
                    left_out += count;
                    continue;
                }
                let messages = messages.get_or_insert_with(|| {
                    let facts = match event {
                        Happened::Cue(_, cue) => mirror.facts(*cue),
                        Happened::Whole(_) => Facts::default(),
                    };
                    encoded(*event, &facts)
                });
                let asked = (messages.iter())
                    .filter(|(part, _)| !wanted.both(*part).is_empty())
                    .map(|(_, bytes)| bytes);
                let lens = asked.clone().map(Vec::len);
                let peer = listener.peer;
                if !(self.osc).event_allowed(doc, peer, now, lens, passcode_set, urgent) {
                    (listener.pace, self.events_pace) = before;
                    left_out += count;
                    continue;
                }
                match peer {
                    // One entry of its queue for all of them, or a burst would fill it.
                    Peer::Tcp { .. } => {
                        asked.for_each(|bytes| framed.extend_from_slice(&slip_encode(bytes)));
                        *queued += count;
                    }
                    Peer::Udp(_) => datagrams.extend(asked.map(|bytes| (peer, bytes.clone()))),
                }
            }
        }
        for (listener, framed, queued) in listeners {
            self.osc.note_told(doc, &listener);
            if let Peer::Tcp { conn, .. } = listener.peer
                && !framed.is_empty()
                && !self.queue_tcp(conn, framed)
            {
                left_out += queued;
            }
        }
        for (peer, bytes) in datagrams {
            self.send(peer, bytes);
        }
        self.listener.events_left_out = self.listener.events_left_out.saturating_add(left_out);
        self.publish();
    }
}

/// The messages of `event` as they are sent, each with what a peer must listen to for it.
fn encoded(event: Happened, facts: &Facts) -> Vec<(Listening, Vec<u8>)> {
    (messages(event, facts).into_iter())
        .filter_map(|(part, message)| Some((part, encode_message(&message).ok()?)))
        .collect()
}

/// The copies as the dispatcher reads them, in open order. A doc with no copy yet is left out:
/// input that may reach it waits until it has one (`Actor::take`).
fn shows(docs: &[DocCopy]) -> Vec<(DocId, MirrorShow<'_>)> {
    docs.iter()
        .filter_map(|d| d.mirror.as_ref().map(|m| (d.doc, MirrorShow(m))))
        .collect()
}

fn doc_shows<'a>(shows: &'a [(DocId, MirrorShow<'a>)]) -> Vec<DocShow<'a>> {
    shows
        .iter()
        .map(|(doc, show)| DocShow {
            doc: *doc,
            show: show as &dyn OscShow,
        })
        .collect()
}

/// The OSC message for an update, as QLab 5 sends them: ids in upper
/// case, `__root__` in lower case, no arguments but the playhead's cue.
fn update_message(workspace: &str, update: &Update) -> OscMessage {
    let base = format!("/update/workspace/{workspace}");
    match update {
        Update::Id(id) => {
            let id = match id {
                UpdateId::Cue(cue) => upper(cue),
                UpdateId::List(list) => upper(list),
                UpdateId::Root => "__root__".to_owned(),
            };
            OscMessage {
                addr: format!("{base}/cue_id/{id}"),
                args: Vec::new(),
            }
        }
        Update::Playhead { list, cue } => OscMessage {
            addr: format!("{base}/cueList/{}/playbackPosition", upper(list)),
            // Past the end there is no argument at all.
            args: cue.map(|c| OscType::String(upper(c))).into_iter().collect(),
        },
        Update::Dashboard => OscMessage {
            addr: format!("{base}/dashboard"),
            args: Vec::new(),
        },
        Update::LiveFadePreview => OscMessage {
            addr: format!("{base}/liveFadePreview"),
            args: Vec::new(),
        },
        Update::AlwaysAudition => OscMessage {
            addr: format!("{base}/alwaysAudition"),
            args: Vec::new(),
        },
        Update::AuditionMonitors => OscMessage {
            addr: format!("{base}/auditionMonitors"),
            args: Vec::new(),
        },
    }
}
/// Whether moving from the table `old` to `new` can take something away from a session: a row
/// was removed or has other rights, or the No Passcode rights changed. Only adding rows keeps
/// sessions, so that adding a passcode mid-show does not make every UDP console connect again.
pub(crate) fn access_changed(old: &OscAccess, new: &OscAccess) -> bool {
    old.no_passcode != new.no_passcode
        || old.passcodes.iter().any(|row| !new.passcodes.contains(row))
}

// ---------------------------------------------------------------------------------------------
// The server and its port

/// What the OSC settings page shows (QLab 5, Network, OSC Access): the port OSC listens on, whether
/// its sockets are open, and why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscState {
    /// The port in use while `open`; else the port asked for and not opened.
    pub port: u16,
    pub open: bool,
    /// Why the last start or change of port failed (cleared by the next success).
    pub error: Option<String>,
}

/// The OSC sockets and their tasks, which live on a runtime of their own so a change of port can
/// stop them without touching the UI's WebSocket server.
struct Live {
    runtime: tokio::runtime::Runtime,
    running: Running,
}

struct Inner {
    live: Option<Live>,
    port: u16,
    error: Option<String>,
}

/// The ports a workspace's settings ask for: OSC (UDP and TCP) and plain text (UDP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspacePorts {
    pub osc: u16,
    pub text: u16,
}

impl WorkspacePorts {
    pub fn of(settings: &openlab_core::WorkspaceSettings) -> Self {
        Self {
            osc: settings.osc_port,
            text: settings.osc_text_port,
        }
    }

    /// Whether either is not the app-wide one, so the workspace needs a listener of its own.
    pub fn own_listener(self) -> bool {
        self.osc != openlab_core::DEFAULT_OSC_PORT
            || self.text != openlab_core::DEFAULT_OSC_TEXT_PORT
    }

    /// The ports it listens on that are not the app-wide ones.
    fn own(self) -> impl Iterator<Item = OwnPort> {
        let osc = (self.osc != openlab_core::DEFAULT_OSC_PORT).then_some(OwnPort::Osc(self.osc));
        let text =
            (self.text != openlab_core::DEFAULT_OSC_TEXT_PORT).then_some(OwnPort::Text(self.text));
        osc.into_iter().chain(text)
    }
}

/// A port one or more workspaces set for themselves: an OSC port (UDP and TCP) or a plain-text one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OwnPort {
    Osc(u16),
    Text(u16),
}

/// Whether a listener serving `only` (`None`: every workspace) serves `workspace`.
fn serves(only: Option<&Members>, workspace: WorkspaceId) -> bool {
    only.is_none_or(|ids| ids.contains(workspace))
}

/// The listener of a port workspaces set for themselves: the workspaces it serves, which all hear
/// what comes in on it (shared with its actor), and why it is not open.
struct PortListener {
    members: Arc<Members>,
    live: Option<Live>,
    error: Option<String>,
}

/// The workspaces with a port of their own, as last asked for, and the listeners of those ports.
#[derive(Default)]
struct Workspaces {
    wanted: Vec<(WorkspaceId, WorkspacePorts)>,
    each: HashMap<OwnPort, PortListener>,
}

/// The OSC server: the app-wide listener (OSC on 53000 and plain text on 53535, every workspace)
/// and one listener for each port workspaces set for themselves, serving every workspace that set
/// it, each on a runtime of its own so closing one stops its sockets and nothing else. A port that
/// cannot be bound leaves its listener off with the reason kept; the others go on.
pub struct OscServer {
    inbox: Sender<Inbox>,
    config: OscConfig,
    slot: TapSlot,
    inner: Mutex<Inner>,
    workspaces: Mutex<Workspaces>,
}

impl std::fmt::Debug for OscServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OscServer").finish_non_exhaustive()
    }
}

impl OscServer {
    /// Tries to open `config`'s port. A failure is logged and the server stays off (the UI protocol
    /// is unaffected); `state` says so.
    pub fn start(config: OscConfig, inbox: Sender<Inbox>, slot: TapSlot) -> Arc<Self> {
        if let Err(why) = config.own_addresses.follow() {
            let _ = inbox.send(Inbox::Log {
                level: LogLevel::Warn,
                message: format!("only the loopback address counts as this computer's: {why}"),
            });
        }
        let first = open(&config, &inbox);
        let (live, error) = match first {
            Ok((live, tap)) => {
                slot.set_app(Some(tap));
                (Some(live), None)
            }
            Err(why) => {
                let _ = inbox.send(Inbox::Log {
                    level: LogLevel::Warn,
                    message: format!("OSC server is off: {why}"),
                });
                (None, Some(why))
            }
        };
        Arc::new(Self {
            inbox,
            inner: Mutex::new(Inner {
                live,
                port: config.port,
                error,
            }),
            config,
            slot,
            workspaces: Mutex::new(Workspaces::default()),
        })
    }

    pub(crate) fn stops(&self) -> &StopCounts {
        &self.config.stops
    }

    /// Tells the listeners which Override Controls switches are off.
    pub fn publish_overrides(&self, off: u16) {
        self.config.overrides_off.store(off, Ordering::SeqCst);
    }

    /// This computer's addresses, kept up to date.
    pub(crate) fn own_addresses(&self) -> Arc<OwnAddresses> {
        Arc::clone(&self.config.own_addresses)
    }

    /// Whether anyone listens to events, and what was left out for them.
    pub(crate) fn listeners(&self) -> &Listeners {
        &self.config.listeners
    }

    /// The cue each playlist is on, as the control loop publishes it.
    pub fn playlist_currents(&self) -> Arc<PlaylistCurrents> {
        Arc::clone(&self.config.playlist_currents)
    }

    /// Tells them the cue each playlist of `doc` is on; empty: none, or the doc closed.
    pub(crate) fn publish_playlist_currents(
        &self,
        doc: DocId,
        current: impl Iterator<Item = (CueId, CueId)>,
    ) {
        self.config.playlist_currents.set(doc, current);
    }

    /// Tells them how long double-GO protection of `doc` goes on; `None`: it is over.
    pub(crate) fn publish_go_window(&self, doc: DocId, left: Option<Duration>) {
        self.config.go_windows.set(doc, left);
    }

    pub fn state(&self) -> OscState {
        let inner = crate::lock(&self.inner);
        OscState {
            port: inner
                .live
                .as_ref()
                .map_or(inner.port, |l| l.running.ports.udp),
            open: inner.live.is_some(),
            error: inner.error.clone(),
        }
    }

    /// The app-wide plain-text port: its port, whether it is open, and why not. `None` when this
    /// server has none (a test engine).
    pub fn text_state(&self) -> Option<OscTextState> {
        let port = self.config.text_port?;
        let inner = crate::lock(&self.inner);
        Some(text_state_of(
            port,
            inner.live.as_ref(),
            inner.error.as_ref(),
        ))
    }

    pub fn ports(&self) -> Option<OscPorts> {
        crate::lock(&self.inner)
            .live
            .as_ref()
            .map(|l| l.running.ports)
    }

    pub fn stats(&self) -> Option<OscListenerStats> {
        crate::lock(&self.inner)
            .live
            .as_ref()
            .map(|l| l.running.stats())
    }

    /// The ports of the listener on `workspace`'s own OSC port, if it is open.
    pub fn workspace_ports(&self, workspace: WorkspaceId) -> Option<OscPorts> {
        crate::lock(&self.workspaces)
            .each
            .iter()
            .find(|(port, l)| {
                matches!(port, OwnPort::Osc(_)) && l.live.is_some() && l.members.contains(workspace)
            })?
            .1
            .live
            .as_ref()
            .map(|l| l.running.ports)
    }

    /// What `workspace`, whose port settings are `ports`, hears OSC on: the listener of its own
    /// OSC port (asked for by [`Self::sync_workspaces`]), else the app-wide one's for a workspace
    /// on that port. A port asked for and not yet looked at is closed with no reason.
    pub fn workspace_state(&self, workspace: WorkspaceId, ports: WorkspacePorts) -> OscState {
        if ports.osc == openlab_core::DEFAULT_OSC_PORT {
            return self.state();
        }
        let workspaces = crate::lock(&self.workspaces);
        match workspaces.each.get(&OwnPort::Osc(ports.osc)) {
            Some(l) if l.members.contains(workspace) => OscState {
                port: l
                    .live
                    .as_ref()
                    .map_or(ports.osc, |live| live.running.ports.udp),
                open: l.live.is_some(),
                error: l.error.clone(),
            },
            _ => OscState {
                port: ports.osc,
                open: false,
                error: None,
            },
        }
    }

    /// What `workspace` hears plain text on, as [`Self::workspace_state`] for OSC: the app-wide
    /// port's state for a workspace on 53535 (`None` when this server has none), else its own.
    pub fn workspace_text_state(
        &self,
        workspace: WorkspaceId,
        ports: WorkspacePorts,
    ) -> Option<OscTextState> {
        if ports.text == openlab_core::DEFAULT_OSC_TEXT_PORT {
            return self.text_state();
        }
        let workspaces = crate::lock(&self.workspaces);
        Some(match workspaces.each.get(&OwnPort::Text(ports.text)) {
            Some(l) if l.members.contains(workspace) => {
                text_state_of(ports.text, l.live.as_ref(), l.error.as_ref())
            }
            _ => OscTextState {
                port: ports.text,
                open: false,
                error: None,
            },
        })
    }

    /// Makes the listeners of the ports workspaces set for themselves match `wanted` (a workspace
    /// and the ports it set; one on both app-wide ports is not listed). Workspaces that set the
    /// same port share its listener and each acts on what comes in there (QLab: every workspace
    /// listening on a port acts on a message to it).
    ///
    /// A listener stays open while its port is wanted: a workspace that joins or leaves it
    /// changes its members in place, so the TCP peers and `/connect` sessions of the others are
    /// kept (an operator closing one show must not log a console out of another). A workspace
    /// that moved to a port that cannot be bound keeps the port it had until the new one opens,
    /// but only while no other workspace asks for that port: a console of the one that does must
    /// not fire a show the operator moved off it.
    /// A listener no one wants any more is closed after the new ones are opened, except one whose
    /// number a new listener of the other kind needs, which is closed first. A listener that
    /// failed is tried again whenever `wanted` changes, for the port may have been freed. The
    /// same list again is a no-op.
    pub fn sync_workspaces(&self, wanted: &[(WorkspaceId, WorkspacePorts)]) {
        let mut workspaces = crate::lock(&self.workspaces);
        if workspaces.wanted == wanted {
            return;
        }
        workspaces.wanted = wanted.to_vec();
        let asked = asked_ports(wanted);
        let asked_of = |port: OwnPort| {
            asked
                .iter()
                .find(|(p, _)| *p == port)
                .map(|(_, ids)| ids.as_slice())
        };

        // Failed listeners go, to be tried again below. A listener not asked for whose number a
        // new one of the other kind binds (OSC's UDP socket and plain text cannot share one)
        // closes before that one opens.
        let first: Vec<OwnPort> = workspaces
            .each
            .iter()
            .filter(|(port, l)| {
                l.live.is_none()
                    || (asked_of(**port).is_none()
                        && asked.iter().any(|(p, _)| {
                            p.number() == port.number()
                                && workspaces.each.get(p).is_none_or(|l| l.live.is_none())
                        }))
            })
            .map(|(port, _)| *port)
            .collect();
        for port in first {
            self.close_listener(&mut workspaces, port);
        }

        for (port, ids) in &asked {
            if !workspaces.each.contains_key(port) {
                let listener = self.open_listener(*port, ids.clone());
                workspaces.each.insert(*port, listener);
            }
        }

        // Each open listener now serves the workspaces that ask for its port, and, while no
        // workspace asks for it, those that left it for a port that did not open. One left with
        // none closes.
        let mut gone = Vec::new();
        for (port, listener) in &workspaces.each {
            let asked_here = asked_of(*port);
            let mut target: Vec<WorkspaceId> = asked_here.unwrap_or_default().to_vec();
            for id in listener.members.get() {
                if asked_here.is_none()
                    && !target.contains(&id)
                    && kept_for(id, *port, wanted, &workspaces.each)
                {
                    target.push(id);
                }
            }
            if target.is_empty() {
                gone.push(*port);
                continue;
            }
            let before = listener.members.get();
            if before.len() != target.len() || !target.iter().all(|id| before.contains(id)) {
                listener.members.set(target);
                if let Some(live) = &listener.live {
                    live.running.relist();
                }
            }
        }
        for port in gone {
            self.close_listener(&mut workspaces, port);
        }
    }

    /// Opens the listener of `port` for the workspaces `ids`; one that cannot be opened is kept
    /// off with the reason, and logged.
    fn open_listener(&self, port: OwnPort, ids: Vec<WorkspaceId>) -> PortListener {
        let members = Arc::new(Members::new(ids));
        let mut config = self.config.clone();
        let what = match port {
            OwnPort::Osc(number) => {
                config.serve_osc = true;
                config.port = number;
                config.text_port = None;
                format!("OSC for workspaces on port {number}")
            }
            OwnPort::Text(number) => {
                config.serve_osc = false;
                config.text_port = Some(number);
                format!("OSC plain text for workspaces on port {number}")
            }
        };
        config.only_workspaces = Some(members.clone());
        match open(&config, &self.inbox) {
            Ok((live, tap)) => {
                self.slot.set_own(port, Some(tap));
                PortListener {
                    members,
                    live: Some(live),
                    error: None,
                }
            }
            Err(why) => {
                let _ = self.inbox.send(Inbox::Log {
                    level: LogLevel::Warn,
                    message: format!("{what} is off: {why}"),
                });
                PortListener {
                    members,
                    live: None,
                    error: Some(why),
                }
            }
        }
    }

    /// Closes the listener of `port`, if any, and waits for its sockets to go.
    fn close_listener(&self, workspaces: &mut Workspaces, port: OwnPort) {
        self.slot.set_own(port, None);
        if let Some(live) = workspaces.each.remove(&port).and_then(|l| l.live) {
            // Waited for: the next listener on this port, or on another a workspace has just
            // moved to, may want it.
            stop_and_wait(live);
        }
    }

    /// Drops an identical message from the same peer closer than `window` to the last (zero
    /// drops none), from the next message on, on every listener.
    pub fn set_duplicate_window(&self, window: Duration) {
        let ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
        self.config.window_ms.store(ms, Ordering::Relaxed);
    }

    /// Stops the server (the engine is going down).
    pub fn stop(&self) {
        let old = crate::lock(&self.inner).live.take();
        self.slot.set_app(None);
        if let Some(old) = old {
            old.runtime.shutdown_background();
        }
        let mut workspaces = crate::lock(&self.workspaces);
        workspaces.wanted.clear();
        for (port, listener) in workspaces.each.drain() {
            self.slot.set_own(port, None);
            if let Some(live) = listener.live {
                live.runtime.shutdown_background();
            }
        }
    }
}

impl OwnPort {
    fn number(self) -> u16 {
        match self {
            OwnPort::Osc(n) | OwnPort::Text(n) => n,
        }
    }
}

/// Each own port `wanted` asks for and the workspaces that ask for it, in the order asked.
fn asked_ports(wanted: &[(WorkspaceId, WorkspacePorts)]) -> Vec<(OwnPort, Vec<WorkspaceId>)> {
    let mut asked: Vec<(OwnPort, Vec<WorkspaceId>)> = Vec::new();
    for &(id, ports) in wanted {
        for port in ports.own() {
            match asked.iter_mut().find(|(p, _)| *p == port) {
                Some((_, ids)) if !ids.contains(&id) => ids.push(id),
                Some(_) => {}
                None => asked.push((port, vec![id])),
            }
        }
    }
    asked
}

/// Whether workspace `id`, which `port` serves and which no longer asks for it, keeps it: it is
/// open and asks for another port of the same kind, of its own, whose listener did not open: the
/// port it had goes on working until the new one listens, so a typo or a port another program
/// holds does not cut a console off mid-show. The caller keeps it only while no other workspace
/// asks for `port`.
fn kept_for(
    id: WorkspaceId,
    port: OwnPort,
    wanted: &[(WorkspaceId, WorkspacePorts)],
    each: &HashMap<OwnPort, PortListener>,
) -> bool {
    let Some((_, ports)) = wanted.iter().find(|(w, _)| *w == id) else {
        return false;
    };
    let now = match port {
        OwnPort::Osc(_) => OwnPort::Osc(ports.osc),
        OwnPort::Text(_) => OwnPort::Text(ports.text),
    };
    now != port && ports.own().any(|p| p == now) && each.get(&now).is_some_and(|l| l.live.is_none())
}

/// Windows' WSAEACCES: a bind refused because another socket holds the port for its exclusive use
/// (system services bind UDP ports that way) or the port is in a range the system reserves.
const WSAEACCES: i32 = 10013;

/// Why a bind failed, in words an operator who picked the port can act on. A taken port reads the
/// same on every platform; `windows` says how to read the raw OS error.
pub(crate) fn bind_failure(e: &io::Error, windows: bool) -> String {
    if e.kind() == io::ErrorKind::AddrInUse {
        "it is already in use".to_owned()
    } else if windows && e.raw_os_error() == Some(WSAEACCES) {
        "it is already in use or reserved by the system".to_owned()
    } else {
        e.to_string()
    }
}

/// Binds the plain-text UDP socket on `port`, with the OSC server's address.
fn bind_text(config: &OscConfig, port: u16) -> Result<StdUdp, String> {
    let socket = bind_udp(SocketAddr::new(config.bind, port)).map_err(|e| {
        format!(
            "could not listen on {}:{}: {}",
            config.bind,
            port,
            bind_failure(&e, cfg!(windows))
        )
    })?;
    socket
        .set_nonblocking(true)
        .map_err(|e| format!("could not listen on {}:{port}: {e}", config.bind))?;
    Ok(socket)
}

/// How long closing a workspace's listener waits for its sockets to close.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// Stops a listener and waits, up to [`STOP_WAIT`], until its tasks and so its sockets are gone,
/// so its ports can be bound again at once (a runtime stopped in the background frees them a
/// moment later, and a bind made meanwhile fails as in use). The wait is on a thread of its own:
/// the caller may be inside another runtime, where a runtime cannot be waited for. A listener
/// that takes longer is left to finish in the background.
fn stop_and_wait(live: Live) {
    let (done_tx, done) = std::sync::mpsc::channel();
    let stopper = std::thread::Builder::new()
        .name("openlab-osc-stop".into())
        .spawn(move || {
            live.runtime.shutdown_timeout(STOP_WAIT);
            let _ = done_tx.send(());
        });
    if stopper.is_ok() {
        let _ = done.recv_timeout(STOP_WAIT + Duration::from_millis(100));
    }
}

/// The plain-text state of a listener given `port`: open while it reads that port; why not is the
/// plain-text port's own failure, or the whole listener's.
fn text_state_of(port: u16, live: Option<&Live>, error: Option<&String>) -> OscTextState {
    let running = live.map(|l| &l.running);
    OscTextState {
        port: running.and_then(|r| r.text_port).unwrap_or(port),
        open: running.is_some_and(|r| r.text_port.is_some()),
        error: running.map_or(error, |r| r.text_error.as_ref()).cloned(),
    }
}

/// Binds `config`'s ports and starts the server on a runtime of its own.
fn open(config: &OscConfig, inbox: &Sender<Inbox>) -> Result<(Live, Tap), String> {
    let bound = bind(config)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("openlab-osc")
        .enable_io()
        .enable_time()
        .build()
        .map_err(|e| format!("could not start the OSC runtime: {e}"))?;
    let (running, tap) = start(&runtime, bound, config.clone(), inbox.clone())
        .ok_or_else(|| "the OSC sockets could not be registered".to_owned())?;
    Ok((Live { runtime, running }, tap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_taken_for_exclusive_use_on_windows_reads_as_in_use() {
        let in_use = io::Error::from(io::ErrorKind::AddrInUse);
        assert_eq!(bind_failure(&in_use, false), "it is already in use");
        assert_eq!(bind_failure(&in_use, true), "it is already in use");
        let exclusive = io::Error::from_raw_os_error(WSAEACCES);
        assert_eq!(
            bind_failure(&exclusive, true),
            "it is already in use or reserved by the system"
        );
        // Elsewhere the number means something else, so the OS's own words are kept.
        assert_eq!(bind_failure(&exclusive, false), exclusive.to_string());
        let other = io::Error::other("no route");
        assert_eq!(bind_failure(&other, true), "no route");
    }

    #[tokio::test]
    async fn accepted_connections_have_keepalive_on() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = TcpStream::connect(addr).await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        assert!(!socket2::SockRef::from(&stream).keepalive().unwrap());
        keep_alive(&stream);
        assert!(socket2::SockRef::from(&stream).keepalive().unwrap());
    }

    /// Bytes on their way into the queue as the connection is given up on are counted off too:
    /// they would else count against every connection for good.
    #[tokio::test]
    async fn a_writer_that_gives_up_counts_off_what_was_still_being_queued() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = TcpStream::connect(addr).await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let no_more = std::net::Shutdown::Write;
        socket2::SockRef::from(&stream).shutdown(no_more).unwrap();
        let (dead, pending) = (Arc::new(Notify::new()), Arc::new(AtomicUsize::new(10)));
        let (out, queue) = mpsc::channel(4);
        out.try_send(vec![0; 4]).unwrap();
        let on_its_way = out.reserve().await.unwrap();
        let writer = tokio::spawn(tcp_writer(
            Arc::new(stream),
            queue,
            Duration::from_secs(60),
            dead.clone(),
            [pending.clone(), Arc::new(AtomicUsize::new(10))],
        ));
        dead.notified().await;
        on_its_way.send(vec![0; 6]);
        // `out` is still there: only what is on its way is waited for.
        writer.await.unwrap();
        assert_eq!(pending.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_host_at_its_connection_cap_does_not_take_another_hosts_slot() {
        let hosts = Arc::new(HostSlots::default());
        let a: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
        let b: IpAddr = Ipv4Addr::new(10, 0, 0, 2).into();
        let held: Vec<_> = (0..2).filter_map(|_| hosts.try_take(a, 2)).collect();
        assert_eq!(held.len(), 2);
        assert!(
            hosts.try_take(a, 2).is_none(),
            "a third connection from one host"
        );
        let other = hosts.try_take(b, 2);
        assert!(other.is_some(), "another host was refused");
        // A closed connection gives its host's slot back, and an idle host leaves no entry.
        drop(held);
        assert!(hosts.try_take(a, 2).is_some());
        drop(other);
        assert_eq!(hosts.open.lock().unwrap().len(), 0);
    }
}
