// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Whole show sessions over real sockets (QA-04): the WebSocket server and the OSC
//! listeners in front of the real `Control`, driven on a virtual clock.
//!
//! `runner::run` never renders in the offline backend, so sample time would stand still. These
//! tests run their own control thread instead: it handles inbox messages as they come and renders
//! blocks only when the test says so (`Show::advance`), so every start, fade, pause and end
//! happens at a sample position the test chose, and nothing depends on the wall clock. The
//! timeouts below are hang guards only.
//!
//! Coverage, against the other net tests: `net_ws` and `net_osc` use a stand-in control thread
//! (framing, limits, resync, refusals); `net_osc::go_over_the_wire...` runs the
//! real loop but without time passing. Here: a full session per protocol (edits, undo/redo, GO,
//! runtime and progress, pause, resume, panic, save as, save and an app connection opening and
//! closing another doc, shutdown), and both protocols and several clients
//! at once seeing the same show.

use crate::common::{ENGINE, Engine, HANG as GUARD, text};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::show::{
    BLOCK, audio, config, cue, dc, id, list_id, mixer_config, wav, with_slices, workspace,
};
use crossbeam_channel::{Receiver, Sender};
use futures_util::{SinkExt, StreamExt};
use openlab_audio::{Mixer, OfflineRenderer};
use openlab_core::protocol::{
    ClientMessage, Delete, DocId, ErrorCode, LogEntry, LogKind, LogLevel, NetworkOutputOverrides,
    Outcome, PROTOCOL_VERSION, Request, RequestId, ResultData, RuntimeChange, ServerMessage,
    Snapshot, TransportAction, Upsert, WireBrokenReason, WireCueState, WireWarning, decode_server,
    encode_client,
};
use openlab_core::{
    Command, CueId, CueKind, CueListId, CueProperty, NetworkPatch, NetworkPatchId, Position,
    Workspace,
};
use openlab_engine::control::{
    Backend, Control, ControlConfig, Destination, Flow, Inbox, NetTransport, OUTBOUND_CAPACITY,
    SystemTransport, Transport, outbound_channel, reply_channel,
};
use openlab_engine::net::{OscConfig, ServerConfig, WsServer};
use openlab_engine::osc::{
    INPUT_OFF, SlipDecoder, SlipEvent, decode_packet, encode_message, slip_encode,
};
use rosc::{OscMessage, OscType};
use serde_json::Value;
use tokio::net::{TcpStream, UdpSocket};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const SETTLE: Duration = Duration::from_secs(30);
/// 20 ms waits that make up [`SETTLE`] when counted instead of timed.
const SETTLE_WAITS: u32 = 1_500;

pub(crate) async fn guard<F: std::future::Future>(what: &str, f: F) -> F::Output {
    match tokio::time::timeout(GUARD, f).await {
        Ok(out) => out,
        Err(_) => match STEP.with_borrow(Clone::clone) {
            Some(step) => panic!("hang: {what} took longer than {GUARD:?}, in the step: {step}"),
            None => panic!("hang: {what} took longer than {GUARD:?}"),
        },
    }
}

