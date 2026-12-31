// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The OSC listeners over real UDP and TCP sockets on 127.0.0.1,
//! against a stand-in control thread, plus one run in front of the real control loop. Waits are
//! on the sockets or on a notification; the timeouts are hang guards only.

use crate::common::{IN_USE, TRIES, port_listened_on, rights, test_port, text};
use crate::session::Ws;
use crate::show;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::show::{cue, id, list_id, workspace};
use crossbeam_channel::{Receiver, Sender};
use openlab_audio::Mixer;
use openlab_core::protocol::DocId;
use openlab_core::protocol::{
    ClientMessage, DocumentState, OkBody, Outcome, Request, RequestId, RuntimeChange,
    ServerMessage, Snapshot, TransportAction, Upsert, WireCueState, WireWarning,
};
use openlab_core::stage_link::{FromStage, LINK_VERSION, encode};
use openlab_core::{CueKind, GroupMode, OscAccess, OscPasscode, OscRights, Workspace, WorkspaceId};
use openlab_engine::control::{
    Backend, Control, Inbox, OUTBOUND_CAPACITY, OscLogTicket, OutboundTx, Outgoing, ReplyTx, Sent,
    outbound_channel, runner,
};
use openlab_engine::net::{
    Behind, HELD_FRAME_COST, MAX_HELD_BYTES_PER_PEER, MAX_HELD_INPUTS, MAX_OSC_LOG_BATCHES_WAITING,
    OscConfig, OscListenerStats, ServerConfig, TAP_QUEUE, WorkspacePorts, WsServer,
};
use openlab_engine::osc::{
    Address, PlayheadTarget, SlipDecoder, SlipEvent, Verb, decode_packet, encode_message,
    slip_encode,
};
use openlab_engine::stage::StageHostConfig;
use rosc::{OscMessage, OscType};
use serde_json::{Value, json};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::Notify;

/// Only against a hang: a slow machine takes over 20 s for the work of some tests here.
const GUARD: Duration = Duration::from_secs(60);

/// Runs `f` within [`GUARD`], or fails the test naming `what`.
async fn guard<F: std::future::Future>(what: &str, f: F) -> F::Output {
    match tokio::time::timeout(GUARD, f).await {
        Ok(out) => out,
        Err(_) => panic!("hang: {what} took longer than {GUARD:?}"),
    }
}

#[derive(Default)]
struct Stand {
    /// The hushes asked for, with how many stops, and their ends.
    hushes: Mutex<Vec<(RequestId, Option<usize>)>>,
    workspace: Mutex<Option<Workspace>>,
    seen: Mutex<Vec<ClientMessage>>,
    logs: Mutex<Vec<String>>,
    /// `Inbox::Trigger` (source, detail) pairs, in arrival order.
    triggers: Mutex<Vec<(String, String)>>,
    /// `Inbox::OscReceived` (source, message) pairs, in arrival order.
    received: Mutex<Vec<(String, String)>>,
    /// `Inbox::OscReceived` batches taken, and their tickets while `hold_log` is set (a control
    /// thread that has not got round to them).
    batches: std::sync::atomic::AtomicUsize,
    hold_log: std::sync::atomic::AtomicBool,
    log_tickets: Mutex<Vec<OscLogTicket>>,
    /// While set, transports and commands are not answered.
    mute: std::sync::atomic::AtomicBool,
    /// While set, snapshot answers wait for [`Stand::release`].
    hold: std::sync::atomic::AtomicBool,
    held: Mutex<Vec<(ReplyTx, Vec<ServerMessage>)>>,
    /// While set, the second doc's snapshot answers wait for [`Stand::release`] too.
    hold_second: std::sync::atomic::AtomicBool,
    /// A second open doc ([`DOC2`]), for the multi-doc tests; `None` while it is closed.
    second: Mutex<Option<Workspace>>,
    /// The active list [`DOC`]'s snapshots tell.
    active: Mutex<Option<openlab_core::CueListId>>,
    changed: Notify,
}

impl Stand {
    /// Waits until `pred` holds for the control thread's record.
    async fn wait_for(&self, what: &str, pred: impl Fn(&Stand) -> bool) {
        guard(what, async {
            loop {
                if pred(self) {
                    return;
                }
                self.changed.notified().await;
            }
        })
        .await;
    }

    async fn wait_seen(&self, what: &str, pred: impl Fn(&[ClientMessage]) -> bool) {
        self.wait_for(what, |c| pred(&c.seen.lock().unwrap())).await;
    }

    /// What was sent besides the OSC server's own snapshot requests.
    /// Snapshot requests so far.
    fn snapshot_requests(&self) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    ClientMessage::Request {
                        request: Request::Snapshot,
                        ..
                    }
                )
            })
            .count()
    }

    /// Holds `answer` while `switch` is on, else sends it. The check and the push are one step
    /// under the `held` lock, so [`Stand::release`] cannot slip between them and strand it.
    fn answer_or_hold(
        &self,
        switch: &std::sync::atomic::AtomicBool,
        reply: ReplyTx,
        answer: Vec<ServerMessage>,
    ) {
        let mut held = self.held.lock().unwrap();
        if switch.load(std::sync::atomic::Ordering::SeqCst) {
            held.push((reply, answer));
            return;
        }
        drop(held);
        for m in answer {
            let _ = reply.send(m);
        }
    }

    /// Answers the held snapshot requests, and the ones after them at once.
    fn release(&self) {
        // Under the `held` lock, like the check in `answer_or_hold`: a request that saw the
        // switch on is in the list before it is drained, never after.
        let mut held = self.held.lock().unwrap();
        self.hold.store(false, std::sync::atomic::Ordering::SeqCst);
        self.hold_second
            .store(false, std::sync::atomic::Ordering::SeqCst);
        for (reply, answer) in held.drain(..) {
            for m in answer {
                let _ = reply.send(m);
            }
        }
    }

    fn set_name(&self, name: &str) {
        self.workspace.lock().unwrap().as_mut().unwrap().cue_lists[0].cues[0].name = name.into();
    }

    fn inputs(&self) -> Vec<ClientMessage> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|m| {
                !matches!(
                    m,
                    ClientMessage::Request {
                        request: Request::Snapshot,
                        ..
                    }
                )
            })
            .cloned()
            .collect()
    }
}

fn snapshot(ws: &Workspace, revision: u64) -> Snapshot {
    Snapshot {
        revision,
        runtime_seq: 0,
        document: DocumentState {
            midi_capture: None,
            path: None,
            dirty: false,
            can_undo: false,
            can_redo: false,
            undo_name: None,
            redo_name: None,
            show_mode: false,
            live_fade_preview: false,
            osc_capture: None,
            always_audition: false,
            network_held_back: Vec::new(),
        },
        workspace: ws.clone(),
        cue_states: vec![],
        problems: vec![],
        group_warnings: vec![],
        // Every list has an entry, as in the engine's.
        playheads: (ws.cue_lists.iter())
            .map(|l| openlab_core::protocol::PlayheadEntry {
                list: l.id,
                cue: None,
                rev: 1,
            })
            .collect(),
        active_list: None,
        previewing: vec![],
        previews_fading: Vec::new(),
        played: vec![],
        playlist_next: vec![],
        warnings: vec![],
        media_durations: vec![],
        shown_times: Vec::new(),
        auditioning: Vec::new(),
    }
}

fn ok(id: RequestId) -> ServerMessage {
    ServerMessage::Result {
        id,
        outcome: Outcome::Ok(OkBody {
            revision: None,
            data: None,
        }),
    }
}

/// Answers snapshots from the workspace the test set and everything else with `ok`.
fn control_thread(rx: &Receiver<Inbox>, c: &Stand) {
    while let Ok(msg) = rx.recv() {
        match msg {
            // The OSC side asks which docs are open as an app connection does: one,
            // [`DOC`]. Not recorded: `snapshot_requests` counts the doc's.
            Inbox::Conn {
                doc: None,
                message:
                    ClientMessage::Request {
                        id,
                        request: Request::Snapshot,
                    },
                timing: None,
                reply,
            } => {
                let ws = c.workspace.lock().unwrap().clone().unwrap();
                let info = |doc, ws: &Workspace| openlab_core::protocol::WorkspaceInfo {
                    doc,
                    workspace_id: ws.id,
                    name: ws.name.clone(),
                    path: None,
                    dirty: false,
                    path_hash: None,
                    from_template: false,
                    host: None,
                };
                let mut workspaces = vec![info(DOC, &ws)];
                if let Some(second) = c.second.lock().unwrap().as_ref() {
                    workspaces.push(info(DOC2, second));
                }
                let _ = reply.send(ServerMessage::Workspaces { workspaces });
                let _ = reply.send(ok(id));
                c.changed.notify_one();
            }
            // The second doc's snapshot: its workspace, or `no_workspace` once it is closed.
            Inbox::Conn {
                doc: Some(DOC2),
                message:
                    ClientMessage::Request {
                        id,
                        request: Request::Snapshot,
                    },
                timing: None,
                reply,
            } => {
                c.seen.lock().unwrap().push(ClientMessage::Request {
                    id,
                    request: Request::Snapshot,
                });
                let second = c.second.lock().unwrap().clone();
                let answer = match second {
                    Some(ws) => vec![
                        ServerMessage::Snapshot {
                            snapshot: Box::new(snapshot(&ws, 0)),
                        },
                        ok(id),
                    ],
                    None => vec![ServerMessage::Result {
                        id,
                        outcome: Outcome::Error(openlab_core::protocol::ErrorBody::new(
                            openlab_core::protocol::ErrorCode::NoWorkspace,
                            "closed",
                        )),
                    }],
                };
                c.answer_or_hold(&c.hold_second, reply, answer);
                c.changed.notify_one();
            }
            Inbox::Client { message, reply }
            | Inbox::Conn { message, reply, .. }
            | Inbox::Osc { message, reply, .. } => {
                c.seen.lock().unwrap().push(message.clone());
                match message {
                    ClientMessage::Request {
                        id,
                        request: Request::Snapshot,
                    } => {
                        let ws = c.workspace.lock().unwrap().clone().unwrap();
                        let snapshot = Box::new(Snapshot {
                            active_list: *c.active.lock().unwrap(),
                            ..snapshot(&ws, 0)
                        });
                        let answer = vec![ServerMessage::Snapshot { snapshot }, ok(id)];
                        c.answer_or_hold(&c.hold, reply, answer);
                    }
                    ClientMessage::Transport { id, .. } | ClientMessage::Command { id, .. }
                        if !c.mute.load(std::sync::atomic::Ordering::SeqCst) =>
                    {
                        let _ = reply.send(ok(id));
                    }
                    _ => {}
                }
                c.changed.notify_one();
            }
            Inbox::OscHush { id, stops, .. } => {
                c.hushes.lock().unwrap().push((id, Some(stops.len())));
                c.changed.notify_one();
            }
            Inbox::OscHushOver { id, .. } => c.hushes.lock().unwrap().push((id, None)),
            Inbox::Log { message, .. } => {
                c.logs.lock().unwrap().push(message);
                c.changed.notify_one();
            }
            Inbox::Trigger { source, detail } => {
                c.triggers.lock().unwrap().push((source, detail));
                c.changed.notify_one();
            }
            Inbox::OscReceived {
                source,
                messages,
                ticket,
                ..
            } => {
                let mut held = c.received.lock().unwrap();
                held.extend(messages.into_iter().map(|m| (source.clone(), m)));
                drop(held);
                c.batches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if c.hold_log.load(std::sync::atomic::Ordering::SeqCst) {
                    c.log_tickets.lock().unwrap().push(ticket);
                }
                c.changed.notify_one();
            }
            // Its playhead stands on cue 1 of the active list, and never moves.
            Inbox::OscHere {
                doc,
                id,
                here,
                source,
                reply,
                ..
            } => {
                let list = c.active.lock().unwrap().unwrap_or(list_id());
                let (name, action) = here_action(&here.address, list);
                let ws = if doc == DOC { &c.workspace } else { &c.second };
                let of = ws.lock().unwrap().as_ref().map(|ws| ws.name.clone());
                let of = of.unwrap_or_default();
                let detail = format!("transport {name}, workspace {of:?} (doc {doc})");
                c.triggers.lock().unwrap().push((source, detail));
                c.seen
                    .lock()
                    .unwrap()
                    .push(ClientMessage::Transport { id, action });
                if !c.mute.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = reply.send(ok(id));
                }
                c.changed.notify_one();
            }
            Inbox::AppsGone | Inbox::AppConnected { .. } => {}
            _ => break,
        }
    }
}

/// What the control loop makes of a message for the active list or its playhead, on cue 1.
fn here_action(
    address: &Address,
    list: openlab_core::CueListId,
) -> (&'static str, TransportAction) {
    let cue = id(1);
    match address {
        Address::Go => {
            let audition = false;
            ("go", TransportAction::Go { list, audition })
        }
        Address::Playhead(PlayheadTarget::Next) | Address::Select(PlayheadTarget::Next) => {
            ("playhead_next", TransportAction::PlayheadNext { list })
        }
        Address::Playhead(_) | Address::Select(_) => (
            "playhead_previous",
            TransportAction::PlayheadPrevious { list },
        ),
        Address::Cue {
            verb: Verb::HardStop,
            ..
        } => ("hard_stop", TransportAction::HardStop { cue }),
        other => panic!("{other:?}"),
    }
}

/// The one doc the stand-in plays.
const DOC: openlab_core::protocol::DocId = openlab_core::protocol::DocId(0);
/// The second doc some tests open beside it.
const DOC2: openlab_core::protocol::DocId = openlab_core::protocol::DocId(1);

/// The control loop's outbound channel as the stand-in uses it: every message is about [`DOC`].
struct Out(OutboundTx);

impl Out {
    /// Opens the channel as the engine does: the list of open docs comes first.
    fn new(tx: OutboundTx, ws: &Workspace) -> Self {
        let list = ServerMessage::Workspaces {
            workspaces: vec![openlab_core::protocol::WorkspaceInfo {
                doc: DOC,
                workspace_id: ws.id,
                name: ws.name.clone(),
                path: None,
                dirty: false,
                path_hash: None,
                from_template: false,
                host: None,
            }],
        };
        tx.try_send(Outgoing::all(list).into()).unwrap();
        Self(tx)
    }

    async fn send(
        &self,
        m: ServerMessage,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<Sent>> {
        self.0.send(Outgoing::doc(DOC, m).into()).await
    }
}

struct Fix {
    server: WsServer,
    out: Out,
    inbox: Sender<Inbox>,
    control: Arc<Stand>,
    thread: Option<thread::JoinHandle<()>>,
    /// Sends datagrams to the server and receives its replies (the reply port is its own).
    udp: UdpSocket,
    udp_port: u16,
    tcp_port: u16,
}

impl Drop for Fix {
    fn drop(&mut self) {
        self.server.stop();
        let _ = self.inbox.send(Inbox::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn test_workspace() -> Workspace {
    let mut ws = workspace(vec![
        cue(
            1,
            CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Timeline,
                children: vec![],
            },
        ),
        cue(
            2,
            CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Timeline,
                children: vec![],
            },
        ),
    ]);
    ws.cue_lists[0].cues[0].name = "Opening".into();
    ws
}

/// No Passcode has no rights; one passcode has all (what a v3 show with a passcode migrates to).
fn single_passcode(code: &str) -> openlab_core::OscAccess {
    openlab_core::OscAccess {
        no_passcode: openlab_core::OscRights::NONE,
        passcodes: vec![openlab_core::OscPasscode {
            passcode: code.into(),
            rights: openlab_core::OscRights::ALL,
        }],
    }
}

fn with_passcode(code: &str) -> Workspace {
    let mut ws = test_workspace();
    ws.settings.osc_access = single_passcode(code);
    ws
}

/// A loopback UDP socket whose receive buffer holds the largest datagram: Windows truncates one
/// bigger than the buffer, which is smaller than 64 KiB by default.
fn big_udp() -> UdpSocket {
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
    socket.set_recv_buffer_size(1 << 20).unwrap();
    socket
        .bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into())
        .unwrap();
    socket.set_nonblocking(true).unwrap();
    UdpSocket::from_std(socket.into()).unwrap()
}

async fn fixture(ws: Workspace) -> Fix {
    fixture_with(ws, |_| {}).await
}

async fn fixture_with(ws: Workspace, tune: impl FnOnce(&mut OscConfig)) -> Fix {
    fixture_held(ws, false, tune).await
}

/// Input ages out by the real clock, and a machine too busy to run the engine's threads for that long
/// loses a test's GO or edit as an operator's of long ago: the tests about age set a limit of their own.
pub(crate) const NEVER_TOO_OLD: Duration = Duration::from_secs(3600);

/// `hold`: the first snapshot request is not answered until [`Stand::release`].
async fn fixture_held(ws: Workspace, hold: bool, tune: impl FnOnce(&mut OscConfig)) -> Fix {
    let udp = big_udp();
    let mut osc = OscConfig {
        bind: Ipv4Addr::LOCALHOST.into(),
        port: 0,
        reply_port: udp.local_addr().unwrap().port(),
        // Most tests send the same message again and again; the one about repeats turns it on.
        duplicate_window: Duration::ZERO,
        max_input_age: NEVER_TOO_OLD,
        ..OscConfig::default()
    };
    tune(&mut osc);
    let (inbox, rx) = crossbeam_channel::unbounded();
    let (out, outbound) = outbound_channel(OUTBOUND_CAPACITY);
    let out = Out::new(out, &ws);
    let control = Arc::new(Stand::default());
    *control.workspace.lock().unwrap() = Some(ws);
    control
        .hold
        .store(hold, std::sync::atomic::Ordering::SeqCst);
    let server = WsServer::start(
        inbox.clone(),
        outbound,
        ServerConfig {
            osc: Some(osc),
            ..ServerConfig::default()
        },
    )
    .unwrap();
    let ports = server.osc_ports().expect("osc did not bind");
    let thread = {
        let control = control.clone();
        thread::spawn(move || control_thread(&rx, &control))
    };
    Fix {
        server,
        out,
        inbox,
        control,
        thread: Some(thread),
        udp,
        udp_port: ports.udp,
        tcp_port: ports.tcp,
    }
}

fn msg(addr: &str, args: Vec<OscType>) -> OscMessage {
    OscMessage {
        addr: addr.into(),
        args,
    }
}

impl Fix {
    fn udp_target(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.udp_port))
    }

    async fn udp_send(&self, m: &OscMessage) {
        self.udp
            .send_to(&encode_message(m).unwrap(), self.udp_target())
            .await
            .unwrap();
    }

    async fn udp_send_raw(&self, bytes: &[u8]) {
        self.udp.send_to(bytes, self.udp_target()).await.unwrap();
    }

    /// The next datagram on the reply port.
    async fn udp_recv(&self) -> OscMessage {
        let mut buf = vec![0u8; 70_000];
        let (n, _) = guard("waiting for a UDP reply", self.udp.recv_from(&mut buf))
            .await
            .unwrap();
        let mut messages = decode_packet(&buf[..n]).unwrap();
        assert_eq!(messages.len(), 1);
        messages.remove(0)
    }

    async fn tcp(&self) -> Tcp {
        let stream = guard(
            "connecting",
            TcpStream::connect((Ipv4Addr::LOCALHOST, self.tcp_port)),
        )
        .await
        .unwrap();
        stream.set_nodelay(true).unwrap();
        Tcp {
            stream,
            decoder: SlipDecoder::default(),
            frames: Vec::new(),
        }
    }

    fn stats(&self) -> OscListenerStats {
        self.server.osc_stats().unwrap()
    }

    /// Sends `m` then `/version` (answered in turn) and returns the JSON replies to `m`.
    async fn udp_ask(&self, m: &OscMessage) -> Vec<Value> {
        self.udp_send(m).await;
        self.udp_send(&msg("/version", vec![])).await;
        let mut replies = Vec::new();
        loop {
            let r = self.udp_recv().await;
            if r.addr == "/reply/version" {
                return replies;
            }
            replies.push(body(&r));
        }
    }

    /// A round trip that proves what was sent before it was handled: the server answers
    /// `/version` in turn with everything else (QLab sends no reply to `/updates` or to actions).
    async fn udp_sync(&self) {
        self.udp_send(&msg("/version", vec![])).await;
        assert_eq!(self.udp_recv().await.addr, "/reply/version");
    }

    /// As [`Fix::udp_sync`], skipping the replies to what was sent before.
    async fn udp_sync_past_replies(&self) {
        self.udp_send(&msg("/version", vec![])).await;
        while self.udp_recv().await.addr != "/reply/version" {}
    }

    async fn udp_subscribe(&self) {
        self.udp_send(&msg("/updates", vec![OscType::Int(1)])).await;
        self.udp_sync().await;
    }

    /// Waits until the listener's counters satisfy `pred` (no sleeping: yields to the server's
    /// threads until it does, within the guard).
    async fn wait_stats(&self, what: &str, pred: impl Fn(&OscListenerStats) -> bool) {
        let done = tokio::time::timeout(GUARD, async {
            while !pred(&self.stats()) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(done.is_ok(), "hang: {what}: {:?}", self.stats());
    }
}

struct Tcp {
    stream: TcpStream,
    decoder: SlipDecoder,
    frames: Vec<Vec<u8>>,
}

impl Tcp {
    /// As [`Fix::udp_sync`].
    async fn sync(&mut self) {
        self.send(&msg("/version", vec![])).await;
        assert_eq!(self.recv().await.unwrap().addr, "/reply/version");
    }

    async fn subscribe(&mut self) {
        self.send(&msg("/updates", vec![OscType::Int(1)])).await;
        self.sync().await;
    }

    async fn write(&self, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            self.stream.writable().await.unwrap();
            match self.stream.try_write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}"),
            }
        }
    }

    /// Like `write`, but `false` (instead of a panic) once the server has closed the connection.
    async fn try_write_all(&self, bytes: &[u8]) -> bool {
        let mut rest = bytes;
        while !rest.is_empty() {
            if self.stream.writable().await.is_err() {
                return false;
            }
            match self.stream.try_write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return false,
            }
        }
        true
    }

    async fn send(&self, m: &OscMessage) {
        self.write(&slip_encode(&encode_message(m).unwrap())).await;
    }

    /// The next message from the server, or `None` when it closed the connection.
    async fn recv(&mut self) -> Option<OscMessage> {
        guard("waiting for a TCP message", async {
            loop {
                if !self.frames.is_empty() {
                    let frame = self.frames.remove(0);
                    let mut messages = decode_packet(&frame).unwrap();
                    assert_eq!(messages.len(), 1);
                    return Some(messages.remove(0));
                }
                self.stream.readable().await.unwrap();
                let mut buf = [0u8; 4096];
                match self.stream.try_read(&mut buf) {
                    Ok(0) => return None,
                    Ok(n) => {
                        let mut events = Vec::new();
                        self.decoder.feed(&buf[..n], &mut events);
                        for e in events {
                            match e {
                                SlipEvent::Frame(f) => self.frames.push(f),
                                other => panic!("{other:?}"),
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    // A refused connection may be reset instead of closed.
                    Err(_) => return None,
                }
            }
        })
        .await
    }
}

/// The JSON of a `/reply...` message.
fn body(m: &OscMessage) -> Value {
    assert!(m.addr.starts_with("/reply/"), "{}", m.addr);
    let [OscType::String(s)] = m.args.as_slice() else {
        panic!("{m:?}")
    };
    serde_json::from_str(s).unwrap()
}

/// The workspace id as QLab (and so the OSC server) writes it: upper case.
fn ws_id() -> String {
    workspace(vec![]).id.to_string().to_uppercase()
}

fn go() -> ClientMessage {
    ClientMessage::Transport {
        id: RequestId(0),
        action: TransportAction::Go {
            list: list_id(),
            audition: false,
        },
    }
}

/// The inputs as the control thread saw them, with request ids blanked out.
fn blank_ids(inputs: Vec<ClientMessage>) -> Vec<ClientMessage> {
    inputs
        .into_iter()
        .map(|m| match m {
            ClientMessage::Transport { action, .. } => ClientMessage::Transport {
                id: RequestId(0),
                action,
            },
            ClientMessage::Command { command, .. } => ClientMessage::Command {
                id: RequestId(0),
                command,
                coalesce: None,
            },
            other => other,
        })
        .collect()
}

fn is_input(m: &ClientMessage) -> bool {
    !matches!(
        m,
        ClientMessage::Request {
            request: Request::Snapshot,
            ..
        }
    )
}

#[tokio::test]
async fn go_over_udp_reaches_control() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("/go", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(blank_ids(f.control.inputs()), vec![go()]);
    // The workspace-prefixed form, and a cue started by its number.
    f.udp_send(&msg(&format!("/workspace/{}/go", ws_id()), vec![]))
        .await;
    f.udp_send(&msg("/cue/2/start", vec![])).await;
    f.control
        .wait_seen("three inputs", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 3
        })
        .await;
    let inputs = blank_ids(f.control.inputs());
    assert_eq!(inputs[1], go());
    assert_eq!(
        inputs[2],
        ClientMessage::Transport {
            id: RequestId(0),
            action: TransportAction::Start {
                cue: id(2),
                audition: false
            },
        }
    );
}

#[tokio::test]
async fn an_osc_input_is_announced_to_control_with_its_source_before_the_input() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("/go", |seen| seen.iter().any(is_input))
        .await;
    // Sent just before the input on the same channel: already there when the input is.
    assert_eq!(
        *f.control.triggers.lock().unwrap(),
        vec![(
            "osc 127.0.0.1".to_owned(),
            "transport go, workspace \"test\" (doc 0)".to_owned()
        )]
    );
}

/// [`test_workspace`] with its OSC input log on (the Logs page's received tick).
fn logging_workspace() -> Workspace {
    let mut ws = test_workspace();
    ws.settings.log_osc_in = true;
    ws
}

#[tokio::test]
async fn every_received_message_is_announced_with_address_and_arguments_handled_or_not() {
    let f = fixture(logging_workspace()).await;
    f.udp_send(&msg("/cue/1/name", vec![text("Renamed")])).await;
    f.udp_send(&msg(
        "/nothing/here",
        vec![OscType::Int(3), OscType::Float(0.5), OscType::Bool(true)],
    ))
    .await;
    // A TCP peer's message is announced the same way, with its own address as the source.
    let t = f.tcp().await;
    t.send(&msg("/go", vec![])).await;
    f.control
        .wait_for("three messages", |c| c.received.lock().unwrap().len() >= 3)
        .await;
    let held = f.control.received.lock().unwrap().clone();
    let source = "osc 127.0.0.1".to_owned();
    assert!(held.contains(&(source.clone(), "/cue/1/name \"Renamed\"".to_owned())));
    assert!(held.contains(&(source.clone(), "/nothing/here 3 0.5 true".to_owned())));
    assert!(held.contains(&(source, "/go".to_owned())));
}

#[tokio::test]
async fn a_bundle_announces_each_of_its_messages() {
    let f = fixture(logging_workspace()).await;
    let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
        timetag: rosc::OscTime {
            seconds: 0,
            fractional: 1,
        },
        content: vec![
            rosc::OscPacket::Message(msg("/a", vec![])),
            rosc::OscPacket::Message(msg("/b", vec![OscType::Int(1)])),
        ],
    });
    f.udp_send_raw(&rosc::encoder::encode(&bundle).unwrap())
        .await;
    f.control
        .wait_for("both messages", |c| c.received.lock().unwrap().len() >= 2)
        .await;
    let held: Vec<String> = f
        .control
        .received
        .lock()
        .unwrap()
        .iter()
        .map(|(_, m)| m.clone())
        .collect();
    assert_eq!(held, ["/a", "/b 1"]);
}

/// M3: with no workspace logging OSC input (QLab's default), received messages cost the
/// control thread nothing: no batch is sent, the inputs still go.
#[tokio::test]
async fn received_messages_are_not_announced_while_no_workspace_logs_osc_input() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/nothing/here", vec![OscType::Int(3)]))
        .await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_for("the GO", |c| !c.triggers.lock().unwrap().is_empty())
        .await;
    f.udp_sync_past_replies().await;
    assert!(f.control.received.lock().unwrap().is_empty());
    assert_eq!(
        f.control.batches.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

/// M3: while the control thread has not taken the received batches already sent, a flood adds
/// no more to its inbox: the messages are counted as not logged and reported, and once it
/// catches up the log resumes.
#[tokio::test]
async fn a_flood_while_the_control_thread_is_behind_queues_no_more_log_batches() {
    let f = fixture(logging_workspace()).await;
    f.control
        .hold_log
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for n in 0..100 {
        f.udp_send(&msg(&format!("/nothing/{n}"), vec![])).await;
    }
    // `/version` is a received message too: 101 in all.
    f.udp_sync_past_replies().await;
    f.wait_stats("the flood counted", |s| {
        s.received_not_logged + MAX_OSC_LOG_BATCHES_WAITING as u64 == 101 - s.udp_dropped
    })
    .await;
    f.control
        .wait_for("the batches taken", |c| {
            c.batches.load(std::sync::atomic::Ordering::SeqCst) == MAX_OSC_LOG_BATCHES_WAITING
        })
        .await;
    assert_eq!(
        f.control.received.lock().unwrap()[0].1,
        "/nothing/0",
        "the first ones are logged"
    );
    // The control thread catches up: the next message is logged again.
    f.control
        .hold_log
        .store(false, std::sync::atomic::Ordering::SeqCst);
    f.control.log_tickets.lock().unwrap().clear();
    f.udp_send(&msg("/after", vec![])).await;
    f.control
        .wait_for("the next message", |c| {
            c.received
                .lock()
                .unwrap()
                .iter()
                .any(|(_, m)| m == "/after")
        })
        .await;
}

#[tokio::test]
async fn an_osc_edit_is_not_announced_as_a_trigger() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/cue/1/name", vec![text("Renamed")])).await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("both inputs", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
    // Only the transport is a trigger; the edit would otherwise fill the log (DX-02).
    assert_eq!(
        *f.control.triggers.lock().unwrap(),
        vec![(
            "osc 127.0.0.1".to_owned(),
            "transport go, workspace \"test\" (doc 0)".to_owned()
        )]
    );
}

#[tokio::test]
async fn request_ids_are_reserved() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("/go", |seen| seen.iter().any(is_input))
        .await;
    for m in f.control.seen.lock().unwrap().iter() {
        let (ClientMessage::Transport { id, .. } | ClientMessage::Request { id, .. }) = m else {
            continue;
        };
        assert!(id.0 >= 1 << 63 && id.0 != u64::MAX, "{id:?}");
    }
}

#[tokio::test]
async fn go_over_tcp_reaches_control() {
    let f = fixture(test_workspace()).await;
    let t = f.tcp().await;
    t.send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("/go", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(blank_ids(f.control.inputs()), vec![go()]);
}

#[tokio::test]
async fn property_read_reply_arrives_at_the_reply_port_over_udp() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    let reply = f.udp_recv().await;
    assert_eq!(reply.addr, "/reply/cue/1/name");
    let json = body(&reply);
    assert_eq!(json["status"], "ok");
    assert_eq!(json["data"], "Opening");
    assert_eq!(json["workspace_id"], ws_id());
    // A cue that is not there is an error reply, and nothing reached control.
    f.udp_send(&msg("/cue/99/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["status"], "error");
    assert!(f.control.inputs().is_empty());
}

#[tokio::test]
async fn tcp_replies_are_slip_framed_on_the_same_connection() {
    let f = fixture(test_workspace()).await;
    let mut t = f.tcp().await;
    t.send(&msg(
        "/cue_id/00000000-0000-0000-0000-000000000001/name",
        vec![],
    ))
    .await;
    let reply = t.recv().await.unwrap();
    assert_eq!(body(&reply)["data"], "Opening");
}

/// Heavy queries wait behind the rest of what has arrived: of one read, the message after them
/// is answered first and the GO after that carried out, and then each of them is answered.
#[tokio::test]
async fn heavy_queries_are_answered_after_the_input_behind_them() {
    let f = fixture(test_workspace()).await;
    let mut t = f.tcp().await;
    let mut read = Vec::new();
    for addr in ["/cueLists", "/cue/*/name", "/cue/1/name", "/go"] {
        read.extend(slip_encode(&encode_message(&msg(addr, vec![])).unwrap()));
    }
    t.write(&read).await;
    let mut order: Vec<String> = Vec::new();
    while order.last().is_none_or(|a| a != "/reply/cue/*/name") {
        order.push(t.recv().await.unwrap().addr);
    }
    order.dedup();
    assert_eq!(
        order,
        ["/reply/cue/1/name", "/reply/cueLists", "/reply/cue/*/name"]
    );
    f.control
        .wait_seen("/go", |seen| seen.iter().any(is_input))
        .await;
}

/// A client that asks and ends its side of the connection at once, as a script does, still gets
/// each answer, and then the connection ends.
#[tokio::test]
async fn a_client_that_half_closes_after_its_queries_gets_the_answers() {
    // Held until the queries and the close behind them are both in.
    let f = fixture_held(test_workspace(), true, |_| {}).await;
    let mut t = f.tcp().await;
    let mut read = Vec::new();
    for addr in ["/cueLists", "/runningCues", "/cue/*/name"] {
        read.extend(slip_encode(&encode_message(&msg(addr, vec![])).unwrap()));
    }
    t.write(&read).await;
    socket2::SockRef::from(&t.stream)
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
    f.wait_stats("the read and the close held", |s| s.held_inputs == 2)
        .await;
    f.control.release();
    let mut order: Vec<String> = Vec::new();
    while let Some(m) = t.recv().await {
        order.push(m.addr);
    }
    order.dedup();
    assert_eq!(
        order,
        ["/reply/cueLists", "/reply/runningCues", "/reply/cue/*/name"]
    );
    f.wait_stats("the connection gone", |s| s.tcp_connections == 0)
        .await;
}

#[tokio::test]
async fn slip_frames_split_across_reads_and_joined_in_one_read() {
    let f = fixture(test_workspace()).await;
    let mut t = f.tcp().await;
    let frame = slip_encode(&encode_message(&msg("/cue/1/name", vec![])).unwrap());
    // One byte per write: the server sees the frame in as many pieces as TCP delivers.
    for byte in &frame {
        t.write(std::slice::from_ref(byte)).await;
    }
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    // Two frames in one write, the second cut in the middle.
    let mut both = frame.clone();
    both.extend_from_slice(&frame);
    let (first, rest) = both.split_at(frame.len() + 5);
    t.write(first).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    t.write(rest).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    // A frame with a bad escape is dropped and counted; the connection goes on.
    t.write(&[0xC0, b'/', 0xDB, 0x01, 0xC0]).await;
    t.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    assert_eq!(f.stats().osc.malformed, 1);
}

#[tokio::test]
async fn passcode_refuses_udp_and_tcp_with_denied() {
    let f = fixture(with_passcode("sesame")).await;
    // UDP: denied, as QLab answers, and nothing reaches control.
    f.udp_send(&msg("/go", vec![])).await;
    let reply = f.udp_recv().await;
    assert_eq!(reply.addr, "/reply/go");
    assert_eq!(
        body(&reply),
        serde_json::json!({
            "address": format!("/workspace/{}/go", ws_id()),
            "status": "denied",
            "workspace_id": ws_id(),
        })
    );
    f.udp_send(&msg("/connect", vec![text("wrong")])).await;
    let reply = f.udp_recv().await;
    assert_eq!(reply.addr, "/reply/connect");
    assert_eq!(body(&reply)["status"], "ok");
    assert_eq!(body(&reply)["data"], "badpass");
    assert!(f.control.inputs().is_empty());
    assert_eq!(f.stats().osc.denied, 1);

    // TCP: denied.
    let mut t = f.tcp().await;
    t.send(&msg("/go", vec![])).await;
    let denied = t.recv().await.unwrap();
    assert_eq!(denied.addr, "/reply/go");
    assert_eq!(body(&denied)["status"], "denied");
    assert!(f.control.inputs().is_empty());
    assert_eq!(f.stats().osc.denied, 2);

    // After the right passcode both work.
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(
        body(&t.recv().await.unwrap())["data"],
        "ok:view|edit|control"
    );
    t.send(&msg("/go", vec![])).await;
    f.udp_send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit|control");
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("two GOs", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
}

#[tokio::test]
async fn disconnect_frees_the_session() {
    let f = fixture(with_passcode("sesame")).await;
    let mut a = f.tcp().await;
    a.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&a.recv().await.unwrap())["status"], "ok");
    a.subscribe().await;
    drop(a);
    f.wait_stats("the connection to be forgotten", |s| s.tcp_connections == 0)
        .await;
    // Updates are no longer aimed at it (that would count as a failed send), and a new
    // connection starts unauthenticated.
    f.out
        .send(ServerMessage::Runtime {
            seq: 1,
            changes: vec![RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: id(1),
                state: WireCueState::Running,
                reason: None,
                tailing: false,
            }],
        })
        .await
        .unwrap();
    let mut b = f.tcp().await;
    b.send(&msg("/go", vec![])).await;
    assert_eq!(body(&b.recv().await.unwrap())["status"], "denied");
    assert_eq!(f.stats().send_failed, 0);
}

/// The next update message: its address, and the string argument if it has one.
async fn next_update(f: &Fix) -> (String, Vec<OscType>) {
    let m = f.udp_recv().await;
    assert!(m.addr.starts_with("/update/"), "{}", m.addr);
    (m.addr, m.args)
}