thread_local! {
    /// What the test on this thread does now, for the message of a wait that never ends.
    static STEP: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Says what a test of many steps does from now on; listed if the test fails.
#[allow(clippy::print_stdout)]
pub(crate) fn step(now: impl Into<String>) {
    let now = now.into();
    println!("step: {now}");
    STEP.set(Some(now));
}

/// The last messages a connection of a failed test was sent, each cut to a line.
#[allow(clippy::print_stdout)]
fn last_told(who: &str, seen: &[ServerMessage]) {
    if thread::panicking() {
        println!("{who} was sent {} messages, at last:", seen.len());
        for m in seen.iter().skip(seen.len().saturating_sub(6)) {
            println!("  {:.200}", format!("{m:?}"));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The control thread on a virtual clock

struct Advance {
    frames: u64,
    done: Sender<Advanced>,
}

/// What rendering some frames produced.
struct Advanced {
    peak: f32,
    finite: bool,
}

fn control_loop(
    mut control: Control,
    mut renderer: OfflineRenderer,
    inbox: &Receiver<Inbox>,
    adv: &Receiver<Advance>,
) {
    let mut buf = vec![0.0f32; BLOCK as usize * 2];
    loop {
        crossbeam_channel::select! {
            recv(inbox) -> m => match m {
                Ok(m) => {
                    if control.handle(m) == Flow::Shutdown {
                        break;
                    }
                    control.tick();
                }
                Err(_) => break,
            },
            recv(adv) -> a => match a {
                Ok(a) => {
                    let (out, stop) = advance(&mut control, &mut renderer, inbox, &mut buf, a.frames);
                    let _ = a.done.send(out);
                    if stop {
                        break;
                    }
                }
                Err(_) => break,
            },
            // A save is answered when a tick finds it written: tick while idle too. Ticks do not
            // move sample time (the offline backend renders only in `advance`).
            default(Duration::from_millis(5)) => control.tick(),
        }
    }
    control.shutdown();
}

/// What `OfflineShow` does per step, minus its capture buffer. Returns whether a shutdown came
/// in meanwhile.
fn advance(
    control: &mut Control,
    renderer: &mut OfflineRenderer,
    inbox: &Receiver<Inbox>,
    buf: &mut [f32],
    frames: u64,
) -> (Advanced, bool) {
    let mut out = Advanced {
        peak: 0.0,
        finite: true,
    };
    let mut timeouts = 0;
    // Media answers first, so a start does not wait on a probe for want of a wake.
    while control.probes_pending() > 0 || control.preloads_pending() > 0 {
        match inbox.recv_timeout(Duration::from_millis(20)) {
            Ok(m) => {
                if control.handle(m) == Flow::Shutdown {
                    return (out, true);
                }
            }
            Err(_) => {
                // Only a wait that ran its 20 ms counts: SETTLE_WAITS of them are at least SETTLE.
                timeouts += 1;
                if timeouts > SETTLE_WAITS {
                    panic!("probes never answered");
                }
                control.tick();
            }
        }
    }
    control.tick();
    let until = control.mixer().samples_rendered() + frames;
    while control.mixer().samples_rendered() < until {
        while let Ok(m) = inbox.try_recv() {
            if control.handle(m) == Flow::Shutdown {
                return (out, true);
            }
        }
        let end = control.mixer().samples_rendered() + BLOCK;
        for (handle, needed) in control.stream_needs(end) {
            let _ = handle.wait_fed(needed, SETTLE);
        }
        for handle in control.prepared_streams() {
            let _ = handle.wait_primed(SETTLE);
        }
        renderer.render_into(buf, &[BLOCK as usize]);
        for s in buf.iter() {
            out.finite &= s.is_finite();
            out.peak = out.peak.max(s.abs());
        }
        control.tick();
    }
    (out, false)
}

struct Show {
    inbox: Sender<Inbox>,
    adv: Sender<Advance>,
    worker: Option<JoinHandle<()>>,
    server: WsServer,
    /// The application folder (autosaves) and a place for show files.
    dir: tempfile::TempDir,
}

/// OSC on a free port, its UDP answers sent to `reply_port`.
fn osc_on(reply_port: u16) -> OscConfig {
    OscConfig {
        bind: Ipv4Addr::LOCALHOST.into(),
        port: 0,
        reply_port,
        // The sessions repeat the same read as a barrier.
        duplicate_window: Duration::ZERO,
        max_input_age: crate::osc::NEVER_TOO_OLD,
        ..OscConfig::default()
    }
}

impl Show {
    fn start(ws: &Workspace, osc_reply_port: Option<u16>) -> Self {
        Self::start_with(ws, osc_reply_port.map(osc_on))
    }

    fn start_with(ws: &Workspace, osc: Option<OscConfig>) -> Self {
        Self::start_tuned(ws, osc, |_| {})
    }

    fn start_tuned(
        ws: &Workspace,
        osc: Option<OscConfig>,
        tune: impl FnOnce(&mut ControlConfig),
    ) -> Self {
        let (ctl, mixer_rt) = Mixer::new(mixer_config()).unwrap();
        let (inbox_tx, inbox) = crossbeam_channel::unbounded();
        let (adv, adv_rx) = crossbeam_channel::unbounded();
        let (out_tx, outbound) = outbound_channel(OUTBOUND_CAPACITY);
        let dir = tempfile::tempdir().unwrap();
        let server = WsServer::start(
            inbox_tx.clone(),
            outbound,
            ServerConfig {
                osc,
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let mut c = config(ws);
        c.app_dirs = Some(openlab_engine::persist::AppDirs::new(
            dir.path().join("support"),
        ));
        c.osc = server.osc_server();
        tune(&mut c);
        let control = Control::new(
            ws.clone(),
            ctl,
            Backend::Offline,
            c,
            inbox_tx.clone(),
            out_tx,
        )
        .unwrap();
        let renderer = OfflineRenderer::new(mixer_rt);
        let worker = thread::spawn(move || control_loop(control, renderer, &inbox, &adv_rx));
        Self {
            inbox: inbox_tx,
            adv,
            worker: Some(worker),
            server,
            dir,
        }
    }

    /// Settles media, then renders `frames` (whole blocks). Blocks the caller until done.
    fn advance(&self, frames: u64) -> Advanced {
        let (done, rx) = crossbeam_channel::bounded(1);
        self.adv.send(Advance { frames, done }).unwrap();
        let out = rx
            .recv_timeout(Duration::from_secs(120))
            .expect("hang: advance");
        assert!(out.finite, "the output has a NaN or infinity");
        out
    }

    /// The engine's own state, asked as a client would: a snapshot request through the inbox.
    async fn engine_snapshot(&self) -> Snapshot {
        let (reply, mut rx) = reply_channel();
        self.inbox
            .send(Inbox::Client {
                message: ClientMessage::Request {
                    id: RequestId(1),
                    request: Request::Snapshot,
                },
                reply,
            })
            .unwrap();
        guard("a snapshot", async {
            loop {
                if let ServerMessage::Snapshot { snapshot } = rx.recv().await.unwrap() {
                    return *snapshot;
                }
            }
        })
        .await
    }

    fn finish(mut self) {
        let _ = self.inbox.send(Inbox::Shutdown);
        self.worker.take().unwrap().join().unwrap();
        self.server.stop();
    }
}

// ---------------------------------------------------------------------------------------------
// A WebSocket client that checks the stream's invariants as it reads

pub(crate) struct Ws {
    c: WebSocketStream<MaybeTlsStream<TcpStream>>,
    revision: u64,
    seq: u64,
    pub(crate) next_id: u64,
    document: openlab_core::protocol::DocumentState,
    /// Non-idle cue states and the playhead, as a client folds them from `runtime`.
    states: HashMap<CueId, WireCueState>,
    playhead: Option<CueId>,
    progress: Vec<(CueId, f64, Option<f64>)>,
    changed: Vec<(Vec<Upsert>, Vec<Delete>)>,
    /// Every message read, in order.
    pub(crate) seen: Vec<ServerMessage>,
}

impl Drop for Ws {
    fn drop(&mut self) {
        let (revision, seq) = (self.revision, self.seq);
        last_told(&format!("a window at {revision}, {seq}"), &self.seen);
    }
}

impl Ws {
    async fn connect(show: &Show) -> (Self, Snapshot) {
        Self::connect_to(show.server.port(), show.server.token(), DocId(0)).await
    }

    /// A connection bound to doc `doc` of the engine at `port`.
    pub(crate) async fn connect_to(port: u16, token: &str, doc: DocId) -> (Self, Snapshot) {
        let (mut c, _) = connect_async(format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();
        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: token.to_owned(),
            client_name: "session test".into(),
            workspace: Some(doc),
            pid: None,
        };
        c.send(Message::text(encode_client(&hello).unwrap()))
            .await
            .unwrap();
        let mut me = Self {
            c,
            revision: 0,
            seq: 0,
            next_id: 0,
            document: openlab_core::protocol::DocumentState {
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
            states: HashMap::new(),
            playhead: None,
            progress: Vec::new(),
            changed: Vec::new(),
            seen: Vec::new(),
        };
        let ServerMessage::Welcome {
            snapshot: Some(snapshot),
            ..
        } = me.raw().await
        else {
            panic!("the first message was not a welcome with a snapshot")
        };
        me.adopt(&snapshot);
        (me, *snapshot)
    }

    fn adopt(&mut self, s: &Snapshot) {
        self.revision = s.revision;
        self.seq = s.runtime_seq;
        self.document = s.document.clone();
        self.states = s.cue_states.iter().map(|e| (e.cue, e.state)).collect();
        self.playhead = s.playheads.iter().find_map(|p| p.cue);
    }

    /// The next message, skipping pings.
    async fn raw(&mut self) -> ServerMessage {
        let m = guard("a WebSocket message", async {
            loop {
                match self.c.next().await {
                    Some(Ok(Message::Text(t))) => return decode_server(t.as_str()).unwrap(),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    other => panic!("the connection ended: {other:?}"),
                }
            }
        })
        .await;
        self.seen.push(m.clone());
        m
    }

    /// The next message, folded into this client's copy of the show; checks that revisions and
    /// runtime sequence numbers rise by exactly one.
    pub(crate) async fn next(&mut self) -> ServerMessage {
        let m = self.raw().await;
        match &m {
            ServerMessage::Snapshot { snapshot } => self.adopt(snapshot),
            ServerMessage::ModelChanged {
                revision,
                upserts,
                deletes,
            } => {
                assert_eq!(*revision, self.revision + 1, "a model_changed was skipped");
                self.revision = *revision;
                self.changed.push((upserts.clone(), deletes.clone()));
            }
            ServerMessage::Document { document } => self.document = document.clone(),
            ServerMessage::Runtime { seq, changes } => {
                assert_eq!(*seq, self.seq + 1, "a runtime message was skipped");
                self.seq = *seq;
                for c in changes {
                    match c {
                        RuntimeChange::CueState { cue, state, .. } => {
                            if *state == WireCueState::Idle {
                                self.states.remove(cue);
                            } else {
                                self.states.insert(*cue, *state);
                            }
                        }
                        RuntimeChange::Playhead { cue, .. } => self.playhead = *cue,
                        _ => {}
                    }
                }
            }
            ServerMessage::Progress { items, .. } => {
                self.progress = items
                    .iter()
                    .map(|p| (p.cue, p.elapsed, p.remaining))
                    .collect();
            }
            ServerMessage::Error { .. } => panic!("{m:?}"),
            _ => {}
        }
        m
    }

    /// Reads until `pred` holds for this client's folded state.
    pub(crate) async fn wait(&mut self, what: &str, pred: impl Fn(&Ws) -> bool) {
        let mut reads = 0;
        while !pred(self) {
            self.next().await;
            reads += 1;
            assert!(reads < 10_000, "{what}: never happened");
        }
    }

    pub(crate) async fn call(&mut self, make: impl FnOnce(RequestId) -> ClientMessage) -> Outcome {
        self.next_id += 1;
        let want = RequestId(self.next_id);
        let message = make(want);
        self.c
            .send(Message::text(encode_client(&message).unwrap()))
            .await
            .unwrap();
        loop {
            if let ServerMessage::Result { id, outcome } = self.next().await
                && id == want
            {
                if let Outcome::Ok(ok) = &outcome
                    && let Some(r) = ok.revision
                {
                    // Another person's edit may have come since.
                    assert!(
                        r <= self.revision,
                        "the result came before its model_changed"
                    );
                }
                return outcome;
            }
        }
    }

    pub(crate) async fn command(&mut self, command: Command) -> Outcome {
        self.call(|id| ClientMessage::Command {
            id,
            command: Box::new(command),
            coalesce: None,
        })
        .await
    }

    pub(crate) async fn transport(&mut self, action: TransportAction) {
        let o = self
            .call(|id| ClientMessage::Transport { id, action })
            .await;
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    }

    async fn undo(&mut self) {
        let o = self.call(|id| ClientMessage::Undo { id }).await;
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    }

    async fn redo(&mut self) {
        let o = self.call(|id| ClientMessage::Redo { id }).await;
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    }

    pub(crate) fn state(&self, n: u128) -> Option<WireCueState> {
        self.states.get(&id(n)).copied()
    }
}

/// An app connection (`hello` without a workspace).
pub(crate) struct App {
    c: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// Every message read, in order.
    pub(crate) seen: Vec<ServerMessage>,
}

impl Drop for App {
    fn drop(&mut self) {
        last_told("an app connection", &self.seen);
    }
}

impl App {
    async fn connect(show: &Show) -> Self {
        let (me, open) = Self::connect_to(show.server.port(), show.server.token()).await;
        assert_eq!(open, 1);
        me
    }

    /// An app connection to the engine at `port`, and how many workspaces its welcome lists.
    pub(crate) async fn connect_to(port: u16, token: &str) -> (Self, usize) {
        Self::connect_for(port, token, None).await
    }

    /// An app connection that names the app's process `pid`, as the running app's does.
    pub(crate) async fn connect_for(port: u16, token: &str, pid: Option<u32>) -> (Self, usize) {
        let (mut c, _) = connect_async(format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();
        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: token.to_owned(),
            client_name: "app".into(),
            workspace: None,
            pid,
        };
        c.send(Message::text(encode_client(&hello).unwrap()))
            .await
            .unwrap();
        let mut me = Self {
            c,
            seen: Vec::new(),
        };
        match me.next().await {
            ServerMessage::Welcome {
                workspaces: Some(list),
                ..
            } => {
                let open = list.len();
                (me, open)
            }
            other => panic!("{other:?}"),
        }
    }

    pub(crate) async fn next(&mut self) -> ServerMessage {
        let m = guard("an app connection message", async {
            loop {
                match self.c.next().await {
                    Some(Ok(Message::Text(t))) => return decode_server(t.as_str()).unwrap(),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    other => panic!("the connection ended: {other:?}"),
                }
            }
        })
        .await;
        self.seen.push(m.clone());
        m
    }

    pub(crate) async fn call(&mut self, id: u64, message: ClientMessage) -> Outcome {
        self.send(&message).await;
        loop {
            if let ServerMessage::Result { id: rid, outcome } = self.next().await
                && rid == RequestId(id)
            {
                return outcome;
            }
        }
    }

    pub(crate) async fn send(&mut self, message: &ClientMessage) {
        self.c
            .send(Message::text(encode_client(message).unwrap()))
            .await
            .unwrap();
    }

    /// The answer to `id`, sent before; it may have come already.
    pub(crate) async fn result(&mut self, id: u64) -> Outcome {
        let is = |m: &ServerMessage| match m {
            ServerMessage::Result { id: rid, outcome } if *rid == RequestId(id) => {
                Some(outcome.clone())
            }
            _ => None,
        };
        if let Some(outcome) = self.seen.iter().find_map(is) {
            return outcome;
        }
        loop {
            if let Some(outcome) = is(&self.next().await) {
                return outcome;
            }
        }
    }
}

pub(crate) fn rename(n: u128, name: &str) -> Command {
    Command::SetCueProperty {
        id: id(n),
        property: CueProperty::Name { value: name.into() },
    }
}

pub(crate) fn go() -> TransportAction {
    TransportAction::Go {
        list: list_id(),
        audition: false,
    }
}

/// Three cues: a 0.375 s clip, a 2 s clip, a memo. 8 kHz, so 3,000 and 16,000 frames.
fn session_workspace() -> Workspace {
    let a = wav(&dc(3000, 0.25));
    let b = wav(&dc(16000, 0.25));
    workspace(vec![
        audio(1, &a, 0),
        audio(2, &b, 1),
        cue(3, CueKind::Memo),
    ])
}

/// What a client folded must be what the engine says, once the client has read up to the
/// snapshot: runtime changes a control-loop tick makes (`media_duration`) are not held
/// behind a command's result, so the snapshot can be ahead of what the client has read.
async fn assert_consistent(ws: &mut Ws, engine: &Snapshot) {
    ws.wait("the engine's revision and runtime seq", |c| {
        c.revision >= engine.revision && c.seq >= engine.runtime_seq
    })
    .await;
    let engine_states: HashMap<CueId, WireCueState> =
        engine.cue_states.iter().map(|e| (e.cue, e.state)).collect();
    assert_eq!(ws.states, engine_states);
    assert_eq!(ws.playhead, engine.playheads.iter().find_map(|p| p.cue));
    assert_eq!(ws.revision, engine.revision);
    assert_eq!(ws.seq, engine.runtime_seq);
    assert_eq!(ws.document, engine.document);
}

#[tokio::test]
async fn a_full_show_session_over_the_websocket() {
    let ws = session_workspace();
    let show = Show::start(&ws, None);
    let (mut c, welcome) = Ws::connect(&show).await;
    assert_eq!(welcome.workspace, ws);
    assert!(welcome.cue_states.is_empty());
    assert_eq!(c.playhead, Some(id(1)));
    assert!(!welcome.document.can_undo);

    // Edits: each is one model_changed (checked by the client) before its result.
    let revision = c.revision;
    assert!(matches!(
        c.command(rename(3, "Interval")).await,
        Outcome::Ok(_)
    ));
    let extra = wav(&dc(800, 0.5));
    let add = Command::AddCue {
        at: Position {
            list: list_id(),
            parent: None,
            index: 3,
        },
        cue: audio(4, &extra, 0),
        auto_number: false,
    };
    assert!(matches!(c.command(add).await, Outcome::Ok(_)));
    assert_eq!(c.revision, revision + 2);
    assert!(
        c.changed
            .last()
            .unwrap()
            .0
            .iter()
            .any(|u| matches!(u, Upsert::Cue { cue, .. } if cue.id == id(4)))
    );
    // A refused edit changes nothing and is answered with an error.
    let refused = c.command(Command::RemoveCue { id: id(999) }).await;
    assert!(matches!(refused, Outcome::Error(_)), "{refused:?}");
    assert_eq!(c.revision, revision + 2);
    c.undo().await;
    assert!(
        c.changed
            .last()
            .unwrap()
            .1
            .iter()
            .any(|d| matches!(d, Delete::Cue { id: gone } if *gone == id(4)))
    );
    c.redo().await;
    c.wait("the document state", |c| {
        c.document.can_undo && !c.document.can_redo && c.document.dirty
    })
    .await;
    assert_eq!(c.revision, revision + 4);

    // GO starts cue 1 on the virtual clock; progress comes while it runs.
    show.advance(0);
    c.transport(go()).await;
    let out = show.advance(1000);
    assert!(out.peak > 0.2, "cue 1 should sound: {}", out.peak);
    c.wait("cue 1 running", |c| {
        c.state(1) == Some(WireCueState::Running)
    })
    .await;
    c.wait("progress for cue 1", |c| {
        c.progress.iter().any(|&(cue, elapsed, left)| {
            cue == id(1) && elapsed > 0.0 && left.is_some_and(|l| l > 0.0)
        })
    })
    .await;
    // It ends by itself; the playhead is on cue 2.
    show.advance(4000);
    c.wait("cue 1 idle", |c| c.state(1).is_none()).await;
    c.wait("the playhead on cue 2", |c| c.playhead == Some(id(2)))
        .await;
    assert!(show.advance(256).peak == 0.0, "cue 1 should be silent");

    // Cue 2: GO, pause everything, resume, panic.
    c.transport(go()).await;
    assert!(show.advance(2000).peak > 0.2);
    c.wait("cue 2 running", |c| {
        c.state(2) == Some(WireCueState::Running)
    })
    .await;
    c.transport(TransportAction::PauseAll).await;
    show.advance(256);
    c.wait("cue 2 paused", |c| c.state(2) == Some(WireCueState::Paused))
        .await;
    assert!(show.advance(1000).peak == 0.0, "a paused cue is silent");
    c.transport(TransportAction::ResumeAll).await;
    assert!(show.advance(1000).peak > 0.2);
    c.wait("cue 2 running again", |c| {
        c.state(2) == Some(WireCueState::Running)
    })
    .await;
    c.transport(TransportAction::PANIC).await;
    show.advance(2000);
    c.wait("every cue idle", |c| c.states.is_empty()).await;
    assert!(show.advance(256).peak == 0.0, "panic leaves silence");

    // What the client folded is what the engine holds, and what a snapshot request returns.
    let engine = show.engine_snapshot().await;
    assert_consistent(&mut c, &engine).await;
    assert_eq!(engine.workspace.cue_lists[0].cues.len(), 4);
    assert_eq!(engine.workspace.cue_lists[0].cues[2].name, "Interval");
    let before = (c.states.clone(), c.playhead, c.revision, c.seq);
    let o = c
        .call(|id| ClientMessage::Request {
            id,
            request: Request::Snapshot,
        })
        .await;
    assert!(matches!(o, Outcome::Ok(_)));
    assert_eq!((c.states.clone(), c.playhead, c.revision, c.seq), before);

    // Documents: save as, an edit, save; the bound client follows the file
    // state. An app connection then finds the show open already, opens another doc beside it
    // and closes that one; the session's doc is not touched.
    let path = show.dir.path().join("Session.openlab");
    let o = c
        .call(|id| ClientMessage::Request {
            id,
            request: Request::SaveAs {
                path: path.to_string_lossy().into_owned(),
            },
        })
        .await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    let saved = path.to_string_lossy().into_owned();
    c.wait("saved", |c| {
        c.document.path.as_deref() == Some(saved.as_str()) && !c.document.dirty
    })
    .await;
    assert!(matches!(
        c.command(rename(3, "Saved")).await,
        Outcome::Ok(_)
    ));
    c.wait("dirty", |c| c.document.dirty).await;
    let o = c
        .call(|id| ClientMessage::Request {
            id,
            request: Request::Save,
        })
        .await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    c.wait("clean", |c| !c.document.dirty).await;
    let on_disk = openlab_core::load_show(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(on_disk.workspace.cue_lists[0].cues[2].name, "Saved");

    let mut app = App::connect(&show).await;
    let open = Request::Open {
        path: saved.clone(),
        recovery: None,
        standby: None,
    };
    match app
        .call(
            1,
            ClientMessage::Request {
                id: RequestId(1),
                request: open,
            },
        )
        .await
    {
        Outcome::Error(e) => {
            assert_eq!(e.code, openlab_core::protocol::ErrorCode::AlreadyOpen)
        }
        other => panic!("{other:?}"),
    }
    let new = ClientMessage::Request {
        id: RequestId(2),
        request: Request::New {},
    };
    let doc = match app.call(2, new).await {
        Outcome::Ok(openlab_core::protocol::OkBody {
            data: Some(openlab_core::protocol::ResultData::Opened { doc }),
            ..
        }) => doc,
        other => panic!("{other:?}"),
    };
    let close = ClientMessage::Close {
        id: RequestId(3),
        doc: Some(doc),
        discard_changes: false,
    };
    assert!(matches!(app.call(3, close).await, Outcome::Ok(_)));
    let engine = show.engine_snapshot().await;
    assert_consistent(&mut c, &engine).await;

    // goodbye { shutdown } ends the control loop.
    c.c.send(Message::text(
        encode_client(&ClientMessage::Goodbye { shutdown: true }).unwrap(),
    ))
    .await
    .unwrap();
    show.finish();
}

// ---------------------------------------------------------------------------------------------
// OSC clients

enum Link {
    Udp {
        sock: UdpSocket,
        target: SocketAddr,
    },
    Tcp {
        stream: TcpStream,
        decoder: SlipDecoder,
        frames: std::collections::VecDeque<Vec<u8>>,
    },
}

struct Osc {
    link: Link,
    ws_id: String,
    /// Update messages seen per cue id, and the last playhead update.
    updates: HashMap<CueId, u64>,
    playhead: Option<String>,
    /// The events seen since [`Osc::told`]: the address after the part all have, then the arguments.
    events: Vec<String>,
}

impl Osc {
    fn new(link: Link, ws: &Workspace) -> Self {
        Self {
            link,
            ws_id: ws.id.to_string().to_uppercase(),
            updates: HashMap::new(),
            playhead: None,
            events: Vec::new(),
        }
    }

    fn udp(sock: UdpSocket, show: &Show, ws: &Workspace) -> Self {
        let port = show.server.osc_ports().unwrap().udp;
        let target = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        Self::new(Link::Udp { sock, target }, ws)
    }

    async fn tcp(show: &Show, ws: &Workspace) -> Self {
        let port = show.server.osc_ports().unwrap().tcp;
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        Self::new(
            Link::Tcp {
                stream,
                decoder: SlipDecoder::new(70_000),
                frames: std::collections::VecDeque::new(),
            },
            ws,
        )
    }

    async fn send(&mut self, addr: &str, args: Vec<OscType>) {
        let bytes = encode_message(&OscMessage {
            addr: addr.into(),
            args,
        })
        .unwrap();
        match &mut self.link {
            Link::Udp { sock, target } => {
                sock.send_to(&bytes, *target).await.unwrap();
            }
            Link::Tcp { stream, .. } => {
                let mut rest = slip_encode(&bytes);
                while !rest.is_empty() {
                    stream.writable().await.unwrap();
                    match stream.try_write(&rest) {
                        Ok(n) => {
                            rest.drain(..n);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            }
        }
    }

    /// The next message from the server, folded into the update counters.
    async fn recv(&mut self) -> OscMessage {
        let m = guard("an OSC message", async {
            match &mut self.link {
                Link::Udp { sock, .. } => {
                    let mut buf = vec![0u8; 70_000];
                    let (n, _) = sock.recv_from(&mut buf).await.unwrap();
                    decode_packet(&buf[..n]).unwrap().remove(0)
                }
                Link::Tcp {
                    stream,
                    decoder,
                    frames,
                } => loop {
                    if let Some(frame) = frames.pop_front() {
                        return decode_packet(&frame).unwrap().remove(0);
                    }
                    stream.readable().await.unwrap();
                    let mut buf = [0u8; 4096];
                    match stream.try_read(&mut buf) {
                        Ok(0) => panic!("the OSC connection was closed"),
                        Ok(n) => {
                            let mut events = Vec::new();
                            decoder.feed(&buf[..n], &mut events);
                            for e in events {
                                match e {
                                    SlipEvent::Frame(f) => frames.push_back(f),
                                    other => panic!("{other:?}"),
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(e) => panic!("{e}"),
                    }
                },
            }
        })
        .await;
        let prefix = format!("/update/workspace/{}", self.ws_id);
        if let Some(rest) = m.addr.strip_prefix(&format!("{prefix}/cue_id/")) {
            // A cue, or the list or `__root__` that changes with it.
            if let Ok(cue) = rest.parse::<uuid::Uuid>() {
                *self.updates.entry(CueId(cue)).or_default() += 1;
            }
        } else if m.addr.starts_with(&format!("{prefix}/cueList/"))
            && m.addr.ends_with("/playbackPosition")
        {
            // No argument: the playhead is past the end.
            self.playhead = match m.args.as_slice() {
                [OscType::String(s)] => Some(s.to_lowercase()),
                [] => None,
                _ => panic!("{m:?}"),
            };
        } else if let Some(event) = m.addr.strip_prefix("/qlab/event/workspace/") {
            let args = m.args.iter().map(|a| match a {
                OscType::String(s) => s.as_str(),
                _ => panic!("{m:?}"),
            });
            let words: Vec<&str> = std::iter::once(event).chain(args).collect();
            self.events.push(words.join("|"));
        }
        m
    }

    /// The events of all that has been done so far: an edit goes behind them, and this remote reads it.
    async fn told(&mut self, app: &mut Ws) -> Vec<String> {
        let mark = format!("mark {}", app.next_id);
        let edited = app.command(rename(MARK, &mark)).await;
        assert!(matches!(edited, Outcome::Ok(_)), "{edited:?}");
        while self.name_of(MARK).await != mark {}
        std::mem::take(&mut self.events)
    }

    /// [`Self::told`] in short: only the messages that say all of an event, as `go 1`.
    async fn told_in_short(&mut self, app: &mut Ws) -> Vec<String> {
        (self.told(app).await.iter())
            .filter_map(|event| {
                let words: Vec<&str> = event.split('|').collect();
                match words[..] {
                    [event] => Some(event.to_owned()),
                    [event, number, _, _, _] => Some(format!("{event} {number}")),
                    _ => None,
                }
            })
            .collect()
    }

    /// Sends the override word `addr`, which is answered whatever is off: its answer, and the
    /// addresses of all that came before it.
    async fn before(&mut self, addr: &str) -> (Value, Vec<String>) {
        self.send(addr, vec![]).await;
        let mut heard = Vec::new();
        loop {
            let m = self.recv().await;
            if m.addr == format!("/reply{addr}") {
                let [OscType::String(s)] = m.args.as_slice() else {
                    panic!("{m:?}")
                };
                return (serde_json::from_str(s).unwrap(), heard);
            }
            heard.push(m.addr);
        }
    }

    /// Sends a message and reads until its reply, returning the reply's JSON.
    async fn ask(&mut self, addr: &str, args: Vec<OscType>) -> Value {
        self.send(addr, args).await;
        let want = format!("/reply{addr}");
        for _ in 0..10_000 {
            let m = self.recv().await;
            if m.addr == want {
                let [OscType::String(s)] = m.args.as_slice() else {
                    panic!("{m:?}")
                };
                return serde_json::from_str(s).unwrap();
            }
        }
        panic!("no reply to {addr}");
    }

    /// A write, followed by a read as a barrier: the actor handles one peer's messages in
    /// order and forwards inputs before it replies, so when the reply is back the write has
    /// reached the control loop's inbox.
    async fn command(&mut self, addr: &str, args: Vec<OscType>) {
        self.send(addr, args).await;
        let v = self.ask("/cue/1/name", vec![]).await;
        assert_eq!(v["status"], "ok");
    }

    async fn name_of(&mut self, n: u128) -> String {
        let v = self.ask(&format!("/cue/{n}/name"), vec![]).await;
        assert_eq!(v["status"], "ok", "{v}");
        v["data"].as_str().unwrap().to_owned()
    }

    async fn wait(&mut self, what: &str, pred: impl Fn(&Osc) -> bool) {
        let mut reads = 0;
        while !pred(self) {
            self.recv().await;
            reads += 1;
            assert!(reads < 10_000, "{what}: never happened");
        }
    }

    async fn subscribe(&mut self) {
        // QLab sends no reply to `/updates`: a read afterwards is the barrier.
        self.send("/updates", vec![OscType::Int(1)]).await;
        let v = self.ask("/cue/1/name", vec![]).await;
        assert_eq!(v["status"], "ok", "{v}");
    }

    fn updated(&self, n: u128) -> bool {
        self.updates.get(&id(n)).is_some_and(|&c| c >= 1)
    }

    fn playhead_on(&self, n: u128) -> bool {
        self.playhead.as_deref() == Some(&id(n).to_string())
    }
}

// Network input off (PB-10), other devices and this computer apart

/// `ws` in Show Mode, played by the app, with a remote that counts as another device.
async fn with_a_remote(ws: Workspace) -> (Show, Ws, Osc) {
    with_a_remote_tuned(ws, |_| {}).await
}

async fn with_a_remote_tuned(
    ws: Workspace,
    tune: impl FnOnce(&mut ControlConfig),
) -> (Show, Ws, Osc) {
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let osc = osc_on(sock.local_addr().unwrap().port());
    osc.own_addresses.count_loopback_as_a_device(true);
    let show = Show::start_tuned(&ws, Some(osc), tune);
    let (mut app, _) = Ws::connect(&show).await;
    let show_mode = Request::SetShowMode { on: true };
    ok_call(&mut app, |id| request(id, show_mode)).await;
    let remote = Osc::udp(sock, &show, &ws);
    show.advance(0);
    (show, app, remote)
}

/// Three long sounds; the first plays for ever.
fn lasting_workspace() -> Workspace {
    let long = wav(&dc(16_000, 0.25));
    workspace(vec![
        with_slices(audio(1, &long, 0), &[], 0),
        audio(2, &long, 1),
        audio(3, &long, 1),
    ])
}

async fn switch_input(app: &mut Ws, external: bool, local: bool) {
    let off = Request::SetNetworkInputOverrides {
        external_disabled: !external,
        local_disabled: !local,
    };
    ok_call(app, |id| request(id, off)).await;
}

/// Asserts that `addr` is held back and its sender told so.
async fn is_held_back(remote: &mut Osc, addr: &str, args: Vec<OscType>) {
    let told = remote.ask(addr, args).await;
    assert_eq!(told["status"], "error", "{addr}: {told}");
    assert_eq!(told["warning"], INPUT_OFF, "{addr}: {told}");
}

/// The rows of the show log of which `which` holds.
async fn log_rows(app: &mut Ws, which: impl Fn(&LogEntry) -> bool) -> Vec<String> {
    let tail = Request::LogTail { max: None };
    match app.call(|id| request(id, tail)).await {
        Outcome::Ok(openlab_core::protocol::OkBody {
            data: Some(ResultData::LogTail { entries, .. }),
            ..
        }) => (entries.into_iter())
            .filter(which)
            .map(|e| e.message)
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn held_back(entry: &LogEntry) -> bool {
    entry.level == LogLevel::Warn && entry.message.contains(" was held back")
}

/// Whether the workspace's last list of warnings has input off in it.
fn warned_off(app: &Ws) -> Option<bool> {
    app.seen.iter().rev().find_map(|m| match m {
        ServerMessage::Warnings { warnings } => {
            Some(format!("{warnings:?}").contains("network_input_off"))
        }
        _ => None,
    })
}

async fn bundle(remote: &mut Osc, addrs: &[(&str, Vec<OscType>)]) {
    let message = |(addr, args): &(&str, Vec<OscType>)| {
        rosc::OscPacket::Message(OscMessage {
            addr: (*addr).to_owned(),
            args: args.clone(),
        })
    };
    let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
        timetag: (0, 1).into(),
        content: addrs.iter().map(message).collect(),
    });
    let Link::Udp { sock, target } = &remote.link else {
        panic!("a UDP remote");
    };
    let bytes = rosc::encoder::encode(&bundle).unwrap();
    sock.send_to(&bytes, *target).await.unwrap();
}

/// The cues that run, in the order of their ids.
async fn runs(show: &Show) -> Vec<CueId> {
    let engine = show.engine_snapshot().await;
    let mut runs: Vec<_> = engine.cue_states.iter().map(|c| c.cue).collect();
    runs.sort();
    runs
}

/// H1.
#[tokio::test]
async fn network_input_off_holds_a_remote_back() {
    let mut ws = lasting_workspace();
    ws.settings.log_osc_in = true;
    ws.settings.osc_controls.go = Some("/my/go".into());
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    app.transport(go()).await;
    assert!(show.advance(1000).peak > 0.2);
    switch_input(&mut app, false, true).await;

    is_held_back(&mut remote, "/go", vec![]).await;
    is_held_back(&mut remote, "/cue/3/start", vec![]).await;
    is_held_back(&mut remote, "/my/go", vec![]).await;
    assert!(show.advance(1000).peak > 0.2, "the sound goes on");
    let engine = show.engine_snapshot().await;
    assert_eq!(engine.cue_states.len(), 1, "{:?}", engine.cue_states);
    assert_eq!(engine.playheads[0].cue, Some(id(2)));
    let rows = log_rows(&mut app, |e| e.kind == LogKind::OscIn).await;
    let marked = |r: &String| r.ends_with("(held back: network input is off)");
    assert!(rows.len() == 3 && rows.iter().all(marked), "{rows:?}");
    let told = log_rows(&mut app, held_back).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("127.0.0.1"), "{told:?}");
    app.wait("the warning", |app| warned_off(app) == Some(true))
        .await;

    // The app's own GO is not network input.
    app.transport(go()).await;
    show.advance(1000);
    app.wait("cue 2 running", |app| {
        app.state(2) == Some(WireCueState::Running)
    })
    .await;

    switch_input(&mut app, true, true).await;
    show.advance(1000);
    let engine = show.engine_snapshot().await;
    assert_eq!(engine.playheads[0].cue, Some(id(3)), "no old GO acts");
    remote.command("/go", vec![]).await;
    show.advance(1000);
    app.wait("cue 3 running", |app| {
        app.state(3) == Some(WireCueState::Running)
    })
    .await;
    show.finish();
}

/// This computer's own address on its network, if it has one. Nothing is sent.
fn network_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(own) if !own.ip().is_loopback() => Some(*own.ip()),
        _ => None,
    }
}

/// H2.
#[tokio::test]
#[allow(clippy::print_stdout)]
async fn this_computers_input_is_its_own_switch() {
    let patch = openlab_core::NetworkPatchId(uuid::Uuid::from_u128(9));
    let mut ws = lasting_workspace();
    let sends = CueKind::Network {
        destination: patch,
        address: "/cue/3/start".into(),
        args: vec![],
        send: Default::default(),
    };
    ws.cue_lists[0].cues[0] = cue(1, sends);
    ws.network_patches = vec![openlab_core::NetworkPatch {
        id: patch,
        name: "Here".into(),
        host: "127.0.0.1".into(),
        port: 9,
        protocol: openlab_core::NetworkProtocol::Udp,
        interface: None,
        message: Default::default(),
    }];
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut osc = osc_on(sock.local_addr().unwrap().port());
    osc.bind = Ipv4Addr::UNSPECIFIED.into();
    let own = std::sync::Arc::clone(&osc.own_addresses);
    let show = Show::start_with(&ws, Some(osc));
    let (mut app, _) = Ws::connect(&show).await;
    let port = show.server.osc_ports().unwrap().udp;
    let set = async |app: &mut Ws, property| {
        let set = Command::SetNetworkPatchProperty {
            id: patch,
            property,
        };
        assert!(matches!(app.command(set).await, Outcome::Ok(_)));
    };
    use openlab_core::NetworkPatchProperty::{Host, Port};
    set(&mut app, Port { value: port }).await;
    show.advance(0);
    let sends = TransportAction::Start {
        cue: id(1),
        audition: false,
    };
    let held = || show.server.osc_stats().unwrap().osc.held_back;

    let network = network_address();
    if network.is_none() {
        println!("SKIPPED in part: this computer has no address on a network");
    }
    for host in [Some(Ipv4Addr::LOCALHOST), network].into_iter().flatten() {
        set(
            &mut app,
            Host {
                value: host.to_string(),
            },
        )
        .await;
        switch_input(&mut app, false, true).await;
        if !host.is_loopback() {
            // Read by a thread of its own.
            guard("the computer's addresses", async {
                while !own.lists(host.into()) {
                    tokio::task::yield_now().await;
                }
            })
            .await;
        }
        app.transport(sends.clone()).await;
        guard("cue 3 to start", async {
            while !runs(&show).await.contains(&id(3)) {
                show.advance(256);
            }
        })
        .await;
        let before = held();
        app.transport(TransportAction::HardStopAll).await;
        show.advance(256);
        assert!(runs(&show).await.is_empty());

        switch_input(&mut app, true, false).await;
        app.transport(sends.clone()).await;
        guard("the message", async {
            while held() == before {
                show.advance(256);
                tokio::task::yield_now().await;
            }
        })
        .await;
        show.advance(1000);
        assert!(runs(&show).await.is_empty(), "{host}");
    }

    // A remote's GO acts meanwhile.
    own.count_loopback_as_a_device(true);
    let mut remote = Osc::udp(sock, &show, &ws);
    remote.command("/playhead/2", vec![]).await;
    remote.command("/go", vec![]).await;
    show.advance(256);
    app.wait("cue 2 running", |app| {
        app.state(2) == Some(WireCueState::Running)
    })
    .await;
    show.finish();
}

/// A Fade of cue `target` down to -60 dB.
fn fade_of(target: u128, duration: f64) -> CueKind {
    CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(id(target)),
        duration,
        curve: openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear),
        levels: openlab_core::FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: Some(-60.0),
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
    }
}

/// H3.
#[tokio::test]
async fn a_stop_is_heard_with_input_off() {
    let mut ws = lasting_workspace();
    ws.cue_lists[0].cues[1] = cue(2, fade_of(1, 30.0));
    ws.settings.osc_access.no_passcode = crate::common::rights(true, false, false);
    ws.settings.osc_access.passcodes = vec![openlab_core::OscPasscode {
        passcode: "3333".into(),
        rights: crate::common::rights(true, false, true),
    }];
    ws.settings.osc_controls.panic_all = Some("/my/panic".into());
    let (show, mut app, mut remote) = with_a_remote(ws.clone()).await;
    let mut stranger = Osc::tcp(&show, &ws).await;
    switch_input(&mut app, false, false).await;
    let joined = remote.ask("/connect", vec![text("3333")]).await;
    assert_eq!(joined["data"], "ok:view|control", "{joined}");

    let play = async |app: &mut Ws| {
        for n in [1, 2] {
            app.transport(TransportAction::Start {
                cue: id(n),
                audition: false,
            })
            .await;
        }
        assert!(show.advance(1000).peak > 0.1);
        assert_eq!(show.engine_snapshot().await.cue_states.len(), 2);
    };
    let is_silent = async |what: &str| {
        show.advance(2000);
        assert!(show.advance(256).peak == 0.0, "{what}");
        let engine = show.engine_snapshot().await;
        assert!(engine.cue_states.is_empty(), "{what}: {engine:?}");
        assert_eq!(engine.playheads[0].cue, Some(id(1)), "{what}");
    };
    for stop in ["/panic", "/stop", "/hardStop", "/my/panic"] {
        play(&mut app).await;
        remote.send(stop, vec![]).await;
        is_held_back(&mut remote, "/version", vec![]).await;
        is_silent(stop).await;
        play(&mut app).await;
        bundle(
            &mut remote,
            &[("/go", vec![]), (stop, vec![]), ("/go", vec![])],
        )
        .await;
        is_held_back(&mut remote, "/version", vec![]).await;
        is_silent(&format!("{stop} between two GOs")).await;
    }

    play(&mut app).await;
    let refused = stranger.ask("/panic", vec![]).await;
    assert_eq!(refused["status"], "denied", "{refused}");
    assert!(show.advance(2000).peak > 0.1);
    assert_eq!(show.engine_snapshot().await.cue_states.len(), 2);
    show.finish();
}

/// H4.
#[tokio::test]
async fn a_remote_can_turn_input_on_again() {
    const ENABLED: &str = "/overrides/networkExternalInputEnabled";
    const TOGGLE: &str = "/overrides/toggleNetworkExternalInput";
    let mut ws = lasting_workspace();
    ws.settings.osc_access.no_passcode = crate::common::rights(true, false, false);
    ws.settings.osc_access.passcodes = vec![openlab_core::OscPasscode {
        passcode: "3333".into(),
        rights: crate::common::rights(true, false, true),
    }];
    let (show, mut app, mut remote) = with_a_remote(ws.clone()).await;
    let mut viewer = Osc::tcp(&show, &ws).await;
    remote.ask("/connect", vec![text("3333")]).await;
    remote.send(ENABLED, vec![OscType::Int(0)]).await;
    assert_eq!(remote.ask(ENABLED, vec![]).await["data"], false);
    app.wait("the warning", |app| warned_off(app) == Some(true))
        .await;
    is_held_back(&mut remote, "/go", vec![]).await;

    assert_eq!(viewer.ask(ENABLED, vec![]).await["data"], false);
    let refused = viewer.ask(TOGGLE, vec![]).await;
    assert_eq!(refused["status"], "denied", "{refused}");

    remote.send(TOGGLE, vec![]).await;
    assert_eq!(remote.ask(ENABLED, vec![]).await["data"], true);
    app.wait("the warning to go", |app| warned_off(app) == Some(false))
        .await;
    remote.command("/go", vec![]).await;
    show.advance(1000);
    app.wait("cue 1 running", |app| {
        app.state(1) == Some(WireCueState::Running)
    })
    .await;

    // Judged one message at a time: what follows the switch in its packet comes under it.
    remote.send(ENABLED, vec![OscType::Int(0)]).await;
    let on = (ENABLED, vec![OscType::Int(1)]);
    bundle(
        &mut remote,
        &[("/cue/3/start", vec![]), on, ("/go", vec![])],
    )
    .await;
    assert_eq!(remote.ask(ENABLED, vec![]).await["data"], true);
    show.advance(1000);
    assert_eq!(runs(&show).await, [id(1), id(2)]);
    show.finish();
}

/// Whether the last status that came has input from other devices off.
fn status_says_off(app: &Ws) -> Option<bool> {
    app.seen.iter().rev().find_map(|m| match m {
        ServerMessage::Status { status } => Some(status.network_external_input_disabled),
        _ => None,
    })
}

/// H7, the engine's part: the switches outlive the show, and an app that comes later is told; a new engine
/// has them on.
#[tokio::test]
async fn input_is_on_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = three_cue_show(dir.path());
    let (engine, _support, port, token) = spawn_virtual("stepped");
    let (mut app, _) = App::connect_to(port, &token).await;
    let doc = open_show(&mut app, 1, &path).await;
    let off = Request::SetNetworkInputOverrides {
        external_disabled: true,
        local_disabled: true,
    };
    let done = app.call(2, request(RequestId(2), off)).await;
    assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    let close = ClientMessage::Close {
        id: RequestId(3),
        doc: Some(doc),
        discard_changes: false,
    };
    assert!(matches!(app.call(3, close).await, Outcome::Ok(_)));
    let doc = open_show(&mut app, 4, &path).await;
    let (mut ws, snapshot) = Ws::connect_to(port, &token, doc).await;
    assert!(format!("{:?}", snapshot.warnings).contains("network_input_off"));
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    ws.wait("off in the status", |ws| status_says_off(ws) == Some(true))
        .await;
    end(engine);

    let (engine, _support, port, token) = spawn_virtual("stepped");
    let (mut app, _) = App::connect_to(port, &token).await;
    let doc = open_show(&mut app, 1, &path).await;
    let (mut ws, snapshot) = Ws::connect_to(port, &token, doc).await;
    assert!(!format!("{:?}", snapshot.warnings).contains("network_input_off"));
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    ws.wait("on in the status", |ws| status_says_off(ws) == Some(false))
        .await;
    end(engine);
}

async fn switch_output(app: &mut Ws, external: bool, local: bool) {
    let off = NetworkOutputOverrides {
        external_disabled: !external,
        local_disabled: !local,
    };
    let off = Request::SetOutputOverrides {
        network_disabled: off.is_all(),
        network: Some(off),
        timecode_disabled: false,
        midi: Default::default(),
    };
    ok_call(app, |id| request(id, off)).await;
}

/// The system's network, but for a device at an address no computer has, which hears on `device`,
/// and a name nobody can look up.
struct WithDevice {
    system: SystemTransport,
    device: SocketAddr,
}

const DEVICE: &str = "192.0.2.7";
const NOBODY: &str = "nobody.invalid";

impl Transport for WithDevice {
    fn send(&self, to: &Destination, found: &[SocketAddr], packet: &[u8]) -> Result<(), String> {
        let mut to = to.clone();
        match to.host.as_str() {
            DEVICE => {
                to.host = self.device.ip().to_string();
                to.port = self.device.port();
                self.system.send(&to, &[], packet)
            }
            NOBODY => Err("no such host".into()),
            _ => self.system.send(&to, found, packet),
        }
    }

    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        if host == NOBODY {
            return Err("no such host".into());
        }
        self.system.resolve(host, port)
    }
}

/// The cues whose message the app was warned about since `from`.
fn send_failures(app: &Ws, from: usize) -> Vec<Option<CueId>> {
    (app.seen[from..].iter())
        .filter_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => Some(changes),
            _ => None,
        })
        .flatten()
        .filter_map(|c| match c {
            RuntimeChange::Warning {
                warning: WireWarning::Notice { code, cue, .. },
            } if code == "network_send_failed" => Some(*cue),
            _ => None,
        })
        .collect()
}

/// The patches the workspace says are held back.
fn told_held(app: &Ws) -> Vec<NetworkPatchId> {
    let last = app.seen.iter().rev().find_map(|m| match m {
        ServerMessage::Document { document } => Some(document.network_held_back.clone()),
        _ => None,
    });
    last.unwrap_or_default()
}

/// H8.
#[tokio::test]
async fn network_output_off_by_kind() {
    let here = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let there = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for sock in [&here, &there] {
        sock.set_read_timeout(Some(GUARD)).unwrap();
    }
    let patch_id = |n: u128| NetworkPatchId(uuid::Uuid::from_u128(900 + n));
    let patch = |n: u128, host: &str, port: u16| NetworkPatch {
        id: patch_id(n),
        name: format!("Patch {n}"),
        host: host.into(),
        port,
        protocol: openlab_core::NetworkProtocol::Udp,
        interface: None,
        message: Default::default(),
    };
    let sends = |n: u128| {
        let mut cue = cue(
            n,
            CueKind::Network {
                destination: patch_id(n),
                address: format!("/from/{n}"),
                args: vec![],
                send: Default::default(),
            },
        );
        cue.continue_mode = openlab_core::ContinueMode::AutoFollow;
        cue
    };
    let long = wav(&dc(16_000, 0.25));
    let mut ws = workspace(vec![sends(1), sends(2), sends(3), audio(4, &long, 0)]);
    ws.network_patches = vec![
        patch(1, "127.0.0.1", here.local_addr().unwrap().port()),
        patch(2, DEVICE, 9),
        patch(3, NOBODY, 9),
    ];
    let transport = WithDevice {
        system: SystemTransport::default(),
        device: there.local_addr().unwrap(),
    };
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let osc = osc_on(sock.local_addr().unwrap().port());
    let show = Show::start_tuned(&ws, Some(osc), |c| {
        c.net = NetTransport(std::sync::Arc::new(transport));
    });
    let (mut app, _) = Ws::connect(&show).await;
    let mut remote = Osc::udp(sock, &show, &ws);

    // Both on; one kind off, then the other; both off.
    for (external, local) in [(true, true), (false, true), (true, false), (false, false)] {
        let what = format!("other devices {external}, this computer {local}");
        switch_output(&mut app, external, local).await;
        show.advance(256);
        let mut held = Vec::new();
        held.extend((!local).then(|| patch_id(1)));
        held.extend((!external).then(|| patch_id(2)));
        held.extend((!external && !local).then(|| patch_id(3)));
        app.wait(&format!("the marks: {what}"), |app| told_held(app) == held)
            .await;
        if local {
            // The remote is on this computer: it is answered.
            for (n, held) in [(1, !local), (2, !external), (3, false)] {
                let marked = remote.ask(&format!("/cue/{n}/isOverridden"), vec![]).await;
                assert_eq!(marked["data"], held, "{n}: {what}");
            }
        }
        let from = app.seen.len();
        app.transport(TransportAction::SetPlayhead {
            list: list_id(),
            cue: Some(id(1)),
        })
        .await;
        app.transport(go()).await;
        show.advance(4 * BLOCK);
        assert_eq!(
            runs(&show).await,
            [id(4)],
            "all three completed and followed on: {what}"
        );
        // The workers are done with all three.
        let not_sent = |e: &LogEntry| e.message.ends_with("not sent");
        if external || local {
            app.wait("the usual warning", |app| {
                send_failures(app, from) == [Some(id(3))]
            })
            .await;
        }
        for (on, sock, n) in [(local, &here, 1), (external, &there, 2)] {
            let mut buf = [0; 64];
            if on {
                let len = sock.recv(&mut buf).expect("the message arrives");
                let got = decode_packet(&buf[..len]).unwrap();
                assert_eq!(got[0].addr, format!("/from/{n}"), "{what}");
            } else if external || local {
                guard("the log to say so", async {
                    while !(log_rows(&mut app, not_sent).await.iter())
                        .any(|row| row.contains(&format!("cue {n}")))
                    {
                        show.advance(256);
                    }
                })
                .await;
            }
        }
        for sock in [&here, &there] {
            sock.set_nonblocking(true).unwrap();
            assert!(sock.recv(&mut [0; 64]).is_err(), "nothing more: {what}");
            sock.set_nonblocking(false).unwrap();
        }
        app.transport(TransportAction::HardStopAll).await;
        show.advance(1000);
    }
    show.finish();
}

/// With output to a remote off by its kind it gets no reply, no update and no event, but the answer
/// to an override word; what it sends still acts, and what it missed does not come later.
#[tokio::test]
async fn a_remote_whose_output_is_off_hears_only_the_override_words() {
    const EXTERNAL: &str = "/overrides/networkExternalOutputEnabled";
    let (show, mut app, mut remote) = with_a_remote(with_mark(lasting_workspace())).await;
    remote.subscribe().await;
    remote.command("/listen", vec![]).await;

    // The other kind off: it is told everything.
    switch_output(&mut app, true, false).await;
    remote.command("/go", vec![]).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 1", "playhead 2"]);
    assert!(remote.updated(1) && remote.playhead_on(2));

    switch_output(&mut app, false, true).await;
    let (off, _) = remote.before(EXTERNAL).await;
    assert_eq!(off["data"], false);
    remote.updates.clear();
    remote.send("/go", vec![]).await;
    remote.send("/cue/1/name", vec![]).await;
    remote.send("/cueLists", vec![]).await;
    remote.send("/cue/99/start", vec![]).await;
    let (off, heard) = remote.before(EXTERNAL).await;
    assert_eq!((&off["data"], heard), (&Value::Bool(false), vec![]));
    show.advance(1000);
    app.wait("cue 2 running", |app| {
        app.state(2) == Some(WireCueState::Running)
    })
    .await;
    app.command(rename(1, "missed")).await;
    caught_up(&mut app, &show).await;
    let (_, heard) = remote.before(EXTERNAL).await;
    assert_eq!(heard, Vec::<String>::new());

    // It switches output on again itself, and is told only what happens from then on.
    remote.send(EXTERNAL, vec![OscType::Int(1)]).await;
    let (on, heard) = remote.before(EXTERNAL).await;
    assert_eq!((&on["data"], heard), (&Value::Bool(true), vec![]));
    show.advance(0);
    assert_eq!(remote.told_in_short(&mut app).await, Vec::<String>::new());
    assert!(!remote.updated(1) && !remote.updated(2));
    assert_eq!(remote.name_of(1).await, "missed", "the session goes on");
    remote.send("/go", vec![]).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 3", "playhead "]);
    assert!(remote.updated(3));
    show.finish();
}

/// A remote that sends without end while its input is off fills no log and holds nothing up: the app's GO sounds
/// as soon as it would without.
#[tokio::test]
async fn a_flood_of_held_back_messages_fills_no_log_and_delays_no_go() {
    const FLOOD: u64 = 20_000;
    let mut ws = lasting_workspace();
    ws.settings.log_osc_in = true;
    let (show, mut app, _) = with_a_remote(ws.clone()).await;
    switch_input(&mut app, false, true).await;
    let port = show.server.osc_ports().unwrap().tcp;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let flood = tokio::spawn(async move {
        let go = OscMessage {
            addr: "/go".into(),
            args: vec![],
        };
        let frame = slip_encode(&encode_message(&go).unwrap());
        for _ in 0..FLOOD / 100 {
            tokio::io::AsyncWriteExt::write_all(&mut stream, &frame.repeat(100))
                .await
                .unwrap();
        }
        stream
    });
    let held = || show.server.osc_stats().unwrap().osc.held_back;
    guard("the flood to begin", async {
        while held() < 100 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    app.transport(go()).await;
    // A start is sent a block ahead.
    assert!(show.advance(2 * BLOCK).peak > 0.2, "the GO sounds at once");
    guard("the flood to be over", async {
        while held() < FLOOD {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let _open = flood.await.unwrap();
    ok_call(&mut app, |id| request(id, Request::Snapshot)).await;
    show.advance(1000);
    let engine = show.engine_snapshot().await;
    assert_eq!(engine.playheads[0].cue, Some(id(2)), "no GO of the flood's");
    assert_eq!(log_rows(&mut app, held_back).await.len(), 1);
    let rows = log_rows(&mut app, |e| e.kind == LogKind::OscIn).await.len();
    assert!(rows <= 200, "{rows} rows");
    show.finish();
}

// What a remote control says of playheads, panics, lists and switches

/// Who gives no passcode may only look; 3333 has Control and 4444 Edit too.
fn with_passcodes(mut ws: Workspace) -> Workspace {
    let entry = |code: &str, edit| openlab_core::OscPasscode {
        passcode: code.into(),
        rights: crate::common::rights(true, edit, true),
    };
    ws.settings.osc_access.no_passcode = crate::common::rights(true, false, false);
    ws.settings.osc_access.passcodes = vec![entry("3333", false), entry("4444", true)];
    ws
}

async fn joins(remote: &mut Osc, code: &str) {
    let joined = remote.ask("/connect", vec![text(code)]).await;
    assert_eq!(joined["status"], "ok", "{joined}");
}

/// A live rate is refused, read, stepped and kept out of the show as a live level is. One past the limits goes
/// to the limit, as a saved one does; what no saved rate may be is an error.
#[tokio::test]
async fn an_osc_live_rate_takes_the_rights_of_a_live_level_and_the_limits_of_a_rate() {
    let (show, mut app, mut remote) = with_a_remote(with_passcodes(lasting_workspace())).await;
    let saved = show.engine_snapshot().await;
    let from = app.changed.len();
    app.transport(go()).await;
    let live = "/cue/1/rate/live";
    let refused = remote.ask(live, db(2.0)).await;
    assert_eq!(refused["status"], "denied", "View alone: {refused}");
    assert_eq!(remote.ask(live, vec![]).await["data"], 1.0);
    joins(&mut remote, "3333").await;
    for (addr, args, now) in [
        (live, db(1.5), 1.5),
        ("/cue/1/rate/+/live", db(0.25), 1.75),
        ("/cue/1/rate/-/0.65/live", vec![], 1.1),
        (live, db(1000.0), 33.0),
        ("/cue/1/rate/-/100/live", vec![], 0.03),
        (live, db(0.75), 0.75),
    ] {
        remote.send(addr, args).await;
        let told = remote.ask(live, vec![]).await;
        assert_eq!(told["data"], now, "{addr}");
    }
    assert_eq!(remote.ask("/cue/1/rate", vec![]).await["data"], 1.0);
    for bad in [db(0.0), db(-1.0), vec![text("fast")], db(f32::NAN)] {
        let reply = remote.ask(live, bad).await;
        assert_eq!(reply["status"], "error", "{reply}");
    }
    assert_eq!(remote.ask(live, vec![]).await["data"], 0.75);
    is_unedited(&app, &show, &saved, from).await;
    show.finish();
}

/// Every move of a playhead the app was told of since `from`: the list, the cue, and whether that is
/// the list its window shows now.
fn moves(app: &Ws, from: usize) -> Vec<(CueListId, Option<CueId>, bool)> {
    (app.seen[from..].iter())
        .filter_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => Some(changes),
            _ => None,
        })
        .flatten()
        .filter_map(|c| match c {
            RuntimeChange::Playhead {
                list, cue, active, ..
            } => Some((*list, *cue, *active)),
            _ => None,
        })
        .collect()
}

/// The answer the app gets to a message now, by when it has been told all that came before.
async fn caught_up(app: &mut Ws, show: &Show) {
    let engine = show.engine_snapshot().await;
    app.wait("what the engine told", |app| app.seq >= engine.runtime_seq)
        .await;
}

/// E1.
#[tokio::test]
async fn osc_moves_the_playhead_every_way() {
    let mut ws = with_passcodes(lasting_workspace());
    for n in 4..=6 {
        ws.cue_lists[0].cues.push(cue(n, CueKind::Memo));
    }
    // 2, 3 and 4 are one sequence.
    for at in [1, 2] {
        ws.cue_lists[0].cues[at].continue_mode = openlab_core::ContinueMode::AutoContinue;
    }
    ws.cue_lists.push(second_list(vec![cue(21, CueKind::Memo)]));
    let (show, mut app, mut remote) = with_a_remote(ws.clone()).await;
    let mut stranger = Osc::tcp(&show, &ws).await;
    app.transport(go()).await;
    assert!(show.advance(1000).peak > 0.2);
    caught_up(&mut app, &show).await;

    let every = [
        ("/playhead/next", vec![]),
        ("/playhead/nextSequence", vec![]),
        ("/playhead/none", vec![]),
        ("/playheadID/none", vec![]),
        ("/playhead/active", vec![]),
        ("/playhead/selected", vec![]),
        ("/playbackPosition/6", vec![]),
        ("/cue/Second/playhead/next", vec![]),
        ("/cue/Second/playhead", vec![text("none")]),
        ("/currentCueList", vec![text("Second")]),
        ("/go/6", vec![]),
        ("/panicInTime", vec![OscType::Int(0)]),
    ];
    let from = app.seen.len();
    for (addr, args) in every {
        let refused = stranger.ask(addr, args).await;
        assert_eq!(refused["status"], "denied", "{addr}: {refused}");
    }
    let to_6 = format!("/select_id/{}", id(6).to_string().to_uppercase());
    assert_eq!(stranger.ask(&to_6, vec![]).await["status"], "denied");
    show.advance(BLOCK);
    caught_up(&mut app, &show).await;
    assert_eq!(moves(&app, from), []);

    joins(&mut remote, "3333").await;
    let main = list_id();
    let mut moved = async |addrs: &[(&str, Vec<OscType>)], to: &[Option<u128>]| {
        let from = app.seen.len();
        bundle(&mut remote, addrs).await;
        remote.command("/thump", vec![]).await;
        show.advance(BLOCK);
        caught_up(&mut app, &show).await;
        let to: Vec<_> = to.iter().map(|n| (main, n.map(id), true)).collect();
        assert_eq!(moves(&app, from), to, "{addrs:?}");
        assert_eq!(runs(&show).await, [id(1)], "{addrs:?}");
    };
    let to_2 = format!("/playheadID/{}", id(2).to_string().to_uppercase());
    moved(&[(&to_2, vec![])], &[Some(2)]).await;
    // Two of one text in a moment are one message sent twice: the other spelling is not.
    let twice = [
        ("/playhead/nextSequence", vec![]),
        ("/playbackPosition/nextSequence", vec![]),
    ];
    moved(&twice, &[Some(5), Some(6)]).await;
    let back = [
        ("/playhead/previousSequence", vec![]),
        ("/playbackPosition/previousSequence", vec![]),
    ];
    moved(&back, &[Some(5), Some(2)]).await;
    moved(&[("/playhead/active", vec![])], &[Some(1)]).await;
    moved(&[("/playhead/selected", vec![])], &[]).await;
    moved(&[(&to_6, vec![])], &[Some(6)]).await;
    moved(&[("/playhead/none", vec![])], &[None]).await;
    assert_eq!(remote.ask("/playheadID", vec![]).await["data"], "none");

    app.call(|id| ClientMessage::Transport { id, action: go() })
        .await;
    remote.command("/go", vec![]).await;
    assert!(show.advance(1000).peak > 0.2, "cue 1 goes on");
    assert_eq!(runs(&show).await, [id(1)], "a GO with nothing standing by");

    // With nothing running there is no such cue.
    remote.send("/playhead/6", vec![]).await;
    remote.send("/hardStop", vec![]).await;
    let nothing = remote.ask("/playhead/active", vec![]).await;
    assert_eq!(nothing["status"], "error", "{nothing}");
    assert_eq!(show.engine_snapshot().await.playheads[0].cue, Some(id(6)));
    show.finish();
}

/// The list "Second" of `cues`, whose number is its name.
fn second_list(cues: Vec<openlab_core::Cue>) -> openlab_core::CueList {
    openlab_core::CueList {
        id: second(),
        number: Some("Second".into()),
        name: "Second".into(),
        cues,
        ..workspace(vec![]).cue_lists.remove(0)
    }
}

fn second() -> CueListId {
    CueListId(uuid::Uuid::from_u128(951))
}

/// E2.
#[tokio::test]
async fn osc_moves_the_playhead_of_another_list() {
    let mut ws = with_passcodes(lasting_workspace());
    let long = wav(&dc(16_000, 0.25));
    ws.cue_lists.push(second_list(vec![
        cue(21, CueKind::Memo),
        audio(22, &long, 0),
        audio(23, &long, 0),
    ]));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    joins(&mut remote, "3333").await;

    let from = app.seen.len();
    remote
        .send("/cue/Second/playhead", vec![OscType::Int(23)])
        .await;
    remote
        .send("/cue/Second/playbackPosition/previous", vec![])
        .await;
    let read = remote.ask("/cue/Second/playhead", vec![]).await;
    assert_eq!(read["status"], "ok", "{read}");
    show.advance(BLOCK);
    caught_up(&mut app, &show).await;
    let to = |n| (second(), Some(id(n)), false);
    assert_eq!(moves(&app, from), [to(23), to(22)]);
    let read = remote.ask("/cue/Second/playhead", vec![]).await;
    assert_eq!(read["data"], "22", "{read}");
    let read = remote.ask("/cue/Second/playheadID", vec![]).await;
    assert_eq!(read["data"], id(22).to_string().to_uppercase(), "{read}");
    assert_eq!(remote.ask("/currentCueList", vec![]).await["data"], "");
    let heads = show.engine_snapshot().await.playheads;
    assert_eq!(heads[0].cue, Some(id(1)), "{heads:?}");

    // What is not a list, no cue of it, or no playhead at all.
    for (addr, args) in [
        ("/cue/Second/playhead", vec![text("1")]),
        ("/cue/Second/playhead/99", vec![]),
        ("/cue/1/playhead/next", vec![]),
        ("/cue/*/playhead/next", vec![]),
        ("/cue/Third/playhead", vec![text("1")]),
        ("/currentCueList", vec![text("1")]),
        ("/currentCueListID/none", vec![]),
        ("/playheadID/22", vec![]),
    ] {
        step(format!("{addr} {args:?} is an error"));
        let from = app.seen.len();
        let reply = remote.ask(addr, args.clone()).await;
        assert_eq!(reply["status"], "error", "{addr} {args:?}: {reply}");
        caught_up(&mut app, &show).await;
        assert_eq!(moves(&app, from), [], "{addr} {args:?}");
    }

    let from = app.seen.len();
    bundle(
        &mut remote,
        &[("/currentCueList", vec![text("Second")]), ("/go", vec![])],
    )
    .await;
    remote.command("/thump", vec![]).await;
    assert!(show.advance(1000).peak > 0.2);
    caught_up(&mut app, &show).await;
    let seen = moves(&app, from);
    assert_eq!(seen[0], (second(), Some(id(22)), true));
    assert_eq!(runs(&show).await, [id(22)]);
    assert_eq!(
        remote.ask("/currentCueList", vec![]).await["data"],
        "Second"
    );
    let its_id = second().to_string().to_uppercase();
    assert_eq!(
        remote.ask("/currentCueListID", vec![]).await["data"],
        its_id
    );
    let heads = show.engine_snapshot().await.playheads;
    assert_eq!(heads[0].cue, Some(id(1)), "{heads:?}");
    show.finish();
}

/// E3. What a guest sees of it is in `a_timed_panic_is_seen_on_another_computer`, of the control tests.
#[tokio::test]
async fn osc_panics_over_a_given_time() {
    let mut ws = lasting_workspace();
    ws.settings.panic_duration = 3.0;
    let stage = openlab_core::StageId(uuid::Uuid::from_u128(0xF1));
    ws.stages = vec![openlab_core::Stage::new(stage, "Stage", 640, 360)];
    let picture = CueKind::Text {
        picture: Default::default(),
        stage: Some(stage),
        geometry: Default::default(),
        style: Box::new(openlab_core::TextStyle {
            text: "a picture".into(),
            ..Default::default()
        }),
    };
    ws.cue_lists[0].cues[1] = cue(2, fade_of(1, 30.0));
    ws.cue_lists[0].cues[2] = cue(3, picture);
    let dir = tempfile::tempdir().unwrap();
    let host = crate::osc::stage_host(dir.path(), true);
    let (show, mut app, mut remote) = with_a_remote_tuned(ws, |c| c.stage_host = Some(host)).await;
    let rate = u64::from(mixer_config().sample_rate);
    let mut play = async || {
        // A picture waits for the stage host, a process of its own.
        for _ in 0..500 {
            for n in [1, 3, 2] {
                app.transport(TransportAction::Start {
                    cue: id(n),
                    audition: false,
                })
                .await;
            }
            assert!(show.advance(1000).peak > 0.1);
            if runs(&show).await == [id(1), id(2), id(3)] {
                return;
            }
            app.transport(TransportAction::HardStopAll).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the three never played");
    };
    let sent = async |remote: &mut Osc, arg: OscType| {
        remote.send("/panicInTime", vec![arg]).await;
        assert_eq!(remote.ask("/thump", vec![]).await["data"], "thump");
    };

    play().await;
    sent(&mut remote, OscType::Int(1)).await;
    show.advance(rate / 2);
    let half = show.advance(BLOCK).peak;
    assert!(half > 0.05 && half < 0.2, "{half}");
    show.advance(rate / 2 - 4 * BLOCK);
    assert!(
        runs(&show).await.contains(&id(1)),
        "over a second, not less"
    );
    show.advance(4 * BLOCK);
    assert_eq!(runs(&show).await, [], "and not the three of the settings");
    assert_eq!(show.advance(BLOCK).peak, 0.0);

    play().await;
    sent(&mut remote, OscType::Int(1)).await;
    show.advance(rate / 2);
    sent(&mut remote, OscType::Float(30.0)).await;
    show.advance(4 * BLOCK);
    assert_eq!(runs(&show).await, [], "a second one cuts");
    show.advance(rate);

    play().await;
    sent(&mut remote, OscType::Int(0)).await;
    show.advance(4 * BLOCK);
    assert_eq!(runs(&show).await, [], "at once");

    play().await;
    for args in [
        vec![OscType::Int(-1)],
        vec![text("soon")],
        vec![text("1")],
        vec![OscType::Float(f32::NAN)],
        vec![OscType::Float(60.5)],
        vec![OscType::Bool(true)],
        vec![],
        vec![OscType::Int(1), OscType::Int(1)],
    ] {
        let reply = remote.ask("/panicInTime", args.clone()).await;
        assert_eq!(reply["status"], "error", "{args:?}: {reply}");
    }
    show.advance(rate / 2);
    assert_eq!(runs(&show).await, [id(1), id(2), id(3)]);

    // Held back, input lets a panic through, this one too.
    switch_input(&mut app, false, false).await;
    remote.send("/panicInTime", vec![OscType::Int(0)]).await;
    is_held_back(&mut remote, "/thump", vec![]).await;
    show.advance(4 * BLOCK);
    assert_eq!(runs(&show).await, []);
    show.finish();
}

/// E4.
#[tokio::test]
async fn osc_thump_and_short_lists() {
    fn nested(n: u128, children: Vec<openlab_core::Cue>) -> openlab_core::Cue {
        cue(
            n,
            CueKind::Group {
                crossfade: Default::default(),
                mode: openlab_core::GroupMode::Timeline,
                children,
            },
        )
    }
    /// What the long form says cut down to `keys`, with what is inside if `deep`.
    fn cut(long: &Value, keys: impl Fn(&str) -> bool + Copy, deep: bool) -> Value {
        let objects = long.as_array().unwrap().iter().map(|cue| {
            let fields = cue.as_object().unwrap().iter();
            let mut fields: serde_json::Map<_, _> = fields
                .filter(|(key, _)| *key != "cues" && keys(key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if deep && let Some(inside) = cue.get("cues") {
                fields.insert("cues".into(), cut(inside, keys, deep));
            }
            Value::Object(fields)
        });
        Value::Array(objects.collect())
    }
    let long = wav(&dc(16_000, 0.25));
    let inner = nested(11, vec![audio(12, &long, 0), cue(13, CueKind::Memo)]);
    let outer = nested(10, vec![inner, cue(14, CueKind::Memo)]);
    let ws = with_passcodes(workspace(vec![cue(1, CueKind::Memo), outer]));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    app.transport(TransportAction::Start {
        cue: id(10),
        audition: false,
    })
    .await;
    app.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(10)),
    })
    .await;
    assert!(show.advance(1000).peak > 0.2);
    let before = show.engine_snapshot().await;

    assert_eq!(remote.ask("/thump", vec![]).await["data"], "thump");
    for list in [
        "cueLists",
        "selectedCues",
        "runningCues",
        "runningOrPausedCues",
    ] {
        let mut read = async |rest: &str| {
            let reply = remote.ask(&format!("/{list}{rest}"), vec![]).await;
            assert_eq!(reply["status"], "ok", "{list}{rest}: {reply}");
            reply["data"].clone()
        };
        let whole = read("").await;
        assert!(whole.to_string().contains("cues"), "{list}: {whole}");
        let (all, ids) = (|_: &str| true, |key: &str| key == "uniqueID");
        assert_eq!(read("/shallow").await, cut(&whole, all, false), "{list}");
        assert_eq!(read("/uniqueIDs").await, cut(&whole, ids, true), "{list}");
        let short = read("/uniqueIDs/shallow").await;
        assert_eq!(short, cut(&whole, ids, false), "{list}");
    }
    let bad = remote.ask("/cueLists/shallow/uniqueIDs", vec![]).await;
    assert_ne!(bad["status"], "ok", "{bad}");
    assert_eq!(remote.ask("/basePath", vec![]).await["data"], "");
    let after = show.engine_snapshot().await;
    assert_eq!(after.runtime_seq, before.runtime_seq);
    assert_eq!(after.revision, before.revision);
    show.finish();
}

/// `/doubleGoWindowRemaining` counts down to a GO being taken again, and `/go/{number}` is held to it
/// as the GO key is.
#[tokio::test]
async fn osc_go_to_a_number_and_the_time_until_the_next_go() {
    let mut ws = lasting_workspace();
    ws.settings.min_go_interval = 60.0;
    let (show, _app, mut remote) = with_a_remote(ws).await;
    let left = async |remote: &mut Osc| {
        let reply = remote.ask("/doubleGoWindowRemaining", vec![]).await;
        reply["data"].as_f64().unwrap()
    };
    assert_eq!(left(&mut remote).await, 0.0);
    assert_eq!(remote.ask("/go/99", vec![]).await["status"], "error");
    remote.send("/go/2", vec![]).await;
    remote.command("/thump", vec![]).await;
    assert!(show.advance(1000).peak > 0.2);
    assert_eq!(runs(&show).await, [id(2)]);
    let now = left(&mut remote).await;
    assert!(now > 0.0 && now <= 60.0, "{now}");
    remote.send("/go/3", vec![]).await;
    remote.command("/thump", vec![]).await;
    show.advance(1000);
    let engine = show.engine_snapshot().await;
    assert_eq!(runs(&show).await, [id(2)], "double GO protection");
    assert_eq!(engine.playheads[0].cue, Some(id(3)));
    show.finish();
}

/// E11.
#[tokio::test]
async fn a_custom_address_that_becomes_a_word_is_named() {
    let (show, _app, mut remote) = with_a_remote(lasting_workspace()).await;
    let mut ws = lasting_workspace();
    ws.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(0xE11));
    ws.name = "Old".into();
    ws.settings.osc_controls.go = Some("/thump".into());
    let path = show.dir.path().join("Old.openlab");
    std::fs::write(&path, openlab_core::save_show(&ws).unwrap()).unwrap();
    let mut open = App::connect(&show).await;
    let doc = open_show(&mut open, 2, &path).await;
    let (mut window, snapshot) = Ws::connect_to(show.server.port(), show.server.token(), doc).await;
    let told = format!("{:?}", snapshot.warnings);
    assert!(told.contains("/thump") && told.contains("GO"), "{told}");

    let at = format!("/workspace/{}", ws.id.to_string().to_uppercase());
    // Known to the OSC side once it has the new show.
    let version = async |remote: &mut Osc| remote.ask(&format!("{at}/thump"), vec![]).await;
    let mut answer = version(&mut remote).await;
    for _ in 0..500 {
        if answer["status"] == "ok" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        answer = version(&mut remote).await;
    }
    assert_eq!(answer["data"], "thump", "{answer}");
    show.advance(1000);
    ok_call(&mut window, |id| request(id, Request::Snapshot)).await;
    assert!(window.states.is_empty(), "{:?}", window.states);
    assert_eq!(window.playhead, Some(id(1)));
    let base = remote.ask(&format!("{at}/basePath"), vec![]).await;
    let folder = std::fs::canonicalize(show.dir.path()).unwrap();
    let said = std::path::PathBuf::from(base["data"].as_str().unwrap());
    assert_eq!(std::fs::canonicalize(said).unwrap(), folder);
    show.finish();
}

/// E9a.
#[tokio::test]
async fn osc_toggles_a_switch() {
    let mut ws = with_passcodes(lasting_workspace());
    ws.cue_lists.push(second_list(vec![]));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    let show_mode = Request::SetShowMode { on: false };
    ok_call(&mut app, |id| request(id, show_mode)).await;
    // What the inspector shows of the cue or list, change by change.
    let flags = |app: &Ws, from: usize| -> Vec<bool> {
        (app.changed[from..].iter())
            .flat_map(|(upserts, _)| upserts)
            .filter_map(|u| match u {
                Upsert::Cue { cue, .. } => Some(cue.flagged),
                Upsert::CueList { settings, .. } => Some(settings.flagged),
                _ => None,
            })
            .collect()
    };
    let twice = [
        ("/cue/1/flagged/toggle", vec![]),
        ("/cue/1/flagged", vec![text("toggle")]),
    ];
    for code in ["", "3333"] {
        if !code.is_empty() {
            joins(&mut remote, code).await;
        }
        for (addr, args) in &twice {
            let refused = remote.ask(addr, args.clone()).await;
            assert_eq!(refused["status"], "denied", "{addr}: {refused}");
        }
    }
    joins(&mut remote, "4444").await;
    let from = app.changed.len();
    bundle(&mut remote, &twice).await;
    app.wait("both", |app| app.changed.len() >= from + 2).await;
    assert_eq!(flags(&app, from), [true, false]);
    remote.command("/cue/1/flagged/toggle", vec![]).await;
    app.wait("a third", |app| app.changed.len() >= from + 3)
        .await;
    assert_eq!(remote.ask("/cue/1/flagged", vec![]).await["data"], true);

    let from = app.changed.len();
    let list = [
        ("/cue/Second/flagged/toggle", vec![]),
        ("/cue/Second/flagged", vec![text("toggle")]),
    ];
    bundle(&mut remote, &list).await;
    app.wait("the list's", |app| app.changed.len() >= from + 2)
        .await;
    assert_eq!(flags(&app, from), [true, false]);

    // Not a switch, a cue without it, or something after it.
    for (addr, args) in [
        ("/cue/1/name/toggle", vec![]),
        ("/cue/1/fillStage/toggle", vec![]),
        ("/cue/1/flagged/toggle", vec![OscType::Int(1)]),
        ("/cue/99/flagged/toggle", vec![]),
    ] {
        let reply = remote.ask(addr, args).await;
        assert_eq!(reply["status"], "error", "{addr}: {reply}");
    }
    assert_eq!(app.changed.len(), from + 2);
    show.finish();
}

/// The cue as the app has been told of it last, for its inspector.
fn inspected(app: &Ws, n: u128) -> openlab_core::Cue {
    (app.changed.iter().rev())
        .flat_map(|(upserts, _)| upserts)
        .find_map(|u| match u {
            Upsert::Cue { cue, .. } if cue.id == id(n) => Some(cue.as_ref().clone()),
            _ => None,
        })
        .expect("an edit of the cue")
}

fn main_level(app: &Ws, n: u128) -> f64 {
    inspected(app, n).kind.levels().unwrap().master_db
}

async fn edits(app: &mut Ws, count: usize) {
    app.wait("the edits", |app| app.changed.len() >= count)
        .await;
    assert_eq!(app.changed.len(), count);
}

/// E9.
#[tokio::test]
async fn osc_relative_writes_count_from_now() {
    let mut ws = with_passcodes(lasting_workspace());
    let cues = &mut ws.cue_lists[0].cues;
    for (n, cue) in cues.iter_mut().enumerate() {
        cue.pre_wait = n as f64;
        cue.kind.levels_mut().unwrap().master_db = -10.0;
    }
    cues[0].name = "Rain".into();
    cues.push(cue(4, CueKind::Memo));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    let show_mode = Request::SetShowMode { on: false };
    ok_call(&mut app, |id| request(id, show_mode)).await;
    let step = vec![OscType::Float(2.0)];
    for code in ["", "3333"] {
        if !code.is_empty() {
            joins(&mut remote, code).await;
        }
        let refused = remote.ask("/cue/1/level/0/0/+", step.clone()).await;
        assert_eq!(refused["status"], "denied", "{refused}");
    }
    joins(&mut remote, "4444").await;

    app.transport(go()).await;
    sounds_at(&show, -10.0);
    let from = app.changed.len();
    let both = [
        ("/cue/1/level/0/0/+", step),
        ("/cue/1/sliderLevel/0/-/5", vec![]),
    ];
    bundle(&mut remote, &both).await;
    edits(&mut app, from + 2).await;
    assert_eq!(main_level(&app, 1), -13.0);
    sounds_at(&show, -13.0);
    let past = remote.ask("/cue/1/level/0/0/+/25.5", vec![]).await;
    assert_eq!(past["status"], "error", "{past}");
    sounds_at(&show, -13.0);
    let same = remote.ask("/cue/1/level/0/0", vec![]).await;
    assert_eq!(same["data"], -13.0);
    edits(&mut app, from + 2).await;

    let flips = [
        ("/cue/1/flagged/toggle", vec![]),
        ("/cue/1/flagged", vec![text("toggle")]),
    ];
    bundle(&mut remote, &flips).await;
    edits(&mut app, from + 4).await;
    assert!(!inspected(&app, 1).flagged);

    // Each of a pattern from its own value; the memo among them has no level and stops none.
    remote.command("/cue/[1-3]/preWait/+/0.5", vec![]).await;
    edits(&mut app, from + 7).await;
    for n in 1..=3 {
        assert_eq!(inspected(&app, n).pre_wait, n as f64 - 0.5);
    }
    let one = remote.ask("/cue/[1-4]/level/0/0/-/1", vec![]).await;
    assert_eq!(one["status"], "error", "{one}");
    edits(&mut app, from + 10).await;
    assert_eq!(
        [1, 2, 3].map(|n| main_level(&app, n)),
        [-14.0, -11.0, -11.0]
    );

    // The cue at the playhead, and one undo for each step.
    remote.command("/cue/selected/preWait/+/2", vec![]).await;
    edits(&mut app, from + 11).await;
    assert_eq!(inspected(&app, 2).pre_wait, 3.5);
    remote.command("/undo", vec![]).await;
    edits(&mut app, from + 12).await;
    assert_eq!(inspected(&app, 2).pre_wait, 1.5);
    show.finish();
}

/// The sound now, once the edit ramp is over, is of a cue at `db`.
fn sounds_at(show: &Show, db: f64) {
    show.advance(4_800);
    let peak = f64::from(show.advance(1_000).peak);
    let want = 0.25 * 10f64.powf(db / 20.0);
    assert!(
        (peak - want).abs() < want * 0.02 + 1e-6,
        "{db} dB: {peak}, not {want}"
    );
}

/// The inspector's edit of the main level of cue `n`.
async fn edit_main_level(app: &mut Ws, show: &Show, n: u128, db: f64) {
    let ws = show.engine_snapshot().await.workspace;
    let mut levels = ws.find_cue(id(n)).unwrap().kind.levels().unwrap().clone();
    levels.master_db = db;
    let mut value = serde_json::Map::new();
    value.insert("levels".into(), serde_json::to_value(levels).unwrap());
    let property = openlab_core::CueProperty::KindFields { value };
    let edited = app
        .command(Command::SetCueProperty {
            id: id(n),
            property,
        })
        .await;
    assert!(matches!(edited, Outcome::Ok(_)), "{edited:?}");
}

fn plays(show: &Snapshot, n: u128) -> bool {
    let state = show.cue_states.iter().find(|s| s.cue == id(n));
    state.is_some_and(|s| s.state != openlab_core::protocol::WireCueState::Idle)
}

fn db(value: f32) -> Vec<OscType> {
    vec![OscType::Float(value)]
}

/// The show as the engine has it: nothing to save, nothing to undo, `revision` the last edit.
async fn is_unedited(app: &Ws, show: &Show, before: &Snapshot, from: usize) {
    let now = show.engine_snapshot().await;
    assert_eq!(now.revision, before.revision);
    assert_eq!(now.workspace, before.workspace);
    assert!(!now.document.dirty && !now.document.can_undo);
    assert_eq!(app.changed.len(), from);
}

#[tokio::test]
async fn osc_live_level_leaves_the_show_alone() {
    let (show, mut app, mut remote) = with_a_remote(with_passcodes(lasting_workspace())).await;
    let saved = show.engine_snapshot().await;
    assert!(!saved.document.dirty && saved.document.show_mode);
    let from = app.changed.len();
    app.transport(go()).await;
    sounds_at(&show, 0.0);

    let live = "/cue/1/level/0/0/live";
    let refused = remote.ask(live, db(-12.0)).await;
    assert_eq!(refused["status"], "denied", "View alone: {refused}");
    assert_eq!(remote.ask(live, vec![]).await["data"], 0.0);
    sounds_at(&show, 0.0);

    joins(&mut remote, "3333").await;
    remote.send(live, db(-12.0)).await;
    let now = remote.ask(live, vec![]).await;
    assert_eq!(now["data"], -12.0, "{now}");
    assert_eq!(remote.ask("/cue/1/level/0/0", vec![]).await["data"], 0.0);
    let edit = remote.ask("/cue/1/level/0/0", db(-12.0)).await;
    assert_eq!(edit["status"], "denied", "{edit}");
    sounds_at(&show, -12.0);
    is_unedited(&app, &show, &saved, from).await;

    // Round its loop of two seconds, and through a pause, in which another is set.
    show.advance(20_000);
    sounds_at(&show, -12.0);
    app.transport(TransportAction::Pause { cue: id(1) }).await;
    show.advance(4_800);
    assert_eq!(show.advance(4_800).peak, 0.0);
    remote
        .send(
            "/cue/1/sliderLevel/live",
            vec![OscType::Int(0), OscType::Int(-20)],
        )
        .await;
    let row = remote.ask("/cue/1/sliderLevels/live", vec![]).await;
    assert_eq!(row["data"][0], -20.0, "{row}");
    app.transport(TransportAction::Resume { cue: id(1) }).await;
    sounds_at(&show, -20.0);

    // Each cue of a pattern answers for itself: the second is at rest, so what is set there is gone.
    remote.send("/cue/2/level/0/0/live", db(-30.0)).await;
    remote
        .send("/cue/[12]/level/live", vec![OscType::Int(0); 2])
        .await;
    let mut told = HashMap::new();
    while told.len() < 2 {
        let m = remote.recv().await;

        let [OscType::String(said)] = m.args.as_slice() else {
            continue;
        };
        if m.addr == "/reply/cue/[12]/level/live" {
            let said: Value = serde_json::from_str(said).unwrap();
            let address = said["address"].as_str().unwrap();
            told.insert(
                address.split("/cue/").nth(1).unwrap().to_owned(),
                said["data"].clone(),
            );
        }
    }
    let of = |n: u32| told.get(&format!("{n}/level/live")).cloned();
    assert_eq!(
        (of(1), of(2)),
        (Some((-20.0).into()), Some(0.0.into())),
        "{told:?}"
    );
    let all = remote.ask("/cue/1/levels/live", vec![]).await;
    assert_eq!(all["data"][0][0], -20.0, "{all}");
    for (addr, args) in [
        ("/cue/1/level/0/0/live", vec![text("loud")]),
        ("/cue/1/level/0/0/live", vec![OscType::Double(f64::NAN)]),
        ("/cue/1/level/0/250/live", db(-3.0)),
        ("/cue/1/levels/live", db(-3.0)),
        ("/cue/1/level/0/0/live/+", db(-3.0)),
        ("/cue/1/name/live", vec![]),
        ("/cue/99/level/0/0/live", db(-3.0)),
    ] {
        let reply = remote.ask(addr, args).await;
        assert_eq!(reply["status"], "error", "{addr}: {reply}");
    }
    sounds_at(&show, -20.0);
    is_unedited(&app, &show, &saved, from).await;

    let stop = TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    };
    app.transport(stop).await;
    show.advance(4_800);
    assert_eq!(remote.ask(live, vec![]).await["data"], 0.0);
    for n in [1, 2] {
        let start = TransportAction::Start {
            cue: id(n),
            audition: false,
        };
        app.transport(start).await;
        sounds_at(&show, 0.0);
        app.transport(TransportAction::HardStop { cue: id(n) })
            .await;
    }
    is_unedited(&app, &show, &saved, from).await;
    show.finish();
}

#[tokio::test]
async fn osc_live_level_takes_over_a_fade() {
    let mut ws = with_passcodes(lasting_workspace());
    let mut fade = fade_of(1, 2.0);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade
    {
        *stop_target_when_done = true;
    }
    ws.cue_lists[0].cues.push(cue(4, fade));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    joins(&mut remote, "3333").await;
    app.transport(go()).await;
    sounds_at(&show, 0.0);
    let start = TransportAction::Start {
        cue: id(4),
        audition: false,
    };
    app.transport(start).await;
    show.advance(4_000);
    let states = show.engine_snapshot().await.cue_states;
    assert_eq!(states.len(), 2, "{states:?}");
    remote.send("/cue/1/level/0/0/live", db(-10.0)).await;
    let now = remote.ask("/cue/1/level/0/0/live", vec![]).await;
    assert_eq!(now["data"], -10.0);
    sounds_at(&show, -10.0);
    let snapshot = show.engine_snapshot().await;
    assert!(!plays(&snapshot, 4) && plays(&snapshot, 1), "the Fade ends");
    // Past the end the Fade had.
    show.advance(24_000);
    sounds_at(&show, -10.0);

    let show_mode = Request::SetShowMode { on: false };
    ok_call(&mut app, |id| request(id, show_mode)).await;
    edit_main_level(&mut app, &show, 1, -20.0).await;
    sounds_at(&show, -20.0);
    let now = remote.ask("/cue/1/level/0/0/live", vec![]).await;
    assert_eq!(now["data"], -20.0);
    show.finish();
}

#[tokio::test]
async fn osc_live_level_on_a_loaded_cue_is_heard_at_its_start() {
    let (show, mut app, mut remote) = with_a_remote(with_passcodes(lasting_workspace())).await;
    joins(&mut remote, "3333").await;
    let load = TransportAction::Load {
        cue: id(1),
        at: 0.0,
    };
    app.transport(load).await;
    show.advance(4_800);
    for n in [1, 2] {
        remote
            .send(&format!("/cue/{n}/level/0/0/live"), db(-20.0))
            .await;
    }
    let told = remote.ask("/cue/1/level/0/0/live", vec![]).await;
    assert_eq!(told["data"], -20.0);
    let start = |n| TransportAction::Start {
        cue: id(n),
        audition: false,
    };
    app.transport(start(1)).await;
    let first = show.advance(4_800).peak;
    assert!(
        (0.0245..0.0256).contains(&first),
        "nothing louder than -20 dB from its first sample: {first}"
    );
    sounds_at(&show, -20.0);
    app.transport(TransportAction::HardStop { cue: id(1) })
        .await;
    show.advance(4_800);
    app.transport(start(2)).await;
    sounds_at(&show, 0.0);
    show.finish();
}

#[tokio::test]
async fn osc_live_steps_count_from_what_is_heard() {
    let mut ws = with_passcodes(lasting_workspace());
    ws.settings.output_max_db = 6.0;
    let mut fade = fade_of(1, 0.1);
    if let CueKind::Fade { levels, .. } = &mut fade {
        levels.master_db = Some(-20.0);
    }
    ws.cue_lists[0].cues.push(cue(4, fade));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    let saved = show.engine_snapshot().await;
    let from = app.changed.len();
    joins(&mut remote, "3333").await;
    app.transport(go()).await;
    show.advance(4_800);
    let start = TransportAction::Start {
        cue: id(4),
        audition: false,
    };
    app.transport(start).await;
    show.advance(4_800);
    sounds_at(&show, -20.0);
    let both = [
        ("/cue/1/level/0/0/+/live", db(3.0)),
        ("/cue/1/level/0/0/+/5/live", vec![]),
    ];
    bundle(&mut remote, &both).await;
    let heard =
        async |remote: &mut Osc| remote.ask("/cue/1/level/0/0/live", vec![]).await["data"].clone();
    assert_eq!(heard(&mut remote).await, -12.0);
    sounds_at(&show, -12.0);
    for (step, to) in [
        ("+/100", 6.0),
        ("+/1", 6.0),
        ("-/0.1", 5.9),
        ("-/1000", -120.0),
        ("-/1", -120.0),
        ("+/3", -57.0),
        ("+/57", 0.0),
    ] {
        let addr = format!("/cue/1/level/0/0/{step}/live");
        remote.send(&addr, vec![]).await;
        assert_eq!(heard(&mut remote).await, to, "{step}");
        sounds_at(&show, to);
    }
    let bad = remote.ask("/cue/1/level/0/0/+/live", vec![]).await;
    assert_eq!(bad["status"], "error", "{bad}");
    assert_eq!(remote.ask("/cue/1/level/0/0", vec![]).await["data"], 0.0);
    is_unedited(&app, &show, &saved, from).await;
    show.finish();
}

/// A list of choices goes round at its ends; what holds no number refuses a step and says why, and so does
/// the count of a loop without end, which a step would end.
#[tokio::test]
async fn an_osc_step_goes_round_choices_and_refuses_text() {
    let ws = with_passcodes(lasting_workspace());
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    joins(&mut remote, "4444").await;
    let mode =
        async |remote: &mut Osc| remote.ask("/cue/2/continueMode", vec![]).await["data"].clone();
    let from = app.changed.len();
    let mut told = Vec::new();
    for (n, addr) in ["+/1", "+/1", "+/1", "-/1", "-/4"].iter().enumerate() {
        remote
            .command(&format!("/cue/2/continueMode/{addr}"), vec![])
            .await;
        edits(&mut app, from + n + 1).await;
        told.push(mode(&mut remote).await);
    }
    assert_eq!(told, [1, 2, 0, 2, 1]);
    for (addr, reason) in [
        ("/cue/2/continueMode/+/0.5", false),
        ("/cue/2/name/+/1", true),
        ("/cue/2/fileTarget/+/1", true),
        ("/cue/2/flagged/+/1", true),
        ("/cue/1/playCount/+/1", false),
        ("/cue/2/duration/+/1", false),
        ("/cue/Second/name/+/1", false),
    ] {
        let reply = remote.ask(addr, vec![]).await;
        assert_eq!(reply["status"], "error", "{addr}: {reply}");
        assert_eq!(reply["warning"].is_string(), reason, "{addr}: {reply}");
    }
    edits(&mut app, from + 5).await;
    // A cue that plays its whole file ends where the file does.
    remote.command("/cue/2/endTime/-/0.1", vec![]).await;
    edits(&mut app, from + 6).await;
    let end = remote.ask("/cue/2/endTime", vec![]).await["data"].as_f64();
    assert_eq!(end, Some(1.9), "its two seconds less a tenth");
    show.finish();
}

/// Silence is as far down as a level goes, and a step up from it starts at the quietest level heard. Steps of
/// a tenth there and back end on the number they began with. A limit refuses and changes nothing.
#[tokio::test]
async fn osc_steps_end_at_silence_and_do_not_creep() {
    let mut ws = with_passcodes(lasting_workspace());
    ws.settings.output_max_db = 0.0;
    ws.cue_lists[0].cues[1].kind.levels_mut().unwrap().master_db = -58.0;
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    joins(&mut remote, "4444").await;
    let mut count = app.changed.len();
    let mut goes = async |app: &mut Ws, remote: &mut Osc, addr: &str| {
        remote.command(&format!("/cue/2/{addr}"), vec![]).await;
        count += 1;
        edits(app, count).await;
    };
    for (addr, db) in [
        ("level/0/0/-/3", -120.0),
        ("level/0/0/+/3", -57.0),
        ("level/0/0/-/1000", -120.0),
        ("level/0/0/+/60", 0.0),
    ] {
        goes(&mut app, &mut remote, addr).await;
        assert_eq!(main_level(&app, 2), db, "{addr}");
    }
    let past = async |remote: &mut Osc, addr: &str| {
        let reply = remote.ask(addr, vec![]).await;
        assert_eq!(reply["status"], "error", "{addr}: {reply}");
    };
    past(&mut remote, "/cue/2/level/0/0/+/0.1").await;
    goes(&mut app, &mut remote, "level/0/0/-/200").await;
    for addr in [
        "/cue/2/level/0/0/-/1",
        "/cue/2/rate/+/33",
        "/cue/2/rate/-/0.98",
        "/cue/2/preWait/-/0.1",
        "/cue/2/preWait/+/86400.1",
    ] {
        past(&mut remote, addr).await;
    }
    goes(&mut app, &mut remote, "level/0/0/+/10").await;
    assert_eq!(main_level(&app, 2), -50.0);
    for sign in ["+", "-"] {
        for _ in 0..10 {
            goes(&mut app, &mut remote, &format!("level/0/0/{sign}/0.1")).await;
            goes(&mut app, &mut remote, &format!("preWait/{sign}/0.1")).await;
        }
        let there = inspected(&app, 2);
        let (db, wait) = if sign == "+" {
            (-49.0, 1.0)
        } else {
            (-50.0, 0.0)
        };
        assert_eq!((main_level(&app, 2), there.pre_wait), (db, wait));
    }
    show.finish();
}

/// A Mic or Timecode cue with no duration runs until stopped, so no step ends there: the sound would never
/// end. A Timecode cue's is judged in the frames it is kept in, within the day.
#[tokio::test]
async fn an_osc_step_of_a_duration_never_makes_it_endless() {
    let mut ws = with_passcodes(lasting_workspace());
    let patch = ws.patches[0].id;
    let cues = &mut ws.cue_lists[0].cues;
    let mic = CueKind::Mic {
        input_patch: None,
        channels: 1,
        first_channel: 1,
        duration: 2.0,
        patch: None,
        levels: Box::new(cues[0].kind.levels().unwrap().clone()),
        effects: Default::default(),
    };
    let rate = openlab_core::TimecodeRate::Fps25;
    let timecode = |start_frame| CueKind::Timecode {
        patch,
        channel: 1,
        rate,
        start_frame,
        end_frame: Some(start_frame + 25),
    };
    cues.push(cue(4, mic));
    cues.push(cue(5, timecode(0)));
    cues.push(cue(6, timecode(rate.max_frame() - 100)));
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    joins(&mut remote, "4444").await;
    let from = app.changed.len();
    // One second of 25 frames: less 0.99 s there is no whole frame left, and 0.01 s more is none.
    for (n, step, stays) in [
        (4, "-/2", 2.0),
        (4, "-/2.5", 2.0),
        (5, "-/1", 1.0),
        (5, "-/0.99", 1.0),
        (5, "+/0.01", 1.0),
        (6, "+/60", 1.0),
    ] {
        let addr = format!("/cue/{n}/duration");
        let reply = remote.ask(&format!("{addr}/{step}"), vec![]).await;
        assert_eq!(reply["status"], "error", "{addr} {step}: {reply}");
        assert_eq!(remote.ask(&addr, vec![]).await["data"], stays, "{step}");
    }
    let taken = [(4, "-/1.5", 0.5), (5, "-/0.96", 0.04), (6, "+/3", 4.0)];
    for (made, (n, step, to)) in taken.into_iter().enumerate() {
        let addr = format!("/cue/{n}/duration");
        remote.command(&format!("{addr}/{step}"), vec![]).await;
        edits(&mut app, from + made + 1).await;
        assert_eq!(remote.ask(&addr, vec![]).await["data"], to, "{step}");
    }
    show.finish();
}

// What a remote that listens is told of

/// A cue in a list of its own that nothing plays, for [`Osc::told`].
const MARK: u128 = 99;

fn with_mark(mut ws: Workspace) -> Workspace {
    let mut marks = second_list(vec![cue(MARK, CueKind::Memo)]);
    (marks.id, marks.number) = (CueListId(uuid::Uuid::from_u128(952)), Some("Marks".into()));
    ws.cue_lists.push(marks);
    ws
}

/// What the app was told of cues and playheads, less the numbers its moves have.
fn runtime_of(app: &Ws) -> Vec<RuntimeChange> {
    (app.seen.iter())
        .filter_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => Some(changes),
            _ => None,
        })
        .flatten()
        .filter_map(|change| match change.clone() {
            state @ RuntimeChange::CueState { .. } => Some(state),
            RuntimeChange::Playhead {
                list,
                cue,
                active,
                by,
                ..
            } => Some(RuntimeChange::Playhead {
                list,
                cue,
                active,
                by,
                rev: Default::default(),
            }),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_listener_is_told_of_a_go() {
    let short = wav(&dc(3000, 0.25));
    let long = wav(&dc(16_000, 0.25));
    let mut ws = with_mark(workspace(vec![audio(1, &short, 0), audio(2, &long, 1)]));
    ws.cue_lists[0].cues[0].name = "Thunder".into();
    let mut shows = Vec::new();
    for listens in [false, true] {
        let (show, mut app, mut remote) = with_a_remote(ws.clone()).await;
        if listens {
            remote.command("/listen", vec![]).await;
        }
        app.transport(go()).await;
        let mut peaks = vec![show.advance(1000).peak];
        let of = |event: &str, n: u128, name: &str| {
            let id = id(n).to_string().to_uppercase();
            vec![
                format!("{event}|{n}|{name}|{id}|Audio"),
                format!("{event}/number|{n}"),
                format!("{event}/name|{name}"),
                format!("{event}/uniqueID|{id}"),
                format!("{event}/type|Audio"),
            ]
        };
        let told = remote.told(&mut app).await;
        let mut want = of("go", 1, "Thunder");
        want.extend(of("playhead", 2, "cue 2"));
        assert_eq!(told, if listens { want } else { vec![] });
        // It runs out by itself.
        peaks.extend((0..4).map(|_| show.advance(1000).peak));
        let told = remote.told(&mut app).await;
        let want = of("cue/stop", 1, "Thunder");
        assert_eq!(told, if listens { want } else { vec![] });
        shows.push((peaks, runtime_of(&app)));
        show.finish();
    }
    assert!(shows[0].0[0] > 0.2 && !shows[0].1.is_empty());
    assert_eq!(shows[0], shows[1], "the app hears and sees no difference");
}

/// A group, a cue with no length, the end of the list, and a cue deleted while it plays.
#[tokio::test]
async fn a_listener_is_told_what_a_go_leads_to() {
    let long = wav(&dc(16_000, 0.25));
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: openlab_core::GroupMode::Timeline,
        children: vec![audio(11, &long, 0)],
    };
    let ws = workspace(vec![cue(1, group), cue(2, CueKind::Memo)]);
    let (show, mut app, mut remote) = with_a_remote(with_mark(ws)).await;
    remote.command("/listen", vec![]).await;
    app.transport(go()).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 1", "playhead 2", "cue/start 11"]);
    app.transport(go()).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 2", "playhead ", "cue/stop 2"]);
    app.transport(go()).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert!(told.is_empty(), "nothing stood by: {told:?}");
    app.command(Command::RemoveCue { id: id(11) }).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(sorted(told), ["cue/stop 1", "cue/stop 11"]);
    show.finish();
}

#[tokio::test]
async fn a_start_is_not_a_go() {
    let long = wav(&dc(16_000, 0.25));
    let mut cues: Vec<_> = (1..=6).map(|n| audio(n, &long, 0)).collect();
    cues[0].continue_mode = openlab_core::ContinueMode::AutoContinue;
    cues[4].triggers.hotkey = Some(openlab_core::Hotkey {
        key: "b".into(),
        modifiers: Default::default(),
    });
    let mut ws = with_mark(workspace(cues));
    let mut tile = audio(21, &long, 0);
    tile.cart_position = Some(openlab_core::CartPosition { row: 0, column: 0 });
    let mut cart = second_list(vec![tile]);
    cart.cart = Some(openlab_core::CartGrid::default());
    ws.cue_lists.push(cart);
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    remote.command("/listen", vec![]).await;

    app.transport(go()).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 1", "playhead 3", "cue/start 2"]);
    let key = |id| ClientMessage::Hotkey {
        id,
        key: "b".into(),
        modifiers: Default::default(),
        phase: openlab_core::protocol::HotkeyPhase::Down,
    };
    ok_call(&mut app, key).await;
    app.transport(TransportAction::Start {
        cue: id(21),
        audition: false,
    })
    .await;
    app.transport(TransportAction::Preview {
        cue: id(6),
        audition: false,
    })
    .await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["cue/start 5", "cue/start 21", "cue/start 6"]);
    app.transport(TransportAction::Pause { cue: id(5) }).await;
    show.advance(1000);
    assert!(remote.told_in_short(&mut app).await.is_empty());
    app.transport(TransportAction::Resume { cue: id(5) }).await;
    show.advance(1000);
    assert_eq!(remote.told_in_short(&mut app).await, ["cue/start 5"]);
    let stop = TransportAction::StopPreview { cue: Some(id(6)) };
    app.transport(stop).await;
    show.advance(1000);
    assert_eq!(remote.told_in_short(&mut app).await, ["cue/stop 6"]);
    show.finish();
}

/// Somebody at another computer who has joined the show, with Control.
struct Joined {
    line: openlab_engine::control::guests::GuestLine,
    _feed: openlab_engine::control::guests::GuestFeed,
    door: openlab_engine::control::guests::GuestDoor,
    asked: u64,
}

impl Joined {
    async fn new(
        show: &Show,
        app: &mut Ws,
        guests: &openlab_engine::control::guests::GuestConfig,
    ) -> Self {
        use openlab_engine::control::guests::{GuestDoor, JoinAnswer, JoinRequest};
        use openlab_engine::net::collab::People;
        let door = GuestDoor::new(guests, show.inbox.clone());
        let key = openlab_core::CollabKey::from_hash([1; 32]);
        // In Show Mode a guest only watches.
        ok_call(app, |id| request(id, Request::SetShowMode { on: false })).await;
        ok_call(app, |id| request(id, Request::SetSharing { on: true })).await;
        ok_call(app, |id| request(id, Request::SetAskFirst { on: false })).await;
        let (at, theirs) = (door.clone(), key.clone());
        let known = tokio::task::spawn_blocking(move || at.remember(&theirs, "Desk"));
        guard("the desk to be known", known).await.unwrap().unwrap();
        let joining = door.join(JoinRequest {
            key: key.clone(),
            name: "Desk".into(),
            address: "192.0.2.1".into(),
            workspace: None,
        });
        let answer = guard("the desk to join", joining.answer).await.unwrap();
        let JoinAnswer::Joined(line, _feed, _) = answer else {
            panic!("did not join");
        };
        let rights = openlab_core::CollabRights {
            view: true,
            edit: false,
            control: true,
        };
        let rights = Request::SetGuestRights {
            key,
            rights: rights.into(),
        };
        ok_call(app, |id| request(id, rights)).await;
        Self {
            line,
            _feed,
            door,
            asked: 0,
        }
    }

    fn does(&mut self, action: TransportAction) {
        self.asked += 1;
        let id = RequestId(self.asked);
        let now = self.door.clock().now_ms();
        let sent = (self.line).send(ClientMessage::Transport { id, action }, Some(now));
        assert!(sent.is_ok());
    }
}

/// A guest's config for [`Show::start_tuned`].
fn guests_welcome() -> openlab_engine::control::guests::GuestConfig {
    let clock = openlab_engine::control::ProbeClock::system();
    openlab_engine::control::guests::GuestConfig::new(clock)
}

fn sorted(mut told: Vec<String>) -> Vec<String> {
    told.sort();
    told
}

#[tokio::test]
async fn a_listener_is_told_when_everything_stops() {
    let midi = openlab_engine::control::midi::VirtualMidi::with(&["Keys"], &[]);
    let guests = guests_welcome();
    let mut ws = with_mark(lasting_workspace());
    ws.settings.midi_controls = openlab_core::MidiControls {
        musical: true,
        controls: vec![openlab_core::MidiControl {
            action: openlab_core::OscControlAction::PanicAll,
            command: openlab_core::MidiCommand::ProgramChange,
            byte1: openlab_core::ByteMatch::Is(9),
            byte2: openlab_core::ByteMatch::Any,
        }],
        ..Default::default()
    };
    let (show, mut app, mut remote) = with_a_remote_tuned(ws, |c| {
        c.midi = openlab_engine::control::midi::MidiConfig::Virtual(midi.clone());
        c.guests = Some(guests.clone());
    })
    .await;
    let mut guest = Joined::new(&show, &mut app, &guests).await;
    remote.command("/listen", vec![]).await;
    let starts = ["cue/start 1", "cue/start 2", "cue/start 3"];
    let stops = ["cue/stop 1", "cue/stop 2", "cue/stop 3"];
    let all = |s: &mut Vec<TransportAction>| {
        s.extend((1..=3).map(|n| TransportAction::Start {
            cue: id(n),
            audition: false,
        }));
    };
    let mut start = Vec::new();
    all(&mut start);
    let start = TransportAction::Batch { actions: start };

    app.transport(start.clone()).await;
    show.advance(1000);
    assert_eq!(remote.told_in_short(&mut app).await, starts);
    app.transport(TransportAction::PauseAll).await;
    show.advance(1000);
    assert_eq!(remote.told_in_short(&mut app).await, ["pauseAll"]);
    app.transport(TransportAction::ResumeAll).await;
    show.advance(1000);
    let mut told = remote.told_in_short(&mut app).await;
    assert_eq!(told.remove(0), "resumeAll");
    assert_eq!(sorted(told), starts);

    for how in [
        "Esc",
        "guest",
        "MIDI",
        "OSC",
        "stopAll",
        "hardStopAll",
        "resetAll",
    ] {
        step(how);
        match how {
            "Esc" => ok_call(&mut app, |id| ClientMessage::Panic { id }).await,
            "guest" => guest.does(TransportAction::Panic { over: None }),
            "MIDI" => assert!(midi.receive("Keys", &[0xC0, 9])),
            "OSC" => remote.send("/panic", vec![]).await,
            "stopAll" => app.transport(TransportAction::StopAll).await,
            "hardStopAll" => app.transport(TransportAction::HardStopAll).await,
            _ => app.transport(TransportAction::ResetAll).await,
        }
        let whole = match how {
            "stopAll" | "hardStopAll" | "resetAll" => how,
            _ => "panicAll",
        };
        // Told as it is done; the cues of a panic end once it has faded.
        let mut told = Vec::new();
        guard(how, async {
            while !told.iter().any(|t| t == whole) {
                told.extend(remote.told_in_short(&mut app).await);
            }
        })
        .await;
        assert_eq!(told[0], whole);
        if whole == "panicAll" {
            assert_eq!(told.len(), 1, "{told:?}");
        }
        show.advance(2000);
        told.extend(remote.told_in_short(&mut app).await);
        assert_eq!(sorted(told.split_off(1)), stops, "{how}");
        app.transport(start.clone()).await;
        show.advance(1000);
        assert_eq!(remote.told_in_short(&mut app).await, starts);
    }
    show.finish();
}

#[tokio::test]
async fn an_audition_is_told_as_one() {
    let (show, mut app, mut remote) = with_a_remote(with_mark(lasting_workspace())).await;
    remote.command("/listen", vec![]).await;
    let on = Request::SetAlwaysAudition { on: true };
    ok_call(&mut app, |id| request(id, on)).await;
    // What the app sends for GO while it is on.
    app.transport(TransportAction::Go {
        list: list_id(),
        audition: true,
    })
    .await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["auditionGo 1", "playhead 2"]);
    remote.send("/go", vec![]).await;
    remote.name_of(1).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 2", "playhead 3"]);
    show.finish();
}

#[tokio::test]
async fn listen_to_one_thing_and_ignore_it() {
    let guests = guests_welcome();
    let mut ws = with_mark(lasting_workspace());
    ws.cue_lists.push(second_list(vec![
        cue(21, CueKind::Memo),
        cue(22, CueKind::Memo),
    ]));
    let c = guests.clone();
    let (show, mut app, mut numbers) =
        with_a_remote_tuned(ws.clone(), |config| config.guests = Some(c)).await;
    let mut guest = Joined::new(&show, &mut app, &guests).await;
    let mut all = Osc::tcp(&show, &ws).await;
    numbers.command("/listen/playhead/number", vec![]).await;
    all.command("/listen", vec![]).await;
    let to = |n: u128| TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(n)),
    };

    app.transport(to(3)).await;
    assert_eq!(numbers.told(&mut app).await, ["playhead/number|3"]);
    app.transport(to(1)).await;
    app.transport(go()).await;
    show.advance(1000);
    let told = numbers.told(&mut app).await;
    assert_eq!(told, ["playhead/number|1", "playhead/number|2"]);
    numbers.command("/playhead/next", vec![]).await;
    show.advance(1000);
    assert_eq!(numbers.told(&mut app).await, ["playhead/number|3"]);
    guest.does(to(2));
    let mut told = Vec::new();
    guard("the guest's move", async {
        while told.is_empty() {
            told = numbers.told(&mut app).await;
        }
    })
    .await;
    assert_eq!(told, ["playhead/number|2"]);
    // An edit, and another list's playhead.
    app.command(rename(2, "Rain")).await;
    let aside = "/cue/Second/playhead/next";
    numbers.command(aside, vec![]).await;
    show.advance(1000);
    assert!(numbers.told(&mut app).await.is_empty());
    assert_eq!(
        all.told_in_short(&mut app).await,
        [
            "playhead 3",
            "playhead 1",
            "go 1",
            "playhead 2",
            "playhead 3",
            "playhead 2"
        ]
    );

    numbers.command("/ignore/playhead/number", vec![]).await;
    app.transport(to(3)).await;
    assert!(numbers.told(&mut app).await.is_empty());
    assert_eq!(all.told_in_short(&mut app).await, ["playhead 3"]);
    show.finish();
}

#[tokio::test]
async fn a_dead_listener_never_holds_a_go() {
    const STARTS: u128 = 500;
    let long = wav(&dc(16_000, 0.25));
    let children = (0..STARTS)
        .map(|n| cue(1000 + n, CueKind::Wait { duration: 600.0 }))
        .chain([audio(2, &long, 0)])
        .collect();
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: openlab_core::GroupMode::Timeline,
        children,
    };
    let mut ws = with_mark(workspace(vec![cue(1, group), cue(3, CueKind::Memo)]));
    ws.cue_lists[0].cues[1].notes = "x".repeat(60_000);
    let mut shows = Vec::new();
    for listens in [false, true] {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let osc = OscConfig {
            write_timeout: Duration::from_millis(200),
            stats_log_interval: Duration::from_millis(50),
            ..osc_on(sock.local_addr().unwrap().port())
        };
        let show = Show::start_with(&ws, Some(osc));
        let (mut app, _) = Ws::connect(&show).await;
        let mut good = Osc::tcp(&show, &ws).await;
        let mut dead = Osc::tcp(&show, &ws).await;
        if listens {
            good.command("/listen", vec![]).await;
            dead.command("/listen", vec![]).await;
            // One that is switched off: nobody reads what is sent to it from now on.
            let mut gone = Osc::udp(sock, &show, &ws);
            gone.command("/listen", vec![]).await;
        }
        show.advance(0);
        app.transport(go()).await;
        let mut peaks = vec![show.advance(BLOCK).peak];
        peaks.extend((0..20).map(|_| show.advance(BLOCK).peak));
        let running = show.engine_snapshot().await.cue_states.len();
        assert_eq!(running as u128, STARTS + 2, "the group and all in it");
        let told = good.told_in_short(&mut app).await;
        shows.push((peaks, runtime_of(&app)));
        if !listens {
            assert!(told.is_empty());
            show.finish();
            continue;
        }
        // Each event is five messages, and the last 100 of its 1000 are for a GO.
        assert_eq!(told[..2], ["go 1", "playhead 3"]);
        let starts = told[2..].iter().filter(|t| t.starts_with("cue/start"));
        assert_eq!(starts.count(), told.len() - 2, "{told:?}");
        assert!((179..=190).contains(&(told.len() - 1)), "{}", told.len());
        // A stop of everything still comes through.
        app.transport(TransportAction::HardStopAll).await;
        let told = good.told_in_short(&mut app).await;
        assert_eq!(told.first().map(String::as_str), Some("hardStopAll"));
        let left_out = |e: &LogEntry| e.message.contains("remotes that listen");
        guard("the log", async {
            while log_rows(&mut app, left_out).await.is_empty() {}
        })
        .await;
        // The one that never reads is cut once nothing more fits, and holds up nobody.
        guard("the dead remote to be cut", async {
            while show.server.osc_stats().unwrap().tcp_connections > 1 {
                for _ in 0..20 {
                    let Link::Tcp { stream, .. } = &dead.link else {
                        panic!("a TCP remote");
                    };
                    let ask = encode_message(&OscMessage {
                        addr: "/cue/3/notes".into(),
                        args: vec![],
                    });
                    if stream.try_write(&slip_encode(&ask.unwrap())).is_err() {
                        break;
                    }
                }
                good.name_of(3).await;
            }
        })
        .await;
        assert_eq!(log_rows(&mut app, left_out).await.len(), 1);
        show.finish();
    }
    // From the block after the GO on.
    let peaks = &shows[0].0;
    assert!(peaks[1..].iter().all(|&peak| peak > 0.2), "{peaks:?}");
    assert_eq!(shows[0], shows[1], "no cue later, no sound broken");
}

/// A remote without a passcode that has read nearly all it may be sent for now: a burst of starts
/// gives it whole events only, and the GO after it still comes, whole.
#[tokio::test]
async fn an_event_that_is_too_long_for_now_is_left_out_whole() {
    const STARTS: usize = 120;
    let children = (0..STARTS as u128)
        .map(|n| {
            let mut child = cue(1000 + n, CueKind::Wait { duration: 600.0 });
            child.name = "n".repeat(1000);
            child
        })
        .collect();
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: openlab_core::GroupMode::Timeline,
        children,
    };
    let mut ws = with_mark(workspace(vec![
        cue(1, group),
        cue(2, CueKind::Wait { duration: 600.0 }),
        cue(3, CueKind::Memo),
    ]));
    ws.cue_lists[0].cues[2].notes = "x".repeat(60_000);
    let (show, mut app, mut remote) = with_a_remote(ws).await;
    for _ in 0..4 {
        remote.ask("/cue/3/notes", vec![]).await;
    }
    remote.command("/listen", vec![]).await;
    app.transport(go()).await;
    show.advance(1000);
    app.transport(go()).await;
    show.advance(1000);
    let told = remote.told(&mut app).await;
    let forms = |event: &str| {
        ["", "/number", "/name", "/uniqueID", "/type"].map(|part| {
            let form = format!("{event}{part}|");
            told.iter().filter(|t| t.starts_with(&form)).count()
        })
    };
    assert_eq!(forms("go"), [2; 5], "both GOs, whole");
    let starts = forms("cue/start");
    assert_eq!(starts, [starts[0]; 5], "all of a start or nothing");
    assert!(starts[0] < STARTS, "{starts:?}");
    let stats = show.server.osc_stats().unwrap();
    assert!(stats.events_left_out >= 5 * (STARTS - starts[0]) as u64);
    assert_eq!(stats.events_left_out % 5, 0);
    assert_eq!(stats.osc.updates_dropped, 0);
    show.finish();
}

#[tokio::test]
async fn listening_needs_view_and_ends_with_the_show() {
    let mut ws = with_passcodes(with_mark(lasting_workspace()));
    ws.settings.osc_access.no_passcode = crate::common::rights(false, false, false);
    let (show, mut app, mut remote) = with_a_remote(ws.clone()).await;
    let refused = remote.ask("/listen", vec![]).await;
    assert_eq!(refused["status"], "denied");
    joins(&mut remote, "3333").await;
    app.transport(go()).await;
    show.advance(1000);
    assert!(remote.told(&mut app).await.is_empty(), "it was refused");
    remote.command("/listen", vec![]).await;
    app.transport(go()).await;
    show.advance(1000);
    let told = remote.told_in_short(&mut app).await;
    assert_eq!(told, ["go 2", "playhead 3"]);

    // Its passcode is taken away. Another remote reads how far the news has come.
    let gone = Command::RemoveOscPasscode {
        passcode: "3333".into(),
    };
    assert!(matches!(app.command(gone).await, Outcome::Ok(_)));
    let mut other = Osc::tcp(&show, &ws).await;
    guard("the table to be known", async {
        while other.ask("/connect", vec![text("3333")]).await["data"] != "badpass" {}
    })
    .await;
    joins(&mut other, "4444").await;
    app.transport(go()).await;
    show.advance(1000);
    other.told(&mut app).await;
    // Neither an event nor an error came before this answer.
    remote.send("/version", vec![]).await;
    assert_eq!(remote.recv().await.addr, "/reply/version");

    // The show is closed while cues play.
    other.command("/listen", vec![]).await;
    let mut desk = App::connect(&show).await;
    let close = ClientMessage::Close {
        id: RequestId(1),
        doc: Some(DocId(0)),
        discard_changes: true,
    };
    assert!(matches!(desk.call(1, close).await, Outcome::Ok(_)));
    let new = request(RequestId(2), Request::New {});
    assert!(matches!(desk.call(2, new).await, Outcome::Ok(_)));
    let id = RequestId(3);
    assert!(matches!(
        desk.call(3, ClientMessage::Panic { id }).await,
        Outcome::Ok(_)
    ));
    guard("the closed show to be gone", async {
        while other.ask("/cue/1/name", vec![]).await["status"] == "ok" {}
    })
    .await;
    let told = std::mem::take(&mut other.events);
    assert!(told.iter().all(|t| t.starts_with("cue/stop")), "{told:?}");
    show.finish();
}