#[tokio::test]
async fn updates_report_cue_edits_and_playhead_moves() {
    let f = fixture(test_workspace()).await;
    // No reply to `/updates`: QLab sends none.
    f.udp_subscribe().await;
    let ws = ws_id();
    let base = format!("/update/workspace/{ws}");

    // A cue edit: that cue, and nothing else.
    let mut edited = test_workspace().cue_lists[0].cues[0].clone();
    edited.name = "Renamed".into();
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![Upsert::Cue {
                list: list_id(),
                parent: None,
                index: 0,
                cue: Box::new(edited),
            }],
            deletes: vec![],
        })
        .await
        .unwrap();
    let (addr, args) = next_update(&f).await;
    assert_eq!(addr, format!("{base}/cue_id/{}", id(1)));
    assert!(args.is_empty());
    // The copy follows: a property read now answers with the new name (and, in order, nothing
    // else came before it).
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Renamed");

    // A playhead move: the position (the cue's id as a string), then the dashboard.
    f.out
        .send(ServerMessage::Runtime {
            seq: 1,
            changes: vec![RuntimeChange::Playhead {
                list: list_id(),
                cue: Some(id(2)),
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    let (addr, args) = next_update(&f).await;
    assert_eq!(
        addr,
        format!("{base}/cueList/{}/playbackPosition", list_id())
    );
    assert_eq!(args, vec![text(&id(2).to_string())]);
    assert_eq!(next_update(&f).await, (format!("{base}/dashboard"), vec![]));

    // Past the end: no argument at all. The same playhead again says nothing.
    f.out
        .send(ServerMessage::Runtime {
            seq: 2,
            changes: vec![RuntimeChange::Playhead {
                list: list_id(),
                cue: Some(id(2)),
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    f.out
        .send(ServerMessage::Runtime {
            seq: 3,
            changes: vec![RuntimeChange::Playhead {
                list: list_id(),
                cue: None,
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    let (addr, args) = next_update(&f).await;
    assert!(addr.ends_with("/playbackPosition"));
    assert!(args.is_empty());
    assert_eq!(next_update(&f).await.0, format!("{base}/dashboard"));

    // A cue starting: the cue, its list and the root, then the dashboard (a start).
    f.out
        .send(ServerMessage::Runtime {
            seq: 4,
            changes: vec![RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: id(2),
                state: WireCueState::Running,
                reason: None,
                tailing: false,
            }],
        })
        .await
        .unwrap();
    let got: Vec<String> = vec![
        next_update(&f).await.0,
        next_update(&f).await.0,
        next_update(&f).await.0,
        next_update(&f).await.0,
    ];
    assert_eq!(
        got,
        vec![
            format!("{base}/cue_id/{}", id(2)),
            format!("{base}/cue_id/{}", list_id()),
            format!("{base}/cue_id/__root__"),
            format!("{base}/dashboard"),
        ]
    );
    // Stopping it: the same three, and no dashboard.
    f.out
        .send(ServerMessage::Runtime {
            seq: 5,
            changes: vec![RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: id(2),
                state: WireCueState::Idle,
                reason: None,
                tailing: false,
            }],
        })
        .await
        .unwrap();
    for expected in [
        format!("{base}/cue_id/{}", id(2)),
        format!("{base}/cue_id/{}", list_id()),
        format!("{base}/cue_id/__root__"),
    ] {
        assert_eq!(next_update(&f).await.0, expected);
    }

    // /updates 0 stops them: the next thing to arrive is the reply to a read.
    f.udp_send(&msg("/updates", vec![OscType::Int(0)])).await;
    f.udp_sync().await;
    f.out
        .send(ServerMessage::Runtime {
            seq: 6,
            changes: vec![RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: id(1),
                state: WireCueState::Running,
                reason: None,
                tailing: false,
            }],
        })
        .await
        .unwrap();
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(f.udp_recv().await.addr, "/reply/cue/1/name");
}

#[tokio::test]
async fn updates_go_to_the_ip_on_the_reply_port_whatever_port_the_subscriber_sent_from() {
    let f = fixture(test_workspace()).await;
    // A second socket, on another port, subscribes: the updates still arrive on the reply port
    // (`f.udp`), keyed on the IP, as QLab's do.
    let other = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    assert_ne!(
        other.local_addr().unwrap().port(),
        f.udp.local_addr().unwrap().port()
    );
    other
        .send_to(
            &encode_message(&msg("/updates", vec![OscType::Int(1)])).unwrap(),
            f.udp_target(),
        )
        .await
        .unwrap();
    f.udp_sync().await;
    f.out
        .send(ServerMessage::Runtime {
            seq: 1,
            changes: vec![RuntimeChange::Playhead {
                list: list_id(),
                cue: Some(id(2)),
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    assert!(next_update(&f).await.0.ends_with("/playbackPosition"));
}

#[tokio::test]
async fn updates_over_tcp_arrive_on_that_connection_only() {
    let f = fixture(test_workspace()).await;
    let mut t = f.tcp().await;
    t.subscribe().await;
    let mut quiet = f.tcp().await;
    f.udp_subscribe().await;
    // A UDP subscriber is not a TCP one, and the other connection gets nothing.
    f.out
        .send(ServerMessage::Runtime {
            seq: 1,
            changes: vec![RuntimeChange::Playhead {
                list: list_id(),
                cue: Some(id(2)),
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    let on_tcp = t.recv().await.unwrap();
    assert!(on_tcp.addr.ends_with("/playbackPosition"));
    assert_eq!(on_tcp.args, vec![text(&id(2).to_string())]);
    assert!(next_update(&f).await.0.ends_with("/playbackPosition"));
    quiet.sync().await;
    drop(quiet);
}

#[tokio::test]
async fn updates_over_tcp_and_added_cues_update_the_list_and_the_root() {
    let f = fixture(test_workspace()).await;
    let mut t = f.tcp().await;
    t.subscribe().await;
    let mut added = test_workspace().cue_lists[0].cues[0].clone();
    added.id = id(3);
    added.number = Some("3".into());
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![Upsert::Cue {
                list: list_id(),
                parent: None,
                index: 2,
                cue: Box::new(added),
            }],
            deletes: vec![],
        })
        .await
        .unwrap();
    let ws = ws_id();
    // The cue, its list, the root and the dashboard: no workspace-level update.
    for expected in [
        format!("/update/workspace/{ws}/cue_id/{}", id(3)),
        format!("/update/workspace/{ws}/cue_id/{}", list_id()),
        format!("/update/workspace/{ws}/cue_id/__root__"),
        format!("/update/workspace/{ws}/dashboard"),
    ] {
        assert_eq!(t.recv().await.unwrap().addr, expected);
    }
    // The new cue is addressable.
    t.send(&msg("/cue/3/name", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
}

#[tokio::test]
async fn a_gap_in_the_numbering_rebuilds_the_copy_from_a_snapshot() {
    let f = fixture(test_workspace()).await;
    f.udp_subscribe().await;
    // The engine's workspace now differs (a cue was renamed in a message the OSC side never
    // saw); the next broadcast skips a revision.
    {
        let mut guard = f.control.workspace.lock().unwrap();
        guard.as_mut().unwrap().cue_lists[0].cues[0].name = "Changed".into();
    }
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 5,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    // The rebuilt copy differs from the old one: the root changed, and the dashboard.
    assert_eq!(
        next_update(&f).await.0,
        format!("/update/workspace/{}/cue_id/__root__", ws_id())
    );
    assert_eq!(
        next_update(&f).await.0,
        format!("/update/workspace/{}/dashboard", ws_id())
    );
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Changed");
}

#[tokio::test]
async fn a_new_passcode_in_a_snapshot_ends_every_session() {
    let f = fixture(with_passcode("sesame")).await;
    let mut t = f.tcp().await;
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    t.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    // The engine's workspace gets another passcode; a gap makes the OSC side take it.
    {
        let mut guard = f.control.workspace.lock().unwrap();
        guard.as_mut().unwrap().settings.osc_access = single_passcode("hunter2");
    }
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 9,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    // The connection must connect again, with the new passcode.
    guard("sessions to end", async {
        loop {
            t.send(&msg("/cue/1/name", vec![])).await;
            if body(&t.recv().await.unwrap())["status"] == "denied" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "badpass");
    t.send(&msg("/connect", vec![text("hunter2")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
}

/// Workspace Settings, OSC: the access switch off answers every message with `denied` and starts
/// nothing, and switching it off ends the sessions of peers that had connected.
#[tokio::test]
async fn the_osc_switch_off_denies_every_message_and_ends_sessions() {
    let f = fixture(with_passcode("sesame")).await;
    let mut t = f.tcp().await;
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    t.send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("the GO while the switch is on", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 1
        })
        .await;
    {
        let mut guard = f.control.workspace.lock().unwrap();
        guard.as_mut().unwrap().settings.osc_enabled = false;
    }
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 9,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    // Each probe is a different message: an identical one within 100 ms is dropped unanswered.
    guard("the connection to lose its rights", async {
        let mut n = 10;
        loop {
            n += 1;
            t.send(&msg(&format!("/cue/{n}/name"), vec![])).await;
            if body(&t.recv().await.unwrap())["status"] == "denied" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    // The right passcode no longer helps: /connect is refused too, and a GO over UDP as well.
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "denied");
    t.send(&msg("/go", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "denied");
    f.udp_send(&msg("/go", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["status"], "denied");
}

/// A workspace's ports with only the OSC one its own.
fn osc_only(osc: u16) -> WorkspacePorts {
    WorkspacePorts {
        osc,
        text: openlab_core::DEFAULT_OSC_TEXT_PORT,
    }
}

/// Whether `workspace` listens on each port of its own in `ports`: `None` before the engine has
/// looked, else the engine's reason why not.
fn listens(
    osc: &openlab_engine::net::OscServer,
    workspace: WorkspaceId,
    ports: WorkspacePorts,
) -> Option<Result<(), String>> {
    let mut all = Vec::new();
    if ports.osc != openlab_core::DEFAULT_OSC_PORT {
        let state = osc.workspace_state(workspace, ports);
        all.push((state.open, state.error));
    }
    if ports.text != openlab_core::DEFAULT_OSC_TEXT_PORT {
        let state = osc.workspace_text_state(workspace, ports).unwrap();
        all.push((state.open, state.error));
    }
    if let Some(why) = all.iter().find_map(|(_, error)| error.clone()) {
        return Some(Err(why));
    }
    all.iter().all(|(open, _)| *open).then_some(Ok(()))
}

/// Gives the OSC server the list `wanted` makes of a port, and returns that port: one the last
/// workspace of the list does listen on.
fn sync_on_a_port(
    osc: &openlab_engine::net::OscServer,
    wanted: impl Fn(u16) -> Vec<(WorkspaceId, WorkspacePorts)>,
) -> u16 {
    port_listened_on(|port| {
        let list = wanted(port);
        osc.sync_workspaces(&list);
        let (workspace, ports) = *list.last().unwrap();
        listens(osc, workspace, ports).unwrap_or_else(|| Err("closed, with no reason".into()))
    })
}

/// What the tests with a port of their own stand on: one another program takes first is passed over.
#[tokio::test]
async fn a_port_taken_before_the_engine_has_it_is_passed_over_for_one_it_listens_on() {
    let ws = test_workspace();
    let wid = ws.id;
    let f = fixture(ws).await;
    let osc = f.server.osc_server().unwrap();
    let mut taken = None;
    let port = port_listened_on(|port| {
        taken.get_or_insert_with(|| {
            (
                port,
                std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).unwrap(),
            )
        });
        osc.sync_workspaces(&[(wid, osc_only(port))]);
        listens(&osc, wid, osc_only(port)).unwrap()
    });
    assert_ne!(port, taken.unwrap().0);
    assert_eq!(osc.workspace_ports(wid).map(|p| p.udp), Some(port));
}

/// A workspace's ports with only the plain-text one its own.
fn text_only(text: u16) -> WorkspacePorts {
    WorkspacePorts {
        osc: openlab_core::DEFAULT_OSC_PORT,
        text,
    }
}

/// A workspace that sets a port of its own listens there too, for that workspace alone; the
/// app-wide port goes on answering, and closing the workspace's listener closes its sockets.
#[tokio::test]
async fn a_workspace_with_a_port_of_its_own_listens_there_and_the_app_port_goes_on() {
    let ws = test_workspace();
    let wid = ws.id;
    let f = fixture(ws).await;
    let osc = f.server.osc_server().unwrap();
    let own = sync_on_a_port(&osc, |own| vec![(wid, osc_only(own))]);
    let state = osc.workspace_state(wid, osc_only(own));
    assert_eq!((state.port, state.open, state.error), (own, true, None));
    assert_eq!(
        osc.workspace_ports(wid).map(|p| (p.udp, p.tcp)),
        Some((own, own))
    );
    // A GO on its own port reaches the workspace; one on the app-wide port still does.
    for port in [own, f.udp_port] {
        f.udp
            .send_to(
                &encode_message(&msg("/go", vec![])).unwrap(),
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            )
            .await
            .unwrap();
    }
    f.control
        .wait_seen("a GO on each port", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
    // Taking the port away closes it (its runtime stops in the background: the refusal may take
    // a moment) and the app-wide port is unaffected.
    osc.sync_workspaces(&[]);
    assert!(osc.workspace_ports(wid).is_none());
    guard("the workspace's port to close", async {
        loop {
            if TcpStream::connect((Ipv4Addr::LOCALHOST, own))
                .await
                .is_err()
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(osc.state().open);
    // A workspace on the app-wide port has no listener of its own and reports that port's state.
    let app = osc.workspace_state(wid, osc_only(openlab_core::DEFAULT_OSC_PORT));
    assert_eq!((app.open, app.port), (true, osc.state().port));
}

/// Two workspaces that set the same port share one listener there, both listening (QLab: both act
/// on a message to it). A port another program holds leaves every workspace that set it off with
/// the reason, one that was listening on a port of its own keeping that one; nothing else is
/// affected, and it listens once the port is free and the list next changes.
#[tokio::test]
async fn a_port_two_workspaces_set_serves_both_and_one_a_program_holds_is_tried_again_when_freed() {
    let ws = test_workspace();
    let (a, b) = (
        ws.id,
        openlab_core::WorkspaceId(uuid::Uuid::from_u128(0xb0b)),
    );
    let f = fixture(ws).await;
    let osc = f.server.osc_server().unwrap();
    let both = |port| vec![(a, osc_only(port)), (b, osc_only(port))];
    let port = osc_only(sync_on_a_port(&osc, both));
    for w in [a, b] {
        let state = osc.workspace_state(w, port);
        assert_eq!(
            (state.port, state.open, state.error),
            (port.osc, true, None)
        );
    }
    assert_eq!(osc.workspace_ports(a), osc.workspace_ports(b));
    f.udp
        .send_to(
            &encode_message(&msg("/go", vec![])).unwrap(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, port.osc)),
        )
        .await
        .unwrap();
    f.control
        .wait_seen("a GO on the shared port", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 1
        })
        .await;
    // One leaving keeps the port open for the other.
    osc.sync_workspaces(&[(a, port)]);
    assert!(osc.workspace_state(a, port).open);
    assert!(!osc.workspace_state(b, port).open);

    // Another program's port: both off with the reason, the app-wide listener goes on.
    let taken = test_port(true);
    let held = osc_only(taken.port);
    osc.sync_workspaces(&[(a, held), (b, held)]);
    for w in [a, b] {
        let state = osc.workspace_state(w, held);
        assert!(!state.open, "{state:?}");
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|e| e.contains("already in use")),
            "{state:?}"
        );
    }
    assert!(osc.workspace_ports(b).is_none());
    assert!(osc.state().open && osc.state().error.is_none());
    // The one that was listening keeps its previous port until the new one opens (#944).
    assert_eq!(osc.workspace_ports(a).map(|p| p.udp), Some(port.osc));
    let before = f.control.inputs().len();
    f.udp
        .send_to(
            &encode_message(&msg("/go", vec![])).unwrap(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, port.osc)),
        )
        .await
        .unwrap();
    f.control
        .wait_seen("a GO on the previous port", |seen| {
            seen.iter().filter(|m| is_input(m)).count() > before
        })
        .await;
    // The same list again changes nothing (no retry storm); once the port is free the next change
    // of the list opens it.
    osc.sync_workspaces(&[(a, held), (b, held)]);
    assert!(!osc.workspace_state(a, held).open);
    let mut taken = Some(taken);
    port_listened_on(|_| {
        // Another try, when another program was quicker to the port let go, has one of its own.
        let taken = taken.take().unwrap_or_else(|| test_port(true));
        let held = osc_only(taken.port);
        osc.sync_workspaces(&[(a, held), (b, held)]);
        assert!(!osc.workspace_state(a, held).open);
        drop(taken);
        osc.sync_workspaces(&[(a, held)]);
        listens(&osc, a, held).unwrap()
    });
}

#[tokio::test]
async fn updates_to_a_subscriber_are_not_held_to_the_byte_budget_of_a_stranger() {
    let f = fixture(test_workspace()).await;
    f.udp_subscribe().await;
    // 60 cue changes: three messages each (the cue, its list, the root), about 24 KiB with
    // headers, more than the 16 KiB burst a peer that may not ask is held to, and every one
    // arrives (few enough for the socket's own receive buffer).
    for seq in 1..=60u64 {
        f.out
            .send(ServerMessage::Runtime {
                seq,
                changes: vec![RuntimeChange::CueState {
                    crossfade: Default::default(),
                    cue: id(1),
                    state: if seq % 2 == 0 {
                        WireCueState::Paused
                    } else {
                        WireCueState::Running
                    },
                    reason: None,
                    tailing: false,
                }],
            })
            .await
            .unwrap();
    }
    let mut received = 0u64;
    guard("the updates to arrive", async {
        let mut buf = vec![0u8; 70_000];
        // 60 changes x (cue, list, root), and the dashboard of the first one (a start).
        while received < 181 {
            f.udp.recv_from(&mut buf).await.unwrap();
            received += 1;
        }
    })
    .await;
    assert_eq!(f.stats().osc.replies_throttled, 0);
    assert_eq!(f.stats().osc.updates_dropped, 0);
}

#[tokio::test]
async fn malformed_datagrams_are_counted_and_the_server_keeps_running() {
    let f = fixture(test_workspace()).await;
    f.udp_send_raw(&[0xFF, 0x00, 0x13]).await;
    f.udp_send_raw(b"not osc at all").await;
    f.udp_send_raw(&[]).await;
    f.udp_send_raw(b"/go\0,i\0\0").await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    assert_eq!(f.stats().osc.malformed, 4);
    assert!(f.control.inputs().is_empty());
}

#[tokio::test]
async fn the_tcp_connection_cap_refuses_the_next_connection_and_logs_it() {
    let f = fixture_with(test_workspace(), |c| c.max_tcp_connections = 2).await;
    let mut a = f.tcp().await;
    let mut b = f.tcp().await;
    for t in [&mut a, &mut b] {
        t.send(&msg("/cue/1/name", vec![])).await;
        assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    }
    let mut c = f.tcp().await;
    assert!(c.recv().await.is_none(), "a third connection was served");
    assert_eq!(f.stats().tcp_refused, 1);
    f.control
        .wait_for("the refusal log", |c| {
            c.logs
                .lock()
                .unwrap()
                .iter()
                .any(|l| l == "OSC server refused 1 connection(s): connection limit reached")
        })
        .await;
    // Closing one connection frees its slot.
    drop(a);
    guard("a slot to be freed", async {
        loop {
            let mut t = f.tcp().await;
            t.send(&msg("/cue/1/name", vec![])).await;
            if t.recv().await.is_some() {
                return;
            }
        }
    })
    .await;
    drop(b);
}

#[tokio::test]
async fn one_host_past_its_connection_cap_is_refused_while_the_table_has_room() {
    let f = fixture_with(test_workspace(), |c| {
        c.max_tcp_connections = 8;
        c.max_tcp_connections_per_host = 2;
    })
    .await;
    let mut a = f.tcp().await;
    let mut b = f.tcp().await;
    for t in [&mut a, &mut b] {
        t.send(&msg("/cue/1/name", vec![])).await;
        assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    }
    let mut c = f.tcp().await;
    assert!(
        c.recv().await.is_none(),
        "a third connection from one host was served"
    );
    assert_eq!(f.stats().tcp_refused, 1);
    f.control
        .wait_for("the refusal log", |c| {
            c.logs.lock().unwrap().iter().any(|l| {
                l == "OSC server refused 1 connection(s): per-host connection limit (2) reached by 127.0.0.1"
            })
        })
        .await;
    // The host's own connections are still served (another host's slots are in the unit test
    // of `HostSlots`: every test peer is 127.0.0.1).
    a.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&a.recv().await.unwrap())["status"], "ok");
    drop(b);
}

/// A console on flaky Wi-Fi leaves dead connections behind each time it reconnects. At its
/// cap its next connection closes its own longest-idle one instead of being refused; with all
/// of them subscribed it is refused.
#[tokio::test]
async fn a_host_at_its_cap_with_idle_connections_still_gets_a_new_one_served() {
    let f = fixture_with(test_workspace(), |c| {
        c.max_tcp_connections = 8;
        c.max_tcp_connections_per_host = 2;
        c.tcp_idle_evict = Duration::ZERO;
    })
    .await;
    let mut a = f.tcp().await;
    a.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&a.recv().await.unwrap())["status"], "ok");
    let mut b = f.tcp().await;
    b.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&b.recv().await.unwrap())["status"], "ok");
    let mut c = f.tcp().await;
    c.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&c.recv().await.unwrap())["status"], "ok");
    assert!(
        a.recv().await.is_none(),
        "the host's oldest idle connection stayed"
    );
    assert_eq!(f.stats().tcp_refused, 0);
    b.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&b.recv().await.unwrap())["status"], "ok");
    // All of the host's connections subscribed: none may be closed, the next is refused.
    b.subscribe().await;
    c.subscribe().await;
    let mut d = f.tcp().await;
    assert!(
        d.recv().await.is_none(),
        "a connection past the cap was served"
    );
    assert_eq!(f.stats().tcp_refused, 1);
    f.control
        .wait_for("the refusal log", |s| {
            s.logs.lock().unwrap().iter().any(|l| {
                l == "OSC server refused 1 connection(s): per-host connection limit (2) reached by 127.0.0.1"
            })
        })
        .await;
}

/// The real control loop and the real listeners, with one UDP client.
struct RealLoop {
    inbox: Sender<Inbox>,
    worker: Option<thread::JoinHandle<()>>,
    server: Option<WsServer>,
    client: UdpSocket,
    target: SocketAddr,
    asked: std::sync::atomic::AtomicI32,
    /// The Override Controls switches the control loop itself has off (a bit each): an OSC read
    /// already counts what waits to be applied.
    overrides_off: Arc<std::sync::atomic::AtomicU16>,
    behind: Arc<Behind>,
    /// Taken by the control loop after a wake: it says so, and stands still until the other end goes.
    hold: Arc<Mutex<Option<Hold>>>,
    /// Messages sent to the OSC side.
    sent: std::sync::atomic::AtomicU64,
    /// The offline device: the show's clock moves only when this renders.
    mixer: Mutex<Mixer>,
    /// The clock that times edits over OSC: it stands still but for this.
    stall: show::ProbeTime,
}

type Hold = (tokio::sync::oneshot::Sender<()>, Receiver<()>);

impl RealLoop {
    async fn start(ws: Workspace) -> Self {
        Self::start_in(ws, None).await
    }

    /// As [`RealLoop::start`], with an application folder in `dir` (what Save As and Open need).
    async fn start_in(ws: Workspace, dir: Option<&std::path::Path>) -> Self {
        Self::start_on(ws, dir, None).await
    }

    /// As [`RealLoop::start_in`], with `stage` for the show's stage host and the auditions'.
    async fn start_on(
        ws: Workspace,
        dir: Option<&std::path::Path>,
        stage: Option<StageHostConfig>,
    ) -> Self {
        Self::start_with(ws, dir, stage, None).await
    }

    /// As [`RealLoop::start_on`]; with `news`, the runtime broadcasts wait as the number in that
    /// file says.
    async fn start_with(
        ws: Workspace,
        dir: Option<&std::path::Path>,
        stage: Option<StageHostConfig>,
        news: Option<std::path::PathBuf>,
    ) -> Self {
        let (ctl, mixer) = Mixer::new(show::mixer_config()).unwrap();
        let (inbox_tx, inbox) = crossbeam_channel::unbounded();
        let (out_tx, outbound) = outbound_channel(OUTBOUND_CAPACITY);
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let (overrides_off, behind) = (Arc::default(), Arc::<Behind>::default());
        let server = WsServer::start(
            inbox_tx.clone(),
            outbound,
            ServerConfig {
                osc: Some(OscConfig {
                    bind: Ipv4Addr::LOCALHOST.into(),
                    port: 0,
                    reply_port: client.local_addr().unwrap().port(),
                    overrides_off: Arc::clone(&overrides_off),
                    behind: Arc::clone(&behind),
                    // Reads repeat within the real clock's 100 ms.
                    duplicate_window: Duration::ZERO,
                    max_input_age: NEVER_TOO_OLD,
                    ..OscConfig::default()
                }),
                news_up_to: news,
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let mut config = show::config(&ws);
        config.app_dirs = dir.map(|d| openlab_engine::persist::AppDirs::new(d.join("support")));
        // As the engine does: the control loop opens the workspaces' own ports.
        config.osc = server.osc_server();
        config.stage_host = stage;
        let stall = show::ProbeTime::new();
        config.stall_clock = stall.clock();
        let control = Control::new(
            ws.clone(),
            ctl,
            Backend::Offline,
            config,
            inbox_tx.clone(),
            out_tx,
        )
        .unwrap();
        let hold = Arc::<Mutex<Option<Hold>>>::default();
        let to_hold = Arc::clone(&hold);
        let worker = thread::spawn(move || {
            runner::run_observed(control, &inbox, |_, _| {
                let hold = to_hold.lock().unwrap().take();
                if let Some((stands, free)) = hold {
                    let _ = stands.send(());
                    let _ = free.recv();
                }
            });
        });
        let target = SocketAddr::from((Ipv4Addr::LOCALHOST, server.osc_ports().unwrap().udp));
        Self {
            inbox: inbox_tx,
            worker: Some(worker),
            server: Some(server),
            client,
            target,
            asked: std::sync::atomic::AtomicI32::new(0),
            overrides_off,
            behind,
            hold,
            sent: Default::default(),
            mixer: Mutex::new(mixer),
            stall,
        }
    }

    /// Has the device render `frames`; what the first output gives.
    fn render(&self, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        self.mixer.lock().unwrap().process(&mut out, frames);
        out.into_iter().step_by(2).collect()
    }

    /// Has the control loop stand still until what this returns is dropped: what comes meanwhile waits
    /// in its inbox.
    async fn hold(&self) -> Sender<()> {
        let (free, freed) = crossbeam_channel::bounded(0);
        let (stands, still) = tokio::sync::oneshot::channel();
        *self.hold.lock().unwrap() = Some((stands, freed));
        guard("the control loop to stand still", still)
            .await
            .unwrap();
        free
    }

    /// Waits until the OSC side has handled all that was sent to it, so that what it sends on is in the
    /// control loop's inbox.
    async fn all_sent_on(&self) {
        let sent = self.sent.load(SeqCst);
        guard("the OSC side to send all on", async {
            while self
                .server
                .as_ref()
                .unwrap()
                .osc_stats()
                .unwrap()
                .osc
                .messages
                < sent
            {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// Sends an app request to the control loop and waits for its reply.
    async fn ask(&self, request: Request) {
        self.call(ClientMessage::Request {
            id: RequestId(7),
            request,
        })
        .await;
    }

    /// The show as a client that connects now gets it.
    async fn snapshot(&self) -> Snapshot {
        let (tx, mut rx) = openlab_engine::control::reply_channel();
        let message = ClientMessage::Request {
            id: RequestId(9),
            request: Request::Snapshot,
        };
        self.inbox
            .send(Inbox::Client { message, reply: tx })
            .unwrap();
        loop {
            if let ServerMessage::Snapshot { snapshot } =
                guard("a snapshot", rx.recv()).await.unwrap()
            {
                return *snapshot;
            }
        }
    }

    /// Sends an app message to the control loop and returns what its `ok` result carries.
    async fn call(&self, message: ClientMessage) -> OkBody {
        let (tx, mut rx) = openlab_engine::control::reply_channel();
        self.inbox
            .send(Inbox::Client { message, reply: tx })
            .unwrap();
        loop {
            match guard("a reply", rx.recv()).await.unwrap() {
                ServerMessage::Result {
                    outcome: Outcome::Ok(body),
                    ..
                } => return body,
                ServerMessage::Result { outcome, .. } => panic!("{outcome:?}"),
                _ => {}
            }
        }
    }

    /// Sends an app edit (or with `None` an undo) to the control loop and waits for its reply.
    async fn edit(&self, command: Option<openlab_core::Command>) {
        let (tx, mut rx) = openlab_engine::control::reply_channel();
        let id = RequestId(8);
        let message = match command {
            Some(command) => ClientMessage::Command {
                id,
                command: Box::new(command),
                coalesce: None,
            },
            None => ClientMessage::Undo { id },
        };
        self.inbox
            .send(Inbox::Client { message, reply: tx })
            .unwrap();
        loop {
            match guard("a reply", rx.recv()).await.unwrap() {
                ServerMessage::Result {
                    outcome: Outcome::Ok { .. },
                    ..
                } => return,
                ServerMessage::Result { outcome, .. } => panic!("{outcome:?}"),
                _ => {}
            }
        }
    }

    /// Sends `addr` until the OSC side answers as `fires` says: an update that cue `cue` started
    /// (the edit the app just made has reached its copy), or the `error` an address nothing
    /// answers to gets. Each try differs in its argument, which a custom address ignores.
    async fn until_answered(&self, addr: &str, cue: u128, fires: bool) {
        let started = format!(
            "/update/workspace/{}/cue_id/{}",
            test_workspace().id.to_string().to_uppercase(),
            id(cue)
        );
        for n in 0..1000 {
            self.send(msg(addr, vec![OscType::Int(n)])).await;
            loop {
                let m = self.recv().await;
                if fires && m.addr == started {
                    return;
                }
                if m.addr == format!("/reply{addr}") {
                    if !fires {
                        return;
                    }
                    break;
                }
            }
        }
        panic!("{addr} never answered");
    }

    /// Opens `ws`, saved into `dir`, as a second doc and returns its doc id.
    async fn open_doc(&self, ws: &Workspace, dir: &std::path::Path) -> DocId {
        let path = dir.join(format!("{}.openlab", ws.name));
        std::fs::write(&path, openlab_core::save_show(ws).unwrap()).unwrap();
        let opened = self
            .call(ClientMessage::Request {
                id: RequestId(8),
                request: Request::Open {
                    path: path.to_string_lossy().into_owned(),
                    recovery: None,
                    standby: None,
                },
            })
            .await;
        match opened.data {
            Some(openlab_core::protocol::ResultData::Opened { doc }) => doc,
            other => panic!("{other:?}"),
        }
    }

    /// As [`RealLoop::start_in`], the show `ws` with ports of its own that `set` gives it: ones it
    /// listens on (see [`port_listened_on`]).
    async fn start_listening(
        ws: &mut Workspace,
        dir: &std::path::Path,
        set: impl Fn(&mut openlab_core::WorkspaceSettings),
    ) -> Self {
        for _ in 0..TRIES {
            set(&mut ws.settings);
            let real = Self::start_in(ws.clone(), Some(dir)).await;
            if real.listens(ws).await {
                return real;
            }
            real.stop();
        }
        panic!("{TRIES} ports in a row were taken");
    }

    /// As [`RealLoop::open_doc`], `ws` with ports as [`RealLoop::start_listening`] gives them.
    async fn open_listening(
        &self,
        ws: &mut Workspace,
        dir: &std::path::Path,
        set: impl Fn(&mut openlab_core::WorkspaceSettings),
    ) -> DocId {
        for _ in 0..TRIES {
            set(&mut ws.settings);
            let doc = self.open_doc(ws, dir).await;
            if self.listens(ws).await {
                return doc;
            }
            self.call(ClientMessage::Close {
                id: RequestId(9),
                doc: Some(doc),
                discard_changes: true,
            })
            .await;
        }
        panic!("{TRIES} ports in a row were taken");
    }

    /// Whether `ws` listens on its own ports, once the control loop has synced them; false when
    /// one is in use.
    async fn listens(&self, ws: &Workspace) -> bool {
        let (osc, ports) = (self.osc(), WorkspacePorts::of(&ws.settings));
        let said = guard("the workspace's own ports to be synced", async {
            loop {
                if let Some(said) = listens(&osc, ws.id, ports) {
                    return said;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        if let Err(why) = &said {
            assert!(why.contains(IN_USE), "{why}");
        }
        said.is_ok()
    }

    /// The OSC server the control loop keeps the workspaces' own ports of.
    fn osc(&self) -> Arc<openlab_engine::net::OscServer> {
        self.server.as_ref().unwrap().osc_server().unwrap()
    }

    /// Waits until the control loop has synced the own-port listeners so that each of `open`
    /// has an OSC listener of its own and each of `gone` has none.
    async fn wait_own_ports(&self, open: &[WorkspaceId], gone: &[WorkspaceId]) {
        let osc = self.osc();
        guard("the workspaces' own ports to be synced", async {
            while !(open.iter().all(|w| osc.workspace_ports(*w).is_some())
                && gone.iter().all(|w| osc.workspace_ports(*w).is_none()))
            {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// The `displayName`s `/workspaces` lists.
    async fn workspace_names(&self) -> Vec<String> {
        // A message equal to the peer's last one a moment before is dropped, so each ask differs.
        let n = self
            .asked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.send(msg("/workspaces", vec![OscType::Int(n)])).await;
        body(&self.recv_at("/reply/workspaces").await)["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["displayName"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Sends `/workspace/{name}/go` and waits for the update that says cue `cue` of the first test
    /// workspace started.
    async fn go_in(&self, name: &str, cue: u128) {
        self.send(msg(&format!("/workspace/{name}/go"), vec![]))
            .await;
        let ws_id = test_workspace().id.to_string().to_uppercase();
        loop {
            let m = self.recv().await;
            if m.addr == format!("/update/workspace/{ws_id}/cue_id/{}", id(cue)) {
                return;
            }
        }
    }

    async fn send(&self, m: OscMessage) {
        self.sent.fetch_add(1, SeqCst);
        self.client
            .send_to(&encode_message(&m).unwrap(), self.target)
            .await
            .unwrap();
    }

    /// Sends `m` while the OSC side is behind, and waits until it has looked at it.
    async fn send_behind(&self, m: OscMessage) {
        let before = self.behind.inputs.load(SeqCst);
        self.send(m).await;
        self.looked_at(before + 1).await;
    }

    async fn looked_at(&self, inputs: u64) {
        guard("a look at the messages", async {
            while self.behind.inputs.load(SeqCst) < inputs {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// The OSC side follows the show again.
    fn catch_up(&self) {
        self.behind.on.store(false, SeqCst);
    }

    async fn recv(&self) -> OscMessage {
        let mut buf = vec![0u8; 70_000];
        // Windows reports an earlier datagram's port-unreachable as a reset on the next read, as
        // the engine's own listener allows: nothing is wrong with the socket.
        let (n, _) = guard("a UDP message", async {
            loop {
                match self.client.recv_from(&mut buf).await {
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                    other => return other,
                }
            }
        })
        .await
        .unwrap();
        decode_packet(&buf[..n]).unwrap().remove(0)
    }

    /// Cue 1's name in the workspace `id`, read on the app-wide port. The read is sent again when
    /// no answer comes: a peer with no passcode has a reply byte budget, which a tight read loop
    /// on a slow runner can use up (the reply is then dropped), and a datagram can be lost, so a
    /// read whose reply never came would otherwise be waited on for ever.
    async fn read_cue_1_name(&self, id: WorkspaceId) -> String {
        let prefix = format!("/workspace/{}", id.to_string().to_uppercase());
        loop {
            self.send(msg(&format!("{prefix}/cue/1/name"), vec![]))
                .await;
            let reply = tokio::time::timeout(
                Duration::from_secs(1),
                self.recv_at(&format!("/reply{prefix}/cue/1/name")),
            )
            .await;
            if let Ok(reply) = reply {
                return body(&reply)["data"].as_str().unwrap_or("").to_owned();
            }
        }
    }

    /// The next message whose address is `addr`, passing over the others.
    async fn recv_at(&self, addr: &str) -> OscMessage {
        loop {
            let m = self.recv().await;
            if m.addr == addr {
                return m;
            }
        }
    }

    /// What `/liveFadePreview` reads.
    async fn preview(&self) -> bool {
        self.send(msg("/liveFadePreview", vec![])).await;
        body(&self.recv_at("/reply/liveFadePreview").await)["data"]
            .as_bool()
            .unwrap()
    }

    /// Reads `/cue/{number}/{field}` and returns the reply's JSON.
    async fn read(&self, number: &str, field: &str) -> Value {
        let addr = format!("/cue/{number}/{field}");
        self.send(msg(&addr, vec![])).await;
        body(&self.recv_at(&format!("/reply{addr}")).await)
    }

    fn stop(mut self) {
        let _ = self.inbox.send(Inbox::Shutdown);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
        if let Some(server) = self.server.take() {
            server.stop();
        }
    }
}

#[tokio::test]
async fn go_over_the_wire_starts_the_cue_in_the_real_control_loop() {
    let ws = test_workspace();
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    real.send(msg("/version", vec![])).await;
    assert_eq!(real.recv().await.addr, "/reply/version");
    real.send(msg("/go", vec![])).await;
    // The cue ran (a state update for it) and the playhead moved to the next cue.
    let (mut started, mut moved) = (false, false);
    let ws_id = ws.id.to_string().to_uppercase();
    while !(started && moved) {
        let m = real.recv().await;
        started |= m.addr == format!("/update/workspace/{ws_id}/cue_id/{}", id(1));
        moved |= m.addr.ends_with("/playbackPosition") && m.args == vec![text(&id(2).to_string())];
    }
    real.stop();
}

/// Flows "an empty GO field: the user types /my/go ... an OSC message to /my/go fires GO exactly
/// as /go does" and "an address edited and undone: the old address answers, the new one no
/// longer does", in the real control loop: an address the app sets fires GO over the wire; a
/// new one replaces it; an undo puts the old one back.
#[tokio::test]
async fn a_custom_address_the_app_sets_fires_go_over_the_wire_and_undo_puts_the_old_back() {
    use openlab_core::{Command, OscControlAction, WorkspaceSetting};
    let mut ws = test_workspace();
    ws.cue_lists[0].cues.push(cue(
        3,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![],
        },
    ));
    let real = RealLoop::start(ws).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let set = |address: &str| {
        Some(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::OscControl {
                action: OscControlAction::Go,
                address: Some(address.into()),
            },
        })
    };
    // Each new address is tried until the OSC side has the edit, so the old one is judged after.
    real.edit(set("/my/go")).await;
    real.until_answered("/my/go", 1, true).await;
    real.edit(set("/my/go2")).await;
    real.until_answered("/my/go2", 2, true).await;
    real.until_answered("/my/go", 0, false).await;
    real.edit(None).await;
    real.until_answered("/my/go", 3, true).await;
    real.until_answered("/my/go2", 0, false).await;
    real.stop();
}

/// Flow "Audition GO on the OSC page: set it, use it, it auditions", in the real control loop: the
/// address an app sets for the row starts the cue as an audition, never in the show.
#[tokio::test]
async fn a_custom_audition_go_address_auditions_over_the_wire() {
    use openlab_core::{Command, OscControlAction, WorkspaceSetting};
    let mut ws = test_workspace();
    ws.cue_lists[0]
        .cues
        .insert(0, cue(3, CueKind::Wait { duration: 600.0 }));
    let first = ws.cue_lists[0].cues[0].id;
    let real = RealLoop::start(ws).await;
    real.edit(Some(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::OscControl {
            action: OscControlAction::AuditionGo,
            address: Some("/my/try".into()),
        },
    }))
    .await;
    // Sent until the OSC side has the edit; once taken, the playhead is past the cue.
    let seen = loop {
        real.send(msg("/my/try", vec![])).await;
        let seen = real.snapshot().await;
        if !seen.auditioning.is_empty() {
            break seen;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(seen.auditioning[0], first);
    assert!(seen.played.is_empty(), "started in the show");
    real.stop();
}

/// Flow 15, "Always audition ... OSC `/go` plays in the house", in the real control loop: a remote
/// turns always audition on, is told and reads it back, and its `/go` still starts the cue in the
/// show; `/auditionGo` tries the next one beside it, which `isAuditioning` says of the cue, and
/// `isChildAuditioning` of its group and list.
#[tokio::test]
async fn always_audition_over_osc_leaves_go_in_the_show_and_audition_go_tries_a_cue() {
    let wait = |n| cue(n, CueKind::Wait { duration: 600.0 });
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::StartFirstAndEnter,
        children: vec![wait(23)],
    };
    let mut ws = test_workspace();
    ws.cue_lists[0].cues = vec![wait(21), wait(22), cue(30, group)];
    let list = ws.cue_lists[0].id;
    let ws_id = ws.id.to_string().to_uppercase();
    let real = RealLoop::start(ws).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    real.send(msg("/alwaysAudition", vec![])).await;
    let read = real.recv_at("/reply/alwaysAudition").await;
    assert_eq!(body(&read)["data"], false);
    real.send(msg("/alwaysAudition", vec![OscType::Int(1)]))
        .await;
    real.recv_at(&format!("/update/workspace/{ws_id}/alwaysAudition"))
        .await;
    assert!(real.snapshot().await.document.always_audition);

    real.send(msg("/go", vec![])).await;
    real.recv_at(&format!("/update/workspace/{ws_id}/cue_id/{}", id(21)))
        .await;
    let seen = real.snapshot().await;
    assert!(seen.auditioning.is_empty(), "OSC GO auditioned");
    assert_eq!(seen.played, [id(21)]);

    real.send(msg("/auditionGo", vec![])).await;
    real.recv_at(&format!("/update/workspace/{ws_id}/cue_id/{}", id(22)))
        .await;
    let seen = real.snapshot().await;
    assert_eq!(seen.auditioning, [id(22)]);
    assert_eq!(seen.played, [id(21)], "the audition ran in the show");
    assert_eq!(real.read("21", "isAuditioning").await["data"], false);
    assert_eq!(real.read("22", "isAuditioning").await["data"], true);
    assert_eq!(real.read("30", "isChildAuditioning").await["data"], false);

    // A cue inside a group: started where it is, the playhead stays.
    real.send(msg("/cue/23/auditionGo", vec![])).await;
    real.recv_at(&format!("/update/workspace/{ws_id}/cue_id/{}", id(23)))
        .await;
    assert_eq!(real.read("30", "isChildAuditioning").await["data"], true);
    assert_eq!(real.read("30", "isAuditioning").await["data"], false);
    assert_eq!(
        real.read("21", "isChildAuditioning").await["status"],
        "error"
    );
    let of_list = format!(
        "/cue_id/{}/isChildAuditioning",
        list.to_string().to_uppercase()
    );
    real.send(msg(&of_list, vec![])).await;
    let read = real.recv_at(&format!("/reply{of_list}")).await;
    assert_eq!(body(&read)["data"], true);
    // Stopped, it is over for OSC too.
    real.send(msg("/stop", vec![])).await;
    real.recv_at(&format!("/update/workspace/{ws_id}/cue_id/{}", id(23)))
        .await;
    assert_eq!(real.read("23", "isAuditioning").await["data"], false);
    real.stop();
}

/// A Start cue aimed at a cue list, auditioned over OSC, auditions the cue its GO starts there; so
/// does an audition GO by the list's number. Nothing of it runs in the show, and OSC says of the list
/// that a cue inside it auditions.
#[tokio::test]
async fn an_audition_over_osc_of_a_cue_aimed_at_a_list_auditions_the_list() {
    let wait = |n| cue(n, CueKind::Wait { duration: 600.0 });
    let mut ws = test_workspace();
    let mut other = ws.cue_lists[0].clone();
    other.id = openlab_core::CueListId(uuid::Uuid::from_u128(0x11_0000));
    (other.number, other.cues) = (Some("E".into()), vec![wait(51), wait(52)]);
    let target = Some(other.id.as_target());
    ws.cue_lists[0].cues = vec![cue(21, CueKind::Start { target })];
    let list = other.id.to_string().to_uppercase();
    ws.cue_lists.push(other);
    let ws_id = ws.id.to_string().to_uppercase();
    let real = RealLoop::start(ws).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let inside = format!("/cue_id/{list}/isChildAuditioning");
    for (address, started) in [("/cue/21/auditionGo", 51), ("/auditionGo/E", 52)] {
        real.send(msg(address, vec![])).await;
        real.recv_at(&format!("/update/workspace/{ws_id}/cue_id/{}", id(started)))
            .await;
        let seen = real.snapshot().await;
        assert!(seen.auditioning.contains(&id(started)), "{address}");
        assert!(seen.played.is_empty(), "{address} ran in the show");
        real.send(msg(&inside, vec![])).await;
        let read = real.recv_at(&format!("/reply{inside}")).await;
        assert_eq!(body(&read)["data"], true, "{address}");
    }
    real.stop();
}

/// The file the stand-in stage host writes each `stand_back` it was told into.
const MOVED: &str = "moved";

/// A stand-in stage host that says whether it has video output, opens every picture at once and answers
/// pings. What it says first
/// is in a file in `dir`: as an argument without spaces it is passed unquoted on Windows, where the
/// shell that comes with Git expands its braces.
pub(crate) fn stage_host(dir: &std::path::Path, video: bool) -> StageHostConfig {
    let hello = encode(&FromStage::Hello {
        version: LINK_VERSION,
        pid: 7,
        video,
        effects: false,
        memory: None,
    })
    .unwrap();
    let script = r#"
while IFS= read -r line; do
  case "$line" in
    '{"type":"hello"'*) cat "$1" ;;
    '{"type":"load"'*) id=${line#*'"picture":'}
      printf '{"type":"picture_opened","picture":%s}\n' "${id%%,*}" ;;
    '{"type":"ping"'*) seq=${line#*'"seq":'}; printf '{"type":"pong","seq":%s\n' "$seq" ;;
    '{"type":"stand_back"'*)
      printf '%s\n' "$line" >> "$2"
      seq=${line#*'"seq":'}; printf '{"type":"stood_back","seq":%s\n' "$seq" ;;
    '{"type":"quit"'*) exit 0 ;;
  esac
done
"#;
    let mut host = StageHostConfig::new(crate::show::process::shell());
    let said = dir.join(format!("hello-{video}"));
    std::fs::write(&said, hello).unwrap();
    let moved = dir.join(MOVED);
    host.args = [
        "-c",
        script,
        "sh",
        said.to_str().unwrap(),
        moved.to_str().unwrap(),
    ]
    .map(str::to_owned)
    .to_vec();
    host
}

/// The audition windows over OSC, from the control loop through the OSC side's own feed: a toggle
/// opens the window of every stage, which a listener is told and a read says, and the next closes
/// them; an app that closes them is heard of too. With no video output, or no stage host at all, a
/// remote is told why nothing opens.
#[tokio::test]
async fn the_audition_windows_are_read_and_switched_over_the_wire() {
    let mut ws = test_workspace();
    ws.stages = [0xF1, 0xF2]
        .map(|n| {
            let id = openlab_core::StageId(uuid::Uuid::from_u128(n));
            openlab_core::Stage::new(id, "Stage", 640, 360)
        })
        .to_vec();
    let ws_id = ws.id.to_string().to_uppercase();
    let changed = format!("/update/workspace/{ws_id}/auditionMonitors");
    let dir = tempfile::tempdir().unwrap();
    let host = stage_host(dir.path(), true);
    let real = RealLoop::start_on(ws.clone(), None, Some(host)).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let read = async || {
        real.send(msg("/auditionMonitors", vec![])).await;
        body(&real.recv_at("/reply/auditionMonitors").await)["data"].clone()
    };
    assert_eq!(read().await, false);
    // Refused until the stage host, a process of its own, has said that it has video output, so the
    // message is sent again after a while.
    let mut last = None;
    let opened = async {
        loop {
            real.send(msg("/auditionMonitors", vec![OscType::Int(1)]))
                .await;
            let told = async {
                loop {
                    let m = real.recv().await;
                    if m.addr == changed {
                        return;
                    }
                    last = Some(m);
                }
            };
            if (tokio::time::timeout(Duration::from_millis(200), told).await).is_ok() {
                return;
            }
        }
    };
    let opened = tokio::time::timeout(3 * GUARD, opened).await.is_ok();
    assert!(opened, "the windows never opened; last heard: {last:?}");
    assert_eq!(read().await, true);
    real.send(msg("/toggleAuditionMonitors", vec![])).await;
    real.recv_at(&changed).await;
    assert_eq!(read().await, false);
    real.send(msg("/toggleAuditionMonitors", vec![])).await;
    real.recv_at(&changed).await;
    assert_eq!(read().await, true);
    real.ask(Request::SetAuditionWindows {
        open: false,
        every: false,
    })
    .await;
    real.recv_at(&changed).await;
    assert_eq!(read().await, false);
    real.stop();

    for stage in [Some(stage_host(dir.path(), false)), None] {
        let real = RealLoop::start_on(ws.clone(), None, stage).await;
        real.send(msg("/auditionMonitors", vec![OscType::Int(1)]))
            .await;
        let reply = body(&real.recv_at("/reply/auditionMonitors").await);
        assert_eq!(reply["status"], "error");
        assert!(reply["warning"].as_str().unwrap().contains("no video"));
        real.stop();
    }
}

/// Flow: live fade preview over OSC in the real control loop. The toggle turns it on and a read
/// answers so (and the engine's own `document` says the same, which is what the app's menu item
/// follows); an operator's switch (the app's request) is read back and told to `/updates`
/// listeners; setting it to what it is changes nothing; with Show Mode on the toggle still works.
#[tokio::test]
async fn live_fade_preview_is_read_and_switched_over_osc_and_follows_the_apps_switch() {
    let ws = test_workspace();
    let real = RealLoop::start(ws.clone()).await;
    let ws_id = ws.id.to_string().to_uppercase();
    let changed = format!("/update/workspace/{ws_id}/liveFadePreview");
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    assert!(!real.preview().await);

    real.send(msg("/toggleLiveFadePreview", vec![])).await;
    real.recv_at(&changed).await;
    assert!(real.preview().await);

    // The app's menu item or Preview button (a request) switches it off: OSC reads it and the
    // listener is told.
    real.ask(Request::SetLiveFadePreview { on: false }).await;
    real.recv_at(&changed).await;
    assert!(!real.preview().await);

    // A set to the state it is in is no change: no update follows the read that proves it.
    real.send(msg("/liveFadePreview", vec![OscType::Int(0)]))
        .await;
    assert!(!real.preview().await);
    real.send(msg("/liveFadePreview", vec![OscType::Int(1)]))
        .await;
    real.recv_at(&changed).await;
    assert!(real.preview().await);

    // Show Mode is no obstacle: the setting is a view option.
    real.ask(Request::SetShowMode { on: true }).await;
    real.send(msg("/liveFadePreview", vec![OscType::Int(0)]))
        .await;
    real.recv_at(&changed).await;
    assert!(!real.preview().await);
    real.stop();
}

/// Flow: a show saved as frozen.openlab whose stored name is "Untitled" is the workspace
/// "frozen" to OSC (QLab names a workspace by its file): `/workspaces` lists it so and
/// `/workspace/frozen/go` fires, both after a Save As and when the file is opened again.
#[tokio::test]
async fn a_saved_show_goes_by_its_file_name_over_osc() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = test_workspace();
    ws.name = "Untitled".into();
    let real = RealLoop::start_in(ws.clone(), Some(dir.path())).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    assert_eq!(real.workspace_names().await, ["Untitled"]);

    let frozen = dir.path().join("frozen.openlab");
    real.ask(Request::SaveAs {
        path: frozen.to_string_lossy().into_owned(),
    })
    .await;
    // As with the open below, the OSC side learns the new path a moment after the app's reply.
    let mut names = real.workspace_names().await;
    for _ in 0..1000 {
        if names == ["frozen"] {
            break;
        }
        tokio::task::yield_now().await;
        names = real.workspace_names().await;
    }
    assert_eq!(names, ["frozen"]);
    real.go_in("frozen", 1).await;

    // Opened again, beside a differently named show that is already open.
    let mut other = other_workspace();
    other.name = "Untitled".into();
    let again = dir.path().join("again.openlab");
    std::fs::write(&again, openlab_core::save_show(&other).unwrap()).unwrap();
    real.ask(Request::Open {
        path: again.to_string_lossy().into_owned(),
        recovery: None,
        standby: None,
    })
    .await;
    // The OSC side learns of the new doc a moment after the app's reply.
    let mut names = real.workspace_names().await;
    for _ in 0..1000 {
        if names.len() == 2 {
            break;
        }
        tokio::task::yield_now().await;
        names = real.workspace_names().await;
    }
    names.sort();
    assert_eq!(names, ["again", "frozen"]);
    real.go_in("frozen", 2).await;
    real.stop();
}

/// #690 "Two workspaces open on different plain-text ports": text sent to one workspace's port
/// renames a cue of that workspace alone; the other's port reaches the other alone.
#[tokio::test]
async fn two_workspaces_open_on_different_plain_text_ports() {
    let dir = tempfile::tempdir().unwrap();
    let own_text =
        |s: &mut openlab_core::WorkspaceSettings| s.osc_text_port = test_port(false).port;
    let (mut first, mut second) = (test_workspace(), other_workspace());
    let real = RealLoop::start_listening(&mut first, dir.path(), own_text).await;
    real.open_listening(&mut second, dir.path(), own_text).await;
    let (port_a, port_b) = (first.settings.osc_text_port, second.settings.osc_text_port);
    // Names read by id on the app-wide port (this loop drops no repeats).
    let names = async || {
        let mut out = Vec::new();
        for ws in [&first, &second] {
            out.push(real.read_cue_1_name(ws.id).await);
        }
        out
    };
    let text_to = async |port: u16, line: &str| {
        real.client
            .send_to(
                line.as_bytes(),
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            )
            .await
            .unwrap();
    };
    // The second workspace's port opens once the engine has it open: until then the text is
    // lost, so it is sent again until it takes.
    let until = async |want: [&str; 2], port: u16, line: &str| {
        guard("the rename to show", async {
            loop {
                text_to(port, line).await;
                if names().await == want {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    };
    until(["Via A", "Other"], port_a, r#"/cue/1/name "Via A""#).await;
    until(["Via A", "Via B"], port_b, r#"/cue/1/name "Via B""#).await;
    real.stop();
}

/// Two workspaces listening on the same OSC port and the same plain-text port both act on an
/// un-prefixed message to either (manual p. 397: both workspaces GO); a `/workspace/{id}` prefix
/// reaches that one alone.
#[tokio::test]
async fn two_workspaces_on_one_port_both_act_on_a_message_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = test_workspace();
    let real = RealLoop::start_listening(&mut first, dir.path(), |s| {
        s.osc_port = test_port(false).port;
        s.osc_text_port = test_port(false).port;
    })
    .await;
    let (osc_port, text_port) = (first.settings.osc_port, first.settings.osc_text_port);
    let mut second = other_workspace();
    second.settings.osc_port = osc_port;
    second.settings.osc_text_port = text_port;
    let path = dir.path().join("second.openlab");
    std::fs::write(&path, openlab_core::save_show(&second).unwrap()).unwrap();
    real.ask(Request::Open {
        path: path.to_string_lossy().into_owned(),
        recovery: None,
        standby: None,
    })
    .await;
    // Names read by id on the app-wide port (this loop drops no repeats).
    let names = async || {
        let mut out = Vec::new();
        for ws in [&first, &second] {
            out.push(real.read_cue_1_name(ws.id).await);
        }
        out
    };
    let to = async |port: u16, bytes: &[u8]| {
        real.client
            .send_to(bytes, SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .unwrap();
    };
    // The second workspace joins the shared listeners once the engine has it open: until then a
    // message reaches the first alone, so it is sent again until it takes.
    let until = async |want: [&str; 2], port: u16, bytes: Vec<u8>| {
        guard("the rename to show", async {
            loop {
                to(port, &bytes).await;
                if names().await == want {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    };
    let osc_name = |address: &str, name: &str| {
        encode_message(&msg(address, vec![OscType::String(name.into())])).unwrap()
    };
    until(["Both", "Both"], osc_port, osc_name("/cue/1/name", "Both")).await;
    until(
        ["Text", "Text"],
        text_port,
        br#"/cue/1/name "Text""#.to_vec(),
    )
    .await;
    let prefix = format!("/workspace/{}", second.id.to_string().to_uppercase());
    until(
        ["Text", "Second"],
        osc_port,
        osc_name(&format!("{prefix}/cue/1/name"), "Second"),
    )
    .await;
    real.stop();
}

/// A console `/connect`ed over UDP to a passcoded workspace on a port another workspace shares
/// keeps its session when that other workspace closes: its reads are still answered, not
/// `denied` (closing one show must not log a console out of another mid-show).
#[tokio::test]
async fn a_udp_session_on_a_shared_port_outlives_the_other_workspace_closing() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = with_passcode("1234");
    let own_osc = |s: &mut openlab_core::WorkspaceSettings| s.osc_port = test_port(false).port;
    let real = RealLoop::start_listening(&mut first, dir.path(), own_osc).await;
    let shared = first.settings.osc_port;
    let mut second = other_workspace();
    second.settings.osc_port = shared;
    let doc = real.open_doc(&second, dir.path()).await;
    real.wait_own_ports(&[first.id, second.id], &[]).await;

    let prefix = format!("/workspace/{}", first.id.to_string().to_uppercase());
    let ask = async |address: String, args: Vec<OscType>| {
        real.client
            .send_to(
                &encode_message(&msg(&address, args)).unwrap(),
                SocketAddr::from((Ipv4Addr::LOCALHOST, shared)),
            )
            .await
            .unwrap();
        body(&real.recv_at(&format!("/reply{address}")).await)
    };
    let connected = ask(format!("{prefix}/connect"), vec![text("1234")]).await;
    assert_eq!(connected["status"], "ok", "{connected}");
    let read = ask(format!("{prefix}/cue/1/name"), vec![]).await;
    assert_eq!(
        (read["status"].clone(), read["data"].clone()),
        ("ok".into(), "Opening".into())
    );

    real.call(ClientMessage::Close {
        id: RequestId(9),
        doc: Some(doc),
        discard_changes: true,
    })
    .await;
    real.wait_own_ports(&[first.id], &[second.id]).await;
    for n in 0..3 {
        let read = ask(format!("{prefix}/cue/1/name"), vec![]).await;
        assert_eq!(read["status"], "ok", "read {n} after the close: {read}");
        assert_eq!(read["data"], "Opening");
    }
    real.stop();
}

/// A console connected over TCP to a passcoded workspace's own port stays connected, with its
/// session, when another workspace opens on the same port.
#[tokio::test]
async fn a_tcp_peer_keeps_its_connection_and_session_when_another_workspace_joins_its_port() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = with_passcode("1234");
    let own_osc = |s: &mut openlab_core::WorkspaceSettings| s.osc_port = test_port(false).port;
    let real = RealLoop::start_listening(&mut first, dir.path(), own_osc).await;
    let shared = first.settings.osc_port;
    real.wait_own_ports(&[first.id], &[]).await;

    let stream = guard(
        "connecting",
        TcpStream::connect((Ipv4Addr::LOCALHOST, shared)),
    )
    .await
    .unwrap();
    stream.set_nodelay(true).unwrap();
    let mut t = Tcp {
        stream,
        decoder: SlipDecoder::default(),
        frames: Vec::new(),
    };
    let prefix = format!("/workspace/{}", first.id.to_string().to_uppercase());
    t.send(&msg(&format!("{prefix}/connect"), vec![text("1234")]))
        .await;
    let connected = t.recv().await.unwrap();
    assert_eq!(body(&connected)["status"], "ok", "{connected:?}");

    let mut second = other_workspace();
    second.settings.osc_port = shared;
    real.open_doc(&second, dir.path()).await;
    real.wait_own_ports(&[first.id, second.id], &[]).await;
    for n in 0..3 {
        t.send(&msg(&format!("{prefix}/cue/1/name"), vec![])).await;
        let read = t
            .recv()
            .await
            .unwrap_or_else(|| panic!("read {n}: the connection was closed"));
        assert_eq!(body(&read)["status"], "ok", "read {n}: {read:?}");
        assert_eq!(body(&read)["data"], "Opening");
    }
    real.stop();
}

/// A workspace that moves off a port it shared no longer acts on messages to it: a GO there
/// reaches the one that stayed alone, and a read naming the one that left is not answered from
/// it.
#[tokio::test]
async fn a_workspace_that_leaves_a_shared_port_no_longer_acts_on_messages_to_it() {
    let ws = test_workspace();
    let (a, b) = (ws.id, other_workspace().id);
    let f = fixture(ws).await;
    f.open_second().await;
    let osc = f.server.osc_server().unwrap();
    let both = |port| vec![(a, osc_only(port)), (b, osc_only(port))];
    let shared = sync_on_a_port(&osc, both);
    let to_shared = SocketAddr::from((Ipv4Addr::LOCALHOST, shared));
    let send = async |m: OscMessage| {
        f.udp
            .send_to(&encode_message(&m).unwrap(), to_shared)
            .await
            .unwrap();
    };
    // Every reply up to `/version`'s, which is answered after everything sent before it.
    let replies_to = async |m: OscMessage| {
        send(m).await;
        send(msg("/version", vec![])).await;
        let mut replies = Vec::new();
        loop {
            let r = f.udp_recv().await;
            if r.addr == "/reply/version" {
                return replies;
            }
            replies.push(body(&r));
        }
    };
    let other = replies_to(msg("/workspace/other/cue/1/name", vec![])).await;
    assert_eq!(other.len(), 1);
    assert_eq!(
        (other[0]["status"].clone(), other[0]["data"].clone()),
        ("ok".into(), "Other".into())
    );
    send(msg("/go", vec![])).await;
    f.control
        .wait_seen("a GO in each workspace", |seen| {
            seen.iter().filter(|m| is_input(m)).count() >= 2
        })
        .await;

    // The second moves to a port of its own.
    sync_on_a_port(&osc, |port| {
        vec![(a, osc_only(shared)), (b, osc_only(port))]
    });
    let other = replies_to(msg("/workspace/other/cue/1/name", vec![OscType::Int(1)])).await;
    assert_eq!(other.len(), 1, "{other:?}");
    assert_eq!(
        other[0]["status"], "error",
        "the one that left answered: {other:?}"
    );
    replies_to(msg("/go", vec![])).await;
    // A GO on the app-wide port, sent after the shared port's GO was handled, comes in after it.
    f.udp_send(&msg(&format!("/workspace/{}/go", ws_id()), vec![]))
        .await;
    f.control
        .wait_seen("the GO on the app-wide port", |seen| {
            seen.iter().filter(|m| is_input(m)).count() >= 4
        })
        .await;
    assert_eq!(f.control.inputs().len(), 4, "{:?}", f.control.inputs());
}

/// How many inputs one `/go` to `port` gives: it is sent, a `/version` sent after it is answered
/// (so the GO was handled), then a start of cue 2 in workspace A on the app-wide port marks the
/// end: every input before it is the port's.
async fn inputs_of_one_go(f: &Fix, port: u16) -> usize {
    let before = f.control.inputs().len();
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    for m in [msg("/go", vec![]), msg("/version", vec![])] {
        f.udp
            .send_to(&encode_message(&m).unwrap(), to)
            .await
            .unwrap();
    }
    while f.udp_recv().await.addr != "/reply/version" {}
    f.udp_send(&msg(&format!("/workspace/{}/cue/2/start", ws_id()), vec![]))
        .await;
    let marker = ClientMessage::Transport {
        id: RequestId(0),
        action: TransportAction::Start {
            cue: id(2),
            audition: false,
        },
    };
    let is_marker = |m: &ClientMessage| blank_ids(vec![m.clone()]) == vec![marker.clone()];
    f.control
        .wait_seen("the marking start on the app-wide port", |seen| {
            seen.iter()
                .filter(|m| is_input(m))
                .skip(before)
                .any(is_marker)
        })
        .await;
    let after: Vec<ClientMessage> = f.control.inputs().into_iter().skip(before).collect();
    after.iter().take_while(|m| !is_marker(m)).count()
}

/// A workspace whose move to a port another program holds failed keeps its old port only while
/// no other workspace asks for it: once one does, a GO from that one's console fires only that
/// one's show (REVIEW-C H1).
#[tokio::test]
async fn a_kept_old_port_is_given_up_once_another_workspace_asks_for_it() {
    let ws = test_workspace();
    let (a, b) = (ws.id, other_workspace().id);
    let f = fixture(ws).await;
    f.open_second().await;
    let osc = f.server.osc_server().unwrap();
    let port = osc_only(sync_on_a_port(&osc, |port| vec![(a, osc_only(port))]));
    let taken = test_port(true);
    let held = osc_only(taken.port);
    osc.sync_workspaces(&[(a, held)]);
    assert_eq!(osc.workspace_ports(a).map(|p| p.udp), Some(port.osc));
    osc.sync_workspaces(&[(a, held), (b, port)]);
    assert!(osc.workspace_state(b, port).open);
    let a_state = osc.workspace_state(a, held);
    assert!(
        !a_state.open,
        "A's page still says its port is in use: {a_state:?}"
    );
    assert!(osc.workspace_ports(a).is_none(), "A has no listener now");
    assert_eq!(inputs_of_one_go(&f, port.osc).await, 1, "B's alone");
    drop(taken);
}

/// Two workspaces share a port and one moves to a port another program holds: the other's
/// console no longer reaches the one that moved (REVIEW-C H1).
#[tokio::test]
async fn a_workspace_that_moves_off_a_shared_port_to_a_held_one_is_not_reached_there() {
    let ws = test_workspace();
    let (a, b) = (ws.id, other_workspace().id);
    let f = fixture(ws).await;
    f.open_second().await;
    let osc = f.server.osc_server().unwrap();
    let both = |port| vec![(a, osc_only(port)), (b, osc_only(port))];
    let port = osc_only(sync_on_a_port(&osc, both));
    let taken = test_port(true);
    let held = osc_only(taken.port);
    assert_eq!(inputs_of_one_go(&f, port.osc).await, 2, "both share it");
    osc.sync_workspaces(&[(a, held), (b, port)]);
    assert!(!osc.workspace_state(a, held).open);
    assert_eq!(inputs_of_one_go(&f, port.osc).await, 1, "only B");
    drop(taken);
}

/// Flow: an OSC client sets and reads a Wait or Fade cue's duration by number (a Load cue's
/// load time has no OSC address, as in QLab 5). Each write reaches the engine, which announces the cue to `/updates` subscribers
/// (what a remote's list redraws from) and to every client of the hub (the OSC copy the read
/// answers from is fed like the app's); the read reply carries the new value. A value out of
/// range, or a field the cue's kind has not, gets an error reply and changes nothing.
#[tokio::test]
async fn an_osc_client_sets_and_reads_a_duration_by_number() {
    let fade = CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(id(1)),
        duration: 5.0,
        curve: openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear),
        levels: openlab_core::FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: Some(-6.0),
            output_db: vec![],
            crosspoints: vec![],
        },
        stop_target_when_done: false,
        mode: Default::default(),
        geometry: Default::default(),
        path: Default::default(),
        patch_levels: Default::default(),
        rate: Default::default(),
        target_patch: None,
        target_type: Default::default(),
        effects: Default::default(),
    };
    let ws = workspace(vec![
        cue(1, CueKind::Wait { duration: 2.0 }),
        cue(2, fade),
        cue(
            3,
            CueKind::Load {
                target: Some(id(1)),
                load_to_time: 0.0,
            },
        ),
        cue(4, CueKind::Memo),
    ]);
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let updated = |n: u128| format!("/update/workspace/{}/cue_id/{}", ws_id(), id(n));
    let write = async |number: &str, field: &str, arg: OscType| {
        real.send(msg(&format!("/cue/{number}/{field}"), vec![arg]))
            .await;
    };

    assert_eq!(real.read("1", "duration").await["data"], json!(2.0));
    write("1", "duration", OscType::Float(3.5)).await;
    real.recv_at(&updated(1)).await;
    let reply = real.read("1", "duration").await;
    assert_eq!(
        (&reply["status"], &reply["data"]),
        (&json!("ok"), &json!(3.5))
    );
    // A Wait cue's post-wait is its duration: read and written as one.
    assert_eq!(real.read("1", "postWait").await["data"], json!(3.5));
    write("1", "postWait", OscType::Int(6)).await;
    real.recv_at(&updated(1)).await;
    assert_eq!(real.read("1", "duration").await["data"], json!(6.0));

    write("2", "duration", OscType::Double(1.25)).await;
    real.recv_at(&updated(2)).await;
    assert_eq!(real.read("2", "duration").await["data"], json!(1.25));

    // Out of range, or not the cue's kind: an error reply, nothing changes.
    for (number, field, arg) in [
        ("1", "duration", OscType::Float(-1.0)),
        ("1", "duration", OscType::Double(86_400.5)),
        ("3", "duration", OscType::Int(4)),
        ("4", "duration", OscType::Int(4)),
        // QLab 5 has no OSC address for a Load cue's time, so neither does openLab.
        ("3", "loadTime", OscType::Int(4)),
    ] {
        write(number, field, arg.clone()).await;
        let reply = body(&real.recv_at(&format!("/reply/cue/{number}/{field}")).await);
        assert_eq!(reply["status"], json!("error"), "{number} {field} {arg:?}");
    }
    assert_eq!(real.read("1", "duration").await["data"], json!(6.0));
    let reply = real.read("3", "loadTime").await;
    assert_eq!(reply["status"], json!("error"));
    real.stop();
}

/// Flow: a remote shows how far a cue is while it runs, several values in one request, and nothing once it
/// has stopped. A change that is refused leaves a line in the show log.
#[tokio::test]
async fn a_remote_follows_a_running_cue_and_reads_several_values_at_once() {
    let mut ws = workspace(vec![cue(1, CueKind::Wait { duration: 1000.0 })]);
    ws.cue_lists[0].cues[0].color = openlab_core::CueColor::Raspberry;
    // A remote with a passcode has no byte budget, so every one of its reads is answered.
    ws.settings.osc_access = single_passcode("show");
    let real = RealLoop::start(ws).await;
    real.send(msg("/connect", vec![OscType::String("show".into())]))
        .await;
    let joined = body(&real.recv_at("/reply/connect").await);
    assert_eq!(joined["status"], json!("ok"));
    let keys = r#"["displayName","type","colorName","isActionRunning","actionElapsed","percentActionElapsed"]"#;
    let ask = async || {
        real.send(msg(
            "/cue/1/valuesForKeys",
            vec![OscType::String(keys.to_owned())],
        ))
        .await;
        body(&real.recv_at("/reply/cue/1/valuesForKeys").await)
    };
    let idle = ask().await;
    assert_eq!(idle["status"], json!("ok"));
    assert_eq!(idle["data"]["type"], json!("Wait"));
    assert_eq!(idle["data"]["colorName"], json!("berry"));
    assert_eq!(idle["data"]["isActionRunning"], json!(false));
    assert_eq!(idle["data"]["actionElapsed"], json!(0.0));

    real.send(msg("/cue/1/load", vec![OscType::Float(250.0)]))
        .await;
    guard("the cue to be loaded", async {
        while real.read("1", "isLoaded").await["data"] != json!(true) {}
    })
    .await;
    real.send(msg("/cue/1/start", vec![])).await;
    guard("the cue to run", async {
        while ask().await["data"]["isActionRunning"] != json!(true) {}
    })
    .await;
    // How far a cue is comes at most 30 times a second of the show's clock, which stands still
    // here: what was told of the loaded cue holds until the clock moves on.
    real.render(show::RATE as usize / 10);
    let running = guard("the elapsed time to be told", async {
        loop {
            let now = ask().await["data"].clone();
            if now["actionElapsed"].as_f64().unwrap() > 250.0 {
                return now;
            }
        }
    })
    .await;
    assert_eq!(running["isActionRunning"], json!(true));
    // Loaded to 250 s, then at most the tenth of a second the clock moved, of 1000 s.
    let told = |key: &str| running[key].as_f64().unwrap();
    assert!(told("actionElapsed") <= 250.1, "{running}");
    let share = told("percentActionElapsed");
    assert!(share > 0.25 && share <= 0.2501, "{running}");

    real.send(msg("/cue/1/hardStop", vec![])).await;
    guard("the cue to stop", async {
        while ask().await["data"]["isActionRunning"] != json!(false) {}
    })
    .await;
    assert_eq!(ask().await["data"]["actionElapsed"], json!(0.0));
    real.stop();
}

/// A real control loop with an Audio cue (1), a Video cue (2), a Text cue (3), a Mic cue (4) and a memo (5),
/// and a remote connected with a passcode, which has no byte budget, so every one of its reads is answered.
async fn real_with_a_remote() -> RealLoop {
    let video = CueKind::Video {
        picture: Default::default(),
        media: None,
        stage: None,
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
    };
    let text = CueKind::Text {
        stage: None,
        geometry: Default::default(),
        style: Default::default(),
        picture: Default::default(),
    };
    let sound = show::audio(1, std::path::Path::new("a.wav"), 0);
    let mic = CueKind::Mic {
        input_patch: None,
        channels: 1,
        first_channel: 1,
        duration: 0.0,
        patch: None,
        levels: Box::new(sound.kind.levels().unwrap().clone()),
        effects: Default::default(),
    };
    let mut ws = workspace(vec![
        sound,
        cue(2, video),
        cue(3, text),
        cue(4, mic),
        cue(5, CueKind::Memo),
    ]);
    ws.settings.osc_access = single_passcode("show");
    let real = RealLoop::start(ws).await;
    real.send(msg("/connect", vec![OscType::String("show".into())]))
        .await;
    let joined = body(&real.recv_at("/reply/connect").await);
    assert_eq!(joined["status"], json!("ok"));
    real
}

/// Waits until a read of `field` answers `value`.
async fn reads(real: &RealLoop, number: &str, field: &str, value: Value) {
    guard(&format!("{number} {field} to be {value}"), async {
        while real.read(number, field).await["data"] != value {}
    })
    .await;
}

/// Flow: a remote sets what an operator sets most, and each reads back; what cannot be is refused with an
/// error and leaves the cue as it was.
#[tokio::test]
async fn an_osc_client_sets_and_reads_what_a_cue_plays_and_how_it_looks() {
    use OscType::{Bool, Double, Float, Int};
    let real = real_with_a_remote().await;
    let text = |t: &str| OscType::String(t.to_owned());
    for (number, field, args, read) in [
        ("1", "colorName", vec![text("sky blue")], json!("sky blue")),
        ("1", "continueMode", vec![Int(2)], json!(2)),
        ("1", "startTime", vec![Float(1.5)], json!(1.5)),
        ("1", "endTime", vec![Int(9)], json!(9.0)),
        ("1", "playCount", vec![Int(3)], json!(3)),
        ("1", "infiniteLoop", vec![Bool(true)], json!(true)),
        ("1", "infiniteLoop", vec![Int(0)], json!(false)),
        ("1", "playCount", vec![Int(1)], json!(1)),
        ("1", "fileTarget", vec![text("/x/b.wav")], json!("/x/b.wav")),
        ("1", "fileTarget", vec![text("none")], json!("")),
        ("2", "endTime", vec![Double(4.0)], json!(4.0)),
        (
            "2",
            "translation",
            vec![Int(-20), Float(5.5)],
            json!([-20.0, 5.5]),
        ),
        ("2", "translation/x", vec![Int(7)], json!(7.0)),
        ("2", "scale", vec![Float(0.5), Int(2)], json!([0.5, 2.0])),
        ("2", "scale/y", vec![Int(3)], json!(3.0)),
        ("3", "text", vec![text("Act two")], json!("Act two")),
        ("3", "opacity", vec![Float(0.5)], json!(0.5)),
        ("3", "translation/y", vec![Int(9)], json!(9.0)),
        ("4", "duration", vec![Int(12)], json!(12.0)),
    ] {
        real.send(msg(&format!("/cue/{number}/{field}"), args))
            .await;
        reads(&real, number, field, read).await;
    }
    // One part of a pair leaves the other.
    reads(&real, "2", "translation", json!([7.0, 5.5])).await;
    reads(&real, "2", "scale", json!([0.5, 3.0])).await;

    for (number, field, args) in [
        ("1", "colorName", vec![text("puce")]),
        ("1", "continueMode", vec![Int(3)]),
        ("1", "startTime", vec![Float(f32::NAN)]),
        ("1", "startTime", vec![Int(-1)]),
        ("1", "endTime", vec![Double(1e300)]),
        ("1", "playCount", vec![Int(0)]),
        ("1", "playCount", vec![Float(1.5)]),
        ("1", "infiniteLoop", vec![Int(2)]),
        ("1", "fileTarget", vec![text("//elsewhere/share/a.wav")]),
        ("1", "fileTarget", vec![text("\\\\elsewhere\\share\\a.wav")]),
        ("1", "fileTarget", vec![text("/a\u{7}.wav")]),
        // The show has no folder yet to look in.
        ("1", "fileTarget", vec![text("a.wav")]),
        ("5", "fileTarget", vec![text("/x/b.wav")]),
        ("2", "translation", vec![Int(1), Int(1), Int(1)]),
        ("2", "translation", vec![Int(1)]),
        ("2", "translation/x", vec![Float(f32::INFINITY)]),
        ("2", "scale", vec![Int(1), Int(101)]),
        ("1", "text", vec![text("a")]),
        ("1", "translation", vec![Int(1), Int(1)]),
    ] {
        let addr = format!("/cue/{number}/{field}");
        real.send(msg(&addr, args.clone())).await;
        let reply = body(&real.recv_at(&format!("/reply{addr}")).await);
        assert_eq!(reply["status"], json!("error"), "{addr} {args:?}");
    }
    // An end at or before the start is refused by the engine itself.
    real.send(msg("/cue/1/endTime", vec![Float(1.0)])).await;
    let reply = body(&real.recv_at("/reply/cue/1/endTime").await);
    assert_eq!(reply["status"], json!("error"));
    for (number, field, value) in [
        ("1", "endTime", json!(9.0)),
        ("1", "startTime", json!(1.5)),
        ("1", "colorName", json!("sky blue")),
        ("1", "fileTarget", json!("")),
        ("2", "translation", json!([7.0, 5.5])),
        ("3", "text", json!("Act two")),
    ] {
        assert_eq!(real.read(number, field).await["data"], value, "{field}");
    }
    real.stop();
}

/// Flow: a remote's faders set a cue's levels, several sent at once, and none undoes another. Undo takes back
/// one, and Show Mode is no more in the way than of the other words.
#[tokio::test]
async fn an_osc_client_sets_a_cues_levels_one_by_one_and_all_of_them_hold() {
    let real = real_with_a_remote().await;
    let text = |t: &str| OscType::String(t.to_owned());
    let (int, db) = (OscType::Int, OscType::Float);
    let whole = real.read("1", "levels").await["data"].clone();
    let main = whole[0].as_array().unwrap().len();
    assert!(main > 2, "{whole}");
    let before = real.read("1", "level/1/1").await["data"].clone();
    assert_ne!(before, json!(-120.0));
    for (addr, args) in [
        ("/cue/1/level/0/0", vec![db(-3.0)]),
        ("/cue/1/level", vec![int(0), int(1), db(-6.0)]),
        ("/cue/1/sliderLevel/2", vec![db(-9.0)]),
        ("/cue/1/level/1/2", vec![db(-12.0)]),
        ("/cue/1/level/2/0", vec![db(-1.0)]),
        ("/cue/1/sliderLevel", vec![int(1), text("-inf")]),
        ("/cue/1/level/1/1", vec![db(-500.0)]),
    ] {
        real.send(msg(addr, args)).await;
    }
    reads(&real, "1", "level/1/1", json!(-120.0)).await;
    for (field, value) in [
        ("level/0/0", json!(-3.0)),
        ("sliderLevel/0", json!(-3.0)),
        ("level/0/1", json!(-120.0)),
        ("level/0/2", json!(-9.0)),
        ("level/1/2", json!(-12.0)),
        ("level/2/0", json!(-1.0)),
        ("level/1/0", json!(0.0)),
    ] {
        let reply = real.read("1", field).await;
        assert_eq!(reply["data"], value, "{field}");
        assert!(reply["address"].as_str().unwrap().ends_with(field));
    }
    let whole = real.read("1", "levels").await["data"].clone();
    assert_eq!(whole[0], real.read("1", "sliderLevels").await["data"]);
    assert_eq!(whole[0][2], json!(-9.0));
    assert_eq!(whole[1][2], json!(-12.0));
    assert!(
        whole
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.as_array().unwrap().len() == main)
    );

    // Read with arguments, alone and among other values.
    real.send(msg("/cue/1/level", vec![int(1), int(2)])).await;
    let one = body(&real.recv_at("/reply/cue/1/level").await);
    assert_eq!(one["data"], json!(-12.0));
    let ask = r#"{"level":[0,2],"sliderLevel":[0],"name":[],"levels":[1]}"#;
    let several = "/cue/1/valuesForKeysWithArguments";
    real.send(msg(several, vec![text(ask)])).await;
    let got = body(&real.recv_at(&format!("/reply{several}")).await);
    let name = real.read("1", "name").await["data"].clone();
    assert_eq!(
        got["data"],
        json!({"level": -9.0, "sliderLevel": -3.0, "name": name})
    );

    for (addr, args) in [
        ("/cue/1/level/0/0", vec![db(f32::NAN)]),
        ("/cue/1/level/0/0", vec![db(13.0)]),
        ("/cue/1/level/0/0", vec![text("loud")]),
        ("/cue/1/level/0/0", vec![int(1), int(2)]),
        ("/cue/1/level/0/200", vec![db(-1.0)]),
        ("/cue/1/level/65/0", vec![db(-1.0)]),
        ("/cue/1/level", vec![int(-1), int(0), db(-1.0)]),
        ("/cue/1/level", vec![db(0.5), int(0), db(-1.0)]),
        ("/cue/1/level", vec![int(0)]),
        ("/cue/1/levels", vec![db(-1.0)]),
        ("/cue/5/level/0/0", vec![db(-1.0)]),
        ("/cue/5/sliderLevel/0", vec![]),
        (several, vec![text("[]")]),
        (several, vec![text(r#"{"level":1}"#)]),
    ] {
        real.send(msg(addr, args.clone())).await;
        let reply = body(&real.recv_at(&format!("/reply{addr}")).await);
        assert_eq!(reply["status"], json!("error"), "{addr} {args:?}");
    }

    real.edit(None).await;
    reads(&real, "1", "level/1/1", before).await;
    assert_eq!(real.read("1", "level/0/1").await["data"], json!(-120.0));

    real.ask(Request::SetShowMode { on: true }).await;
    real.send(msg("/cue/1/level/0/0", vec![db(-20.0)])).await;
    real.send(msg("/cue/1/name", vec![text("later")])).await;
    reads(&real, "1", "name", json!("later")).await;
    assert_eq!(real.read("1", "level/0/0").await["data"], json!(-20.0));
    real.stop();
}

/// Flow (CT-30, QLab 5 manual pp. 553-556): `/cue/{n}/duration` reads a Network cue's send time
/// (0 when it sends once) and a write sets it: a positive one on a cue with no duration makes
/// it resend. The cue's new kind reaches the clients the inspector draws from. A value out of
/// range gets an error reply and changes nothing.
#[tokio::test]
async fn osc_reads_and_writes_a_network_cues_duration() {
    let network = CueKind::Network {
        destination: openlab_core::NetworkPatchId(uuid::Uuid::nil()),
        address: "/lx/go".into(),
        args: vec![],
        send: Default::default(),
    };
    let real = RealLoop::start(workspace(vec![cue(1, network)])).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    assert_eq!(real.read("1", "duration").await["data"], json!(0.0));
    real.send(msg("/cue/1/duration", vec![OscType::Float(10.0)]))
        .await;
    real.recv_at(&format!("/update/workspace/{}/cue_id/{}", ws_id(), id(1)))
        .await;
    let reply = real.read("1", "duration").await;
    assert_eq!(
        (&reply["status"], &reply["data"]),
        (&json!("ok"), &json!(10.0))
    );
    for arg in [OscType::Float(-1.0), OscType::Double(86_400.5)] {
        real.send(msg("/cue/1/duration", vec![arg.clone()])).await;
        let reply = body(&real.recv_at("/reply/cue/1/duration").await);
        assert_eq!(reply["status"], json!("error"), "{arg:?}");
    }
    assert_eq!(real.read("1", "duration").await["data"], json!(10.0));
    real.stop();
}

#[tokio::test]
async fn unanswered_requests_are_capped_and_the_rest_dropped() {
    let f = fixture_with(test_workspace(), |c| c.max_inflight = 256).await;
    f.control
        .mute
        .store(true, std::sync::atomic::Ordering::SeqCst);
    // In batches the kernel's receive buffer holds (a burst of 300 would lose datagrams
    // before the server sees them).
    for batch in 1..=3u64 {
        for _ in 0..100 {
            f.udp_send(&msg("/go", vec![])).await;
        }
        f.wait_stats("the datagrams to be handled", |s| {
            s.osc.messages + s.udp_dropped == batch * 100
        })
        .await;
    }
    let stats = f.stats();
    // 256 requests may be outstanding; every datagram is either one of them, dropped at the
    // actor's queue or counted as an input that was not sent.
    let sent = stats.osc.messages - stats.inputs_dropped;
    f.control
        .wait_seen("the requests to arrive", |seen| {
            seen.iter().filter(|m| is_input(m)).count() as u64 == sent
        })
        .await;
    assert!(sent <= 256, "{sent}");
    // A stop still finds room.
    f.udp_send(&msg("/panic", vec![])).await;
    f.control
        .wait_seen("the panic", |seen| {
            seen.iter().filter(|m| is_input(m)).count() as u64 == sent + 1
        })
        .await;
}

#[tokio::test]
async fn a_document_with_another_path_asks_for_a_new_snapshot() {
    let f = fixture(test_workspace()).await;
    let snapshots = |seen: &[ClientMessage]| {
        seen.iter()
            .filter(|m| {
                matches!(
                    m,
                    ClientMessage::Request {
                        request: Request::Snapshot,
                        ..
                    }
                )
            })
            .count()
    };
    f.control
        .wait_seen("the first snapshot request", |s| snapshots(s) == 1)
        .await;
    let document = |path: Option<&str>| ServerMessage::Document {
        document: DocumentState {
            midi_capture: None,
            path: path.map(Into::into),
            dirty: false,
            can_undo: false,
            can_redo: false,
            undo_name: None,
            redo_name: None,
            show_mode: false,
            live_fade_preview: false,
            osc_capture: None,
            always_audition: false,
            network_held_back: Vec::new(),
        },
    };
    // Same path: nothing to do. Another path: the workspace may be another one.
    f.out.send(document(None)).await.unwrap();
    f.out
        .send(document(Some("/shows/other.openlab")))
        .await
        .unwrap();
    f.control
        .wait_seen("a second snapshot request", |s| snapshots(s) == 2)
        .await;
}

#[tokio::test]
async fn a_port_in_use_turns_osc_off_with_a_log_entry_and_the_ui_server_still_starts() {
    let taken = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (inbox, rx) = crossbeam_channel::unbounded();
    let (_out, outbound) = outbound_channel(OUTBOUND_CAPACITY);
    let server = WsServer::start(
        inbox,
        outbound,
        ServerConfig {
            osc: Some(OscConfig {
                bind: Ipv4Addr::LOCALHOST.into(),
                port: taken.local_addr().unwrap().port(),
                ..OscConfig::default()
            }),
            ..ServerConfig::default()
        },
    )
    .unwrap();
    assert!(server.osc_ports().is_none());
    assert!(server.osc_stats().is_none());
    assert!(server.port() != 0);
    match rx.try_recv() {
        Ok(Inbox::Log { message, .. }) => {
            assert!(message.starts_with("OSC server is off"), "{message}")
        }
        other => panic!("{other:?}"),
    }
}

fn read_notes() -> OscMessage {
    msg("/cue/1/notes", vec![])
}

#[tokio::test]
async fn tcp_flooders_cannot_starve_udp() {
    // An unauthenticated TCP peer that streams requests as fast as the server reads them (a
    // runaway script) used to fill the one shared queue and make the console's datagrams find
    // it full.
    let f = fixture(with_passcode("sesame")).await;
    let frame = slip_encode(&encode_message(&msg("/cue/1/name", vec![])).unwrap());
    let burst: Vec<u8> = frame
        .iter()
        .copied()
        .cycle()
        .take(frame.len() * 50)
        .collect();
    let mut flooders = Vec::new();
    for _ in 0..4 {
        let t = f.tcp().await;
        let burst = burst.clone();
        flooders.push(tokio::spawn(async move {
            loop {
                let mut rest = burst.as_slice();
                while !rest.is_empty() {
                    if t.stream.writable().await.is_err() {
                        return;
                    }
                    match t.stream.try_write(rest) {
                        Ok(n) => rest = &rest[n..],
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(_) => return,
                    }
                }
            }
        }));
    }
    f.udp_send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&f.udp_recv().await)["status"], "ok");
    for _ in 0..100 {
        f.udp_send(&msg("/go", vec![])).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
    }
    f.control
        .wait_seen("every /go", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 100
        })
        .await;
    // None dropped at the queue: a datagram lost to the flood shows as `udp_dropped`, or as the
    // wait above hanging. (`inputs_dropped` is not asserted: a flooder's reads that arrive while
    // the copy is not ready are dropped past their cap and counted there.)
    let stats = f.stats();
    assert_eq!(stats.udp_dropped, 0, "{stats:?}");
    for flooder in flooders {
        flooder.abort();
    }
}

#[tokio::test]
async fn input_waits_while_a_resync_snapshot_is_out() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    // The engine's workspace moves on; the OSC side finds out by a gap and asks, and the
    // answer is held.
    f.control
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.control.set_name("Changed");
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 5,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    f.control
        .wait_for("the resync request", |c| c.snapshot_requests() == 2)
        .await;
    // Resolved against the old copy this would answer "Opening"; it must wait for the new one.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    // Time for the server's threads to take the datagram, if they were going to.
    for _ in 0..1000 {
        tokio::task::yield_now().await;
    }
    f.control.release();
    assert_eq!(body(&f.udp_recv().await)["data"], "Changed");
}

impl Fix {
    /// Sends `n` runtime broadcasts of [`DOC`] and waits until the fan-out task has taken every
    /// one. As it takes the next only after offering the one before to the tap, all but
    /// possibly the last have been offered.
    async fn fan_out_runtime(&self, n: u64) {
        guard("the broadcasts to be fanned out", async {
            for seq in 1..=n {
                self.out
                    .send(ServerMessage::Runtime {
                        seq,
                        changes: vec![],
                    })
                    .await
                    .unwrap();
            }
            while self.out.0.capacity() < self.out.0.max_capacity() {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// While [`DOC`]'s copy is not ready, offers the tap more of its broadcasts than are kept
    /// without a lag: up to [`TAP_QUEUE`] wait in the tap and the actor holds as many again
    /// (however far behind it is), so twice that many is certain to overflow one or the other.
    async fn overflow_tap(&self) {
        self.fan_out_runtime(2 * u64::try_from(TAP_QUEUE).unwrap())
            .await;
        // Every one of those has been offered once this one is taken.
        self.fan_out_runtime(1).await;
    }
}

#[tokio::test]
async fn a_tap_overflow_rebuilds_the_copy_after_the_held_snapshot() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    f.control
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.control.set_name("Second");
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 5,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    f.control
        .wait_for("the resync request", |c| c.snapshot_requests() == 2)
        .await;
    f.overflow_tap().await;
    f.control.set_name("Third");
    f.control.release();
    // The held answer ("Second") is installed, then the lag is noticed and a third snapshot
    // taken ("Third").
    f.control
        .wait_for("the rebuild request", |c| c.snapshot_requests() == 3)
        .await;
    guard("the rebuilt copy", async {
        loop {
            f.udp_send(&msg("/cue/1/name", vec![])).await;
            if body(&f.udp_recv().await)["data"] == "Third" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// The second doc, "other": one cue, numbered 1 and named "Other".
fn other_workspace() -> Workspace {
    let mut other = workspace(vec![cue(
        21,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![],
        },
    )]);
    other.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(2));
    other.name = "other".into();
    other.cue_lists[0].cues[0].number = Some("1".into());
    other.cue_lists[0].cues[0].name = "Other".into();
    other
}

impl Fix {
    /// The second doc ([`other_workspace`]) opens: the tap's list names it and the actor asks
    /// for its snapshot.
    async fn open_second(&self) {
        let other = other_workspace();
        *self.control.second.lock().unwrap() = Some(other.clone());
        let both = ServerMessage::Workspaces {
            workspaces: vec![
                openlab_core::protocol::WorkspaceInfo {
                    doc: DOC,
                    workspace_id: workspace(vec![]).id,
                    name: "test".into(),
                    path: None,
                    dirty: false,
                    path_hash: None,
                    from_template: false,
                    host: None,
                },
                openlab_core::protocol::WorkspaceInfo {
                    doc: DOC2,
                    workspace_id: other.id,
                    name: "other".into(),
                    path: None,
                    dirty: false,
                    path_hash: None,
                    from_template: false,
                    host: None,
                },
            ],
        };
        self.out.0.send(Outgoing::all(both).into()).await.unwrap();
    }
}

/// While a doc opens (its snapshot is out), only input that may reach it waits: a console
/// working the other doc by its id is answered and its GO goes at once, and that doc's own
/// broadcasts are applied; input for the opening doc, and un-prefixed input (it reaches every
/// doc), wait for its copy.
#[tokio::test]
async fn only_input_that_may_reach_an_opening_doc_waits_for_its_snapshot() {
    let f = fixture(test_workspace()).await;
    f.udp_subscribe().await;
    f.control
        .hold_second
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.open_second().await;
    f.control
        .wait_for("the second doc's snapshot request", |c| {
            !c.held.lock().unwrap().is_empty()
        })
        .await;
    // Another peer asks the opening doc by name. Answered now (from no copy) it would be an
    // error; it must wait.
    let mut tcp = f.tcp().await;
    tcp.send(&msg("/workspace/other/cue/1/name", vec![])).await;

    // The ready doc's broadcast is applied, and its own input goes, while the snapshot is out.
    let mut edited = test_workspace().cue_lists[0].cues[0].clone();
    edited.name = "Renamed".into();
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![Upsert::Cue {
                list: list_id(),
                parent: None,
                index: 0,
                cue: Box::new(edited),
            }],
            deletes: vec![],
        })
        .await
        .unwrap();
    next_update(&f).await;
    let ready = format!("/workspace/{}", ws_id());
    f.udp_send(&msg(&format!("{ready}/cue/1/name"), vec![]))
        .await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Renamed");
    f.udp_send(&msg(&format!("{ready}/go"), vec![])).await;
    f.control
        .wait_seen("the ready doc's GO", |seen| seen.iter().any(is_input))
        .await;

    // Un-prefixed: it reaches the opening doc too.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert!(
        !f.control.held.lock().unwrap().is_empty(),
        "the second doc's snapshot is still out"
    );
    f.control.release();
    let r = body(&tcp.recv().await.unwrap());
    assert_eq!(
        (r["status"].as_str(), r["data"].as_str()),
        (Some("ok"), Some("Other"))
    );
    // Both docs answer the un-prefixed read: it waited for the second doc's copy.
    f.udp_send(&msg("/version", vec![])).await;
    let mut names = Vec::new();
    loop {
        let m = f.udp_recv().await;
        if m.addr == "/reply/version" {
            break;
        }
        names.push(body(&m)["data"].clone());
    }
    assert_eq!(names, vec!["Renamed", "Other"]);
}

/// The show log's trigger for an un-prefixed GO, one per open doc, says which doc each was for.
#[tokio::test]
async fn an_osc_trigger_names_the_doc_it_was_for() {
    let f = fixture(test_workspace()).await;
    f.open_second().await;
    guard("both docs to answer", async {
        while f.udp_ask(&msg("/cue/1/name", vec![])).await.len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_for("both triggers", |c| c.triggers.lock().unwrap().len() == 2)
        .await;
    assert_eq!(
        *f.control.triggers.lock().unwrap(),
        vec![
            (
                "osc 127.0.0.1".to_owned(),
                "transport go, workspace \"test\" (doc 0)".to_owned()
            ),
            (
                "osc 127.0.0.1".to_owned(),
                "transport go, workspace \"other\" (doc 1)".to_owned()
            ),
        ]
    );
}

/// A doc closes while the tap overflows, so its `closed` is lost. The rebuild's own list
/// answer must drop its copy: it answers nothing, takes no input and is not listed.
#[tokio::test]
async fn a_lag_rebuild_drops_a_doc_whose_closed_was_lost() {
    let f = fixture(test_workspace()).await;
    f.open_second().await;
    // One reply per doc while both are open.
    guard("both docs to answer", async {
        loop {
            let replies = f.udp_ask(&msg("/cue/1/name", vec![])).await;
            if replies.len() == 2 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;

    // A resync is out (its answer held), so the actor applies none of the first doc's
    // broadcasts: they overflow, and the second doc's `closed` is among those lost.
    f.control
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.control.set_name("Changed");
    let before = f.control.snapshot_requests();
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 5,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    // Its own answer is the one held: a late request of the second doc's (the actor's first
    // list and the tap's can both name it) must not pass for it.
    f.control
        .wait_for("the resync request", |c| !c.held.lock().unwrap().is_empty())
        .await;
    f.overflow_tap().await;
    *f.control.second.lock().unwrap() = None;
    f.out
        .0
        .send(Outgoing::doc(DOC2, ServerMessage::Closed { doc: DOC2 }).into())
        .await
        .unwrap();
    // Offered (and dropped, the tap being lagged) before the held answer goes.
    f.fan_out_runtime(1).await;
    f.control.release();

    // The rebuild's list names one doc: the other's copy is gone (nothing answers for it, the
    // list omits it, and an un-prefixed GO reaches one doc only).
    guard("the rebuilt copies", async {
        loop {
            let replies = f.udp_ask(&msg("/cue/1/name", vec![])).await;
            if replies.len() == 1 {
                assert_eq!(replies[0]["data"], "Changed");
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    // The copies were rebuilt because the tap overflowed (the list asked again after the held
    // resync), not because the `closed` got through.
    assert!(
        f.control.snapshot_requests() >= before + 2,
        "no rebuild: {} snapshot requests after {before}",
        f.control.snapshot_requests()
    );
    let listed = f.udp_ask(&msg("/workspaces", vec![])).await;
    let names: Vec<&str> = listed[0]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["displayName"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["test"]);
    let inputs_before = f.control.inputs().len();
    f.udp_send(&msg("/go", vec![])).await;
    f.udp_sync().await;
    f.control
        .wait_seen("the GO", |seen| {
            seen.iter().filter(|m| is_input(m)).count() > inputs_before
        })
        .await;
    assert_eq!(f.control.inputs().len(), inputs_before + 1);
    // The closed doc is not addressable any more.
    let replies = f.udp_ask(&msg("/workspace/other/cue/1/name", vec![])).await;
    assert_eq!(replies[0]["status"], "error");
}

#[tokio::test]
async fn a_tcp_peer_that_never_reads_is_closed_and_stalls_nobody() {
    let mut ws = test_workspace();
    // Large replies, so that the kernel's buffers and our pending cap fill after a few hundred
    // reads even on a busy machine.
    ws.cue_lists[0].cues[0].notes = "x".repeat(60_000);
    let f = fixture_with(ws, |c| c.write_timeout = Duration::from_millis(200)).await;
    // A small receive buffer, so that a few MB of replies are more than the two sockets hold
    // (the server drops replies it cannot queue: the queue is what it can hold, not the flood).
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let a = Tcp {
        stream: socket
            .connect((Ipv4Addr::LOCALHOST, f.tcp_port).into())
            .await
            .unwrap(),
        decoder: SlipDecoder::default(),
        frames: Vec::new(),
    };
    let frame = slip_encode(&encode_message(&read_notes()).unwrap());
    let burst: Vec<u8> = frame
        .iter()
        .copied()
        .cycle()
        .take(frame.len() * 100)
        .collect();
    // The actor answers far faster than the writer drains, so most replies are dropped at the
    // queue (at most 16 per read, and 256 queued); enough get through only if the flood is
    // large: the server's send buffer alone can take a few MB.
    f.wait_stats("the connection to be registered", |s| {
        s.tcp_connections == 1
    })
    .await;
    // Ask until the server's buffers and queue are full (the writer is then stuck for
    // `write_timeout` and closes the connection). Each reply is built whether or
    // not it can be queued, so a burst is sent only once the server has handled the one before
    // (a backlog in the kernel's buffers would only be more work for it). How many bursts fill
    // the buffers depends on the machine, so keep going until the server has closed the
    // connection, under the guard, instead of for a fixed count.
    let per_burst = 100;
    let mut sent = 0u64;
    guard("the stalled connection to be closed", async {
        while f.stats().tcp_connections != 0 {
            if !a.try_write_all(&burst).await {
                break;
            }
            sent += per_burst;
            while f.stats().tcp_connections != 0 && f.stats().osc.messages < sent {
                tokio::task::yield_now().await;
            }
        }
    })
    .await;
    // Others are served meanwhile.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    f.wait_stats("the stalled connection to be closed", |s| {
        s.tcp_connections == 0
    })
    .await;
    drop(a);
    let mut b = f.tcp().await;
    b.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&b.recv().await.unwrap())["data"], "Opening");
}

#[tokio::test]
async fn an_idle_connection_is_closed_to_make_room_and_a_subscribed_one_is_not() {
    let f = fixture_with(test_workspace(), |c| {
        c.max_tcp_connections = 2;
        c.tcp_idle_evict = Duration::ZERO;
    })
    .await;
    let mut a = f.tcp().await;
    a.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&a.recv().await.unwrap())["status"], "ok");
    let mut b = f.tcp().await;
    b.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&b.recv().await.unwrap())["status"], "ok");
    // Full: a, the one silent longest, is closed for c.
    let mut c = f.tcp().await;
    c.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&c.recv().await.unwrap())["status"], "ok");
    assert!(
        a.recv().await.is_none(),
        "the oldest idle connection stayed"
    );
    assert_eq!(f.stats().tcp_refused, 0);
    f.control
        .wait_for("the eviction log", |s| {
            s.logs
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("OSC server closed an idle TCP connection"))
        })
        .await;
    // b stayed.
    b.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&b.recv().await.unwrap())["status"], "ok");

    // Subscribed connections are never closed for this: with the table full of them the next
    // is refused.
    b.subscribe().await;
    c.subscribe().await;
    let mut d = f.tcp().await;
    assert!(d.recv().await.is_none());
    assert_eq!(f.stats().tcp_refused, 1);
}

#[tokio::test]
async fn input_that_waited_for_the_first_snapshot_too_long_is_dropped() {
    let f = fixture_held(test_workspace(), true, |c| c.max_input_age = Duration::ZERO).await;
    for _ in 0..3 {
        f.udp_send(&msg("/go", vec![])).await;
    }
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    f.control.release();
    f.wait_stats("the three GOs to be dropped", |s| s.inputs_dropped == 3)
        .await;
    assert!(f.control.inputs().is_empty());
}

#[tokio::test]
async fn a_passcode_changed_by_an_edit_ends_every_session() {
    let f = fixture(with_passcode("sesame")).await;
    let mut t = f.tcp().await;
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    let mut settings = with_passcode("hunter2").settings;
    settings.osc_access = single_passcode("hunter2");
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![Upsert::Settings {
                name: "test".into(),
                settings: Box::new(settings),
            }],
            deletes: vec![],
        })
        .await
        .unwrap();
    guard("the session to end", async {
        loop {
            t.send(&msg("/cue/1/name", vec![])).await;
            if body(&t.recv().await.unwrap())["status"] == "denied" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    t.send(&msg("/connect", vec![text("hunter2")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
}

#[tokio::test]
async fn with_a_passcode_an_authenticated_console_is_never_closed_for_room() {
    let f = fixture_with(with_passcode("sesame"), |c| {
        c.max_tcp_connections = 3;
        c.tcp_idle_evict = Duration::ZERO;
    })
    .await;
    // The console connected first, so it has been silent longest.
    let mut console = f.tcp().await;
    console.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&console.recv().await.unwrap())["status"], "ok");
    let mut strangers = Vec::new();
    for _ in 0..2 {
        let mut t = f.tcp().await;
        t.send(&msg("/go", vec![])).await;
        assert_eq!(body(&t.recv().await.unwrap())["status"], "denied");
        strangers.push(t);
    }
    // Full: a newcomer takes the place of the stranger silent longest, never the console.
    let mut newcomer = f.tcp().await;
    newcomer.send(&msg("/go", vec![])).await;
    assert_eq!(body(&newcomer.recv().await.unwrap())["status"], "denied");
    assert!(strangers[0].recv().await.is_none());
    console.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&console.recv().await.unwrap())["data"], "Opening");
    assert_eq!(f.stats().tcp_refused, 0);
}

#[tokio::test]
async fn with_a_passcode_and_only_authenticated_connections_the_newcomer_is_refused() {
    let f = fixture_with(with_passcode("sesame"), |c| {
        c.max_tcp_connections = 2;
        c.tcp_idle_evict = Duration::ZERO;
    })
    .await;
    let mut consoles = Vec::new();
    for _ in 0..2 {
        let mut t = f.tcp().await;
        t.send(&msg("/connect", vec![text("sesame")])).await;
        assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
        consoles.push(t);
    }
    let mut newcomer = f.tcp().await;
    assert!(newcomer.recv().await.is_none());
    assert_eq!(f.stats().tcp_refused, 1);
    for t in &mut consoles {
        t.send(&msg("/cue/1/name", vec![])).await;
        assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    }
}

#[tokio::test]
async fn a_passcode_edit_that_fails_to_apply_still_ends_every_session() {
    let f = fixture(with_passcode("sesame")).await;
    let mut t = f.tcp().await;
    t.send(&msg("/connect", vec![text("sesame")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
    let mut settings = with_passcode("hunter2").settings;
    settings.osc_access = single_passcode("hunter2");
    // The settings apply, then the cue upsert into a list that is not there fails.
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![
                Upsert::Settings {
                    name: "test".into(),
                    settings: Box::new(settings),
                },
                Upsert::Cue {
                    list: openlab_core::CueListId(uuid::Uuid::from_u128(4242)),
                    parent: None,
                    index: 0,
                    cue: Box::new(test_workspace().cue_lists[0].cues[0].clone()),
                },
            ],
            deletes: vec![],
        })
        .await
        .unwrap();
    guard("the session to end", async {
        loop {
            t.send(&msg("/cue/1/name", vec![])).await;
            if body(&t.recv().await.unwrap())["status"] == "denied" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

// ---- QLab 5 behaviour over real sockets

#[tokio::test]
async fn version_and_workspaces_report_the_bound_ports() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/version", vec![])).await;
    let reply = f.udp_recv().await;
    assert_eq!(
        body(&reply),
        serde_json::json!({
            "address": "/version",
            "status": "ok",
            "data": env!("CARGO_PKG_VERSION"),
        })
    );
    f.udp_send(&msg("/workspaces", vec![])).await;
    let reply = f.udp_recv().await;
    let json = body(&reply);
    assert_eq!(json["address"], "/workspaces");
    assert!(json.get("workspace_id").is_none());
    let entry = &json["data"][0];
    assert_eq!(entry["uniqueID"], ws_id());
    assert_eq!(entry["port"], f.udp_port);
    assert_eq!(entry["udpReplyPort"], f.udp.local_addr().unwrap().port());
    assert_eq!(entry["version"], env!("CARGO_PKG_VERSION"));
    assert!(entry["displayName"].is_string());
    // Before a passcode: still answered.
    let guarded = fixture(with_passcode("sesame")).await;
    let mut t = guarded.tcp().await;
    t.send(&msg("/workspaces", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["status"], "ok");
}

#[tokio::test]
async fn an_identical_message_within_the_window_is_dropped_over_the_wire() {
    // A window an hour long: the second identical message is always a repeat, with no sleeping.
    let f = fixture_with(test_workspace(), |c| {
        c.duplicate_window = Duration::from_secs(3600);
    })
    .await;
    f.udp_send(&msg("/go", vec![])).await;
    f.udp_send(&msg("/go", vec![])).await;
    f.udp_send(&msg("/go", vec![])).await;
    // A different message is handled; its reply proves the repeats before it were seen.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    f.udp_send(&msg("/cue/2/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["status"], "ok");
    f.control
        .wait_seen("the one GO", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 1
        })
        .await;
    assert_eq!(f.stats().osc.duplicates_dropped, 3);
    assert_eq!(blank_ids(f.control.inputs()), vec![go()]);
    // Another peer (a TCP connection) is not affected by what UDP sent.
    let t = f.tcp().await;
    t.send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("a GO over TCP", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
}

#[tokio::test]
async fn large_replies_go_over_udp_up_to_a_datagram_and_over_tcp_beyond() {
    let mut ws = test_workspace();
    ws.cue_lists[0].cues[0].notes = "m".repeat(100_000);
    ws.cue_lists[0].cues[1].notes = "n".repeat(60_000);
    let f = fixture(ws).await;
    // 60 KB fits a datagram, and is sent whole (QLab does).
    f.udp_send(&msg("/cue/2/notes", vec![])).await;
    let reply = f.udp_recv().await;
    assert_eq!(body(&reply)["data"].as_str().unwrap().len(), 60_000);
    // 100 KB cannot: an error reply, with no data.
    f.udp_send(&msg("/cue/1/notes", vec![])).await;
    let json = body(&f.udp_recv().await);
    assert_eq!(json["status"], "error");
    assert!(json.get("data").is_none());
    // Over TCP the same read is answered whole.
    let mut t = f.tcp().await;
    t.send(&msg("/cue/1/notes", vec![])).await;
    let reply = t.recv().await.unwrap();
    assert_eq!(body(&reply)["data"].as_str().unwrap().len(), 100_000);
}

#[tokio::test]
async fn a_udp_reply_the_system_cannot_send_is_counted_and_nothing_hangs() {
    // The first send fails, as a datagram too big for the send buffer does on macOS (the seam
    // is used because no destination fails on every system).
    let f = fixture_with(test_workspace(), |c| c.fail_udp_sends = 1).await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    f.wait_stats("the failed send to be counted", |s| s.send_failed == 1)
        .await;
    // The server goes on serving: the peer names a port and is answered.
    let target = f.udp.local_addr().unwrap().port();
    f.udp_send(&msg("/udpReplyPort", vec![OscType::Int(i32::from(target))]))
        .await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    assert_eq!(f.stats().send_failed, 1);
}

#[tokio::test]
async fn a_tcp_message_may_be_nearly_a_megabyte() {
    let f = fixture(test_workspace()).await;
    let t = f.tcp().await;
    let notes = "x".repeat(900 * 1024);
    t.send(&msg("/cue/1/notes", vec![text(&notes)])).await;
    f.control
        .wait_seen("the note", |seen| seen.iter().any(is_input))
        .await;
    let inputs = f.control.inputs();
    let [ClientMessage::Command { command, .. }] = inputs.as_slice() else {
        panic!("{inputs:?}")
    };
    let openlab_core::Command::SetCueProperty {
        property: openlab_core::CueProperty::Notes { value, .. },
        ..
    } = command.as_ref()
    else {
        panic!("{command:?}")
    };
    assert_eq!(value.len(), notes.len());
    assert_eq!(f.stats().osc.oversize_frames, 0);
}

#[tokio::test]
async fn a_peer_that_asks_and_does_not_read_cannot_make_the_server_hold_gigabytes() {
    let mut ws = test_workspace();
    ws.cue_lists[0].cues[0].notes = "m".repeat(900 * 1024);
    // The peer never reads, so the writer is blocked for the whole test: the write timeout (10 s
    // by default, which a loaded machine can pass) must not close the connection under it.
    let f = fixture_with(ws, |c| c.write_timeout = Duration::from_secs(3600)).await;
    let t = f.tcp().await;
    // 30 rounds of two reads of 900 KB (a read of the socket may hold both, and the server stops
    // at 2 MiB of replies per read) that the peer never reads: 54 MB offered. The writer holds
    // at most 4 MiB per connection that the socket has not taken, so the rest is dropped (and
    // counted) instead of queued.
    for round in 1..=30u64 {
        t.send(&msg("/cue/1/notes", vec![])).await;
        t.send(&msg("/cue/1/notes", vec![])).await;
        f.wait_stats("the requests to be handled", |s| {
            s.osc.messages == 2 * round
        })
        .await;
    }
    assert!(f.stats().send_failed > 0, "{:?}", f.stats());
    assert!(f.stats().tcp_pending_bytes <= 4 * 1024 * 1024);
    // When the peer goes, what was queued for it is released (the counters must not leak: past
    // 64 MiB no connection would be sent anything).
    drop(t);
    f.wait_stats("the queued bytes to be released", |s| {
        s.tcp_pending_bytes == 0 && s.tcp_connections == 0
    })
    .await;
}

#[tokio::test]
async fn the_tcp_connection_cap_defaults_to_256() {
    assert_eq!(OscConfig::default().max_tcp_connections, 256);
    assert_eq!(OscConfig::default().max_tcp_connections_per_host, 16);
    // Every test peer is one host: lift its own cap to see the table's.
    let f = fixture_with(test_workspace(), |c| {
        c.max_tcp_connections = OscConfig::default().max_tcp_connections;
        c.max_tcp_connections_per_host = usize::MAX;
    })
    .await;
    // Many connections at once are served.
    let mut conns = Vec::new();
    for _ in 0..40 {
        let mut t = f.tcp().await;
        t.send(&msg("/version", vec![])).await;
        assert_eq!(t.recv().await.unwrap().addr, "/reply/version");
        conns.push(t);
    }
    assert_eq!(f.stats().tcp_refused, 0);
}

#[tokio::test]
async fn the_active_list_survives_a_resync_and_a_snapshot_so_go_fires_the_same_list() {
    let mut ws = test_workspace();
    let second = openlab_core::CueListId(uuid::Uuid::from_u128(0x22));
    let mut c = ws.cue_lists[0].cues[0].clone();
    c.id = id(20);
    c.number = Some("20".into());
    ws.cue_lists.push(openlab_core::CueList {
        number: None,
        id: second,
        name: "Second".into(),
        cues: vec![c],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    let f = fixture(ws).await;
    let go_list = |f: &Fix| -> Option<openlab_core::CueListId> {
        f.control.inputs().iter().rev().find_map(|m| match m {
            ClientMessage::Transport {
                action:
                    TransportAction::Go {
                        list,
                        audition: false,
                    },
                ..
            } => Some(*list),
            _ => None,
        })
    };
    f.udp_subscribe().await;
    // The operator works in the second list: its playhead moves.
    *f.control.active.lock().unwrap() = Some(second);
    f.out
        .send(ServerMessage::Runtime {
            seq: 1,
            changes: vec![RuntimeChange::Playhead {
                list: second,
                cue: Some(id(20)),
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    // It comes another way than a datagram does, so no reply says that it is in: the update sent
    // once it is does. Asking until it is would use up what the peer may be sent.
    let (addr, _) = next_update(&f).await;
    assert!(addr.ends_with("/playbackPosition"), "{addr}");
    assert!(next_update(&f).await.0.ends_with("/dashboard"));
    f.udp_send(&msg("/updates", vec![OscType::Int(0)])).await;
    f.udp_send(&msg("/playheadID", vec![])).await;
    assert_eq!(
        body(&f.udp_recv().await)["data"],
        id(20).to_string().to_uppercase()
    );
    // A Save As (another document path) and a gap both make the copy start over from a snapshot.
    let asked = f.control.snapshot_requests();
    f.out
        .send(ServerMessage::Document {
            document: DocumentState {
                midi_capture: None,
                path: Some("/shows/saved.openlab".into()),
                dirty: false,
                can_undo: false,
                can_redo: false,
                undo_name: None,
                redo_name: None,
                show_mode: false,
                live_fade_preview: false,
                osc_capture: None,
                always_audition: false,
                network_held_back: Vec::new(),
            },
        })
        .await
        .unwrap();
    f.control
        .wait_for("the resync", |c| c.snapshot_requests() > asked)
        .await;
    f.udp_sync().await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("the GO", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(go_list(&f), Some(second), "list 2 is still the active one");
    let asked = f.control.snapshot_requests();
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 9,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    f.control
        .wait_for("the gap resync", |c| c.snapshot_requests() > asked)
        .await;
    f.udp_sync().await;
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("the second GO", |seen| {
            seen.iter().filter(|m| is_input(m)).count() >= 2
        })
        .await;
    assert_eq!(go_list(&f), Some(second));
}

/// The next datagram on `socket`, which is not the fixture's reply socket.
async fn recv_on(socket: &UdpSocket) -> OscMessage {
    let mut buf = vec![0u8; 70_000];
    let (n, _) = guard("waiting for a UDP datagram", socket.recv_from(&mut buf))
        .await
        .unwrap();
    decode_packet(&buf[..n]).unwrap().remove(0)
}

/// Points the fixture's peer (127.0.0.1) at `socket`'s port.
async fn redirect(f: &Fix, socket: &UdpSocket) {
    let port = i32::from(socket.local_addr().unwrap().port());
    f.udp_send(&msg("/udpReplyPort", vec![OscType::Int(port)]))
        .await;
}

#[tokio::test]
async fn udp_reply_port_moves_replies_to_the_new_port_and_sends_no_reply_itself() {
    let f = fixture(test_workspace()).await;
    let alt = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    redirect(&f, &alt).await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    // The first datagram on the new port is the read's reply, so `/udpReplyPort` had none.
    let reply = recv_on(&alt).await;
    assert_eq!(reply.addr, "/reply/cue/1/name");
    assert_eq!(body(&reply)["data"], "Opening");
    // Nothing went to the old port: point back and the first thing there is the next reply.
    redirect(&f, &f.udp).await;
    f.udp_send(&msg("/version", vec![])).await;
    assert_eq!(f.udp_recv().await.addr, "/reply/version");
}

#[tokio::test]
async fn updates_follow_the_reply_port() {
    let f = fixture(test_workspace()).await;
    let alt = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    redirect(&f, &alt).await;
    f.udp_send(&msg("/updates", vec![OscType::Int(1)])).await;
    f.udp_send(&msg("/version", vec![])).await;
    assert_eq!(recv_on(&alt).await.addr, "/reply/version");
    f.out
        .send(ServerMessage::Runtime {
            seq: 1,
            changes: vec![RuntimeChange::Playhead {
                list: list_id(),
                cue: Some(id(2)),
                rev: 1,
                active: true,
                by: None,
            }],
        })
        .await
        .unwrap();
    assert!(recv_on(&alt).await.addr.ends_with("/playbackPosition"));
    // None on the default port: point back and the next datagram there is a reply.
    redirect(&f, &f.udp).await;
    f.udp_send(&msg("/version", vec![])).await;
    assert_eq!(f.udp_recv().await.addr, "/reply/version");
}

#[tokio::test]
async fn udp_reply_port_over_tcp_is_ignored_and_invalid_ports_do_not_move_replies() {
    let f = fixture(test_workspace()).await;
    let alt = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut t = f.tcp().await;
    let port = i32::from(alt.local_addr().unwrap().port());
    t.send(&msg("/udpReplyPort", vec![OscType::Int(port)]))
        .await;
    t.send(&msg("/version", vec![])).await;
    // The first frame is `/version`'s: the port message got no reply.
    assert_eq!(t.recv().await.unwrap().addr, "/reply/version");
    // The UDP peer at the same IP still gets its replies on the default port.
    f.udp_send(&msg("/udpReplyPort", vec![OscType::Int(70000)]))
        .await;
    assert_eq!(body(&f.udp_recv().await)["status"], "error");
    f.udp_send(&msg("/version", vec![])).await;
    assert_eq!(f.udp_recv().await.addr, "/reply/version");
}

// ---- passcode rights over real sockets

fn row(passcode: &str, rights: OscRights) -> OscPasscode {
    OscPasscode {
        passcode: passcode.into(),
        rights,
    }
}

/// Nothing without a passcode; 1111 View; 2222 View + Edit; 3333 View + Control; 4444 all.
fn rights_table(none: OscRights) -> OscAccess {
    OscAccess {
        no_passcode: none,
        passcodes: vec![
            row("1111", rights(true, false, false)),
            row("2222", rights(true, true, false)),
            row("3333", rights(true, false, true)),
            row("4444", OscRights::ALL),
        ],
    }
}

fn with_table(access: OscAccess) -> Workspace {
    let mut ws = test_workspace();
    ws.settings.osc_access = access;
    ws
}

fn status(m: &OscMessage) -> String {
    body(m)["status"].as_str().unwrap_or_default().to_owned()
}

/// What the control loop was sent so far that is not a snapshot request.
fn input_count(f: &Fix) -> usize {
    f.control.inputs().len()
}

#[tokio::test]
async fn rights_are_enforced_over_tcp() {
    let f = fixture(with_table(rights_table(OscRights::NONE))).await;
    let mut t = f.tcp().await;
    t.send(&msg("/connect", vec![text("1111")])).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "ok:view");
    // View: reads, and notes.
    t.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    t.send(&msg("/cue/1/notes", vec![text("a note")])).await;
    f.control
        .wait_seen("the notes edit", |seen| {
            seen.iter()
                .any(|m| matches!(m, ClientMessage::Command { .. }))
        })
        .await;
    assert_eq!(input_count(&f), 1);
    // Not Edit, not Control: denied, and nothing reaches the control loop.
    for m in [
        msg("/cue/1/name", vec![text("x")]),
        msg("/cue/1/preWait", vec![OscType::Float(2.0)]),
        msg("/select/1", vec![]),
        msg("/go", vec![]),
        msg("/playhead/1", vec![]),
        msg("/cue/1/start", vec![]),
        msg("/lights/blackout", vec![]),
    ] {
        t.send(&m).await;
        assert_eq!(status(&t.recv().await.unwrap()), "denied", "{}", m.addr);
    }
    assert_eq!(input_count(&f), 1);
    assert_eq!(f.stats().osc.denied, 7);
    // Another connection with the rights for each.
    let mut c = f.tcp().await;
    c.send(&msg("/connect", vec![text("3333")])).await;
    assert_eq!(body(&c.recv().await.unwrap())["data"], "ok:view|control");
    c.send(&msg("/go", vec![])).await;
    c.send(&msg("/cue/1/name", vec![text("x")])).await;
    assert_eq!(status(&c.recv().await.unwrap()), "denied");
    let mut e = f.tcp().await;
    e.send(&msg("/connect", vec![text("2222")])).await;
    assert_eq!(body(&e.recv().await.unwrap())["data"], "ok:view|edit");
    e.send(&msg("/cue/1/name", vec![text("New")])).await;
    e.send(&msg("/go", vec![])).await;
    assert_eq!(status(&e.recv().await.unwrap()), "denied");
    f.control
        .wait_seen("go and the rename", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 3
        })
        .await;
    assert_eq!(f.stats().osc.denied, 9);
}

#[tokio::test]
async fn rights_are_enforced_over_udp() {
    let f = fixture(with_table(rights_table(OscRights::NONE))).await;
    // Not connected: the No Passcode row has nothing.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(status(&f.udp_recv().await), "denied");
    f.udp_send(&msg("/connect", vec![text("2222")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit");
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    f.udp_send(&msg("/go", vec![])).await;
    let denied = f.udp_recv().await;
    assert_eq!(denied.addr, "/reply/go");
    assert_eq!(status(&denied), "denied");
    f.udp_send(&msg("/select/1", vec![])).await;
    f.control
        .wait_seen("the select", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(input_count(&f), 1);
    // The same address with another passcode raises the rights.
    f.udp_send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit|control");
    f.udp_send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("the GO", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
}

#[tokio::test]
async fn no_passcode_rights_apply_without_connecting_and_connect_without_an_argument_gives_them() {
    let f = fixture(with_table(rights_table(rights(true, false, false)))).await;
    // View without connecting, over both transports.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    let mut t = f.tcp().await;
    t.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&t.recv().await.unwrap())["data"], "Opening");
    t.send(&msg("/go", vec![])).await;
    assert_eq!(status(&t.recv().await.unwrap()), "denied");
    // `/connect` with no argument says what the peer has.
    t.send(&msg("/connect", vec![])).await;
    let reply = t.recv().await.unwrap();
    assert_eq!(body(&reply)["status"], "ok");
    assert_eq!(body(&reply)["data"], "ok:view");
    f.udp_send(&msg("/connect", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view");
    t.send(&msg("/go", vec![])).await;
    assert_eq!(status(&t.recv().await.unwrap()), "denied");
    assert!(f.control.inputs().is_empty());
    // And the table's other rows are still reachable.
    t.send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(
        body(&t.recv().await.unwrap())["data"],
        "ok:view|edit|control"
    );
    t.send(&msg("/go", vec![])).await;
    f.control
        .wait_seen("the GO", |seen| seen.iter().any(is_input))
        .await;
}

#[tokio::test]
async fn a_new_workspaces_table_asks_for_its_passcode() {
    // What `Request::New` makes: nothing without the passcode, all rights with it.
    let f = fixture(with_table(OscAccess::new_workspace(731))).await;
    f.udp_send(&msg("/connect", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:");
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(status(&f.udp_recv().await), "denied");
    f.udp_send(&msg("/connect", vec![text("1731")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit|control");
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
}

fn settings_upsert(access: OscAccess) -> Upsert {
    Upsert::Settings {
        name: "test".into(),
        settings: Box::new(with_table(access).settings),
    }
}

#[tokio::test]
async fn adding_a_passcode_keeps_sessions_but_narrowing_the_table_ends_them() {
    let f = fixture(with_table(rights_table(OscRights::NONE))).await;
    let mut console = f.tcp().await;
    console.send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(body(&console.recv().await.unwrap())["status"], "ok");
    // A row is added mid-show: nobody has to connect again.
    let mut grown = rights_table(OscRights::NONE);
    grown
        .passcodes
        .push(row("5555", rights(true, false, false)));
    // A rename in the same change tells when it is in, by a read: polling `/connect` instead
    // would count each try before it as a wrong passcode and lock the address out.
    let mut renamed = test_workspace().cue_lists[0].cues[0].clone();
    renamed.name = "Grown".into();
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![
                settings_upsert(grown.clone()),
                Upsert::Cue {
                    list: list_id(),
                    parent: None,
                    index: 0,
                    cue: Box::new(renamed),
                },
            ],
            deletes: vec![],
        })
        .await
        .unwrap();
    // The console's session survived it (a read that ended it would be denied) ...
    guard("the change to apply", async {
        loop {
            console.send(&msg("/cue/1/name", vec![])).await;
            let reply = console.recv().await.unwrap();
            assert_eq!(status(&reply), "ok");
            if body(&reply)["data"] == "Grown" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    // ... and the new row works.
    let mut viewer = f.tcp().await;
    viewer.send(&msg("/connect", vec![text("5555")])).await;
    assert_eq!(body(&viewer.recv().await.unwrap())["data"], "ok:view");
    // The console's row loses Control: its session ends, and it must connect again.
    let mut narrowed = grown;
    narrowed.passcodes[3].rights = rights(true, true, false);
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 2,
            upserts: vec![settings_upsert(narrowed)],
            deletes: vec![],
        })
        .await
        .unwrap();
    guard("the session to end", async {
        loop {
            console.send(&msg("/cue/1/name", vec![])).await;
            if status(&console.recv().await.unwrap()) == "denied" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    console.send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(body(&console.recv().await.unwrap())["data"], "ok:view|edit");
    // A change of the No Passcode rights ends sessions too, and applies to peers that never
    // connected.
    let mut stranger = f.tcp().await;
    stranger.send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(status(&stranger.recv().await.unwrap()), "denied");
    let mut opened = rights_table(OscRights::NONE);
    opened.no_passcode = rights(true, false, false);
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 3,
            upserts: vec![settings_upsert(opened)],
            deletes: vec![],
        })
        .await
        .unwrap();
    guard("the No Passcode rights to apply", async {
        loop {
            stranger.send(&msg("/cue/1/name", vec![])).await;
            if status(&stranger.recv().await.unwrap()) == "ok" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[tokio::test]
async fn updates_go_only_to_subscribers_that_may_view() {
    let f = fixture(with_table(rights_table(OscRights::NONE))).await;
    // `/updates` is accepted at any access level (no reply) ...
    f.udp_subscribe().await;
    let rename = |name: &str, revision| {
        let mut edited = test_workspace().cue_lists[0].cues[0].clone();
        edited.name = name.into();
        ServerMessage::ModelChanged {
            revision,
            upserts: vec![Upsert::Cue {
                list: list_id(),
                parent: None,
                index: 0,
                cue: Box::new(edited),
            }],
            deletes: vec![],
        }
    };
    // ... but this peer may not view, so the cue data stays away. The round trip answers
    // before anything else arrives only if no update was sent.
    f.out.send(rename("Hidden", 1)).await.unwrap();
    f.udp_sync().await;
    // Connecting with a View passcode starts the updates (the subscription was kept).
    f.udp_send(&msg("/connect", vec![text("1111")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view");
    f.out.send(rename("Shown", 2)).await.unwrap();
    let (addr, _) = next_update(&f).await;
    assert_eq!(
        addr,
        format!("/update/workspace/{}/cue_id/{}", ws_id(), id(1))
    );
}

/// A UDP socket on another loopback address that receives the replies the server sends to that
/// address (the reply port is the fixture's own).
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn udp_from(f: &Fix, last_octet: u8) -> std::net::UdpSocket {
    let reply_port = f.udp.local_addr().unwrap().port();
    let socket =
        std::net::UdpSocket::bind((Ipv4Addr::new(127, 0, 0, last_octet), reply_port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn send_from(f: &Fix, socket: &std::net::UdpSocket, m: &OscMessage) {
    socket
        .send_to(&encode_message(m).unwrap(), f.udp_target())
        .unwrap();
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn recv_from(socket: &std::net::UdpSocket) -> OscMessage {
    let mut buf = vec![0u8; 70_000];
    let (n, _) = socket.recv_from(&mut buf).unwrap();
    decode_packet(&buf[..n]).unwrap().remove(0)
}

/// Wrong passcodes from other addresses until the global budget is used up, proved by a
/// stranger's correct passcode being refused.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn exhaust_the_global_budget(f: &Fix) {
    let other = udp_from(f, 2);
    for _ in 0..60 {
        send_from(f, &other, &msg("/connect", vec![text("0000")]));
    }
    let stranger = udp_from(f, 3);
    send_from(f, &stranger, &msg("/connect", vec![text("4444")]));
    assert_eq!(status(&recv_from(&stranger)), "denied");
}

/// Polls until the console on the fixture's own address has lost its session.
#[cfg_attr(target_os = "macos", allow(dead_code))]
async fn wait_until_the_console_is_disconnected(f: &Fix) {
    guard("the session to end", async {
        loop {
            f.udp_send(&msg("/cue/1/name", vec![])).await;
            if status(&f.udp_recv().await) == "denied" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

// macOS has no 127.0.0.2 by default.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_table_edit_ends_sessions_but_the_known_address_still_passes_the_global_budget() {
    let f = fixture(with_table(rights_table(OscRights::NONE))).await;
    f.udp_send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit|control");
    let mut narrowed = rights_table(OscRights::NONE);
    narrowed.passcodes[3].rights = rights(true, true, false);
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 1,
            upserts: vec![settings_upsert(narrowed)],
            deletes: vec![],
        })
        .await
        .unwrap();
    wait_until_the_console_is_disconnected(&f).await;
    exhaust_the_global_budget(&f);
    // The address connected before the edit, so its correct passcode still gets in.
    f.udp_send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit");
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn opening_another_workspace_forgets_the_known_addresses() {
    let f = fixture(with_table(rights_table(OscRights::NONE))).await;
    f.udp_send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "ok:view|edit|control");
    // Another workspace (another id, the same table) replaces the copy through a snapshot.
    {
        let mut guard = f.control.workspace.lock().unwrap();
        guard.as_mut().unwrap().id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(77));
    }
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 9,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    wait_until_the_console_is_disconnected(&f).await;
    exhaust_the_global_budget(&f);
    f.udp_send(&msg("/connect", vec![text("4444")])).await;
    assert_eq!(status(&f.udp_recv().await), "denied");
}

/// Issue a doc's `closed` drops its copy at once, so reads are not answered from a
/// show that is no longer open; a list from the tap that leaves a doc out (it may be older than
/// what the actor knows) does not drop it.
#[tokio::test]
async fn a_closed_doc_is_not_answered_from_and_a_list_never_drops_a_doc() {
    let f = fixture(test_workspace()).await;
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    // An empty list on the tap: the doc stays.
    f.out
        .0
        .send(Outgoing::all(ServerMessage::Workspaces { workspaces: vec![] }).into())
        .await
        .unwrap();
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    // Its `closed`: gone, and with no doc open the read is an error naming no workspace.
    f.out
        .send(ServerMessage::Closed { doc: DOC })
        .await
        .unwrap();
    guard("the copy to go", async {
        loop {
            f.udp_send(&msg("/cue/1/name", vec![])).await;
            let reply = body(&f.udp_recv().await);
            if reply["status"] == "error" {
                assert_eq!(
                    reply,
                    serde_json::json!({"status": "error", "address": "/cue/1/name"})
                );
                return;
            }
        }
    })
    .await;
}

/// A TCP peer that may ask in no ready doc (the open one is locked) sends a frame larger than a
/// stranger's limit to the doc that is opening, where it may ask: the read waits whole and is
/// decoded once that doc is ready, with the limit that doc gives it.
#[tokio::test]
async fn a_tcp_read_that_waits_for_an_opening_doc_gets_that_docs_frame_limit() {
    let f = fixture(with_passcode("sesame")).await;
    f.control
        .hold_second
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.open_second().await;
    f.control
        .wait_for("the second doc's snapshot request", |c| {
            !c.held.lock().unwrap().is_empty()
        })
        .await;
    let tcp = f.tcp().await;
    let long = "x".repeat(10_000);
    tcp.send(&msg("/workspace/other/cue/1/name", vec![text(&long)]))
        .await;
    f.wait_stats("the read to wait", |s| s.held_inputs >= 1)
        .await;
    f.control.release();
    f.control
        .wait_seen("the rename", |seen| {
            seen.iter()
                .any(|m| matches!(m, ClientMessage::Command { .. }))
        })
        .await;
    assert_eq!(f.stats().osc.oversize_frames, 0);
}

/// A TCP frame larger than a datagram (frames may be up to 1 MiB) for the opening doc waits for
/// its copy like any other: answered now it would be a wrong-workspace error and lost.
#[tokio::test]
async fn a_frame_larger_than_a_datagram_for_an_opening_doc_waits() {
    let f = fixture(test_workspace()).await;
    f.control
        .hold_second
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.open_second().await;
    f.control
        .wait_for("the second doc's snapshot request", |c| {
            !c.held.lock().unwrap().is_empty()
        })
        .await;
    let tcp = f.tcp().await;
    let long = "x".repeat(70_000);
    tcp.send(&msg("/workspace/other/cue/1/name", vec![text(&long)]))
        .await;
    f.wait_stats("the frame to wait", |s| s.held_inputs >= 1)
        .await;
    f.control.release();
    f.control
        .wait_seen("the rename", |seen| {
            seen.iter()
                .any(|m| matches!(m, ClientMessage::Command { .. }))
        })
        .await;
    assert_eq!(f.stats().osc.wrong_workspace, 0);
}

/// Input that waits for an opening doc is handled even when its TCP connection closes
/// meanwhile: the close waits behind it.
#[tokio::test]
async fn a_close_waits_behind_its_connections_held_input() {
    let f = fixture(test_workspace()).await;
    f.control
        .hold_second
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.open_second().await;
    f.control
        .wait_for("the second doc's snapshot request", |c| {
            !c.held.lock().unwrap().is_empty()
        })
        .await;
    let tcp = f.tcp().await;
    tcp.send(&msg("/workspace/other/go", vec![])).await;
    drop(tcp);
    f.wait_stats("the GO and the close to wait", |s| s.held_inputs >= 2)
        .await;
    assert_eq!(f.stats().tcp_connections, 1, "the close waits");
    f.control.release();
    f.control
        .wait_seen("the GO", |seen| seen.iter().any(is_input))
        .await;
    f.wait_stats("the connection to go", |s| s.tcp_connections == 0)
        .await;
}

/// Held input is bounded: past [`MAX_HELD_INPUTS`] it stays in the queue, and the queue drops
/// what does not fit, counted. Once the copy is in, what was held goes.
#[tokio::test]
async fn held_input_is_bounded_and_goes_once_the_copy_is_in() {
    let f = fixture_held(test_workspace(), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    // A fixed burst can outrun a slow listener: its queue then drops most of the burst before
    // the held list is full, and nothing is left to fill it. So send until both have happened.
    let full = |s: &OscListenerStats| s.held_inputs == MAX_HELD_INPUTS && s.udp_dropped > 0;
    let filled = tokio::time::timeout(GUARD, async {
        while !full(&f.stats()) {
            f.udp_send(&msg("/go", vec![])).await;
        }
    })
    .await;
    assert!(
        filled.is_ok(),
        "hang: held input to fill and the queue to overflow: {:?}",
        f.stats()
    );
    f.control.release();
    f.control
        .wait_seen("the held GOs", |seen| {
            seen.iter().filter(|m| is_input(m)).count() >= MAX_HELD_INPUTS
        })
        .await;
    // The listener hands the events on and only then publishes its stats, so the count reaches
    // 0 a moment after the control side has seen the GOs: wait for it, don't read it at once.
    f.wait_stats("the held input to be published as gone", |s| {
        s.held_inputs == 0
    })
    .await;
}

/// A port flooded until its queue and all that is held are full: what comes then is dropped, but not a
/// console's stop, whether it is the dictionary's or the address the workspace gave its panic. A
/// stop of a cue waits its turn, however late that is.
#[tokio::test]
async fn a_stop_is_not_what_a_flooded_port_drops() {
    let mut ws = test_workspace();
    ws.settings.osc_controls.panic_all = Some("/desk/panic".into());
    // Older than the age limit by the time it is handled, and room for one input unanswered, but for stops.
    let f = fixture_with(ws, |c| {
        c.max_input_age = Duration::from_millis(1);
        c.max_inflight = 1;
    })
    .await;
    // The copy is in, with the workspace's own address.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
    f.control
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.control
        .mute
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 5,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    f.control
        .wait_for("the resync request", |c| c.snapshot_requests() == 2)
        .await;
    // In steps the listener keeps up with: a burst could overflow the system's buffer, which may lose a stop.
    let step = 64;
    for held in (step..=MAX_HELD_INPUTS).step_by(step) {
        for _ in 0..step {
            f.udp_send(&msg("/cue/1/start", vec![])).await;
        }
        f.wait_stats("the flood held", |s| s.held_inputs == held)
            .await;
    }
    // The listener's queue takes half as many as can be held, and what it drops is counted. All of the
    // flood is read before a stop is sent: a start read later is not old yet, and takes the stop's room.
    let (flood, queue) = (300, MAX_HELD_INPUTS / 2);
    for _ in 0..flood {
        f.udp_send(&msg("/cue/1/start", vec![])).await;
    }
    f.wait_stats("the flood to be read", |s| {
        s.udp_dropped == (flood - queue) as u64
    })
    .await;
    f.udp_send(&msg("/desk/panic", vec![])).await;
    f.udp_send(&msg("/cue/1/hardStop", vec![])).await;
    let stops = |seen: &[ClientMessage]| -> Vec<TransportAction> {
        seen.iter()
            .filter_map(|m| match m {
                ClientMessage::Transport { action, .. } => Some(action.clone()),
                _ => None,
            })
            .filter(|a| !matches!(a, TransportAction::Start { .. }))
            .collect()
    };
    // It waits for no copy, and calls off the starts before it: one just come would take the last room.
    f.control
        .wait_seen("the panic", |seen| stops(seen).len() == 1)
        .await;
    f.control.release();
    f.control
        .wait_seen("the stops", |seen| stops(seen).len() == 2)
        .await;
    let seen = stops(&f.control.seen.lock().unwrap());
    assert!(
        matches!(
            seen[..],
            [TransportAction::PANIC, TransportAction::HardStop { .. }]
        ),
        "{seen:?}"
    );
}

/// Flow: an OSC client sets and reads a Video cue's geometry (VID-04) by number: opacity,
/// layer, fill stage and style, smoothing, the scale lock and each crop edge. A value out of
/// range or of the wrong type, or a geometry field on a cue that is not a Video cue, gets an
/// error reply and changes nothing.
#[tokio::test]
async fn an_osc_client_sets_and_reads_a_video_cues_geometry_and_out_of_range_is_refused() {
    let video = CueKind::Video {
        picture: Default::default(),
        media: None,
        stage: None,
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
    };
    let ws = workspace(vec![cue(1, video), cue(2, CueKind::Memo)]);
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let updated = format!("/update/workspace/{}/cue_id/{}", ws_id(), id(1));
    let write = async |number: &str, field: &str, arg: OscType| {
        real.send(msg(&format!("/cue/{number}/{field}"), vec![arg]))
            .await;
    };
    assert_eq!(real.read("1", "opacity").await["data"], json!(1.0));
    assert_eq!(real.read("1", "layer").await["data"], json!(1000));
    for (field, arg, read) in [
        ("opacity", OscType::Float(0.25), json!(0.25)),
        ("layer", OscType::Int(7), json!(7)),
        ("fillStage", OscType::Bool(false), json!(false)),
        ("fillStyle", OscType::Int(2), json!(2)),
        ("smooth", OscType::Int(0), json!(false)),
        ("preserveAspectRatio", OscType::Bool(false), json!(false)),
        ("cropTop", OscType::Int(4), json!(4.0)),
        ("cropRight", OscType::Double(2.5), json!(2.5)),
    ] {
        write("1", field, arg).await;
        real.recv_at(&updated).await;
        assert_eq!(real.read("1", field).await["data"], read, "{field}");
    }
    // One crop edge leaves the others as they were.
    assert_eq!(real.read("1", "cropTop").await["data"], json!(4.0));
    assert_eq!(real.read("1", "cropLeft").await["data"], json!(0.0));
    for (number, field, arg) in [
        ("1", "opacity", OscType::Float(1.5)),
        ("1", "opacity", OscType::Float(-0.1)),
        ("1", "layer", OscType::Int(1001)),
        ("1", "layer", OscType::Float(2.5)),
        ("1", "fillStyle", OscType::Int(3)),
        ("1", "cropLeft", OscType::Int(-1)),
        ("1", "cropLeft", OscType::Int(16_385)),
        ("1", "smooth", OscType::String("yes".into())),
        ("2", "opacity", OscType::Float(0.5)),
    ] {
        write(number, field, arg.clone()).await;
        let reply = body(&real.recv_at(&format!("/reply/cue/{number}/{field}")).await);
        assert_eq!(reply["status"], json!("error"), "{number} {field} {arg:?}");
    }
    assert_eq!(real.read("1", "opacity").await["data"], json!(0.25));
    assert_eq!(real.read("1", "layer").await["data"], json!(7));
    assert_eq!(real.read("1", "cropLeft").await["data"], json!(0.0));
    assert_eq!(real.read("2", "opacity").await["status"], json!("error"));
    real.stop();
}

/// Flows "a bad rate is refused" and "save, reopen": an OSC client sets and reads an Audio or
/// Video cue's rate and preserve pitch (QLab 5 manual p. 512); a rate above 0 out of range is
/// held at 0.03 or 33, zero, a negative or no number gets an error, and so does a cue that has
/// no rate.
#[tokio::test]
async fn an_osc_client_sets_and_reads_a_cues_rate_and_preserve_pitch() {
    let video = CueKind::Video {
        picture: Default::default(),
        media: None,
        stage: None,
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
    };
    let sound = show::audio(1, std::path::Path::new("a.wav"), 0);
    let ws = workspace(vec![sound, cue(2, video), cue(3, CueKind::Memo)]);
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    for n in [1, 2] {
        let updated = format!("/update/workspace/{}/cue_id/{}", ws_id(), id(n));
        let number = n.to_string();
        assert_eq!(real.read(&number, "rate").await["data"], json!(1.0));
        for (field, arg, read) in [
            ("rate", OscType::Float(1.5), json!(1.5)),
            ("rate", OscType::Int(40), json!(33.0)),
            ("rate", OscType::Double(0.001), json!(0.03)),
            ("preservePitch", OscType::Bool(true), json!(true)),
        ] {
            real.send(msg(&format!("/cue/{number}/{field}"), vec![arg]))
                .await;
            // Another update of this cue (its missing file's probe) can come first, so wait
            // for updates until the read shows the change. The engine answers in order, so an
            // update the read skipped already holds the new value.
            let mut got = Value::Null;
            for _ in 0..3 {
                real.recv_at(&updated).await;
                got = real.read(&number, field).await["data"].clone();
                if got == read {
                    break;
                }
            }
            assert_eq!(got, read, "{n} {field}");
        }
        for arg in [
            OscType::Int(0),
            OscType::Float(-2.0),
            OscType::String("fast".into()),
        ] {
            real.send(msg(&format!("/cue/{number}/rate"), vec![arg.clone()]))
                .await;
            let reply = body(&real.recv_at(&format!("/reply/cue/{number}/rate")).await);
            assert_eq!(reply["status"], json!("error"), "{n} {arg:?}");
        }
        assert_eq!(real.read(&number, "rate").await["data"], json!(0.03));
    }
    real.send(msg("/cue/3/rate", vec![OscType::Float(2.0)]))
        .await;
    let reply = body(&real.recv_at("/reply/cue/3/rate").await);
    assert_eq!(reply["status"], json!("error"));
    assert_eq!(real.read("3", "rate").await["status"], json!("error"));
    real.stop();
}

/// #870 "Smooth and straight": an OSC client sets and reads a Fade cue's path smoothing
/// (`pathSmooth`, QLab 5 manual p. 559), the same setting the Geometry tab's box shows; on a cue
/// with no path, or with an argument that is no flag, it gets an error and nothing changes. A
/// Network cue's 2D path is set the same way.
#[tokio::test]
async fn an_osc_client_sets_and_reads_a_paths_smoothing() {
    let fade = CueKind::Fade {
        picture_effects: Default::default(),
        target: None,
        duration: 5.0,
        curve: openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear),
        levels: openlab_core::FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: Some(-6.0),
            output_db: vec![],
            crosspoints: vec![],
        },
        stop_target_when_done: false,
        mode: Default::default(),
        geometry: Default::default(),
        path: Default::default(),
        patch_levels: Default::default(),
        rate: Default::default(),
        target_patch: None,
        target_type: Default::default(),
        effects: Default::default(),
    };
    let network = CueKind::Network {
        destination: openlab_core::NetworkPatchId(uuid::Uuid::from_u128(9)),
        address: "/pan".into(),
        args: vec![],
        send: Default::default(),
    };
    let ws = workspace(vec![cue(1, fade), cue(2, CueKind::Memo), cue(3, network)]);
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    for n in [1, 3] {
        let (number, updated) = (
            n.to_string(),
            format!("/update/workspace/{}/cue_id/{}", ws_id(), id(n)),
        );
        assert_eq!(real.read(&number, "pathSmooth").await["data"], json!(false));
        real.send(msg(&format!("/cue/{n}/pathSmooth"), vec![OscType::Int(1)]))
            .await;
        real.recv_at(&updated).await;
        assert_eq!(real.read(&number, "pathSmooth").await["data"], json!(true));
    }
    for (number, arg) in [("1", OscType::String("yes".into())), ("2", OscType::Int(1))] {
        real.send(msg(&format!("/cue/{number}/pathSmooth"), vec![arg.clone()]))
            .await;
        let reply = body(
            &real
                .recv_at(&format!("/reply/cue/{number}/pathSmooth"))
                .await,
        );
        assert_eq!(reply["status"], json!("error"), "{number} {arg:?}");
    }
    assert_eq!(real.read("1", "pathSmooth").await["data"], json!(true));
    real.stop();
}

/// Two crop edges sent back to back, or in one bundle, both hold: each message changes its
/// edge alone, whatever the OSC copy of the show holds when the second arrives.
#[tokio::test]
async fn crop_edges_sent_back_to_back_or_in_one_bundle_both_hold() {
    let video = CueKind::Video {
        picture: Default::default(),
        media: None,
        stage: None,
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
    };
    let ws = workspace(vec![cue(1, video)]);
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let updated = format!("/update/workspace/{}/cue_id/{}", ws_id(), id(1));
    real.send(msg("/cue/1/cropTop", vec![OscType::Int(4)]))
        .await;
    real.send(msg("/cue/1/cropLeft", vec![OscType::Int(3)]))
        .await;
    real.recv_at(&updated).await;
    real.recv_at(&updated).await;
    assert_eq!(real.read("1", "cropTop").await["data"], json!(4.0));
    assert_eq!(real.read("1", "cropLeft").await["data"], json!(3.0));
    let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
        timetag: rosc::OscTime {
            seconds: 0,
            fractional: 1,
        },
        content: vec![
            rosc::OscPacket::Message(msg("/cue/1/cropBottom", vec![OscType::Int(2)])),
            rosc::OscPacket::Message(msg("/cue/1/cropRight", vec![OscType::Int(1)])),
        ],
    });
    real.client
        .send_to(&rosc::encoder::encode(&bundle).unwrap(), real.target)
        .await
        .unwrap();
    real.recv_at(&updated).await;
    real.recv_at(&updated).await;
    for (edge, value) in [
        ("cropTop", 4.0),
        ("cropBottom", 2.0),
        ("cropLeft", 3.0),
        ("cropRight", 1.0),
    ] {
        assert_eq!(real.read("1", edge).await["data"], json!(value), "{edge}");
    }
    real.stop();
}

/// Checklist (OSC part): a Fade or Reset cue's target type reads and writes as 0 for its cue and
/// 1 for a patch (`targetMode`, QLab 5 manual p. 570), its patch by unique id
/// (`patchTargetID`); another value, or a cue that is neither, gets an error and nothing changes.
#[tokio::test]
async fn an_osc_client_reads_and_writes_a_fade_or_resets_target_type_and_patch() {
    let reset = CueKind::Reset {
        target: Some(id(1)),
        target_type: Default::default(),
        target_patch: None,
    };
    let ws = workspace(vec![cue(1, CueKind::Memo), cue(2, reset)]);
    let patch = ws.patches[0].id.0.to_string().to_uppercase();
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let updated = format!("/update/workspace/{}/cue_id/{}", ws_id(), id(2));
    assert_eq!(real.read("2", "targetMode").await["data"], json!(0));
    assert_eq!(real.read("2", "patchTargetID").await["data"], json!(""));
    real.send(msg(
        "/cue/2/patchTargetID",
        vec![OscType::String(patch.clone())],
    ))
    .await;
    real.recv_at(&updated).await;
    real.send(msg("/cue/2/targetMode", vec![OscType::Int(1)]))
        .await;
    real.recv_at(&updated).await;
    assert_eq!(real.read("2", "targetMode").await["data"], json!(1));
    assert_eq!(real.read("2", "patchTargetID").await["data"], json!(patch));
    for (number, field, arg) in [
        ("2", "targetMode", OscType::Int(2)),
        ("2", "patchTargetID", OscType::String("not an id".into())),
        ("1", "targetMode", OscType::Int(1)),
    ] {
        real.send(msg(&format!("/cue/{number}/{field}"), vec![arg.clone()]))
            .await;
        let reply = body(&real.recv_at(&format!("/reply/cue/{number}/{field}")).await);
        assert_eq!(reply["status"], json!("error"), "{number} {field} {arg:?}");
    }
    assert_eq!(real.read("2", "targetMode").await["data"], json!(1));
    real.send(msg("/cue/2/targetMode", vec![OscType::Int(0)]))
        .await;
    real.recv_at(&updated).await;
    assert_eq!(real.read("2", "targetMode").await["data"], json!(0));
    real.stop();
}

/// "OSC": a cue is aimed at a cue list by the list's number or id, and reads them back; `none` or an
/// empty id clears it, an unknown number, a refused pair or a cue without targets is an error and
/// changes nothing, a list without a number reads empty with its id, and a peer needs Edit.
#[tokio::test]
async fn an_osc_client_aims_a_cue_at_a_cue_list_by_number_and_by_id() {
    let devamp = CueKind::Devamp {
        target: None,
        start_next_cue: false,
        stop_target_when_slice_ends: false,
        devamp_mode: Default::default(),
    };
    let cues = vec![
        cue(1, CueKind::Memo),
        cue(2, CueKind::Start { target: None }),
        cue(3, devamp),
    ];
    let mut ws = workspace(cues);
    let mut list = ws.cue_lists[0].clone();
    list.id = openlab_core::CueListId(uuid::Uuid::from_u128(0xEEE));
    (list.name, list.number) = ("Effects".into(), Some("E".into()));
    list.cues.clear();
    ws.cue_lists.push(list.clone());
    // The same number as a cue's: the cue is meant.
    list.id = openlab_core::CueListId(uuid::Uuid::from_u128(0xFFF));
    list.number = Some("1".into());
    ws.cue_lists.push(list);
    let effects = ws.cue_lists[1].id.0.to_string().to_uppercase();
    let real = RealLoop::start(ws.clone()).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    let updated = format!("/update/workspace/{}/cue_id/{}", ws_id(), id(2));
    let text = |s: &str| OscType::String(s.into());
    // Both addresses, and whether an update came before their answers.
    let read = async || {
        let (mut data, mut news) = (Vec::new(), false);
        for field in ["cueTargetNumber", "cueTargetID"] {
            real.send(msg(&format!("/cue/2/{field}"), vec![])).await;
            loop {
                let m = real.recv().await;
                if m.addr == format!("/reply/cue/2/{field}") {
                    data.push(body(&m)["data"].clone());
                    break;
                }
                news |= m.addr == updated;
            }
        }
        (data, news)
    };
    let now = async |number: &str, target: &str| {
        assert_eq!(read().await.0, [json!(number), json!(target)]);
    };
    now("", "none").await;
    let one = id(1).to_string().to_uppercase();
    for (field, arg, number, target) in [
        ("cueTargetNumber", text("E"), "E", effects.as_str()),
        ("cueTargetID", text("none"), "", "none"),
        ("cueTargetID", text(&effects), "E", &effects),
        ("cueTargetID", text(""), "", "none"),
        ("cueTargetNumber", OscType::Int(1), "1", &one),
        ("cueTargetNumber", text("E"), "E", &effects),
    ] {
        real.send(msg(&format!("/cue/2/{field}"), vec![arg])).await;
        // The cue is broken or mended with it, which is an update of its own.
        real.recv_at(&updated).await;
        loop {
            let (data, news) = read().await;
            if data == [json!(number), json!(target)] {
                break;
            }
            if !news {
                real.recv_at(&updated).await;
            }
        }
    }
    for (number, field, arg) in [
        ("2", "cueTargetNumber", text("nobody")),
        ("2", "cueTargetID", text("not an id")),
        ("2", "cueTargetNumber", text("2")),
        ("3", "cueTargetNumber", text("E")),
        ("1", "cueTargetNumber", text("E")),
    ] {
        real.send(msg(&format!("/cue/{number}/{field}"), vec![arg.clone()]))
            .await;
        let reply = body(&real.recv_at(&format!("/reply/cue/{number}/{field}")).await);
        assert_eq!(reply["status"], json!("error"), "{number} {field} {arg:?}");
    }
    now("E", &effects).await;
    real.stop();

    ws.cue_lists[1].number = None;
    let list = ws.cue_lists[1].id.as_target();
    ws.cue_lists[0].cues[1].kind.set_target(Some(list));
    ws.settings.osc_access.no_passcode.edit = false;
    let real = RealLoop::start(ws).await;
    assert_eq!(real.read("2", "cueTargetNumber").await["data"], json!(""));
    assert_eq!(real.read("2", "cueTargetID").await["data"], json!(effects));
    real.send(msg("/cue/2/cueTargetNumber", vec![text("1")]))
        .await;
    let reply = body(&real.recv_at("/reply/cue/2/cueTargetNumber").await);
    assert_eq!(reply["status"], json!("denied"));
    real.stop();
}

// ---- the plain-text port (#690)

/// A fixture with the plain-text port open (the OS picks it).
async fn text_fixture(ws: Workspace) -> Fix {
    fixture_with(ws, |c| c.text_port = Some(0)).await
}

impl Fix {
    fn text_state(&self) -> openlab_core::protocol::OscTextState {
        self.server.osc_server().unwrap().text_state().unwrap()
    }

    fn text_target(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.text_state().port))
    }

    /// Sends one datagram of text to the plain-text port.
    async fn text_send(&self, line: &[u8]) {
        self.udp.send_to(line, self.text_target()).await.unwrap();
    }
}

/// Flow: a datagram holding `/go` on the plain-text port acts as the OSC message would.
#[tokio::test]
async fn a_text_datagram_acts_as_the_osc_message_to_the_osc_port() {
    let f = text_fixture(test_workspace()).await;
    f.text_send(b"/go").await;
    f.control
        .wait_seen("the text GO", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(blank_ids(f.control.inputs()), vec![go()]);
    // A line with a newline and a workspace prefix too.
    f.text_send(format!("/workspace/{}/cue/2/start\n", ws_id()).as_bytes())
        .await;
    f.control
        .wait_seen("the second input", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
    assert_eq!(
        blank_ids(f.control.inputs())[1],
        ClientMessage::Transport {
            id: RequestId(0),
            action: TransportAction::Start {
                cue: id(2),
                audition: false
            },
        }
    );
}

/// Flow: text with arguments names a cue and sets its pre-wait: quoted strings keep their spaces,
/// digits are an int, a decimal a float.
#[tokio::test]
async fn text_arguments_name_a_cue_and_set_a_pre_wait() {
    let f = text_fixture(test_workspace()).await;
    f.text_send(br#"/cue/1/name "Door slam""#).await;
    f.text_send(b"/cue/1/preWait 2.5").await;
    f.control
        .wait_seen("both edits", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
    let inputs = f.control.inputs();
    let mut name = None;
    let mut wait = None;
    for input in &inputs {
        let ClientMessage::Command { command, .. } = input else {
            panic!("{input:?}")
        };
        match command.as_ref() {
            openlab_core::Command::SetCueProperty {
                property: openlab_core::CueProperty::Name { value },
                ..
            } => name = Some(value.clone()),
            openlab_core::Command::SetCueProperty {
                property: openlab_core::CueProperty::PreWait { value: seconds },
                ..
            } => wait = Some(*seconds),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(name.as_deref(), Some("Door slam"));
    assert_eq!(wait, Some(2.5));
}

/// Flow: the passcode rules are the OSC port's: text GO is refused without rights, text `/connect`
/// from the same sender lets later text commands through. Neither the refusal nor the connect is
/// answered: plain text gets no replies (manual p. 113).
#[tokio::test]
async fn text_commands_follow_the_passcode_rules_and_connect_by_text() {
    let f = text_fixture(with_passcode("1234")).await;
    f.text_send(b"/go").await;
    f.text_send(br#"/connect "1234""#).await;
    f.text_send(b"/go").await;
    f.control
        .wait_seen("the GO after connecting", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(
        blank_ids(f.control.inputs()),
        vec![go()],
        "the GO before the connect was refused, the one after it taken"
    );
    // The first reply to come back is the OSC one sent now: no denial, no connect answer.
    f.udp_sync().await;
}

/// Flow: a query sent as text gets no reply (manual p. 113: no replies are sent to plain text),
/// though the same query as OSC on the OSC port is answered.
#[tokio::test]
async fn a_query_sent_as_text_gets_no_reply() {
    let f = text_fixture(test_workspace()).await;
    f.text_send(b"/cue/1/name").await;
    f.text_send(b"/workspaces").await;
    // Read in order after the queries: once it has acted, they were taken.
    f.text_send(b"/go").await;
    f.control
        .wait_seen("the GO after the queries", |seen| seen.iter().any(is_input))
        .await;
    // The first reply to come back is the OSC query's, sent now.
    f.udp_send(&msg("/cue/1/name", vec![])).await;
    let reply = f.udp_recv().await;
    assert_eq!(reply.addr, "/reply/cue/1/name");
    assert_eq!(body(&reply)["data"], "Opening");
    f.udp_sync().await;
}

/// Flow: garbage on the port is ignored with a log entry (the reason, never the text), and the
/// port keeps serving.
#[tokio::test]
async fn garbage_on_the_text_port_is_ignored_logged_and_the_port_goes_on() {
    let f = fixture_with(test_workspace(), |c| {
        c.text_port = Some(0);
        c.refusal_log_interval = Duration::ZERO;
    })
    .await;
    f.text_send(b"").await;
    f.text_send(&[0xFF, 0xFE, 0x00, 0x80]).await;
    f.text_send(b"go without a slash secret-1234").await;
    // macOS refuses a datagram over its default send buffer: ask for one that holds this.
    let big = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
    big.set_send_buffer_size(1 << 20).unwrap();
    big.send_to(&vec![b'z'; 65_000], &f.text_target().into())
        .unwrap();
    f.control
        .wait_for("the ignored-datagram log", |c| {
            c.logs
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("OSC plain-text port ignored") && !l.contains("secret-1234"))
        })
        .await;
    assert!(f.control.inputs().is_empty());
    f.text_send(b"/go").await;
    f.control
        .wait_seen("the GO after the garbage", |seen| seen.iter().any(is_input))
        .await;
    assert_eq!(blank_ids(f.control.inputs()), vec![go()]);
}

/// A workspace's own plain-text port: text there reaches it; a change moves the listener and
/// closes the old number; a move to a port another program holds reports that one in use and
/// leaves the old one listening (#690: the previous port keeps working) until a port that opens
/// is set; the app-wide ports go on throughout.
#[tokio::test]
async fn a_workspace_plain_text_port_moves_and_one_in_use_leaves_the_old_one_listening() {
    let ws = test_workspace();
    let wid = ws.id;
    let f = text_fixture(ws).await;
    let osc = f.server.osc_server().unwrap();
    let go_at = async |port: u16| {
        let before = f.control.inputs().len();
        f.udp
            .send_to(b"/go", SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .unwrap();
        f.control
            .wait_seen("a text GO", |seen| {
                seen.iter().filter(|m| is_input(m)).count() > before
            })
            .await;
    };
    let first = sync_on_a_port(&osc, |port| vec![(wid, text_only(port))]);
    let state = osc.workspace_text_state(wid, text_only(first)).unwrap();
    assert_eq!((state.port, state.open, state.error), (first, true, None));
    go_at(first).await;
    // Its OSC state is the app-wide listener's.
    assert_eq!(osc.workspace_state(wid, text_only(first)), osc.state());

    let second = sync_on_a_port(&osc, |port| vec![(wid, text_only(port))]);
    let state = osc.workspace_text_state(wid, text_only(second)).unwrap();
    assert_eq!((state.port, state.open, state.error), (second, true, None));
    go_at(second).await;
    // The old number is closed, not just quiet: another socket can have it (its runtime stops
    // in the background, so this may take a moment).
    guard("the old text port to close", async {
        while std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, first)).is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await;

    // Another program's port: reported in use, and the old one still takes text; the app-wide
    // ports go on.
    let taken = test_port(true);
    osc.sync_workspaces(&[(wid, text_only(taken.port))]);
    let state = osc
        .workspace_text_state(wid, text_only(taken.port))
        .unwrap();
    assert_eq!((state.port, state.open), (taken.port, false));
    assert!(state.error.unwrap().contains("already in use"));
    go_at(second).await;
    go_at(f.text_state().port).await;
    assert!(osc.state().open);

    // A port that opens takes over and the old one closes.
    let third = sync_on_a_port(&osc, |port| vec![(wid, text_only(port))]);
    assert!(
        osc.workspace_text_state(wid, text_only(third))
            .unwrap()
            .open
    );
    go_at(third).await;
    guard("the old text port to close", async {
        while std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, second)).is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// A workspace that gives up a port of its own for OSC and takes the same number for plain text in
/// one change gets it: the OSC listener closes before the plain-text one binds that number.
#[tokio::test]
async fn a_number_given_up_for_osc_is_taken_for_plain_text_in_the_same_change() {
    let ws = test_workspace();
    let wid = ws.id;
    let f = fixture(ws).await;
    let osc = f.server.osc_server().unwrap();
    let number = port_listened_on(|number| {
        osc.sync_workspaces(&[(wid, osc_only(number))]);
        listens(&osc, wid, osc_only(number)).unwrap()?;
        osc.sync_workspaces(&[(wid, text_only(number))]);
        listens(&osc, wid, text_only(number)).unwrap()
    });
    let state = osc.workspace_text_state(wid, text_only(number)).unwrap();
    assert_eq!((state.port, state.open, state.error), (number, true, None));
    assert!(osc.workspace_ports(wid).is_none());
    f.udp
        .send_to(b"/go", SocketAddr::from((Ipv4Addr::LOCALHOST, number)))
        .await
        .unwrap();
    f.control
        .wait_seen("a text GO", |seen| seen.iter().any(is_input))
        .await;
}

/// A workspace with both ports its own takes OSC on one and text on the other; a text port that
/// cannot be had leaves its OSC port listening, with the reason on the text side only.
#[tokio::test]
async fn a_text_port_in_use_beside_a_workspace_osc_port_leaves_the_osc_port_listening() {
    let ws = test_workspace();
    let wid = ws.id;
    let f = fixture(ws).await;
    let osc = f.server.osc_server().unwrap();
    let taken = test_port(true);
    let with_text = |osc| WorkspacePorts {
        osc,
        text: taken.port,
    };
    let own = port_listened_on(|own| {
        osc.sync_workspaces(&[(wid, with_text(own))]);
        listens(&osc, wid, osc_only(own)).unwrap()
    });
    let ports = with_text(own);
    let state = osc.workspace_state(wid, ports);
    assert_eq!((state.port, state.open, state.error), (own, true, None));
    let text = osc.workspace_text_state(wid, ports).unwrap();
    assert!(!text.open);
    assert!(text.error.unwrap().contains("already in use"));
    f.udp
        .send_to(
            &encode_message(&msg("/cue/1/name", vec![])).unwrap(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, own)),
        )
        .await
        .unwrap();
    assert_eq!(body(&f.udp_recv().await)["data"], "Opening");
}

// ----- A Network cue's fade, rate and number type (QLab 5 manual pp. 554-555) -----

fn network_cue(n: u128) -> openlab_core::Cue {
    cue(
        n,
        CueKind::Network {
            destination: openlab_core::NetworkPatchId(uuid::Uuid::nil()),
            address: "/lx/level #v#".into(),
            args: vec![],
            send: Default::default(),
        },
    )
}

/// Writes `field` of cue `number` and waits for the show to change; for a write that changes
/// nothing, the next read answers after it.
async fn write_and_wait(real: &RealLoop, number: &str, field: &str, arg: OscType, n: u128) {
    real.send(msg(&format!("/cue/{number}/{field}"), vec![arg]))
        .await;
    real.recv_at(&format!("/update/workspace/{}/cue_id/{}", ws_id(), id(n)))
        .await;
}

/// Flow: `fadeType` 1 on a cue set to no fade reads back 1 and the cue's kind (what the
/// inspector draws) says 1D; 2 says 2D; 0 says no fade again.
#[tokio::test]
async fn osc_sets_a_network_cues_fade_type_and_reads_it_back() {
    let real = RealLoop::start(workspace(vec![network_cue(1)])).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    assert_eq!(real.read("1", "fadeType").await["data"], json!(0));
    for value in [1, 2, 0] {
        write_and_wait(&real, "1", "fadeType", OscType::Int(value), 1).await;
        assert_eq!(real.read("1", "fadeType").await["data"], json!(value));
    }
    real.stop();
}

/// Flow: a cue that cannot fade (a Memo) and a number out of range get an error and change
/// nothing; the show keeps answering.
#[tokio::test]
async fn osc_refuses_a_fade_type_a_cue_cannot_take_and_one_out_of_range() {
    let real = RealLoop::start(workspace(vec![network_cue(1), cue(2, CueKind::Memo)])).await;
    for (number, arg) in [
        ("2", OscType::Int(1)),
        ("1", OscType::Int(3)),
        ("1", OscType::Int(-1)),
        ("1", OscType::String("1".into())),
    ] {
        real.send(msg(&format!("/cue/{number}/fadeType"), vec![arg.clone()]))
            .await;
        let reply = body(&real.recv_at(&format!("/reply/cue/{number}/fadeType")).await);
        assert_eq!(reply["status"], json!("error"), "{number} {arg:?}");
    }
    assert_eq!(real.read("1", "fadeType").await["data"], json!(0));
    assert_eq!(real.read("2", "fadeType").await["status"], json!("error"));
    real.stop();
}

/// Flow: `fadeFrom` and `fadeTo` on a 1D fade read back as sent and are the values the fade
/// runs between; a value out of range is refused.
#[tokio::test]
async fn osc_sets_a_1d_fades_start_and_end_values() {
    let real = RealLoop::start(workspace(vec![network_cue(1)])).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    write_and_wait(&real, "1", "fadeType", OscType::Int(1), 1).await;
    write_and_wait(&real, "1", "fadeFrom", OscType::Float(0.25), 1).await;
    write_and_wait(&real, "1", "fadeTo", OscType::Float(0.75), 1).await;
    assert_eq!(real.read("1", "fadeFrom").await["data"], json!(0.25));
    assert_eq!(real.read("1", "fadeTo").await["data"], json!(0.75));
    real.send(msg("/cue/1/fadeFrom", vec![OscType::Float(2.0e9)]))
        .await;
    let reply = body(&real.recv_at("/reply/cue/1/fadeFrom").await);
    assert_eq!(reply["status"], json!("error"));
    assert_eq!(real.read("1", "fadeFrom").await["data"], json!(0.25));
    real.stop();
}

/// Flow: on a cue set to no fade or to a 2D fade, `fadeFrom` and `fadeTo` change nothing and
/// the read is the old value.
#[tokio::test]
async fn osc_fade_values_only_act_on_a_1d_fade() {
    let real = RealLoop::start(workspace(vec![network_cue(1)])).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    for field in ["fadeFrom", "fadeTo"] {
        real.send(msg(&format!("/cue/1/{field}"), vec![OscType::Float(0.5)]))
            .await;
    }
    assert_eq!(real.read("1", "fadeFrom").await["data"], json!(0.0));
    assert_eq!(real.read("1", "fadeTo").await["data"], json!(1.0));
    write_and_wait(&real, "1", "fadeType", OscType::Int(2), 1).await;
    real.send(msg("/cue/1/fadeFrom", vec![OscType::Float(0.5)]))
        .await;
    assert_eq!(real.read("1", "fadeFrom").await["data"], json!(0.0));
    real.stop();
}

/// Flow: `fadeNumberType` 0 makes a fading cue's values whole numbers, 1 floats again, a read
/// returns 0 or 1; on a cue that is not fading the write changes nothing.
#[tokio::test]
async fn osc_sets_a_fading_cues_number_type_and_ignores_a_cue_not_fading() {
    let real = RealLoop::start(workspace(vec![network_cue(1)])).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    real.send(msg("/cue/1/fadeNumberType", vec![OscType::Int(0)]))
        .await;
    assert_eq!(real.read("1", "fadeNumberType").await["data"], json!(1));
    write_and_wait(&real, "1", "fadeType", OscType::Int(1), 1).await;
    write_and_wait(&real, "1", "fadeNumberType", OscType::Int(0), 1).await;
    assert_eq!(real.read("1", "fadeNumberType").await["data"], json!(0));
    write_and_wait(&real, "1", "fadeNumberType", OscType::Int(1), 1).await;
    assert_eq!(real.read("1", "fadeNumberType").await["data"], json!(1));
    real.send(msg("/cue/1/fadeNumberType", vec![OscType::Int(2)]))
        .await;
    let reply = body(&real.recv_at("/reply/cue/1/fadeNumberType").await);
    assert_eq!(reply["status"], json!("error"));
    real.stop();
}

/// Flow: `fps` sets a Network cue's rate; 0, 121 and a fraction are refused and the old rate
/// stays.
#[tokio::test]
async fn osc_sets_a_network_cues_rate_and_refuses_one_out_of_range() {
    let real = RealLoop::start(workspace(vec![network_cue(1)])).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    assert_eq!(real.read("1", "fps").await["data"], json!(30));
    write_and_wait(&real, "1", "fps", OscType::Int(60), 1).await;
    assert_eq!(real.read("1", "fps").await["data"], json!(60));
    for arg in [OscType::Int(0), OscType::Int(121), OscType::Float(12.5)] {
        real.send(msg("/cue/1/fps", vec![arg.clone()])).await;
        let reply = body(&real.recv_at("/reply/cue/1/fps").await);
        assert_eq!(reply["status"], json!("error"), "{arg:?}");
    }
    assert_eq!(real.read("1", "fps").await["data"], json!(60));
    real.stop();
}

/// While a copy is not ready, input is held and handled in order once it is in. A TCP peer that
/// floods in that time must not hold tens of thousands of its messages ahead of a console's
/// datagram: its held reads are capped, and the rest dropped and counted.
#[tokio::test]
async fn a_flooding_peers_held_input_is_capped_and_a_connect_is_not_behind_all_of_it() {
    let f = fixture_held(with_passcode("sesame"), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    let frame = slip_encode(&encode_message(&msg("/cue/1/name", vec![])).unwrap());
    let burst: Vec<u8> = frame
        .iter()
        .copied()
        .cycle()
        .take(frame.len() * 50)
        .collect();
    let mut flooders = Vec::new();
    for _ in 0..4 {
        let t = f.tcp().await;
        let burst = burst.clone();
        flooders.push(tokio::spawn(async move {
            loop {
                let mut rest = burst.as_slice();
                while !rest.is_empty() {
                    if t.stream.writable().await.is_err() {
                        return;
                    }
                    match t.stream.try_write(rest) {
                        Ok(n) => rest = &rest[n..],
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(_) => return,
                    }
                }
            }
        }));
    }
    // Either the cap bites or the held list fills: the second is the fault.
    f.wait_stats("the flood to be capped or fill the held list", |s| {
        s.inputs_dropped > 0 || s.held_inputs >= MAX_HELD_INPUTS
    })
    .await;
    let stats = f.stats();
    assert!(
        stats.inputs_dropped > 0 && stats.held_inputs < MAX_HELD_INPUTS,
        "{stats:?}"
    );
    f.udp_send(&msg("/connect", vec![text("sesame")])).await;
    f.control.release();
    assert_eq!(body(&f.udp_recv().await)["status"], "ok");
    for flooder in flooders {
        flooder.abort();
    }
}

/// Frames dropped from a TCP connection's held input close the connection, so the peer learns
/// of the loss: the input held before them is handled, nothing after them is.
#[tokio::test]
async fn a_tcp_connection_whose_held_frames_are_capped_is_closed_and_nothing_after_them_is_carried_out()
 {
    let f = fixture_held(test_workspace(), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    let start =
        |n: u8| slip_encode(&encode_message(&msg(&format!("/cue/{n}/start"), vec![])).unwrap());
    let filler = slip_encode(&encode_message(&msg("/cue/1/name", vec![])).unwrap());
    let mut tcp = f.tcp().await;
    // A start, then filler in reads of about 4000 bytes, each waited for, until one is dropped.
    let mut chunk = start(2);
    while chunk.len() + filler.len() <= 4000 {
        chunk.extend_from_slice(&filler);
    }
    let mut sent = 0;
    while f.stats().inputs_dropped == 0 {
        let before = f.stats().held_inputs;
        tcp.write(&chunk).await;
        f.wait_stats("the read to be held or dropped", |s| {
            s.held_inputs > before || s.inputs_dropped > 0
        })
        .await;
        chunk = filler
            .iter()
            .copied()
            .cycle()
            .take(filler.len() * (4000 / filler.len()))
            .collect();
        sent += 1;
        assert!(sent < 100, "{:?}", f.stats());
    }
    f.control.release();
    f.wait_stats("the held input to be gone", |s| s.held_inputs == 0)
        .await;
    // After the gap: a start the peer sent that must not be carried out.
    let _ = tcp.try_write_all(&start(3)).await;
    while tcp.recv().await.is_some() {}
    f.wait_stats("the close to be handled", |s| s.tcp_connections == 0)
        .await;
    // A GO sent now comes to the control loop after all that was held, and all the peer sent.
    f.udp_send(&msg("/go", vec![])).await;
    let go = |m: &ClientMessage| {
        matches!(
            m,
            ClientMessage::Transport {
                action: TransportAction::Go { .. },
                ..
            }
        )
    };
    f.control
        .wait_seen("the GO after the close", |seen| seen.iter().any(go))
        .await;
    let starts: Vec<_> = f
        .control
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|m| {
            matches!(
                m,
                ClientMessage::Transport {
                    action: TransportAction::Start { .. },
                    ..
                }
            )
        })
        .cloned()
        .collect();
    assert_eq!(
        blank_ids(starts),
        vec![ClientMessage::Transport {
            id: RequestId(0),
            action: TransportAction::Start {
                cue: id(2),
                audition: false
            },
        }]
    );
    assert!(
        f.control
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains("closed a TCP connection from 127.0.0.1")),
        "the close is logged"
    );
}

/// Frames that wait for a copy are read at the full frame limit; one larger than a peer that
/// may not ask yet may send is still dropped when it is handled, and what follows is handled.
#[tokio::test]
async fn a_large_frame_from_a_stranger_held_while_a_workspace_is_read_is_dropped_when_handled() {
    let f = fixture_held(with_passcode("sesame"), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    let mut t = f.tcp().await;
    let note = msg("/cue/1/notes", vec![text(&"x".repeat(8 * 1024))]);
    let connect = msg("/connect", vec![text("sesame")]);
    let sent = encode_message(&note).unwrap().len() + encode_message(&connect).unwrap().len();
    t.send(&note).await;
    t.send(&connect).await;
    f.wait_stats("both to be held", |s| s.held_input_bytes >= sent)
        .await;
    f.control.release();
    let reply = t.recv().await.unwrap();
    assert_eq!(reply.addr, "/reply/connect");
    assert_eq!(body(&reply)["status"], "ok");
    let stats = f.stats();
    assert_eq!(stats.osc.oversize_frames, 1, "{stats:?}");
    assert!(!f.control.seen.lock().unwrap().iter().any(is_input));
}

/// Every held frame is its own allocation: a peer sending thousands of one-byte frames while a
/// copy is read is cut off by their count times their cost, not after 64 KiB of payload.
#[tokio::test]
async fn a_peer_sending_many_tiny_frames_while_a_workspace_is_read_is_cut_off_at_their_cost() {
    let f = fixture_held(test_workspace(), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    let mut t = f.tcp().await;
    // 10,000 one-byte frames: 10 KB of payload, far under 64 KiB, but 10,000 allocations.
    let wire: Vec<u8> = [0xC0u8, b'a'].repeat(10_000);
    t.write(&wire).await;
    t.write(&[0xC0]).await;
    f.wait_stats("the flood to be cut off", |s| s.inputs_dropped > 0)
        .await;
    let held = f.stats().held_input_bytes;
    assert!(
        held <= MAX_HELD_BYTES_PER_PEER + HELD_FRAME_COST + 1,
        "{held} held for one connection"
    );
    assert!(
        held >= MAX_HELD_BYTES_PER_PEER - 2 * HELD_FRAME_COST,
        "{held}"
    );
    while t.recv().await.is_some() {}
}

/// A frame a stranger begins while input is held is decoded at the full limit; finished live
/// after the copy is in, it still meets the limit of a peer that may not ask yet.
#[tokio::test]
async fn a_strangers_large_frame_begun_while_held_and_finished_live_is_dropped() {
    let f = fixture_held(with_passcode("sesame"), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    let mut t = f.tcp().await;
    let note = msg("/cue/1/notes", vec![text(&"x".repeat(8 * 1024))]);
    let mut begun = slip_encode(&encode_message(&note).unwrap());
    let end = begun.pop().unwrap();
    t.write(&begun).await;
    // A second connection's held frame is the mark that the first one's bytes were read too.
    let probe = f.tcp().await;
    let connect = msg("/connect", vec![text("sesame")]);
    let probe_bytes = encode_message(&connect).unwrap().len();
    probe.send(&connect).await;
    f.wait_stats("the probe to be held", |s| {
        s.held_input_bytes >= probe_bytes
    })
    .await;
    f.control.release();
    f.wait_stats("the held input to be gone", |s| s.held_inputs == 0)
        .await;
    t.write(&[end]).await;
    t.send(&connect).await;
    let reply = t.recv().await.unwrap();
    assert_eq!(reply.addr, "/reply/connect", "{reply:?}");
    assert_eq!(f.stats().osc.oversize_frames, 1, "{:?}", f.stats());
    assert!(!f.control.seen.lock().unwrap().iter().any(is_input));
}

/// The held-input cap of one TCP connection falls between frames and leaves out its largest
/// frame: a message up to the frame limit sent while a copy is read is held whole, and so is
/// the start the peer sends after it.
#[tokio::test]
async fn a_nearly_megabyte_tcp_message_sent_while_a_workspace_is_read_is_held_whole_with_what_follows()
 {
    let f = fixture_held(test_workspace(), true, |_| {}).await;
    f.control
        .wait_for("the first snapshot request", |c| c.snapshot_requests() == 1)
        .await;
    let t = f.tcp().await;
    let notes = "x".repeat(900 * 1024);
    let note = msg("/cue/1/notes", vec![text(&notes)]);
    let start = msg("/cue/2/start", vec![]);
    let sent = encode_message(&note).unwrap().len() + encode_message(&start).unwrap().len();
    t.send(&note).await;
    t.send(&start).await;
    f.wait_stats("both to be held, or a read dropped", |s| {
        s.held_input_bytes >= sent || s.inputs_dropped > 0
    })
    .await;
    assert_eq!(f.stats().inputs_dropped, 0, "{:?}", f.stats());
    f.control.release();
    f.control
        .wait_seen("the note and the start", |seen| {
            seen.iter().filter(|m| is_input(m)).count() == 2
        })
        .await;
    let inputs = f.control.inputs();
    let [
        ClientMessage::Command { command, .. },
        ClientMessage::Transport {
            action:
                TransportAction::Start {
                    cue,
                    audition: false,
                },
            ..
        },
    ] = inputs.as_slice()
    else {
        panic!("{inputs:?}")
    };
    let openlab_core::Command::SetCueProperty {
        property: openlab_core::CueProperty::Notes { value, .. },
        ..
    } = command.as_ref()
    else {
        panic!("{command:?}")
    };
    assert_eq!(value.len(), notes.len());
    assert_eq!(*cue, id(2));
    let stats = f.stats();
    assert_eq!(
        (stats.inputs_dropped, stats.osc.oversize_frames),
        (0, 0),
        "{stats:?}"
    );
}

/// Flow "OSC and show-file round trip" (CL-04; QLab 5 manual pp. 458-461, 478-481): over OSC a
/// cart answers for its rows and columns, a cart's cue for its tile as `[row, column]`, a cue
/// not in a cart `[0, 0]`; a list that is not a cart, and a cue, have no grid (`error`), and the
/// grid and tiles are read only. A save and reopen keeps them.
#[tokio::test]
async fn osc_and_show_file_round_trip_reads_a_carts_grid_and_its_cues_tiles() {
    let cart = openlab_core::CueListId(uuid::Uuid::from_u128(950));
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let mut tile = cue(2, CueKind::Memo);
    tile.cart_position = Some(openlab_core::CartPosition { row: 3, column: 5 });
    ws.cue_lists.push(openlab_core::CueList {
        id: cart,
        name: "Cue Cart".into(),
        number: Some("C".into()),
        cues: vec![tile],
        timecode: Default::default(),
        cart: Some(openlab_core::CartGrid {
            rows: 4,
            columns: 6,
        }),
        settings: Default::default(),
    });
    let text = openlab_core::save_show(&ws).unwrap();
    let ws = openlab_core::load_show(&text).unwrap().workspace;
    let real = RealLoop::start(ws).await;
    let by_id = |id: uuid::Uuid, field: &str| {
        format!(
            "/cue_id/{}/{field}",
            id.hyphenated().to_string().to_uppercase()
        )
    };
    let ask = |addr: String| {
        let real = &real;
        async move {
            real.send(msg(&addr, vec![])).await;
            body(&real.recv_at(&format!("/reply{addr}")).await)
        }
    };
    assert_eq!(ask(by_id(cart.0, "cartRows")).await["data"], json!(4));
    assert_eq!(ask(by_id(cart.0, "cartColumns")).await["data"], json!(6));
    assert_eq!(ask(by_id(cart.0, "name")).await["data"], json!("Cue Cart"));
    // By its number too (QLab: /cue/{number}/cartRows), which it answers with.
    assert_eq!(real.read("C", "cartRows").await["data"], json!(4));
    assert_eq!(real.read("C", "cartColumns").await["data"], json!(6));
    assert_eq!(real.read("C", "number").await["data"], json!("C"));
    assert_eq!(real.read("C", "armed").await["data"], json!(true));
    assert_eq!(real.read("C", "preWait").await["status"], json!("error"));
    // A pattern reaches it by its number and names it so.
    let found = real.read("C*", "cartRows").await;
    assert_eq!(found["data"], json!(4));
    assert!(
        found["address"]
            .as_str()
            .unwrap()
            .ends_with("/cue/C/cartRows"),
        "{found}"
    );
    assert_eq!(real.read("2", "cartPosition").await["data"], json!([3, 5]));
    assert_eq!(real.read("1", "cartPosition").await["data"], json!([0, 0]));
    for addr in [
        by_id(list_id().0, "cartRows"),
        by_id(id(2).0, "cartColumns"),
        by_id(cart.0, "duration"),
    ] {
        assert_eq!(ask(addr.clone()).await["status"], json!("error"), "{addr}");
    }
    // Read only: a write is an error and changes nothing.
    let addr = by_id(cart.0, "cartRows");
    real.send(msg(&addr, vec![OscType::Int(2)])).await;
    let reply = body(&real.recv_at(&format!("/reply{addr}")).await);
    assert_eq!(reply["status"], json!("error"));
    real.send(msg("/cue/2/cartPosition", vec![OscType::Int(1)]))
        .await;
    let reply = body(&real.recv_at("/reply/cue/2/cartPosition").await);
    assert_eq!(reply["status"], json!("error"));
    assert_eq!(ask(by_id(cart.0, "cartRows")).await["data"], json!(4));
    // `/cueLists` names the cart as such.
    real.send(msg("/cueLists", vec![])).await;
    let lists = body(&real.recv_at("/reply/cueLists").await)["data"].clone();
    assert_eq!(lists[0]["type"], json!("Cue List"));
    assert_eq!(lists[1]["type"], json!("Cart"));
    assert_eq!(lists[1]["number"], json!("C"));
    real.stop();
}

/// The main list's playhead reaching `next` (its playback position update) after a `/go`, within
/// the guard; `what` names the step that failed.
async fn wait_for_playhead(real: &RealLoop, next: u128, what: &str) {
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let m = real.recv().await;
            if m.addr.ends_with("/playbackPosition") && m.args == vec![text(&id(next).to_string())]
            {
                return;
            }
        }
    })
    .await;
    assert!(found.is_ok(), "{what}");
}

/// "Selected", the playhead and the active list are the engine's as each message comes, not those of
/// the last news: after a click in the app or a message just before, in the same bundle too, while
/// every news of a playhead is held up, a message acts on the cue and the list the operator sees.
#[tokio::test]
async fn osc_messages_act_on_the_playhead_as_it_is_while_its_news_is_late() {
    let mut ws = test_workspace();
    let main = ws.cue_lists[0].clone();
    let list = |list: u128, cues: [u128; 3]| {
        let mut new = main.clone();
        new.id = openlab_core::CueListId(uuid::Uuid::from_u128(list));
        new.cues = cues.map(|n| cue(n, CueKind::Memo)).to_vec();
        for (cue, n) in new.cues.iter_mut().zip(cues) {
            cue.number = Some(n.to_string());
        }
        new
    };
    ws.cue_lists = vec![list(901, [1, 2, 3]), list(902, [21, 22, 23])];
    let [first, second] = [901, 902].map(|n| openlab_core::CueListId(uuid::Uuid::from_u128(n)));
    let dir = tempfile::tempdir().unwrap();
    let news = dir.path().join("news");
    std::fs::write(&news, "0").unwrap();
    let real = RealLoop::start_with(ws, None, None, Some(news)).await;
    let click = async |list, cue| {
        real.call(ClientMessage::Transport {
            id: RequestId(7),
            action: TransportAction::SetPlayhead {
                list,
                cue: Some(id(cue)),
            },
        })
        .await;
    };
    let named = async |cue: u128| {
        real.send(msg("/version", vec![])).await;
        real.recv_at("/reply/version").await;
        let seen = real.snapshot().await;
        let cue = seen.workspace.cues().find(|c| c.id == id(cue)).cloned();
        cue.unwrap().name
    };
    let name = |to: &str| msg("/cue/selected/name", vec![text(to)]);

    // The OSC side has its copy of the show before the first click.
    assert_eq!(named(1).await, "cue 1");
    click(first, 2).await;
    real.send(name("after a click")).await;
    assert_eq!(named(2).await, "after a click");

    real.send(msg("/playhead/next", vec![])).await;
    real.send(name("after a message")).await;
    assert_eq!(named(3).await, "after a message");

    let bundle = [
        msg("/playhead/1", vec![]),
        name("in a bundle"),
        msg("/playhead/next", vec![]),
        name("later in it"),
    ];
    let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
        timetag: (0, 1).into(),
        content: bundle.map(rosc::OscPacket::Message).to_vec(),
    });
    let bytes = rosc::encoder::encode(&bundle).unwrap();
    real.client.send_to(&bytes, real.target).await.unwrap();
    assert_eq!(named(1).await, "in a bundle");
    assert_eq!(named(2).await, "later in it");

    let port = real.server.as_ref().unwrap().osc_ports().unwrap().tcp;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let read: Vec<u8> = [msg("/playhead/next", vec![]), name("in one read")]
        .iter()
        .flat_map(|m| slip_encode(&encode_message(m).unwrap()))
        .collect();
    tokio::io::AsyncWriteExt::write_all(&mut stream, &read)
        .await
        .unwrap();
    guard("the read to be handled", async {
        while named(3).await != "in one read" {}
    })
    .await;
    click(first, 2).await;

    // Made a moment ago, the OSC side has not heard of it: it is stopped, and written to.
    let mut made = cue(4, CueKind::Wait { duration: 60.0 });
    made.number = Some("4".into());
    real.edit(Some(openlab_core::Command::AddCue {
        cue: made,
        auto_number: false,
        at: openlab_core::Position {
            list: first,
            parent: None,
            index: 3,
        },
    }))
    .await;
    real.call(ClientMessage::Transport {
        id: RequestId(7),
        action: TransportAction::Start {
            cue: id(4),
            audition: false,
        },
    })
    .await;
    click(first, 4).await;
    real.send(msg("/cue/selected/hardStop", vec![])).await;
    real.send(name("a new cue")).await;
    assert_eq!(named(4).await, "a new cue");
    let states = real.snapshot().await.cue_states;
    assert!(states.iter().all(|s| s.cue != id(4)), "{states:?}");
    click(first, 2).await;

    click(second, 22).await;
    real.send(msg("/go", vec![])).await;
    named(1).await;
    let playheads = real.snapshot().await.playheads;
    let at = |list| playheads.iter().find(|p| p.list == list).unwrap().cue;
    assert_eq!((at(first), at(second)), (Some(id(2)), Some(id(23))));
    real.stop();
}

/// Cues 1 to 9 that last, and 100 behind them.
async fn nine_lasting() -> RealLoop {
    let mut ws = test_workspace();
    ws.cue_lists[0].cues = [1, 2, 3, 4, 5, 6, 7, 8, 9, 100]
        .map(|n| {
            let mut cue = cue(n, CueKind::Wait { duration: 600.0 });
            cue.number = Some(n.to_string());
            cue
        })
        .to_vec();
    let real = RealLoop::start(ws).await;
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    real
}

/// The cues that run, and where the playhead is, once all that was sent before is done.
async fn runs(real: &RealLoop) -> (Vec<openlab_core::CueId>, Option<openlab_core::CueId>) {
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    let seen = real.snapshot().await;
    let runs = seen.cue_states.iter().map(|s| s.cue).collect();
    (runs, seen.playheads[0].cue)
}

/// A stop of another cue takes nothing from the messages before it, however busy the engine: the
/// playhead moves, the GO is of the cue it moved to, and a GO before the stop is made.
#[tokio::test]
async fn a_stop_of_another_cue_loses_no_message_before_it() {
    let real = nine_lasting().await;
    for n in 5..9 {
        real.edit(Some(openlab_core::Command::RemoveCue { id: id(n) }))
            .await;
    }
    let held = real.hold().await;
    let bundle = ["/playhead/next", "/cue/9/stop", "/go"];
    let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
        timetag: (0, 1).into(),
        content: bundle
            .map(|addr| rosc::OscPacket::Message(msg(addr, vec![])))
            .to_vec(),
    });
    let bytes = rosc::encoder::encode(&bundle).unwrap();
    real.client.send_to(&bytes, real.target).await.unwrap();
    real.sent.fetch_add(3, SeqCst);
    real.all_sent_on().await;
    drop(held);
    assert_eq!(runs(&real).await, (vec![id(2)], Some(id(3))));
    let held = real.hold().await;
    real.send(msg("/go", vec![])).await;
    real.send(msg("/cue/9/stop", vec![])).await;
    real.all_sent_on().await;
    drop(held);
    assert_eq!(runs(&real).await, (vec![id(2), id(3)], Some(id(4))));
    real.stop();
}

/// Of the messages of one bundle each has its turn: a cue that stops another does so though it is stopped
/// right after, and a cue stopped between two starts of it runs.
#[tokio::test]
async fn a_bundle_that_starts_and_stops_a_cue_does_both() {
    let mut ws = test_workspace();
    let numbered = |n: u128, kind| {
        let mut cue = cue(n, kind);
        cue.number = Some(n.to_string());
        cue
    };
    let stops_3 = CueKind::Stop {
        target: Some(id(3)),
    };
    let lasts = CueKind::Wait { duration: 600.0 };
    ws.cue_lists[0].cues = vec![numbered(3, lasts), numbered(5, stops_3)];
    let real = RealLoop::start(ws).await;
    real.send(msg("/cue/3/start", vec![])).await;
    assert_eq!(runs(&real).await.0, [id(3)]);
    let bundle = async |addrs: &[&str]| {
        let messages = addrs
            .iter()
            .map(|a| rosc::OscPacket::Message(msg(a, vec![])));
        let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
            timetag: (0, 1).into(),
            content: messages.collect(),
        });
        let bytes = rosc::encoder::encode(&bundle).unwrap();
        real.client.send_to(&bytes, real.target).await.unwrap();
    };
    bundle(&["/cue/5/start", "/cue/5/stop"]).await;
    assert_eq!(runs(&real).await.0, []);
    bundle(&["/cue/3/start", "/cue/3/stop", "/cue/3/start"]).await;
    assert_eq!(runs(&real).await.0, [id(3)]);
    real.stop();
}

/// A GO waits in the control loop's line, and a panic comes on a connection opened since: all is stopped, the GO is
/// never made and its sender is told, and a GO after the panic plays.
#[tokio::test]
async fn a_panic_on_a_new_connection_calls_off_a_go_that_waits() {
    let real = nine_lasting().await;
    real.send(msg("/cue/9/start", vec![])).await;
    assert_eq!(runs(&real).await.0, [id(9)]);
    let held = real.hold().await;
    real.send(msg("/go", vec![])).await;
    // Two sockets have no order between them: the panic is sent once the GO is in the line.
    real.all_sent_on().await;
    let port = real.server.as_ref().unwrap().osc_ports().unwrap().tcp;
    let to = (Ipv4Addr::LOCALHOST, port);
    let mut stream = TcpStream::connect(to).await.unwrap();
    let panic = slip_encode(&encode_message(&msg("/panic", vec![])).unwrap());
    tokio::io::AsyncWriteExt::write_all(&mut stream, &panic)
        .await
        .unwrap();
    real.sent.fetch_add(1, SeqCst);
    real.all_sent_on().await;
    drop(held);
    let told = real.recv_at("/reply/go").await;
    assert_eq!(body(&told)["status"], "error");
    // The second cuts what the first fades.
    real.send(msg("/hardStop", vec![])).await;
    assert_eq!(runs(&real).await, (vec![], Some(id(1))));
    real.send(msg("/go", vec![])).await;
    assert_eq!(runs(&real).await, (vec![id(1)], Some(id(2))));
    real.stop();
}

/// Input goes off while a GO, a start and a write from OSC wait in the control loop's line behind the switch: they
/// are held back as what comes after it is. A stop of a cue sent before it is done.
#[tokio::test]
async fn what_waits_behind_input_going_off_is_held_back() {
    let real = nine_lasting().await;
    real.send(msg("/cue/9/start", vec![])).await;
    assert_eq!(runs(&real).await.0, [id(9)]);
    let switch = |local_disabled| ClientMessage::Request {
        id: RequestId(7),
        request: Request::SetNetworkInputOverrides {
            external_disabled: false,
            local_disabled,
        },
    };
    let held = real.hold().await;
    let (reply, _answers) = openlab_engine::control::reply_channel();
    let message = switch(true);
    real.inbox.send(Inbox::Client { message, reply }).unwrap();
    for address in ["/go", "/cue/3/start", "/cue/9/stop"] {
        real.send(msg(address, vec![])).await;
    }
    real.send(msg("/cue/2/name", vec![text("late")])).await;
    real.all_sent_on().await;
    drop(held);
    let mut told = Vec::new();
    for _ in 0..3 {
        let answer = body(&real.recv().await);
        assert_eq!(answer["status"], "error", "{answer}");
        assert_eq!(answer["warning"], openlab_engine::osc::INPUT_OFF);
        told.push(answer["address"].as_str().unwrap_or_default().to_owned());
    }
    for address in ["/go", "/cue/3/start", "/cue/2/name"] {
        assert!(told.iter().any(|t| t.ends_with(address)), "{told:?}");
    }
    let seen = real.snapshot().await;
    assert!(seen.cue_states.is_empty(), "{:?}", seen.cue_states);
    assert_eq!(seen.playheads[0].cue, Some(id(1)));
    assert_ne!(seen.workspace.find_cue(id(2)).unwrap().name, "late");
    real.call(switch(false)).await;
    real.send(msg("/go", vec![])).await;
    assert_eq!(runs(&real).await, (vec![id(1)], Some(id(2))));
    real.stop();
}

/// A flood of writes to the selected cue and of GOs waits: the panic behind it stops all
/// at once and calls the GOs off, with a line in the log now and then and not one for each.
#[tokio::test]
async fn a_panic_passes_a_flood_that_waits() {
    let real = nine_lasting().await;
    let port = real.server.as_ref().unwrap().osc_ports().unwrap().tcp;
    let to = (Ipv4Addr::LOCALHOST, port);
    let mut stream = TcpStream::connect(to).await.unwrap();
    real.send(msg("/cue/9/start", vec![])).await;
    assert_eq!(runs(&real).await.0, [id(9)]);
    let held = real.hold().await;
    let mut flood = Vec::new();
    for n in 0..1000 {
        for m in [
            msg("/cue/selected/name", vec![text(&n.to_string())]),
            msg("/go", vec![]),
        ] {
            flood.extend(slip_encode(&encode_message(&m).unwrap()));
        }
    }
    flood.extend(slip_encode(
        &encode_message(&msg("/hardStop", vec![])).unwrap(),
    ));
    let (_answers, mut stream) = stream.split();
    tokio::io::AsyncWriteExt::write_all(&mut stream, &flood)
        .await
        .unwrap();
    real.sent.fetch_add(2 * 1000 + 1, SeqCst);
    real.all_sent_on().await;
    drop(held);
    // The stop is the last of it to be sent and the first to be done.
    let stopped = guard("the stop", async {
        loop {
            let seen = real.snapshot().await;
            if seen.cue_states.is_empty() {
                return seen.playheads[0].cue;
            }
        }
    })
    .await;
    assert_eq!(stopped, Some(id(1)));
    assert_eq!(runs(&real).await.1, Some(id(1)), "no GO is made later");
    real.stop();
}

/// While the show's state is being read anew, so that no other input is handled, a stop of everything
/// is: it needs none of it. The GO before it is called off, the one after it plays; a stop of one cue
/// waits, as which cue has the number is not known.
#[tokio::test]
async fn a_stop_of_everything_does_not_wait_for_a_workspaces_state_to_be_read() {
    let f = fixture(test_workspace()).await;
    let mut tcp = f.tcp().await;
    f.udp_sync().await;
    let hold = &f.control.hold;
    hold.store(true, std::sync::atomic::Ordering::SeqCst);
    let asked = f.control.snapshot_requests();
    f.out
        .send(ServerMessage::ModelChanged {
            revision: 9,
            upserts: vec![],
            deletes: vec![],
        })
        .await
        .unwrap();
    f.control
        .wait_for("the resync", |c| c.snapshot_requests() > asked)
        .await;
    let actions = |f: &Fix| -> Vec<TransportAction> {
        let action = |m: ClientMessage| match m {
            ClientMessage::Transport { action, .. } => Some(action),
            _ => None,
        };
        f.control.inputs().into_iter().filter_map(action).collect()
    };
    f.udp_send(&msg("/go", vec![])).await;
    f.udp_send(&msg("/cue/2/stop", vec![])).await;
    f.udp_send(&msg("/panic", vec![])).await;
    f.control
        .wait_for("the panic", |c| c.inputs().len() == 1)
        .await;
    // In one read of a stream too.
    let read: Vec<u8> = ["/cue/1/start", "/hardStop", "/cue/2/start"]
        .iter()
        .flat_map(|addr| slip_encode(&encode_message(&msg(addr, vec![])).unwrap()))
        .collect();
    assert!(tcp.try_write_all(&read).await);
    f.control
        .wait_for("the hard stop", |c| c.inputs().len() == 2)
        .await;
    let stops = [TransportAction::PANIC, TransportAction::HardStopAll];
    assert_eq!(actions(&f), stops);
    f.control
        .hold
        .store(false, std::sync::atomic::Ordering::SeqCst);
    f.control.release();
    assert_eq!(f.udp_recv().await.addr, "/reply/go");
    let refused = tcp.recv().await.unwrap();
    assert_eq!(refused.addr, "/reply/cue/1/start");
    f.control
        .wait_for("the start after the stops", |c| c.inputs().len() == 3)
        .await;
    let start = TransportAction::Start {
        cue: id(2),
        audition: false,
    };
    assert_eq!(actions(&f).last(), Some(&start));
}

/// While the show's state is being read anew: a stop of a cue has its turn after the start before it, but
/// what it is for is hushed at once, until it has been sent on. No message is lost as a repeat of one that
/// others came between. A second panic directly after one is a repeat, as when nothing waits.
#[tokio::test]
async fn a_stop_of_a_cue_is_heard_while_a_workspaces_state_is_read_and_no_start_is_lost() {
    let hour = Duration::from_secs(3600);
    let f = fixture_with(test_workspace(), |c| c.duplicate_window = hour).await;
    f.udp_sync().await;
    let read_anew = async || {
        let hold = &f.control.hold;
        hold.store(true, std::sync::atomic::Ordering::SeqCst);
        let asked = f.control.snapshot_requests();
        let changed = ServerMessage::ModelChanged {
            revision: 9,
            upserts: vec![],
            deletes: vec![],
        };
        f.out.send(changed).await.unwrap();
        f.control
            .wait_for("the resync", |c| c.snapshot_requests() > asked)
            .await;
    };
    let done = || {
        let hold = &f.control.hold;
        hold.store(false, std::sync::atomic::Ordering::SeqCst);
        f.control.release();
    };
    let actions = |from: usize| -> Vec<TransportAction> {
        let action = |m: ClientMessage| match m {
            ClientMessage::Transport { action, .. } => Some(action),
            _ => None,
        };
        (f.control.inputs().into_iter().skip(from))
            .filter_map(action)
            .collect()
    };
    let start = |n| TransportAction::Start {
        cue: id(n),
        audition: false,
    };

    read_anew().await;
    for addr in ["/cue/1/start", "/cue/1/hardStop", "/cue/1/start"] {
        f.udp_send(&msg(addr, vec![])).await;
    }
    f.control
        .wait_for("the hush", |c| !c.hushes.lock().unwrap().is_empty())
        .await;
    let hush = f.control.hushes.lock().unwrap()[0];
    assert_eq!((hush.1, actions(0)), (Some(1), vec![]));
    done();
    f.control
        .wait_for("all three", |c| c.inputs().len() == 3)
        .await;
    let stop = TransportAction::HardStop { cue: id(1) };
    assert_eq!(actions(0), [start(1), stop, start(1)]);
    assert_eq!(f.control.hushes.lock().unwrap()[..], [hush, (hush.0, None)]);

    read_anew().await;
    let over = vec![OscType::Int(1)];
    for (addr, args) in [
        ("/cue/2/start", vec![]),
        ("/panicInTime", over.clone()),
        ("/panicInTime", over),
        ("/cue/2/start", vec![]),
        ("/cue/2/start", vec![]),
    ] {
        f.udp_send(&msg(addr, args)).await;
    }
    f.control
        .wait_for("the panic", |c| c.inputs().len() == 4)
        .await;
    done();
    // The start before them is called off, and the last is a repeat.
    assert_eq!(f.udp_recv().await.addr, "/reply/cue/2/start");
    f.udp_sync().await;
    f.control
        .wait_for("the start after them", |c| c.inputs().len() == 5)
        .await;
    let panic = TransportAction::Panic { over: Some(1.0) };
    assert_eq!(actions(3), [panic, start(2)]);
}

/// Cue 1 plays a file. The app makes `last` and is told that it is done, and its news has come to the OSC
/// side, which takes none until [`RealLoop::catch_up`]: as behind a long line of edits before it.
async fn behind_edits(last: ClientMessage) -> RealLoop {
    let file = show::wav(&show::dc(480_000, 0.5));
    let mut ws = test_workspace();
    let mut sound = show::audio(1, &file, 2);
    sound.number = Some("1".into());
    let mut other = cue(2, CueKind::Wait { duration: 600.0 });
    other.number = Some("2".into());
    ws.cue_lists[0].cues = vec![sound, other];
    let real = RealLoop::start(ws).await;
    // Its first input: by the answer it has its copy of the show.
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    guard("cue 1", async {
        while real.snapshot().await.cue_states.is_empty() {
            let action = TransportAction::Start {
                cue: id(1),
                audition: false,
            };
            let id = RequestId(5);
            real.call(ClientMessage::Transport { id, action }).await;
        }
    })
    .await;
    let server = real.server.as_ref().unwrap();
    let (mut app, _) = Ws::connect_to(server.port(), server.token(), DOC).await;
    real.behind.on.store(true, SeqCst);
    // Its second, which has no answer, wakes it in case it waited for something to do. Once it has
    // looked at it, it takes no news.
    real.send(msg("/updates", vec![OscType::Int(0)])).await;
    real.looked_at(2).await;
    real.call(last).await;
    // An app hears of it after the OSC side.
    let news = |m: &ServerMessage| match m {
        ServerMessage::ModelChanged { .. } => true,
        ServerMessage::Document { document } => document.osc_capture.is_some(),
        _ => false,
    };
    app.wait("the news", |app| app.seen.iter().any(news)).await;
    real
}

fn command(command: openlab_core::Command) -> ClientMessage {
    ClientMessage::Command {
        id: RequestId(8),
        command: Box::new(command),
        coalesce: None,
    }
}

/// OSC is off, or the rights without a passcode are gone, and the app was told so: from then on no stop
/// over OSC stops anything or silences it, however far behind the OSC side is. Its sender is told.
#[tokio::test]
async fn a_stop_is_refused_once_its_senders_rights_are_gone() {
    use openlab_core::{Command, OscRights, OscRightsTarget, WorkspaceSetting};
    let off = Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::OscEnabled { value: false },
    };
    let no_rights = Command::SetOscRights {
        target: OscRightsTarget::NoPasscode,
        rights: OscRights::NONE,
    };
    for last in [off, no_rights] {
        for stop in ["/cue/1/stop", "/hardStop"] {
            let real = behind_edits(command(last.clone())).await;
            real.send_behind(msg(stop, vec![])).await;
            real.catch_up();
            let told = real.recv_at(&format!("/reply{stop}")).await;
            assert_eq!(body(&told)["status"], "denied", "{stop}");
            assert_eq!(runs(&real).await.0, [id(1)], "{last:?} {stop}");
            real.stop();
        }
    }
}

/// The rights change, but the sender still may stop: the stop comes, once, before what was sent after it.
#[tokio::test]
async fn a_stop_its_sender_may_still_send_comes_once_after_the_rights_changed() {
    use openlab_core::{Command, OscRights, OscRightsTarget};
    let rights = OscRights {
        edit: false,
        ..OscRights::ALL
    };
    for stop in ["/cue/1/stop", "/hardStop"] {
        let real = behind_edits(command(Command::SetOscRights {
            target: OscRightsTarget::NoPasscode,
            rights,
        }))
        .await;
        real.send_behind(msg(stop, vec![])).await;
        real.send_behind(msg("/cue/2/start", vec![])).await;
        real.catch_up();
        assert_eq!(runs(&real).await.0, [id(2)], "{stop}");
        real.stop();
    }
}

/// A stop that only fills the field that waits for an address silences nothing.
#[tokio::test]
async fn a_stop_that_osc_capture_takes_while_it_waits_stops_nothing() {
    let real = behind_edits(ClientMessage::Request {
        id: RequestId(7),
        request: Request::SetOscCapture { on: true },
    })
    .await;
    real.send_behind(msg("/cue/1/stop", vec![])).await;
    real.catch_up();
    assert_eq!(runs(&real).await.0, [id(1)]);
    real.stop();
}

/// The same with the real control loop: the app's Esc comes while a GO over OSC waits behind an edit.
#[tokio::test]
async fn an_app_panic_passes_a_go_over_osc_behind_an_edit() {
    let real = RealLoop::start(test_workspace()).await;
    let transport = |action| ClientMessage::Transport {
        id: RequestId(7),
        action,
    };
    let (tx, _answers) = openlab_engine::control::reply_channel();
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    let doc = Some(DOC);
    let move_cue = ClientMessage::Command {
        id: RequestId(8),
        command: Box::new(openlab_core::Command::MoveCue {
            id: id(2),
            index: 0,
        }),
        coalesce: None,
    };
    let go = Inbox::Osc {
        input: openlab_engine::osc::OverrideSwitch::NetworkExternalInput,
        judged: None,
        doc: DOC,
        message: transport(TransportAction::Go {
            list: list_id(),
            audition: false,
        }),
        reply: tx.clone(),
    };
    let edit = Inbox::Conn {
        doc,
        message: move_cue,
        timing: None,
        reply: tx.clone(),
    };
    let held = real.hold().await;
    for waits in [edit, go] {
        real.inbox.send(waits).unwrap();
    }
    let (reply, mut answer) = openlab_engine::control::reply_channel();
    let message = transport(TransportAction::PANIC);
    real.inbox
        .send(Inbox::Conn {
            doc,
            message,
            timing: None,
            reply,
        })
        .unwrap();
    drop(held);
    guard("the panic", answer.recv()).await.unwrap();
    let before = real.snapshot().await;
    let stands = before.playheads[0].cue;
    assert_eq!(stands, Some(id(1)), "the GO moved no playhead");
    assert!(before.cue_states.is_empty(), "{:?}", before.cue_states);
}

/// A cart first in the list order (moved to the top, added at the top or imported so) is not
/// the list `/go` acts on: a cart has no playhead. Nor does a `/go` or `/playhead` naming a cart's
/// cue make the cart the active list: a plain `/go` after either still fires the main list.
#[tokio::test]
async fn osc_go_with_a_cart_first_or_after_naming_a_carts_cue_fires_the_main_list() {
    let mut ws = test_workspace();
    for n in [3, 4] {
        let mut c = ws.cue_lists[0].cues[0].clone();
        c.id = id(n);
        c.number = Some(n.to_string());
        ws.cue_lists[0].cues.push(c);
    }
    let mut tile = cue(30, CueKind::Memo);
    tile.number = Some("C1".into());
    tile.cart_position = Some(openlab_core::CartPosition { row: 1, column: 1 });
    ws.cue_lists.insert(
        0,
        openlab_core::CueList {
            id: openlab_core::CueListId(uuid::Uuid::from_u128(950)),
            name: "Cue Cart".into(),
            number: None,
            cues: vec![tile],
            timecode: Default::default(),
            cart: Some(openlab_core::CartGrid::default()),
            settings: Default::default(),
        },
    );
    let real = RealLoop::start(ws).await;
    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    real.send(msg("/version", vec![])).await;
    assert_eq!(real.recv_at("/reply/version").await.addr, "/reply/version");
    real.send(msg("/go", vec![])).await;
    wait_for_playhead(
        &real,
        2,
        "OSC /go with a cart first in the list order started nothing",
    )
    .await;
    real.send(msg("/go", vec![text("C1")])).await;
    real.send(msg("/go", vec![])).await;
    wait_for_playhead(
        &real,
        3,
        "OSC /go after /go \"C1\" (a cart's cue) started nothing",
    )
    .await;
    real.send(msg("/playhead/C1", vec![])).await;
    real.send(msg("/go", vec![])).await;
    wait_for_playhead(
        &real,
        4,
        "OSC /go after /playhead/C1 (a cart's cue) started nothing",
    )
    .await;
    real.stop();
}

/// A list named by its number starts as its triggers start it (QLab 5 manual p. 134), its armed
/// state is written and read as a cue's, and `/go` after it still acts on the list it acted on
/// before. A pattern starts no list.
#[tokio::test]
async fn osc_start_naming_a_list_is_a_go_on_it_and_leaves_go_on_the_active_list() {
    let mut ws = workspace(vec![
        cue(1, CueKind::Wait { duration: 60.0 }),
        cue(2, CueKind::Wait { duration: 60.0 }),
    ]);
    ws.cue_lists.push(openlab_core::CueList {
        id: openlab_core::CueListId(uuid::Uuid::from_u128(950)),
        name: "Effects".into(),
        number: Some("FX".into()),
        cues: vec![
            cue(3, CueKind::Wait { duration: 60.0 }),
            cue(4, CueKind::Wait { duration: 60.0 }),
        ],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    let real = RealLoop::start(ws).await;
    let running = |n: &'static str| {
        let real = &real;
        async move { real.read(n, "isRunning").await["data"].clone() }
    };
    real.send(msg("/cue/F*/start", vec![])).await;
    real.send(msg("/cue/FX/armed", vec![OscType::Int(0)])).await;
    until(async || real.read("FX", "armed").await["data"] == json!(false)).await;
    real.send(msg("/cue/FX/start", vec![])).await;
    real.send(msg("/cue/FX/armed", vec![OscType::Int(1)])).await;
    until(async || real.read("FX", "armed").await["data"] == json!(true)).await;
    // Neither the pattern nor the start while it was disarmed started anything.
    assert_eq!(running("3").await, json!(false));
    real.send(msg("/cue/FX/start", vec![])).await;
    until(async || running("3").await == json!(true)).await;
    real.send(msg("/go", vec![])).await;
    until(async || running("1").await == json!(true)).await;
    assert_eq!(
        running("4").await,
        json!(false),
        "GO went to the triggered list"
    );
    real.stop();
}

/// Waits, within the guard, until `met` holds.
async fn until(met: impl AsyncFn() -> bool) {
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        while !met().await {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(found.is_ok(), "not met in time");
}

// ---- Override Controls over OSC (PB-10)

/// The switches: the word that reads and sets each, and the word that flips it.
const OVERRIDE_WORDS: [(&str, &str); 12] = [
    ("midiInputEnabled", "toggleMidiInput"),
    ("midiOutputEnabled", "toggleMidiOutput"),
    ("mscInputEnabled", "toggleMscInput"),
    ("mscOutputEnabled", "toggleMscOutput"),
    ("sysexInputEnabled", "toggleSysexInput"),
    ("sysexOutputEnabled", "toggleSysexOutput"),
    (
        "networkExternalOutputEnabled",
        "toggleNetworkExternalOutput",
    ),
    ("timecodeInputEnabled", "toggleTimecodeInput"),
    ("timecodeOutputEnabled", "toggleTimecodeOutput"),
    ("networkExternalInputEnabled", "toggleNetworkExternalInput"),
    ("networkLocalInputEnabled", "toggleNetworkLocalInput"),
    ("networkLocalOutputEnabled", "toggleNetworkLocalOutput"),
];

/// What `/overrides/{word}` reads in the first workspace to answer.
///
/// Sent again when no answer comes, as [`RealLoop::read_cue_1_name`] does and for its reason.
async fn override_reads(real: &RealLoop, word: &str) -> bool {
    let addr = format!("/overrides/{word}");
    let back = format!("/reply{addr}");
    loop {
        real.send(msg(&addr, vec![])).await;
        let reply = tokio::time::timeout(Duration::from_secs(1), real.recv_at(&back)).await;
        if let Ok(reply) = reply {
            return body(&reply)["data"].as_bool().unwrap();
        }
    }
}

/// Asks until `/overrides/{word}` reads `want`: the control loop applies a set in its own time.
async fn override_becomes(real: &RealLoop, word: &str, want: bool) {
    guard(&format!("/overrides/{word} to read {want}"), async {
        while override_reads(real, word).await != want {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// Waits until the control loop has applied the OSC message that switches `word` to `on`, every
/// other switch being on: an app request sent sooner may be carried out before it, and what it
/// sets be undone.
async fn override_applied(real: &RealLoop, word: &str, on: bool) {
    let off = &real.overrides_off;
    guard(
        &format!("the control loop to switch {word} to {on}"),
        async {
            while (off.load(std::sync::atomic::Ordering::SeqCst) == 0) != on {
                tokio::task::yield_now().await;
            }
        },
    )
    .await;
}

/// The app goes, quit or crashed, with a question of its own up: nobody is left to take the question
/// down, so the engine itself lets the stages cover their display again.
#[tokio::test]
async fn the_stages_cover_again_when_the_app_goes_with_a_question_up() {
    let dir = tempfile::tempdir().unwrap();
    let host = stage_host(dir.path(), true);
    let real = RealLoop::start_on(test_workspace(), None, Some(host)).await;
    // Reading the displays starts the stage host.
    real.ask(Request::ListDisplays).await;
    let told = || std::fs::read_to_string(dir.path().join(MOVED)).unwrap_or_default();
    let last = |on: bool| {
        let word = format!("\"on\":{on}");
        guard("the stage host to be told", async move {
            while !told().lines().last().is_some_and(|l| l.contains(&word)) {
                tokio::task::yield_now().await;
            }
        })
    };
    real.ask(Request::SetStandBack { on: true }).await;
    last(true).await;
    real.inbox.send(Inbox::AppsGone).unwrap();
    last(false).await;
    real.stop();
}

/// Every Override Controls switch is read, set and flipped over UDP, on its own, in the real
/// control loop; the app's requests are what OSC reads.
#[tokio::test]
async fn each_override_switch_is_read_set_and_flipped_over_osc() {
    let ws = test_workspace();
    let real = RealLoop::start(ws.clone()).await;
    for (word, toggle) in OVERRIDE_WORDS {
        assert!(override_reads(&real, word).await, "{word}: on at start");
        let set = format!("/overrides/{word}");
        real.send(msg(&set, vec![OscType::Int(0)])).await;
        override_becomes(&real, word, false).await;
        override_applied(&real, word, false).await;
        for (other, _) in OVERRIDE_WORDS.iter().filter(|(o, _)| *o != word) {
            assert!(
                override_reads(&real, other).await,
                "{word} leaves {other} alone"
            );
        }
        real.send(msg(&format!("/overrides/{toggle}"), vec![]))
            .await;
        override_becomes(&real, word, true).await;
        override_applied(&real, word, true).await;
    }
    // A read answers for a set the control loop has yet to carry out, and what the app asks goes ahead
    // of the OSC messages that wait there. A rename sent after the sets shows once they are done.
    real.send(msg("/cue/1/name", vec![OscType::String("done".into())]))
        .await;
    guard("the sets to be carried out", async {
        while real.read_cue_1_name(ws.id).await != "done" {
            tokio::task::yield_now().await;
        }
    })
    .await;
    real.ask(Request::SetTimecodeInputOverride { disabled: true })
        .await;
    override_becomes(&real, "timecodeInputEnabled", false).await;
    real.ask(Request::SetOutputOverrides {
        network_disabled: true,
        network: None,
        timecode_disabled: false,
        midi: Default::default(),
    })
    .await;
    override_becomes(&real, "networkExternalOutputEnabled", false).await;
    assert!(!override_reads(&real, "timecodeInputEnabled").await);
    real.stop();
}

/// One toggle without a workspace prefix reaches both open workspaces and flips the engine's
/// switch once.
#[tokio::test]
async fn a_toggle_reaching_two_workspaces_flips_the_switch_once() {
    let dir = tempfile::tempdir().unwrap();
    let real = RealLoop::start(test_workspace()).await;
    let mut other = test_workspace();
    other.id = WorkspaceId(uuid::Uuid::from_u128(0x77));
    other.name = "other".into();
    real.open_doc(&other, dir.path()).await;
    guard("both workspaces to be listed", async {
        while !real.workspace_names().await.contains(&"other".to_owned()) {}
    })
    .await;
    // The second copy answers once it is ready: two replies.
    guard("both copies to be ready", async {
        loop {
            real.send(msg("/overrides/midiInputEnabled", vec![])).await;
            let first = real.recv_at("/reply/overrides/midiInputEnabled").await;
            let second = real.recv_at("/reply/overrides/midiInputEnabled").await;
            if body(&first)["workspace_id"] != body(&second)["workspace_id"] {
                break;
            }
        }
    })
    .await;
    real.send(msg("/overrides/toggleTimecodeInput", vec![]))
        .await;
    override_becomes(&real, "timecodeInputEnabled", false).await;
    // Whatever else that message made has been applied by now: an app request answers after it.
    real.ask(Request::SetStandBack { on: false }).await;
    assert!(!override_reads(&real, "timecodeInputEnabled").await);
    real.stop();
}

/// A remote with View reads a switch and is refused setting or flipping it; arguments that are
/// not one flag (or, for a toggle, any at all) are an error. Neither changes anything.
#[tokio::test]
async fn an_override_address_needs_control_and_refuses_bad_arguments() {
    let real = RealLoop::start(with_table(rights_table(rights(true, true, false)))).await;
    for (addr, args) in [
        ("/overrides/timecodeInputEnabled", vec![OscType::Int(0)]),
        ("/overrides/toggleTimecodeInput", vec![]),
    ] {
        real.send(msg(addr, args)).await;
        let reply = real.recv_at(&format!("/reply{addr}")).await;
        assert_eq!(status(&reply), "denied", "{addr}");
    }
    assert!(override_reads(&real, "timecodeInputEnabled").await);
    real.stop();

    let real = RealLoop::start(with_table(rights_table(rights(true, true, true)))).await;
    for (addr, args) in [
        ("/overrides/midiInputEnabled", vec![text("off")]),
        (
            "/overrides/midiInputEnabled",
            vec![OscType::Int(0), OscType::Int(0)],
        ),
        ("/overrides/toggleMidiInput", vec![OscType::Int(1)]),
        ("/overrides/oscInputEnabled", vec![OscType::Int(0)]),
    ] {
        real.send(msg(addr, args.clone())).await;
        let reply = real.recv_at(&format!("/reply{addr}")).await;
        assert_eq!(status(&reply), "error", "{addr} {args:?}");
    }
    assert!(override_reads(&real, "midiInputEnabled").await);
    real.stop();
}

/// A read or a toggle sees what an earlier message set, in the same bundle or in the datagram
/// just before it, whether or not the control loop has applied it yet.
#[tokio::test]
async fn an_override_read_or_toggle_sees_the_set_sent_before_it() {
    let real = RealLoop::start(test_workspace()).await;
    let bundle = |content: Vec<OscMessage>| {
        rosc::encoder::encode(&rosc::OscPacket::Bundle(rosc::OscBundle {
            timetag: (0, 1).into(),
            content: content.into_iter().map(rosc::OscPacket::Message).collect(),
        }))
        .unwrap()
    };
    let set_off = || msg("/overrides/mscOutputEnabled", vec![OscType::Int(0)]);
    let bytes = bundle(vec![set_off(), msg("/overrides/toggleMscOutput", vec![])]);
    real.client.send_to(&bytes, real.target).await.unwrap();
    assert!(
        override_reads(&real, "mscOutputEnabled").await,
        "off, then on"
    );

    let bytes = bundle(vec![set_off(), msg("/overrides/mscOutputEnabled", vec![])]);
    real.client.send_to(&bytes, real.target).await.unwrap();
    let reply = real.recv_at("/reply/overrides/mscOutputEnabled").await;
    assert_eq!(body(&reply)["data"], false);

    // Datagram after datagram, with no wait.
    for want in [true, false, true, false] {
        real.send(msg(
            "/overrides/mscOutputEnabled",
            vec![OscType::Int(want.into())],
        ))
        .await;
        assert_eq!(override_reads(&real, "mscOutputEnabled").await, want);
    }
    real.stop();
}

// ---- The words that edit a workspace, save it and switch Show Mode

/// The show once all that was sent before is done.
async fn settled(real: &RealLoop) -> Snapshot {
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    real.snapshot().await
}

/// Sends `addr` and returns its answer.
async fn answer(real: &RealLoop, addr: &str, args: Vec<OscType>) -> Value {
    real.send(msg(addr, args)).await;
    body(&real.recv_at(&format!("/reply{addr}")).await)
}

fn string(text: impl ToString) -> OscType {
    OscType::String(text.to_string())
}

/// The cues of the first list, each with what is in it.
fn laid_out(seen: &Snapshot) -> Vec<(openlab_core::CueId, Vec<openlab_core::CueId>)> {
    let ids = |cues: &[openlab_core::Cue]| cues.iter().map(|c| c.id).collect();
    (seen.workspace.cue_lists[0].cues.iter())
        .map(|c| (c.id, ids(c.children())))
        .collect()
}

fn numbered(n: u128, kind: CueKind) -> openlab_core::Cue {
    let mut cue = cue(n, kind);
    cue.number = Some(n.to_string());
    cue
}

/// Cue 1 plays a file for long, cue 2 is a group, cue 3 a memo.
fn a_sound_a_group_and_a_memo() -> Workspace {
    let mut ws = test_workspace();
    let mut sound = show::audio(1, &show::wav(&show::dc(480_000, 0.5)), 0);
    sound.number = Some("1".into());
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![],
    };
    ws.cue_lists[0].cues = vec![sound, numbered(2, group), numbered(3, CueKind::Memo)];
    ws
}

/// Saves the show as `dir`/show.openlab.
async fn save_as(real: &RealLoop, dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("show.openlab");
    let request = Request::SaveAs {
        path: path.to_string_lossy().into_owned(),
    };
    real.ask(request).await;
    path
}

/// Starts cue 1 and has the device render until it sounds.
async fn sounds(real: &RealLoop) {
    guard("cue 1 to sound", async {
        while settled(real).await.cue_states.is_empty() {
            real.send(msg("/cue/1/start", vec![])).await;
        }
        while !real.render(64).last().is_some_and(|x| *x > 0.4) {
            settled(real).await;
        }
    })
    .await;
}

fn warnings_of(app: &Ws) -> Vec<(String, String)> {
    (show::warnings(&app.seen).into_iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } if code.starts_with("osc_") => {
                Some((code, message))
            }
            _ => None,
        })
        .collect()
}

/// Flow: in Edit Mode, a saved show. A new Audio cue after a named one, moved into a group, given another
/// number, and another cue deleted: each is seen as made and is one step, which undo takes back, the app's
/// undo too. Redo brings one back.
#[tokio::test]
async fn osc_edits_make_one_undo_step_each() {
    let dir = tempfile::tempdir().unwrap();
    let real = RealLoop::start_in(a_sound_a_group_and_a_memo(), Some(dir.path())).await;
    save_as(&real, dir.path()).await;
    let start = settled(&real).await;
    assert!(!start.document.dirty);

    let made = answer(&real, "/new", vec![string("Audio"), string(id(1))]).await;
    assert_eq!(made["status"], json!("ok"));
    let new = made["data"].as_str().unwrap().to_owned();
    // A remote names it as soon as it is told of it.
    let kind = answer(&real, &format!("/cue_id/{new}/type"), vec![]).await;
    assert_eq!(kind["data"], json!("Audio"));
    let added = settled(&real).await;
    let new_id = added.workspace.cue_lists[0].cues[1].id;
    assert_eq!(new_id.to_string().to_uppercase(), new);
    let group = |inside| (id(2), inside);
    let memo = (id(3), vec![]);
    let with_new = vec![
        (id(1), vec![]),
        (new_id, vec![]),
        group(vec![]),
        memo.clone(),
    ];
    assert_eq!(laid_out(&added), with_new);
    assert_eq!(added.playheads[0].cue, Some(new_id), "it is selected");
    let number = added.workspace.find_cue(new_id).unwrap().number.clone();
    assert!(number.is_some(), "it gets a number, as the app's do");
    assert!(added.document.dirty, "the unsaved mark is on");

    let moved = answer(
        &real,
        &format!("/move/{new}"),
        vec![OscType::Int(0), string(id(2))],
    )
    .await;
    let into = json!([{ "parent_cue_id": id(2).to_string().to_uppercase(), "index": 0 }]);
    assert_eq!((&moved["status"], &moved["data"]), (&json!("ok"), &into));
    let in_group = vec![(id(1), vec![]), group(vec![new_id]), memo.clone()];
    assert_eq!(laid_out(&settled(&real).await), in_group);

    real.send(msg("/playhead/3", vec![])).await;
    let numbers = vec![OscType::Int(10), OscType::Float(5.0), string("A")];
    real.send(msg("/renumber", numbers)).await;
    let third = |seen: &Snapshot| seen.workspace.find_cue(id(3)).unwrap().number.clone();
    assert_eq!(third(&settled(&real).await).as_deref(), Some("A10"));

    real.send(msg("/delete/1", vec![])).await;
    let without = vec![group(vec![new_id]), memo.clone()];
    assert_eq!(laid_out(&settled(&real).await), without);

    let undo = async || {
        real.send(msg("/undo", vec![])).await;
        settled(&real).await
    };
    let seen = undo().await;
    assert_eq!(laid_out(&seen), in_group);
    assert_eq!(third(&seen).as_deref(), Some("A10"));
    assert_eq!(third(&undo().await).as_deref(), Some("3"));
    let seen = undo().await;
    assert_eq!(laid_out(&seen), with_new);
    let seen = undo().await;
    assert_eq!(seen.workspace, start.workspace);
    assert!(!seen.document.can_undo);

    real.send(msg("/redo", vec![])).await;
    assert_eq!(laid_out(&settled(&real).await), with_new);
    // The app's Undo is the same history.
    real.edit(None).await;
    assert_eq!(settled(&real).await.workspace, start.workspace);
    real.stop();
}

/// Flow: a cue plays and the show has changes. The file has them by the time the answer comes, the unsaved
/// mark goes and the sound goes on. A show never saved, and one whose folder is gone: an error, and
/// nothing is written.
#[tokio::test]
async fn osc_saves_the_show() {
    let dir = tempfile::tempdir().unwrap();
    let real = RealLoop::start_in(a_sound_a_group_and_a_memo(), Some(dir.path())).await;
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let refused = answer(&real, "/save", vec![]).await;
    assert_eq!(refused["status"], json!("error"));
    assert!(refused["warning"].as_str().unwrap().contains("no file yet"));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);

    let path = save_as(&real, &folder).await;
    real.send(msg("/cue/3/name", vec![string("Curtain")])).await;
    assert!(settled(&real).await.document.dirty);
    sounds(&real).await;
    real.send(msg("/save", vec![])).await;
    for _ in 0..40 {
        let heard = real.render(64);
        assert!(heard.iter().all(|x| *x > 0.4), "the sound faltered");
        tokio::task::yield_now().await;
    }
    let saved = body(&real.recv_at("/reply/save").await);
    assert_eq!(saved["status"], json!("ok"));
    assert_eq!(saved.get("data"), None);
    let text = std::fs::read_to_string(&path).unwrap();
    let written = openlab_core::load_show(&text).unwrap().workspace;
    assert_eq!(written.find_cue(id(3)).unwrap().name, "Curtain");
    let seen = settled(&real).await;
    assert!(!seen.document.dirty);
    assert!(!seen.cue_states.is_empty(), "the cue plays on");
    assert!(real.render(64).iter().all(|x| *x > 0.4));

    real.send(msg("/cue/3/name", vec![string("Lost")])).await;
    std::fs::remove_dir_all(&folder).unwrap();
    let failed = answer(&real, "/save", vec![]).await;
    assert_eq!(failed["status"], json!("error"));
    assert!(failed["warning"].is_string());
    assert!(settled(&real).await.document.dirty);
    real.stop();
}

/// Flow: in Show Mode a cue plays, and a remote with every right sends a delete of it, an undo, a new cue
/// and new numbers: an error each, nothing changes, and one warning tells of all. Once it has left Show
/// Mode, of which a warning names it, the delete is made and the cue stops.
#[tokio::test]
async fn osc_cannot_restructure_in_show_mode() {
    let mut ws = a_sound_a_group_and_a_memo();
    ws.settings.osc_access = single_passcode("show");
    let real = RealLoop::start(ws).await;
    let joined = answer(&real, "/connect", vec![string("show")]).await;
    assert_eq!(joined["data"], json!("ok:view|edit|control"));
    let server = real.server.as_ref().unwrap();
    let (mut app, _) = Ws::connect_to(server.port(), server.token(), DOC).await;
    real.send(msg("/cue/3/name", vec![string("Curtain")])).await;
    sounds(&real).await;
    real.ask(Request::SetShowMode { on: true }).await;
    let before = settled(&real).await;
    let show_mode = answer(&real, "/showMode", vec![]).await;
    assert_eq!(show_mode["data"], json!(true));

    for (addr, args) in [
        ("/delete/1", vec![]),
        ("/undo", vec![]),
        ("/new", vec![string("audio")]),
        ("/renumber", vec![OscType::Int(5), OscType::Int(1)]),
    ] {
        let refused = answer(&real, addr, args).await;
        assert_eq!(refused["status"], json!("error"), "{addr}");
        let why = refused["warning"].as_str().unwrap();
        assert!(why.contains("Show Mode"), "{addr}: {why}");
    }
    let seen = settled(&real).await;
    assert_eq!(seen.workspace, before.workspace);
    assert_eq!(seen.cue_states, before.cue_states);
    assert!(real.render(64).iter().all(|x| *x > 0.4));

    real.send(msg("/showMode", vec![OscType::Int(0)])).await;
    real.send(msg("/delete/1", vec![])).await;
    let seen = settled(&real).await;
    assert!(!seen.document.show_mode);
    assert!(seen.workspace.find_cue(id(1)).is_none());
    assert!(seen.cue_states.is_empty());
    guard("the sound to end", async {
        while real.render(64).iter().any(|x| *x != 0.0) {
            tokio::task::yield_now().await;
        }
    })
    .await;
    app.wait("the cue's end", |app| {
        app.seen.iter().any(
            |m| matches!(m, ServerMessage::ModelChanged { deletes, .. } if !deletes.is_empty()),
        )
    })
    .await;
    let told = warnings_of(&app);
    let codes: Vec<&str> = told.iter().map(|(code, _)| code.as_str()).collect();
    assert_eq!(codes, ["osc_edit_in_show_mode", "osc_left_show_mode"]);
    assert!(told.iter().all(|(_, text)| text.contains("127.0.0.1")));
    real.stop();
}

/// Show Mode is entered and left over OSC though a capture of an address waits, which ends.
#[tokio::test]
async fn osc_show_mode_ends_a_capture_that_waits() {
    let real = RealLoop::start(test_workspace()).await;
    real.ask(Request::SetOscCapture { on: true }).await;
    assert!(settled(&real).await.document.osc_capture.is_some());
    real.send(msg("/showMode", vec![OscType::Int(1)])).await;
    let seen = settled(&real).await.document;
    assert_eq!((seen.show_mode, seen.osc_capture), (true, None));
    real.send(msg("/toggleEditShowMode", vec![])).await;
    assert!(!settled(&real).await.document.show_mode);
    real.stop();
}

/// What cannot be done is an error and changes nothing.
#[tokio::test]
async fn osc_edits_with_wrong_arguments_or_places_change_nothing() {
    let real = RealLoop::start(a_sound_a_group_and_a_memo()).await;
    let before = settled(&real).await;
    let group = id(2).to_string();
    let move_group = format!("/move/{group}");
    let nobody = id(99).to_string();
    let int = OscType::Int;
    for (addr, args) in [
        ("/new", vec![]),
        ("/new", vec![int(1)]),
        ("/new", vec![string("camera")]),
        ("/new", vec![string("audio"), string("1")]),
        ("/new", vec![string("audio"), string(&nobody)]),
        ("/new", vec![string("audio"), string(id(1)), int(1), int(1)]),
        (
            "/new",
            vec![string("audio"), string(id(1)), int(-1), int(1)],
        ),
        ("/new", vec![string("list"), string(id(1))]),
        ("/new/audio", vec![]),
        (&move_group, vec![]),
        (&move_group, vec![int(-1)]),
        (&move_group, vec![OscType::Float(0.5)]),
        (&move_group, vec![OscType::Float(f32::NAN)]),
        (&move_group, vec![int(99)]),
        (&move_group, vec![int(0), string(&group)]),
        (&move_group, vec![int(0), string(id(3))]),
        (&format!("/move/{nobody}"), vec![int(0)]),
        ("/move/2", vec![int(0)]),
        ("/move/*", vec![int(0)]),
        ("/delete/*", vec![]),
        ("/delete/99", vec![]),
        ("/delete/active", vec![]),
        ("/delete/1", vec![int(1)]),
        ("/delete_id/1", vec![]),
        (&format!("/delete_id/{nobody}"), vec![]),
        // The only list.
        (
            &format!("/delete_id/{}", list_id().to_string().to_uppercase()),
            vec![],
        ),
        ("/renumber", vec![]),
        ("/renumber", vec![int(1)]),
        ("/renumber", vec![int(1), int(0)]),
        (
            "/renumber",
            vec![int(1), int(1), string("a"), string("b"), int(1)],
        ),
        ("/undo", vec![int(1)]),
        ("/undo/1", vec![]),
        ("/save", vec![string("x")]),
        ("/showMode", vec![int(2)]),
        ("/toggleEditShowMode", vec![int(1)]),
    ] {
        let refused = answer(&real, addr, args.clone()).await;
        assert_eq!(refused["status"], json!("error"), "{addr} {args:?}");
    }
    let seen = settled(&real).await;
    assert_eq!(seen.workspace, before.workspace);
    assert!(!seen.document.can_undo && !seen.document.show_mode);
    // With nothing to undo or redo they do nothing, as in the app.
    real.send(msg("/undo", vec![])).await;
    real.send(msg("/redo", vec![])).await;
    assert_eq!(settled(&real).await.workspace, before.workspace);
    real.stop();
}

/// Of the rights Edit alone changes the show or its mode, and View reads the mode.
#[tokio::test]
async fn osc_edits_need_the_edit_right() {
    let (view, control) = (rights(true, false, false), rights(true, false, true));
    for (right, reads) in [(view, true), (control, true), (OscRights::NONE, false)] {
        let mut ws = a_sound_a_group_and_a_memo();
        ws.settings.osc_access.no_passcode = right;
        let real = RealLoop::start(ws).await;
        let before = real.snapshot().await;
        for (addr, args) in [
            ("/new", vec![string("memo")]),
            ("/delete/selected", vec![]),
            ("/delete/active", vec![]),
            ("/renumber", vec![OscType::Int(1), OscType::Int(1)]),
            ("/undo", vec![]),
            ("/redo", vec![]),
            ("/save", vec![]),
            ("/showMode", vec![OscType::Int(1)]),
            ("/toggleEditShowMode", vec![]),
        ] {
            let refused = answer(&real, addr, args).await;
            assert_eq!(refused["status"], json!("denied"), "{addr} {right:?}");
        }
        let read = answer(&real, "/showMode", vec![]).await;
        let want = if reads { "ok" } else { "denied" };
        assert_eq!(read["status"], json!(want), "{right:?}");
        let seen = real.snapshot().await;
        assert_eq!(seen.workspace, before.workspace);
        assert!(!seen.document.show_mode);
        real.stop();
    }
}

/// `/delete/active` takes away all that runs or is paused, in one step; a group takes what is in it along.
#[tokio::test]
async fn osc_deletes_every_active_cue_in_one_step() {
    let lasts = || CueKind::Wait { duration: 600.0 };
    let mut ws = test_workspace();
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![numbered(5, lasts()), numbered(6, lasts())],
    };
    ws.cue_lists[0].cues = vec![
        numbered(1, lasts()),
        numbered(2, lasts()),
        numbered(3, lasts()),
        numbered(4, group),
    ];
    let real = RealLoop::start(ws).await;
    let before = settled(&real).await;
    for addr in [
        "/cue/1/start",
        "/cue/2/start",
        "/cue/2/pause",
        "/cue/4/start",
    ] {
        real.send(msg(addr, vec![])).await;
    }
    real.send(msg("/delete/active", vec![])).await;
    let seen = settled(&real).await;
    assert_eq!(laid_out(&seen), [(id(3), vec![])]);
    assert!(seen.cue_states.is_empty());
    real.send(msg("/undo", vec![])).await;
    assert_eq!(settled(&real).await.workspace, before.workspace);
    real.stop();
}

/// A new cue goes to the end of a list named, onto a tile of a cart named, into the selected group, else
/// after the selected cue; a new list and cart go last. A list is deleted by its id alone.
#[tokio::test]
async fn osc_makes_new_cues_lists_and_carts_where_they_belong() {
    let real = RealLoop::start(a_sound_a_group_and_a_memo()).await;
    let make = async |args: Vec<OscType>| {
        let made = answer(&real, "/new", args).await;
        assert_eq!(made["status"], json!("ok"), "{made}");
        let text = made["data"].as_str().unwrap().to_owned();
        (
            openlab_core::CueId(uuid::Uuid::parse_str(&text).unwrap()),
            text,
        )
    };
    let (last, _) = make(vec![string("memo"), string(list_id())]).await;
    real.send(msg("/playhead/1", vec![])).await;
    // What it can act on is what it is made after: it is aimed at it.
    let (stop, _) = make(vec![string("Stop")]).await;
    real.send(msg("/playhead/2", vec![])).await;
    let (inside, _) = make(vec![string("goto")]).await;
    let seen = settled(&real).await;
    let want = [
        (id(1), vec![]),
        (stop, vec![]),
        (id(2), vec![inside]),
        (id(3), vec![]),
        (last, vec![]),
    ];
    assert_eq!(laid_out(&seen), want);
    let stops = &seen.workspace.find_cue(stop).unwrap().kind;
    assert!(matches!(stops, CueKind::Stop { target } if *target == Some(id(1))));

    // A Network cue brings the patch it needs, in its own step.
    make(vec![string("network")]).await;
    let seen = settled(&real).await;
    assert_eq!(seen.workspace.network_patches.len(), 1);
    real.send(msg("/undo", vec![])).await;
    assert!(settled(&real).await.workspace.network_patches.is_empty());

    let (list, list_text) = make(vec![string("cue list")]).await;
    let (cart, cart_text) = make(vec![string("Cart")]).await;
    let tile = vec![
        string("memo"),
        string(&cart_text),
        OscType::Int(2),
        OscType::Int(3),
    ];
    let (on_tile, _) = make(tile.clone()).await;
    let taken = answer(&real, "/new", tile).await;
    assert_eq!(taken["status"], json!("error"));
    let off = vec![
        string("memo"),
        string(&cart_text),
        OscType::Int(200),
        OscType::Int(3),
    ];
    assert_eq!(answer(&real, "/new", off).await["status"], json!("error"));
    let seen = settled(&real).await;
    let lists: Vec<_> = seen.workspace.cue_lists.iter().map(|l| l.id.0).collect();
    assert_eq!(lists, [list_id().0, list.0, cart.0]);
    assert_eq!(seen.active_list.unwrap_or(list_id()), list_id());
    let tile = seen.workspace.find_cue(on_tile).unwrap().cart_position;
    let at = openlab_core::CartPosition { row: 2, column: 3 };
    assert_eq!(tile, Some(at));

    let numbered = openlab_core::Command::SetCueListNumber {
        id: openlab_core::CueListId(list.0),
        number: Some("50".into()),
    };
    real.edit(Some(numbered)).await;
    let refused = answer(&real, "/delete/50", vec![]).await;
    assert_eq!(refused["status"], json!("error"), "a number names a cue");
    real.send(msg(&format!("/delete_id/{list_text}"), vec![]))
        .await;
    let lists = settled(&real).await.workspace.cue_lists;
    assert_eq!(
        lists.iter().map(|l| l.id.0).collect::<Vec<_>>(),
        [list_id().0, cart.0]
    );
    real.stop();
}

/// Edits that take the show's time are refused past a share of it, and a GO and the way into Show Mode
/// are not.
#[tokio::test]
async fn a_flood_of_osc_edits_leaves_time_for_a_go() {
    let real = nine_lasting().await;
    // Each takes 60 ms.
    real.stall.step_ms.store(60, SeqCst);
    let held = real.hold().await;
    for _ in 0..20 {
        real.send(msg("/new", vec![string("memo")])).await;
    }
    real.all_sent_on().await;
    drop(held);
    let mut refused = 0;
    for _ in 0..20 {
        let made = body(&real.recv_at("/reply/new").await);
        refused += usize::from(made["status"] == json!("error"));
    }
    assert!((5..20).contains(&refused), "{refused} of 20 were refused");
    real.send(msg("/cue/9/start", vec![])).await;
    real.send(msg("/showMode", vec![OscType::Int(1)])).await;
    assert_eq!(runs(&real).await.0, [id(9)]);
    assert!(real.snapshot().await.document.show_mode);
    real.ask(Request::SetShowMode { on: false }).await;
    real.stall.step_ms.store(0, SeqCst);
    real.stall.advance(Duration::from_secs(10));
    let made = answer(&real, "/new", vec![string("memo")]).await;
    assert_eq!(made["status"], json!("ok"), "it has rested");
    real.stop();
}

/// A fader's flood of live values keeps neither a GO nor a stop waiting for long, edits nothing and lists
/// nothing; reads of them past a share of the show's time are refused.
#[tokio::test]
async fn a_flood_of_live_values_leaves_time_for_a_go() {
    let mut ws = test_workspace();
    let sound = show::audio(1, &show::wav(&show::dc(480_000, 0.5)), 0);
    ws.cue_lists[0].cues = vec![sound, cue(9, CueKind::Wait { duration: 600.0 })];
    for (cue, number) in ws.cue_lists[0].cues.iter_mut().zip(["1", "9"]) {
        cue.number = Some(number.into());
    }
    let real = RealLoop::start(ws).await;
    real.send(msg("/version", vec![])).await;
    real.recv_at("/reply/version").await;
    real.send(msg("/cue/1/start", vec![])).await;
    assert_eq!(runs(&real).await.0, [id(1)]);
    let before = real.snapshot().await;
    let held = real.hold().await;
    // In one stream, so that no datagram of it is lost.
    let port = real.server.as_ref().unwrap().osc_ports().unwrap().tcp;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let mut flood = Vec::new();
    for n in 0..500 {
        let to = vec![OscType::Float(-(n % 40) as f32)];
        for m in [
            msg("/cue/1/level/0/0/live", to),
            msg("/cue/1/level/0/0/-/0.5/live", vec![]),
            msg(
                "/cue/1/rate/live",
                vec![OscType::Float(1.0 + (n % 5) as f32)],
            ),
        ] {
            flood.extend(slip_encode(&encode_message(&m).unwrap()));
        }
    }
    for addr in ["/cue/9/start", "/cue/1/stop"] {
        flood.extend(slip_encode(&encode_message(&msg(addr, vec![])).unwrap()));
    }
    tokio::io::AsyncWriteExt::write_all(&mut stream, &flood)
        .await
        .unwrap();
    real.sent.fetch_add(3 * 500 + 2, SeqCst);
    real.all_sent_on().await;
    drop(held);
    assert_eq!(runs(&real).await.0, [id(9)]);
    let after = real.snapshot().await;
    assert_eq!(after.revision, before.revision);
    assert!(!after.document.dirty && !after.document.can_undo);

    // Each takes 60 ms.
    real.stall.step_ms.store(60, SeqCst);
    let held = real.hold().await;
    for _ in 0..20 {
        real.send(msg("/cue/1/levels/live", vec![])).await;
    }
    real.all_sent_on().await;
    drop(held);
    let mut refused = 0;
    for _ in 0..20 {
        let told = body(&real.recv_at("/reply/cue/1/levels/live").await);
        refused += usize::from(told["status"] == json!("error"));
    }
    assert!((5..20).contains(&refused), "{refused} of 20 were refused");
    // They take nothing from the edits' share.
    let made = answer(&real, "/new", vec![string("memo")]).await;
    assert_eq!(made["status"], json!("ok"));
    real.stop();
}

/// A script that ends its side at once also gets what only the control loop answers.
#[tokio::test]
async fn a_client_that_half_closes_gets_the_control_loops_answers() {
    let mut ws = test_workspace();
    let mut sound = show::audio(1, &show::wav(&show::dc(480, 0.5)), 0);
    sound.number = Some("1".into());
    ws.cue_lists[0].cues = vec![sound];
    let real = RealLoop::start(ws).await;
    real.send(msg("/cue/1/number", vec![])).await;
    real.recv_at("/reply/cue/1/number").await;
    let port = real.server.as_ref().unwrap().osc_ports().unwrap().tcp;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let mut asked = Vec::new();
    for (addr, args) in [
        ("/cue/1/level/0/0/live", vec![]),
        ("/new", vec![string("memo")]),
        ("/cue/*/level/0/0/live", vec![]),
    ] {
        asked.extend(slip_encode(&encode_message(&msg(addr, args)).unwrap()));
    }
    let held = real.hold().await;
    tokio::io::AsyncWriteExt::write_all(&mut stream, &asked)
        .await
        .unwrap();
    tokio::io::AsyncWriteExt::shutdown(&mut stream)
        .await
        .unwrap();
    real.sent.fetch_add(3, SeqCst);
    real.all_sent_on().await;
    drop(held);
    let mut told = Vec::new();
    guard(
        "the connection to end",
        tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut told),
    )
    .await
    .unwrap();
    let told = String::from_utf8_lossy(&told);
    for addr in ["/cue/1/level/0/0/live", "/new", "/cue/*/level/0/0/live"] {
        assert!(told.contains(&format!("/reply{addr}")), "{addr}: {told}");
    }
    real.stop();
}

/// Reads of live values without end leave the edits and saves of others their room.
#[tokio::test]
async fn live_reads_that_wait_refuse_nobodys_edit() {
    let mut ws = test_workspace();
    ws.cue_lists[0].cues = (1..=300)
        .map(|n| {
            let mut cue = show::audio(n, &show::wav(&show::dc(480, 0.5)), 0);
            cue.number = Some(n.to_string());
            cue
        })
        .collect();
    let real = RealLoop::start(ws).await;
    // Once it answers for a cue, the OSC side has the show.
    real.send(msg("/cue/1/number", vec![])).await;
    real.recv_at("/reply/cue/1/number").await;
    let held = real.hold().await;
    real.send(msg("/cue/*/level/0/0/live", vec![])).await;
    // The first that finds no room is told so, and the rest of the pattern is not tried.
    let asked = "/reply/cue/*/level/0/0/live";
    let refused = body(&real.recv_at(asked).await);
    assert_eq!(refused["status"], json!("error"));
    let cue = refused["address"].as_str().unwrap();
    assert!(cue.ends_with("/cue/257/level/0/0/live"), "{cue}");
    real.send(msg("/new", vec![string("memo")])).await;
    real.all_sent_on().await;
    drop(held);
    let mut read = 0;
    loop {
        let reply = real.recv().await;
        if reply.addr == "/reply/new" {
            assert_eq!(body(&reply)["status"], json!("ok"));
            break;
        }
        assert_eq!(reply.addr, asked);
        assert_eq!(body(&reply)["status"], json!("ok"));
        read += 1;
    }
    assert!((1..=256).contains(&read), "{read}");
    real.stop();
}

/// A delete takes no cue from the GO before it, and one of a stopped cue comes after its stop.
#[tokio::test]
async fn osc_edits_keep_their_place_in_the_line() {
    let real = nine_lasting().await;
    let held = real.hold().await;
    for addr in ["/playhead/1", "/go", "/cue/1/stop", "/delete/1", "/go"] {
        real.send(msg(addr, vec![])).await;
    }
    real.all_sent_on().await;
    drop(held);
    let (running, next) = runs(&real).await;
    assert_eq!((running, next), (vec![id(2)], Some(id(3))));
    real.stop();
}

/// Flow `osc_answers_group_lengths`: a group's duration is the length the cue list shows, 0 where
/// it shows none, and takes no write; running, its elapsed time stops there; a playlist's child
/// answers the time to the next one for its post-wait; a remote that listens for updates hears the
/// group change with what is in it.
#[tokio::test]
async fn osc_answers_group_lengths() {
    let wait = |n, duration| cue(n, CueKind::Wait { duration });
    let group = |n, mode, children| {
        let crossfade = Default::default();
        cue(
            n,
            CueKind::Group {
                crossfade,
                mode,
                children,
            },
        )
    };
    let playlist = |loop_| GroupMode::Playlist {
        loop_,
        shuffle: false,
    };
    let heard = |n, seconds: usize| {
        let file = show::wav(&show::dc(seconds * show::RATE as usize, 0.5));
        show::audio(n, &file, 0)
    };
    let mut endless = heard(72, 1);
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut endless.kind
    {
        *last_slice_play_count = openlab_core::PlayCount::Endless;
    }
    // Crossfading over 3 s, with a child too short for that between two others.
    let mut blended = group(
        60,
        playlist(false),
        vec![heard(61, 10), heard(62, 1), heard(63, 10)],
    );
    if let CueKind::Group { crossfade, .. } = &mut blended.kind {
        crossfade.on = true;
        crossfade.duration = 3.0;
    }
    let mut ws = workspace(vec![
        group(10, GroupMode::Timeline, vec![wait(11, 10.0), wait(12, 5.0)]),
        group(20, playlist(false), vec![wait(21, 100.0), wait(22, 50.0)]),
        group(30, GroupMode::StartRandom, vec![wait(31, 100.0)]),
        group(40, GroupMode::Timeline, vec![]),
        group(50, playlist(true), vec![wait(51, 0.05)]),
        blended,
        group(70, playlist(false), vec![wait(71, 5.0), endless]),
        group(80, GroupMode::StartFirstAndEnter, Vec::new()),
    ]);
    ws.settings.osc_access = single_passcode("show");
    let real = RealLoop::start(ws).await;
    real.send(msg("/connect", vec![OscType::String("show".into())]))
        .await;
    assert_eq!(
        body(&real.recv_at("/reply/connect").await)["status"],
        json!("ok")
    );
    let data = async |number: &str, field: &str| {
        let reply = real.read(number, field).await;
        assert_eq!(reply["status"], json!("ok"), "{number} {field}");
        reply["data"].clone()
    };
    for (number, length) in [("10", 10.0), ("20", 150.0), ("30", 0.0), ("40", 0.0)] {
        for field in ["duration", "currentDuration"] {
            assert_eq!(data(number, field).await, json!(length), "{number} {field}");
        }
        assert_eq!(data(number, "allowsEditingDuration").await, json!(false));
    }
    guard("the files to be read", async {
        while data("60", "duration").await != json!(17.0) {}
    })
    .await;
    for (number, length) in [("60", 17.0), ("50", 0.05), ("70", 0.0), ("80", 0.0)] {
        for field in ["duration", "currentDuration"] {
            assert_eq!(data(number, field).await, json!(length), "{number} {field}");
        }
    }
    // A write changes nothing.
    for field in ["duration", "duration/+/1"] {
        real.send(msg(
            &format!("/cue/10/{field}"),
            if field == "duration" {
                vec![OscType::Float(3.0)]
            } else {
                vec![]
            },
        ))
        .await;
        let reply = body(&real.recv_at(&format!("/reply/cue/10/{field}")).await);
        assert_eq!(reply["status"], json!("error"), "{field}");
    }
    assert_eq!(data("10", "duration").await, json!(10.0));
    // A playlist's child: the time to the next one; its continue mode as stored.
    assert_eq!(data("21", "postWait").await, json!(100.0));
    assert_eq!(data("22", "postWait").await, json!(0.0));
    assert_eq!(data("21", "continueMode").await, json!(0));
    assert_eq!(data("11", "postWait").await, json!(10.0));

    real.send(msg("/updates", vec![OscType::Int(1)])).await;
    real.send(msg("/cue/12/duration", vec![OscType::Float(20.0)]))
        .await;
    let group = id(10).to_string().to_uppercase();
    real.recv_at(&format!("/update/workspace/{}/cue_id/{group}", ws_id()))
        .await;
    assert_eq!(data("10", "duration").await, json!(20.0));
    real.send(msg("/updates", vec![OscType::Int(0)])).await;

    real.send(msg("/cue/20/start", vec![])).await;
    real.send(msg("/cue/50/start", vec![])).await;
    guard("the groups to run", async {
        while data("50", "isRunning").await != json!(true) {}
    })
    .await;
    real.render(show::RATE as usize);
    guard("the elapsed time to be told", async {
        while data("20", "actionElapsed").await.as_f64().unwrap() < 0.9 {}
    })
    .await;
    let told = async |number: &str, field: &str| data(number, field).await.as_f64().unwrap();
    let elapsed = told("20", "actionElapsed").await;
    let share = told("20", "percentActionElapsed").await;
    assert!((share - elapsed / 150.0).abs() < 1e-6, "{share} {elapsed}");
    let elapsed = told("21", "postWaitElapsed").await;
    assert!((0.9..=1.0).contains(&elapsed), "{elapsed}");
    let share = told("21", "percentPostWaitElapsed").await;
    assert!((share - elapsed / 100.0).abs() < 1e-6, "{share}");
    // Past its length the elapsed time stops there, with no share.
    assert_eq!(told("50", "actionElapsed").await, 0.05);
    assert_eq!(told("50", "percentActionElapsed").await, 0.0);
    assert_eq!(told("50", "duration").await, 0.05);
    real.stop();
}