#[tokio::test]
async fn a_listener_that_calls_back_does_not_run_away() {
    const ROUNDS: usize = 150;
    let mut ws = with_mark(lasting_workspace());
    for n in [11, 12] {
        ws.cue_lists[0].cues.push(cue(n, CueKind::Memo));
    }
    let (show, mut app, mut script) = with_a_remote(ws).await;
    for what in [
        "/listen/go/number",
        "/listen/cue/start/number",
        "/listen/panicAll",
    ] {
        script.command(what, vec![]).await;
    }
    app.transport(go()).await;
    // Each start is answered by a start of the other cue, for ever.
    let (mut starts, mut panicked, mut after) = (0, false, 0);
    guard("the panic to end it", async {
        loop {
            for event in std::mem::take(&mut script.events) {
                match event.as_str() {
                    "panicAll" => panicked = true,
                    "go/number|1" | "cue/start/number|12" if !panicked => {
                        script.send("/cue/11/start", vec![]).await;
                    }
                    "cue/start/number|11" if !panicked => {
                        script.send("/cue/12/start", vec![]).await;
                    }
                    _ => after += 1,
                }
                starts += 1;
            }
            if starts == ROUNDS {
                // What it asked for is a message as any other, and the show plays on.
                assert!(show.advance(BLOCK * 4).peak > 0.2);
                app.transport(TransportAction::Panic { over: None }).await;
            }
            if panicked {
                break;
            }
            script.recv().await;
        }
    })
    .await;
    // At most the start under way as the panic came is still told of; then it is quiet.
    show.advance(2000);
    let left = script.told(&mut app).await;
    assert!(left.len() + after <= 1, "{left:?}");
    assert!(runs(&show).await.is_empty());
    show.finish();
}

/// Over the wire: undoing the add of a cue that is playing is performed (as QLab 5 does) and
/// stops the cue as a delete does.
#[tokio::test]
async fn an_undo_that_removes_a_playing_cue_stops_it_over_the_websocket() {
    let ws = session_workspace();
    let show = Show::start(&ws, None);
    let (mut c, _) = Ws::connect(&show).await;
    let long = wav(&dc(16000, 0.5));
    let add = Command::AddCue {
        at: Position {
            list: list_id(),
            parent: None,
            index: 3,
        },
        cue: audio(4, &long, 0),
        auto_number: false,
    };
    assert!(matches!(c.command(add).await, Outcome::Ok(_)));
    show.advance(0);
    c.transport(TransportAction::Start {
        cue: id(4),
        audition: false,
    })
    .await;
    assert!(show.advance(1000).peak > 0.2);
    c.wait("cue 4 running", |c| {
        c.state(4) == Some(WireCueState::Running)
    })
    .await;
    let revision = c.revision;

    c.undo().await;
    assert_eq!(c.revision, revision + 1);
    show.advance(1000);
    c.wait("cue 4 idle", |c| c.state(4).is_none()).await;
    assert!(show.advance(1000).peak == 0.0, "cue 4 stopped");
    let engine = show.engine_snapshot().await;
    assert!(engine.workspace.find_cue(id(4)).is_none());
    assert_consistent(&mut c, &engine).await;
    show.finish();
}

#[tokio::test]
async fn a_full_show_session_over_osc() {
    let ws = session_workspace();
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let show = Show::start(&ws, Some(sock.local_addr().unwrap().port()));
    let mut osc = Osc::udp(sock, &show, &ws);
    osc.subscribe().await;
    assert_eq!(osc.name_of(1).await, "cue 1");

    // An edit: the engine has it, a read returns it, and an update said so.
    osc.command("/cue/3/name", vec![text("Interval")]).await;
    osc.wait("an update for cue 3", |o| o.updated(3)).await;
    assert_eq!(osc.name_of(3).await, "Interval");
    let engine = show.engine_snapshot().await;
    assert_eq!(engine.workspace.cue_lists[0].cues[2].name, "Interval");
    // An edit the engine refuses (a negative pre-wait) is answered and changes nothing.
    let v = osc.ask("/cue/1/preWait", vec![OscType::Float(-1.0)]).await;
    assert_eq!(v["status"], "error");

    // GO: cue 1 plays and ends, the playhead moves on.
    show.advance(0);
    osc.command("/go", vec![]).await;
    let out = show.advance(1000);
    assert!(out.peak > 0.2);
    assert_eq!(
        show.engine_snapshot().await.cue_states[0].state,
        WireCueState::Running
    );
    osc.wait("the playhead on cue 2", |o| o.playhead_on(2))
        .await;
    show.advance(4000);
    assert!(show.advance(256).peak == 0.0);
    assert!(show.engine_snapshot().await.cue_states.is_empty());
    assert!(osc.updated(1));

    // Start by number, pause, resume, panic.
    osc.command("/cue/2/start", vec![]).await;
    assert!(show.advance(2000).peak > 0.2);
    osc.command("/pause", vec![]).await;
    show.advance(256);
    assert!(show.advance(1000).peak == 0.0, "paused");
    assert_eq!(
        show.engine_snapshot().await.cue_states[0].state,
        WireCueState::Paused
    );
    osc.command("/resume", vec![]).await;
    assert!(show.advance(1000).peak > 0.2);
    osc.command("/panic", vec![]).await;
    show.advance(2000);
    assert!(show.advance(256).peak == 0.0);
    assert!(show.engine_snapshot().await.cue_states.is_empty());
    osc.wait("an update for cue 2", |o| o.updated(2)).await;
    show.finish();
}

#[tokio::test]
async fn websocket_and_osc_clients_see_one_consistent_show() {
    let ws = session_workspace();
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let show = Show::start(&ws, Some(sock.local_addr().unwrap().port()));
    let (mut a, _) = Ws::connect(&show).await;
    let mut udp = Osc::udp(sock, &show, &ws);
    let mut tcp = Osc::tcp(&show, &ws).await;
    udp.subscribe().await;
    tcp.subscribe().await;

    // A WebSocket edit reaches both OSC peers.
    assert!(matches!(
        a.command(rename(3, "From the desk")).await,
        Outcome::Ok(_)
    ));
    for osc in [&mut udp, &mut tcp] {
        osc.wait("an update for cue 3", |o| o.updated(3)).await;
        assert_eq!(osc.name_of(3).await, "From the desk");
    }

    // An OSC edit reaches the WebSocket client as an ordinary model_changed.
    tcp.command("/cue/2/name", vec![text("From OSC")]).await;
    let revision = a.revision;
    a.wait("the OSC edit", |a| a.revision > revision).await;
    let (upserts, _) = a.changed.last().unwrap();
    assert!(
        upserts
            .iter()
            .any(|u| matches!(u, Upsert::Cue { cue, .. } if cue.name == "From OSC"))
    );

    // GO from OSC: the WebSocket client sees the cue run and the playhead move, and a client
    // that joins now is told the same in its welcome.
    show.advance(0);
    udp.command("/go", vec![]).await;
    show.advance(1000);
    a.wait("cue 1 running", |a| {
        a.state(1) == Some(WireCueState::Running)
    })
    .await;
    a.wait("the playhead on cue 2", |a| a.playhead == Some(id(2)))
        .await;
    let (mut b, welcome) = Ws::connect(&show).await;
    assert_eq!(b.states, a.states);
    assert_eq!(b.playhead, a.playhead);
    assert_eq!(welcome.workspace.cue_lists[0].cues[1].name, "From OSC");
    for osc in [&mut udp, &mut tcp] {
        osc.wait("the playhead", |o| o.playhead_on(2)).await;
    }

    // GO from a WebSocket client starts cue 2 (cue 1 may still be running: its clip is 3,000
    // frames); both clients agree it is running.
    a.transport(go()).await;
    show.advance(1000);
    for ws in [&mut a, &mut b] {
        ws.wait("cue 2 running", |c| {
            c.state(2) == Some(WireCueState::Running)
        })
        .await;
    }
    // Pause from OSC, resume from the second client, panic from the first.
    tcp.command("/pause", vec![]).await;
    show.advance(256);
    for ws in [&mut a, &mut b] {
        ws.wait("cue 2 paused", |c| c.state(2) == Some(WireCueState::Paused))
            .await;
    }
    assert!(show.advance(1000).peak == 0.0);
    b.transport(TransportAction::ResumeAll).await;
    assert!(show.advance(1000).peak > 0.2);
    a.transport(TransportAction::PANIC).await;
    show.advance(2000);
    for ws in [&mut a, &mut b] {
        ws.wait("everything idle", |c| c.states.is_empty()).await;
    }
    assert!(show.advance(256).peak == 0.0);

    // Final state: equal everywhere.
    let engine = show.engine_snapshot().await;
    assert_consistent(&mut a, &engine).await;
    assert_consistent(&mut b, &engine).await;
    for osc in [&mut udp, &mut tcp] {
        for (n, cue) in engine.workspace.cue_lists[0].cues.iter().enumerate() {
            assert_eq!(osc.name_of(n as u128 + 1).await, cue.name);
        }
        assert!(osc.updated(2));
    }
    show.finish();
}

// ---------------------------------------------------------------------------------------------
// The engine binary on its virtual device (QA-01): no audio hardware, the real process and socket

/// A virtual-device engine (`openlab-engine --virtual-device <mode>`) with a fresh
/// application-support folder, once it listens: the process, the folder, its port and token.
fn spawn_virtual(mode: &str) -> (Engine, tempfile::TempDir, u16, String) {
    spawn_virtual_with(mode, &[])
}

/// [`spawn_virtual`] with more options.
pub(crate) fn spawn_virtual_with(
    mode: &str,
    more: &[&str],
) -> (Engine, tempfile::TempDir, u16, String) {
    let support = tempfile::tempdir().unwrap();
    let mut engine = Engine::spawn(
        std::process::Command::new(ENGINE)
            .args(["--virtual-device", mode, "--watch-stdin"])
            .args(more)
            .args(["--app-support".as_ref(), support.path().as_os_str()]),
    );
    assert!(engine.wait_for("listening on"), "{:?}", engine.seen);
    let file = openlab_engine::persist::AppDirs::new(support.path()).engine_file_path();
    let info = openlab_engine::host::engine_file::read(&file).expect("engine.json");
    (engine, support, info.port, info.token)
}

/// Ends a spawned engine as its parent going away does (stdin closes); it must exit cleanly.
pub(crate) fn end(mut engine: Engine) {
    drop(engine.child.stdin.take());
    let status = engine.exit_status();
    assert!(status.success(), "{status}: {:?}", engine.seen);
}

/// How many pipes a program started as an engine is has open: it lists its files itself.
#[cfg(unix)]
fn pipes_open_in_an_engine() -> usize {
    let list = ["-c", "ls -l /dev/fd/ >&2"];
    let mut child = Engine::spawn(std::process::Command::new("sh").args(list));
    child.exit_status();
    let pipe = |l: &&String| l.starts_with('p') || l.contains("pipe:[");
    child.seen.iter().filter(pipe).count()
}

/// Engines started at once hold no pipe of each other: one that holds another's stdin open keeps
/// it running after [`end`] closed it. (Without the engine's own `spawn`, a few in a thousand do.)
#[cfg(unix)]
#[test]
fn engines_started_at_once_never_inherit_each_others_pipes() {
    // Its own, and those this process was itself started with (cargo's).
    let alone = pipes_open_in_an_engine();
    assert!(alone >= 2, "{alone}: not even its stdin and stderr");
    let threads: Vec<_> = (0..8)
        .map(|_| thread::spawn(|| (0..100).map(|_| pipes_open_in_an_engine()).max()))
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), Some(alone), "an engine inherited a pipe");
    }
}

pub(crate) fn request(id: RequestId, request: Request) -> ClientMessage {
    ClientMessage::Request { id, request }
}

pub(crate) fn advance_by(frames: u64) -> impl FnOnce(RequestId) -> ClientMessage {
    move |id| request(id, Request::Advance { frames })
}

/// The virtual device's rate.
pub(crate) const VRATE: u64 = 48_000;

/// Three audio cues on 2 s files, saved to `dir`.
pub(crate) fn three_cue_show(dir: &std::path::Path) -> std::path::PathBuf {
    let files: Vec<_> = (0..3).map(|_| wav(&dc(16_000, 0.25))).collect();
    let ws = workspace(vec![
        audio(1, &files[0], 0),
        audio(2, &files[1], 1),
        audio(3, &files[2], 0),
    ]);
    let path = dir.join("Three cues.openlab");
    std::fs::write(&path, openlab_core::save_show(&ws).unwrap()).unwrap();
    path
}

/// Opens `show` on the app connection; the doc it opened as.
pub(crate) async fn open_show(app: &mut App, id: u64, show: &std::path::Path) -> DocId {
    let opened = app
        .call(
            id,
            request(
                RequestId(id),
                Request::Open {
                    path: show.to_string_lossy().into_owned(),
                    recovery: None,
                    standby: None,
                },
            ),
        )
        .await;
    match opened {
        Outcome::Ok(ok) => match ok.data {
            Some(ResultData::Opened { doc }) => doc,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// The progress `elapsed` of cue `n`, as last reported.
pub(crate) fn elapsed(ws: &Ws, n: u128) -> Option<f64> {
    ws.progress.iter().find(|p| p.0 == id(n)).map(|p| p.1)
}

pub(crate) async fn ok_call(ws: &mut Ws, make: impl FnOnce(RequestId) -> ClientMessage) {
    let o = ws.call(make).await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
}

/// What a session told its two connections: results, and every other message, apart (the two
/// kinds may pass each other on a connection).
#[derive(Debug, PartialEq)]
struct Told {
    app_results: Vec<ServerMessage>,
    results: Vec<ServerMessage>,
    broadcasts: Vec<ServerMessage>,
}

fn split(seen: &[ServerMessage]) -> (Vec<ServerMessage>, Vec<ServerMessage>) {
    seen.iter()
        .cloned()
        .partition(|m| matches!(m, ServerMessage::Result { .. }))
}

/// One scripted session against a stepped engine: open the show, GO, let time pass, panic.
async fn stepped_session(show: &std::path::Path) -> Told {
    let (engine, _support, port, token) = spawn_virtual("stepped");
    let (mut app, open) = App::connect_to(port, &token).await;
    assert_eq!(open, 0, "the engine starts with no workspace open");
    let doc = open_show(&mut app, 1, show).await;
    // The media probes answer before device time moves: the doc is fully known after this.
    let settled = app.call(2, advance_by(0)(RequestId(2))).await;
    assert!(matches!(settled, Outcome::Ok(_)), "{settled:?}");

    let (mut ws, snapshot) = Ws::connect_to(port, &token, doc).await;
    assert!(snapshot.cue_states.is_empty(), "{:?}", snapshot.cue_states);
    assert_eq!(ws.playhead, Some(id(1)));
    // Ids from 100 on this connection, so the two connections' ids never meet.
    ws.next_id = 100;

    ws.transport(go()).await;
    // A tenth of a second: cue 1 runs, the playhead is on cue 2. (A result may pass the
    // broadcasts queued before it, so these read on until what the advance made is in.)
    ok_call(&mut ws, advance_by(VRATE / 10)).await;
    // Progress is sent at most 30 times a second of device time: the last one of this tenth
    // is at least a fifteenth of a second in.
    ws.wait("cue 1 running with progress", |c| {
        c.state(1) == Some(WireCueState::Running) && elapsed(c, 1).is_some_and(|e| e >= 0.066)
    })
    .await;
    assert_eq!(ws.playhead, Some(id(2)));
    let first = elapsed(&ws, 1).unwrap_or_default();
    assert!(first <= 0.1, "{first}");
    ok_call(&mut ws, advance_by(VRATE / 10)).await;
    ws.wait("progress a tenth later", |c| {
        elapsed(c, 1).is_some_and(|e| e >= first + 0.066)
    })
    .await;
    let second = elapsed(&ws, 1).unwrap_or_default();
    assert!(second <= 0.2, "{first} then {second}");
    assert_eq!(ws.state(1), Some(WireCueState::Running));

    ws.transport(TransportAction::PANIC).await;
    // Past the show's 0.1 s panic fade.
    ok_call(&mut ws, advance_by(VRATE / 5)).await;
    ws.wait("cue 1 idle after the panic", |c| c.state(1).is_none())
        .await;
    assert_eq!(ws.playhead, Some(id(2)), "the panic left the playhead");
    // A barrier: a command's result follows its model_changed, so every broadcast before it
    // has been read by now.
    let o = ws.command(rename(3, "barrier")).await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    assert_eq!(ws.playhead, Some(id(2)), "the panic left the playhead");
    let o = app.call(3, advance_by(0)(RequestId(3))).await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    // The debug engine counts allocations on its audio thread and logs them as errors.
    for m in ws.seen.iter().chain(&app.seen) {
        if let ServerMessage::LogEntry { entry, .. } = m {
            assert_ne!(entry.level, LogLevel::Error, "{entry:?}");
        }
    }
    end(engine);
    let (results, mut broadcasts) = split(&ws.seen);
    // Up to the barrier's model_changed: what the edit sends after it (`document`) may come
    // before or after its result.
    let barrier = broadcasts
        .iter()
        .position(|m| matches!(m, ServerMessage::ModelChanged { .. }))
        .expect("the barrier's model_changed");
    broadcasts.truncate(barrier + 1);
    Told {
        app_results: split(&app.seen).0,
        results,
        broadcasts,
    }
}

/// QA-01 (#132): the real engine binary on its stepped virtual device, over its real socket.
/// A show of three audio cues opens; GO starts cue 1 and moves the playhead to cue 2; progress
/// counts device time, which moves only on `advance`; a panic followed by time past its fade
/// leaves cue 1 idle and the playhead where it was. The same script twice tells the
/// connections exactly the same things.
#[tokio::test]
async fn the_engine_on_its_stepped_virtual_device_plays_a_show_the_same_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let show = three_cue_show(dir.path());
    let once = stepped_session(&show).await;
    let again = stepped_session(&show).await;
    assert!(once.broadcasts.len() > 5, "{:?}", once.broadcasts);
    assert_eq!(once, again);
}

fn device_names(o: Outcome) -> Vec<(String, u32)> {
    match o {
        Outcome::Ok(ok) => match ok.data {
            Some(ResultData::Devices { devices, .. }) => devices
                .into_iter()
                .map(|d| (d.name, d.output_channels))
                .collect(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// The device faults a test can ask a virtual engine for: `lose_device` takes the device away
/// (the running cue breaks with `device_lost`, the device list empties), `restore_device`
/// brings it back and the engine reopens it once a list read sees it.
#[tokio::test]
async fn a_stepped_engine_loses_and_gets_back_its_virtual_device_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let show = three_cue_show(dir.path());
    let (engine, _support, port, token) = spawn_virtual("stepped");
    let (mut app, _) = App::connect_to(port, &token).await;
    let doc = open_show(&mut app, 1, &show).await;
    let (mut ws, _) = Ws::connect_to(port, &token, doc).await;
    ws.next_id = 100;
    let virtual_output = [("openLab Virtual Output".to_owned(), 2)];
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(listed, virtual_output);

    ws.transport(go()).await;
    ok_call(&mut ws, advance_by(VRATE / 10)).await;
    ws.wait("cue 1 running", |c| {
        c.state(1) == Some(WireCueState::Running)
    })
    .await;

    ok_call(&mut ws, |id| {
        request(id, Request::LoseDevice { device: None })
    })
    .await;
    // The loss is handled before the answer: the cue that played on the device shows paused
    // for the lost device (QLab 5).
    ws.wait("cue 1 paused", |c| c.state(1) == Some(WireCueState::Paused))
        .await;
    assert!(ws.seen.iter().any(|m| matches!(
        m,
        ServerMessage::Runtime { changes, .. } if changes.iter().any(|c| matches!(
            c,
            RuntimeChange::CueState {
                state: WireCueState::Paused,
                reason: Some(WireBrokenReason::DeviceLost),
                ..
            }
        ))
    )));
    // Time passes with the device gone: the list read finds it missing.
    ok_call(&mut ws, advance_by(VRATE)).await;
    assert!(device_names(ws.call(|id| request(id, Request::ListDevices)).await).is_empty());

    ok_call(&mut ws, |id| {
        request(id, Request::RestoreDevice { device: None })
    })
    .await;
    // The next list read sees it back and the stream is reopened at once.
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(listed, virtual_output);
    // Playing again: GO starts the next cue and it runs.
    ws.transport(go()).await;
    ok_call(&mut ws, advance_by(VRATE / 10)).await;
    ws.wait("cue 2 running", |c| {
        c.state(2) == Some(WireCueState::Running)
    })
    .await;
    end(engine);
}

/// The engine starts with no output device (its virtual device unplugged): it listens, opens a
/// show, and the show's audio cues are broken (their patch has no device) so GO plays none of
/// them. Plugged in, the device opens as the main output without a restart and GO plays.
#[tokio::test]
async fn an_engine_with_no_output_device_starts_and_plays_once_one_is_plugged_in() {
    let dir = tempfile::tempdir().unwrap();
    let show = three_cue_show(dir.path());
    let (engine, _support, port, token) = spawn_virtual_with("stepped", &["--virtual-unplugged"]);
    assert!(
        engine
            .seen
            .iter()
            .any(|l| l.contains("no audio output device")),
        "{:?}",
        engine.seen
    );
    let (mut app, _) = App::connect_to(port, &token).await;
    let doc = open_show(&mut app, 1, &show).await;
    let (mut ws, _) = Ws::connect_to(port, &token, doc).await;
    ws.next_id = 100;
    assert!(device_names(ws.call(|id| request(id, Request::ListDevices)).await).is_empty());
    ws.wait("cue 1 broken", |c| c.state(1) == Some(WireCueState::Broken))
        .await;
    ws.transport(go()).await;
    ok_call(&mut ws, advance_by(VRATE / 10)).await;
    assert_eq!(ws.state(1), Some(WireCueState::Broken));
    // GO on a broken cue plays nothing and moves the playhead on.
    assert_eq!(ws.playhead, Some(id(2)));

    ok_call(&mut ws, |id| {
        request(id, Request::RestoreDevice { device: None })
    })
    .await;
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(listed, [("openLab Virtual Output".to_owned(), 2)]);
    // Idle: no state of its own any more.
    ws.wait("cue 1 playable", |c| c.state(1).is_none()).await;
    ws.transport(go()).await;
    ok_call(&mut ws, advance_by(VRATE / 10)).await;
    ws.wait("cue 2 running", |c| {
        c.state(2) == Some(WireCueState::Running)
    })
    .await;
    end(engine);
}

/// The loudest `peaks` each patch's device outputs reported in `seen`, by patch.
fn patch_peaks(seen: &[ServerMessage]) -> HashMap<openlab_core::PatchId, f32> {
    let mut loudest = HashMap::new();
    for m in seen {
        if let ServerMessage::Meters { outputs, .. } = m {
            for o in outputs {
                let peak = o.peaks.iter().copied().fold(0.0f32, f32::max);
                let kept = loudest.entry(o.patch).or_insert(0.0f32);
                *kept = kept.max(peak);
            }
        }
    }
    loudest
}

/// AUD-02 on the engine binary's two virtual devices: the second is listed once plugged in, a
/// patch mapped to it plays its cue there and not on the first (a second patch on the first
/// device meters silence), and unplugging the second stops that cue while the first plays on.
#[tokio::test]
async fn a_patch_mapped_to_the_second_virtual_device_is_heard_there_and_not_on_the_first() {
    let dir = tempfile::tempdir().unwrap();
    // Long enough to be playing when its device is unplugged.
    let mut ws = workspace(vec![audio(1, &wav(&dc(8_000 * 30, 0.25)), 0)]);
    let mut other = ws.patches[0].clone();
    other.id = openlab_core::PatchId(uuid::Uuid::from_u128(902));
    other.name = "Other".into();
    ws.patches.push(other.clone());
    let main = ws.patches[0].id;
    let show = dir.path().join("Two devices.openlab");
    std::fs::write(&show, openlab_core::save_show(&ws).unwrap()).unwrap();

    let (engine, _support, port, token) = spawn_virtual("stepped");
    let (mut app, _) = App::connect_to(port, &token).await;
    let doc = open_show(&mut app, 1, &show).await;
    let (mut ws, _) = Ws::connect_to(port, &token, doc).await;
    ws.next_id = 100;
    let first = ("openLab Virtual Output".to_owned(), 2);
    let second = ("openLab Virtual Output 2".to_owned(), 2);
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(
        listed,
        std::slice::from_ref(&first),
        "the second is not plugged in yet"
    );

    let plug = |id| {
        request(
            id,
            Request::RestoreDevice {
                device: Some("openlab:virtual-2".into()),
            },
        )
    };
    ok_call(&mut ws, plug).await;
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(listed, [first, second.clone()]);

    let to_second = move |id| {
        request(
            id,
            Request::SetPatchMapping {
                patch: main,
                mapping: Some(openlab_core::PatchMapping {
                    device: second.0.clone(),
                    channels: vec![0, 1],
                    system: false,
                }),
            },
        )
    };
    ok_call(&mut ws, to_second).await;
    // Mapped to it, the second device opens.
    ok_call(&mut ws, advance_by(VRATE / 2)).await;

    ws.transport(go()).await;
    let before = ws.seen.len();
    ok_call(&mut ws, advance_by(VRATE / 2)).await;
    ws.wait("cue 1 running", |c| {
        c.state(1) == Some(WireCueState::Running)
    })
    .await;
    // The meters of that half second have come before the advance's answer.
    let heard = patch_peaks(&ws.seen[before..]);
    assert!(heard.get(&main).copied().unwrap_or(0.0) > 0.2, "{heard:?}");
    assert_eq!(heard.get(&other.id).copied(), Some(0.0), "{heard:?}");

    let unplug = |id| {
        request(
            id,
            Request::LoseDevice {
                device: Some("openlab:virtual-2".into()),
            },
        )
    };
    ok_call(&mut ws, unplug).await;
    ws.wait("cue 1 paused for the lost device", |c| {
        c.state(1) == Some(WireCueState::Paused)
    })
    .await;
    // The first device plays on: time moves although the stopped voice's stream is not read.
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(listed, [("openLab Virtual Output".to_owned(), 2)]);
    // Plugged back in, it opens again and the cue keeps its mark until the operator acts.
    ok_call(&mut ws, plug).await;
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    assert_eq!(ws.state(1), Some(WireCueState::Paused));
    let listed = device_names(ws.call(|id| request(id, Request::ListDevices)).await);
    assert_eq!(listed.len(), 2, "{listed:?}");

    let unknown = ws
        .call(|id| {
            request(
                id,
                Request::LoseDevice {
                    device: Some("openlab:virtual-3".into()),
                },
            )
        })
        .await;
    assert!(
        matches!(&unknown, Outcome::Error(e) if e.code == ErrorCode::NotFound),
        "{unknown:?}"
    );
    end(engine);
}

/// TRG-04 as an app test drives it: a list follows LTC that `input_ltc` plays on a channel of
/// a virtual input, moving on with each `advance`, and its cue starts on its frame; with the
/// channel back on its steady level the list waits and says the input is unreadable.
#[tokio::test]
async fn a_list_follows_ltc_fed_to_a_virtual_input_and_fires_its_cue() {
    use openlab_core::protocol::{
        InputLtcCode, TimecodeInputProblem, TimecodeInputState, TimecodeInputStatus,
    };
    use openlab_core::{
        InputDevice, InputPatch, InputPatchId, TimecodeFormat, TimecodeKind, TimecodeRate,
        TimecodeSync, TimecodeTrigger, TriggerTimeFormat,
    };
    const INPUT: &str = "LTC In";
    let dir = tempfile::tempdir().unwrap();
    let mut wait = cue(1, CueKind::Wait { duration: 30.0 });
    wait.triggers.timecode = TimecodeTrigger {
        enabled: true,
        format: TriggerTimeFormat::Timecode,
        hours: 1,
        minutes: 0,
        seconds: 1,
        fraction: 0,
    };
    let mut ws = workspace(vec![wait]);
    let patch = InputPatchId(uuid::Uuid::from_u128(0x1A01));
    ws.input_patches = vec![InputPatch {
        id: patch,
        name: "Timecode".into(),
        device: InputDevice::Named { name: INPUT.into() },
    }];
    ws.cue_lists[0].timecode = TimecodeSync {
        sync: true,
        kind: TimecodeKind::Ltc,
        format: TimecodeFormat::Fps30Nd,
        input_patch: Some(patch),
        channel: 2,
        ..TimecodeSync::default()
    };
    let show = dir.path().join("Timecode.openlab");
    std::fs::write(&show, openlab_core::save_show(&ws).unwrap()).unwrap();

    let (engine, _support, port, token) = spawn_virtual("stepped");
    let (mut app, _) = App::connect_to(port, &token).await;
    let plug = Request::InputPlug {
        name: INPUT.into(),
        channels: 2,
    };
    let o = app.call(1, request(RequestId(1), plug)).await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    let doc = open_show(&mut app, 2, &show).await;
    let (mut ws, _) = Ws::connect_to(port, &token, doc).await;
    ws.next_id = 100;
    let rate = TimecodeRate::Fps30Nd;
    let ltc = move |code| {
        move |id| {
            request(
                id,
                Request::InputLtc {
                    name: INPUT.into(),
                    channel: 2,
                    code,
                },
            )
        }
    };
    let code = Some(InputLtcCode {
        rate,
        start_frame: rate.parse("1:00:00:00").unwrap(),
        level: 0.5,
    });
    ok_call(&mut ws, ltc(code)).await;
    ok_call(&mut ws, advance_by(VRATE / 2)).await;
    assert_ne!(
        ws.state(1),
        Some(WireCueState::Running),
        "not at its frame yet"
    );
    ok_call(&mut ws, advance_by(VRATE)).await;
    ws.wait("cue 1 started by the code", |c| {
        c.state(1) == Some(WireCueState::Running)
    })
    .await;
    let statuses = |seen: &[ServerMessage]| -> Vec<TimecodeInputStatus> {
        (seen.iter())
            .filter_map(|m| match m {
                ServerMessage::Runtime { changes, .. } => Some(changes.clone()),
                _ => None,
            })
            .flatten()
            .filter_map(|c| match c {
                RuntimeChange::TimecodeInput(s) => Some(s),
                _ => None,
            })
            .collect()
    };
    let last = statuses(&ws.seen).pop().unwrap();
    assert_eq!(last.state, TimecodeInputState::Running, "{last:?}");
    // The frame is where the code is: 1:00:01:15 after 1.5 s, at most a status period behind.
    let frame = last.frame.unwrap();
    let want = rate.parse("1:00:01:15").unwrap();
    assert!(frame <= want && frame + 4 >= want, "{frame} {want}");

    let before = ws.seen.len();
    ok_call(&mut ws, ltc(None)).await;
    ok_call(&mut ws, advance_by(VRATE * 2)).await;
    let last = statuses(&ws.seen[before..]).pop().unwrap();
    assert_eq!(
        (last.state, last.problem),
        (
            TimecodeInputState::Waiting,
            Some(TimecodeInputProblem::Unreadable)
        ),
        "{last:?}"
    );

    let unknown = ws
        .call(|id| {
            request(
                id,
                Request::InputLtc {
                    name: INPUT.into(),
                    channel: 3,
                    code: None,
                },
            )
        })
        .await;
    assert!(
        matches!(&unknown, Outcome::Error(e) if e.code == ErrorCode::NotFound),
        "{unknown:?}"
    );
    end(engine);
}

/// A realtime virtual engine plays on its own: `advance` is refused.
#[tokio::test]
async fn a_realtime_virtual_engine_refuses_advance() {
    let (engine, _support, port, token) = spawn_virtual("realtime");
    let (mut app, _) = App::connect_to(port, &token).await;
    match app.call(1, advance_by(1)(RequestId(1))).await {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::Unsupported, "{e:?}"),
        other => panic!("{other:?}"),
    }
    end(engine);
}

// ---------------------------------------------------------------------------------------------
// GO on a group after a mode change (#496): the app's own messages to the real engine

/// Sends `message` (a client message as JSON, without its `id`) as the app builds it.
async fn app_message(ws: &mut Ws, mut message: Value) -> Outcome {
    ws.call(|id| {
        message["id"] = Value::from(id.0);
        openlab_core::protocol::decode_client(&message.to_string()).unwrap()
    })
    .await
}

fn uuid(n: u128) -> String {
    id(n).0.to_string()
}

async fn app_ok(ws: &mut Ws, message: Value) {
    let o = app_message(ws, message).await;
    assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
}

/// A new cue as the app makes it (`NewCueKind.cueJSON`), with `kind`.
fn app_cue(n: u128, kind: Value) -> Value {
    serde_json::json!({
        "id": uuid(n), "number": null, "name": "", "notes": "", "color": "none",
        "flagged": false, "armed": true, "pre_wait": 0.0, "post_wait": 0.0,
        "continue_mode": "do_not_continue", "triggers": {"hotkey": null, "osc": null},
        "second_trigger": "nothing", "second_trigger_on_release": false, "kind": kind,
    })
}

/// An Audio cue on `media` as a Finder drop makes it (`CueEditor.addFiles`): the workspace's
/// first patch `patch` (two outputs), one cue output per patch output, the diagonal crosspoints.
fn app_audio(n: u128, media: &std::path::Path, patch: &str) -> Value {
    let fade = serde_json::json!({"duration": 0.0, "curve": "linear"});
    app_cue(
        n,
        serde_json::json!({
            "type": "audio", "media": media.to_str().unwrap(), "patch": patch,
            "start_time": 0.0, "end_time": null, "fade_in": fade, "fade_out": fade,
            "slices": [], "last_slice_play_count": 1,
            "levels": {
                "master_db": 0.0,
                "outputs": [{"db": 0.0, "mute": false}, {"db": 0.0, "mute": false}],
                "crosspoints": [
                    {"input": 0, "output": 0, "db": 0.0, "mute": false},
                    {"input": 1, "output": 1, "db": 0.0, "mute": false},
                ],
                "gangs": [],
            },
            "preload": false,
        }),
    )
}

/// The app's session on the issue's workspace: the doc connection and the list id.
struct GroupShow {
    engine: Engine,
    _support: tempfile::TempDir,
    _app: App,
    ws: Ws,
    list: String,
}

impl GroupShow {
    /// `Command.addCue`.
    async fn add(&mut self, cue: Value, parent: Option<u128>, index: usize) {
        let at = serde_json::json!({"list": self.list, "parent": parent.map(uuid), "index": index});
        let add = serde_json::json!({"type": "add_cue", "at": at, "cue": cue, "auto_number": true});
        app_ok(
            &mut self.ws,
            serde_json::json!({"type": "command", "command": add}),
        )
        .await;
    }

    /// A click on cue `n`'s row (`outlineViewSelectionDidChange`).
    async fn click(&mut self, n: u128) {
        let action = serde_json::json!({"type": "set_playhead", "list": self.list, "cue": uuid(n)});
        app_ok(
            &mut self.ws,
            serde_json::json!({"type": "transport", "action": action}),
        )
        .await;
    }

    /// The Mode tab's popup choosing `mode` for the group (`InspectorViewController.sendGroupMode`).
    async fn choose_mode(&mut self, mode: &str) {
        let mut value = serde_json::json!({"type": mode});
        if mode == "playlist" {
            value["loop"] = Value::from(false);
            value["shuffle"] = Value::from(false);
        }
        let set = serde_json::json!({
            "type": "set_cue_property", "id": uuid(GROUP),
            "property": {"type": "group_mode", "value": value},
        });
        app_ok(
            &mut self.ws,
            serde_json::json!({"type": "command", "command": set}),
        )
        .await;
    }

    /// Space (`AppController.go`), then a tenth of a second of device time; the index in `seen`
    /// from which what followed the GO was read.
    async fn space(&mut self) -> usize {
        let from = self.ws.seen.len();
        let action = serde_json::json!({"type": "go", "list": self.list});
        app_ok(
            &mut self.ws,
            serde_json::json!({"type": "transport", "action": action}),
        )
        .await;
        self.play(VRATE / 10).await;
        from
    }

    /// `frames` of device time, then a command as a barrier: every broadcast they made is in.
    async fn play(&mut self, frames: u64) {
        ok_call(&mut self.ws, advance_by(frames)).await;
        let o = self.ws.command(rename(GROUP, "Group")).await;
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    }

    fn running(&self, n: u128) -> bool {
        self.ws.state(n) == Some(WireCueState::Running)
    }

    /// The cues whose meters showed sound in what was read from `from` on.
    fn heard(&self, from: usize) -> Vec<u128> {
        let mut heard: Vec<u128> = self.ws.seen[from..]
            .iter()
            .filter_map(|m| match m {
                ServerMessage::Meters { cues, .. } => Some(cues),
                _ => None,
            })
            .flatten()
            .filter(|c| c.peaks.iter().any(|p| *p > 0.1))
            .map(|c| c.cue.0.as_u128())
            .collect();
        heard.sort_unstable();
        heard.dedup();
        heard
    }

    fn standby(&self) -> Option<u128> {
        self.ws.playhead.map(|p| p.0.as_u128())
    }
}

const GROUP: u128 = 10;
const CHILD_1: u128 = 11;
const CHILD_2: u128 = 12;
const CUE_2: u128 = 20;

/// The issue's workspace, made as the user makes it in the app, on a stepped engine: a new
/// workspace; a new Group cue 1 (selected, so it takes the playhead); two Audio cues dropped into
/// it, 1.1 and 1.2, each 2 s; Audio cue 2 after the group; then the group's row clicked and its
/// mode chosen in the Mode tab (`modes`, in order).
async fn group_workspace(modes: &[&str]) -> GroupShow {
    let (engine, support, port, token) = spawn_virtual("stepped");
    let (mut app, _) = App::connect_to(port, &token).await;
    let doc = match app.call(1, request(RequestId(1), Request::New {})).await {
        Outcome::Ok(ok) => match ok.data {
            Some(ResultData::Opened { doc }) => doc,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    let (mut ws, snapshot) = Ws::connect_to(port, &token, doc).await;
    ws.next_id = 100;
    let list = snapshot.workspace.cue_lists[0].id.0.to_string();
    let patch = snapshot.workspace.patches[0].id.0.to_string();
    let mut show = GroupShow {
        engine,
        _support: support,
        _app: app,
        ws,
        list,
    };
    let files: Vec<_> = (0..3).map(|_| wav(&dc(16_000, 0.25))).collect();
    let group = serde_json::json!({"type": "group", "mode": {"type": "timeline"}, "children": []});
    show.add(app_cue(GROUP, group), None, 0).await;
    show.click(GROUP).await;
    show.add(app_audio(CHILD_1, &files[0], &patch), Some(GROUP), 0)
        .await;
    show.add(app_audio(CHILD_2, &files[1], &patch), Some(GROUP), 1)
        .await;
    show.click(CHILD_2).await;
    show.add(app_audio(CUE_2, &files[2], &patch), None, 1).await;
    show.click(CUE_2).await;
    // The media probes are taken in.
    ok_call(&mut show.ws, advance_by(0)).await;
    show.click(GROUP).await;
    for mode in modes {
        show.choose_mode(mode).await;
    }
    show.play(0).await;
    assert_eq!(show.standby(), Some(GROUP));
    show
}

/// #496, the engine's half: the user played the group (the last cue then) once, changed its mode
/// in the Mode tab with the group still highlighted, and pressed Space. The first GO left no cue
/// standing by, so the second plays nothing, as it should; the app did not show that (its
/// selection stayed on the group, the fix is there: `CueListTests`, the selection follows the
/// playhead). Selecting the group again puts it back on standby and Space plays it in the new mode.
#[tokio::test]
async fn a_group_played_to_the_end_plays_again_in_its_new_mode_once_selected() {
    let mut show = group_workspace(&[]).await;
    let remove = serde_json::json!({"type": "remove_cue", "id": uuid(CUE_2)});
    app_ok(
        &mut show.ws,
        serde_json::json!({"type": "command", "command": remove}),
    )
    .await;
    show.space().await;
    assert!(show.running(CHILD_1) && show.running(CHILD_2));
    assert_eq!(show.standby(), None, "past the end of the list");
    show.play(VRATE * 3).await;
    assert!(show.ws.states.is_empty(), "{:?}", show.ws.states);
    show.choose_mode("playlist").await;
    let from = show.space().await;
    assert!(
        show.ws.states.is_empty(),
        "no cue standing by: nothing plays"
    );
    assert_eq!(show.heard(from), Vec::<u128>::new());
    show.click(GROUP).await;
    let from = show.space().await;
    assert!(show.running(GROUP) && show.running(CHILD_1) && !show.running(CHILD_2));
    assert_eq!(show.heard(from), [CHILD_1]);
    end(show.engine);
}

/// #496 Timeline (QLab 5 manual p. 138): both children run and are heard, the group runs, cue 2
/// stands by.
#[tokio::test]
async fn timeline_space_runs_both_children_and_stands_by_cue_2() {
    // A new group is a Timeline: choosing it again in the popup sends nothing (the app's guard).
    let mut show = group_workspace(&[]).await;
    let from = show.space().await;
    assert!(show.running(GROUP) && show.running(CHILD_1) && show.running(CHILD_2));
    assert_eq!(show.heard(from), [CHILD_1, CHILD_2]);
    assert_eq!(show.standby(), Some(CUE_2));
    end(show.engine);
}

/// #496 Playlist (p. 138): 1.1 runs, then 1.2 once 1.1 ends; cue 2 stands by.
#[tokio::test]
async fn playlist_space_runs_the_children_one_after_the_other_and_stands_by_cue_2() {
    let mut show = group_workspace(&["playlist"]).await;
    let from = show.space().await;
    assert!(show.running(GROUP) && show.running(CHILD_1) && !show.running(CHILD_2));
    assert_eq!(show.heard(from), [CHILD_1]);
    assert_eq!(show.standby(), Some(CUE_2));
    // Past 1.1's end (2 s).
    let from = show.ws.seen.len();
    show.play(VRATE * 2).await;
    assert!(show.running(GROUP) && !show.running(CHILD_1) && show.running(CHILD_2));
    assert!(show.heard(from).contains(&CHILD_2));
    assert_eq!(show.standby(), Some(CUE_2));
    end(show.engine);
}

/// #496 Start first child and enter (pp. 138-139): 1.1 runs and 1.2 stands by; a second Space
/// runs 1.2 and cue 2 stands by.
#[tokio::test]
async fn start_first_and_enter_space_runs_1_1_then_1_2_and_stands_by_cue_2() {
    let mut show = group_workspace(&["start_first_and_enter"]).await;
    let from = show.space().await;
    assert!(show.running(CHILD_1) && !show.running(CHILD_2));
    assert_eq!(show.heard(from), [CHILD_1]);
    assert_eq!(show.standby(), Some(CHILD_2));
    let from = show.space().await;
    assert!(show.running(CHILD_2));
    assert_eq!(show.heard(from), [CHILD_1, CHILD_2]);
    assert_eq!(show.standby(), Some(CUE_2));
    end(show.engine);
}

/// #496 Start first child and go to the next cue (p. 139): 1.1 runs, 1.2 does not start, cue 2
/// stands by.
#[tokio::test]
async fn start_first_and_go_to_next_space_runs_only_1_1_and_stands_by_cue_2() {
    let mut show = group_workspace(&["start_first_and_go_to_next"]).await;
    let from = show.space().await;
    assert!(show.running(CHILD_1) && !show.running(CHILD_2));
    show.play(VRATE).await;
    assert!(!show.running(CHILD_2), "1.2 does not start");
    assert_eq!(show.heard(from), [CHILD_1]);
    assert_eq!(show.standby(), Some(CUE_2));
    end(show.engine);
}

/// #496 Start a random child (p. 139): exactly one child runs and cue 2 stands by; once it has
/// stopped, a click on the group's row and Space run the other (round robin).
#[tokio::test]
async fn start_random_space_runs_one_child_then_the_other_after_a_click_on_the_group() {
    let mut show = group_workspace(&["start_random"]).await;
    let from = show.space().await;
    let first = show.heard(from);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        [CHILD_1, CHILD_2].map(|c| show.running(c)),
        [first[0] == CHILD_1, first[0] == CHILD_2]
    );
    assert_eq!(show.standby(), Some(CUE_2));
    show.play(VRATE * 3).await;
    assert!(show.ws.states.is_empty(), "{:?}", show.ws.states);
    show.click(GROUP).await;
    let from = show.space().await;
    let second = show.heard(from);
    assert_eq!(second.len(), 1, "{second:?}");
    assert_ne!(first, second, "round robin");
    assert_eq!(show.standby(), Some(CUE_2));
    end(show.engine);
}

/// #496 Mode change round trip: Timeline, Playlist, back to Timeline; the last mode chosen is the
/// one Space uses.
#[tokio::test]
async fn a_mode_changed_to_playlist_and_back_to_timeline_runs_both_children() {
    let mut show = group_workspace(&["playlist", "timeline"]).await;
    let from = show.space().await;
    assert!(show.running(CHILD_1) && show.running(CHILD_2));
    assert_eq!(show.heard(from), [CHILD_1, CHILD_2]);
    assert_eq!(show.standby(), Some(CUE_2));
    end(show.engine);
}
