// SPDX-License-Identifier: GPL-3.0-or-later

//! The sockets to the engine, on a thread of their own: the app connection, one connection per
//! open workspace, reconnecting, and the [`Supervisor`] that keeps an engine running. The app
//! gives orders and takes events; it never waits for this thread except to quit.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use openlab_core::protocol::{
    ClientMessage, DocId, ErrorCode, MAX_SERVER_FRAME_BYTES, PROTOCOL_VERSION, ProtocolError,
    RequestId, ServerMessage, Timing, decode_server_known, encode_client, encode_client_timed,
};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use crate::processes::{EngineInfo, EngineLaunch, SystemProcesses, read_info};
use crate::supervisor::{Link, LinkFailure, Notice, Supervisor};

/// How long the engine may take to answer the hello.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(10);
const CONNECT_WAIT: Duration = Duration::from_secs(2);
/// How long a `goodbye` waits for the engine to end the connection. Closing first could lose it:
/// the engine would take the end for a crash and play on.
const GOODBYE_WAIT: Duration = Duration::from_secs(2);
const FIRST_DELAY: Duration = Duration::from_millis(250);
const LONGEST_DELAY: Duration = Duration::from_secs(2);
const SUPERVISE_EVERY: Duration = Duration::from_millis(250);

/// Names one connection for its whole life, reconnections included; never used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnId(pub u64);

/// The app connection: opened first, by [`Session::start`].
pub const APP: ConnId = ConnId(0);

enum Order {
    Open {
        conn: ConnId,
        doc: DocId,
        token: String,
    },
    Send {
        conn: ConnId,
        epoch: u64,
        message: Box<ClientMessage>,
        timing: Option<Timing>,
    },
    /// Drop the socket and connect again: the engine stopped answering on it.
    Reset(ConnId),
    Close(ConnId),
    /// Say goodbye on the app connection and end the thread.
    End {
        shutdown: bool,
    },
}

#[derive(Debug)]
pub enum Event {
    /// A connection changed state. `epoch` counts its successful connections.
    Link {
        conn: ConnId,
        epoch: u64,
        link: Link,
    },
    /// A connection is up, with the `welcome` it began with. One event: that welcome makes a
    /// workspace's window, which must not be drawn with its connection not up yet.
    Welcomed {
        conn: ConnId,
        epoch: u64,
        info: EngineInfo,
        welcome: Box<ServerMessage>,
    },
    /// A later message from the engine.
    Message {
        conn: ConnId,
        message: Box<ServerMessage>,
    },
    /// The request could not be encoded, or its answer could not be read: none will come.
    Failed {
        conn: ConnId,
        id: RequestId,
        why: String,
    },
    /// The connection ended for good: its workspace is closed, or is of an engine run that is gone.
    Ended {
        conn: ConnId,
        why: LinkFailure,
    },
    Supervisor(Notice),
}

/// Called after events were queued: it wakes the UI.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct Outbox {
    events: std_mpsc::Sender<Event>,
    wake: Waker,
}

impl Outbox {
    fn send(&self, event: Event) {
        // The receiver goes only when the app is quitting.
        let _ = self.events.send(event);
        (self.wake)();
    }
}

pub struct Session {
    orders: mpsc::UnboundedSender<Order>,
    events: std_mpsc::Receiver<Event>,
    thread: Option<JoinHandle<()>>,
    next_conn: u64,
    /// The folder that holds the engine's `openLab/`.
    app_support: std::path::PathBuf,
}

impl Session {
    /// The folder that holds the engine's `openLab/`, its crash reports among it.
    pub fn app_support(&self) -> &std::path::Path {
        &self.app_support
    }

    /// Starts the thread, which finds or starts the engine and opens the app connection.
    pub fn start(launch: EngineLaunch, wake: Waker) -> io::Result<Self> {
        let (orders, inbox) = mpsc::unbounded_channel();
        let (tx, events) = std_mpsc::channel();
        let outbox = Outbox { events: tx, wake };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        let app_support = launch.app_support.clone();
        let thread = std::thread::Builder::new()
            .name("openlab-session".to_owned())
            .spawn(move || runtime.block_on(run(launch, inbox, outbox)))?;
        Ok(Self {
            orders,
            events,
            thread: Some(thread),
            next_conn: APP.0 + 1,
            app_support,
        })
    }

    /// The next event, without waiting.
    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Opens a connection bound to workspace `doc` of the engine run `token`.
    pub fn open(&mut self, doc: DocId, token: &str) -> ConnId {
        let conn = ConnId(self.next_conn);
        self.next_conn += 1;
        self.order(Order::Open {
            conn,
            doc,
            token: token.to_owned(),
        });
        conn
    }

    /// Sends on the connection's `epoch`th socket; dropped if that one is gone (its requests have
    /// failed by then), so nothing meant for a moment that passed is ever sent late.
    pub fn send(&self, conn: ConnId, epoch: u64, message: ClientMessage, timing: Option<Timing>) {
        self.order(Order::Send {
            conn,
            epoch,
            message: Box::new(message),
            timing,
        });
    }

    pub fn reset(&self, conn: ConnId) {
        self.order(Order::Reset(conn));
    }

    pub fn close(&self, conn: ConnId) {
        self.order(Order::Close(conn));
    }

    /// Says goodbye and ends the thread, waiting for it (bounded by the goodbye's own wait).
    /// `shutdown`: the engine is to quit too.
    pub fn end(&mut self, shutdown: bool) {
        self.order(Order::End { shutdown });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn order(&self, order: Order) {
        // The thread ends only in `end`, or by a fault of its own that the link then shows.
        let _ = self.orders.send(order);
    }
}

enum ToConn {
    Send {
        epoch: u64,
        message: Box<ClientMessage>,
        timing: Option<Timing>,
    },
    Reset,
    Goodbye {
        shutdown: bool,
    },
}

async fn run(launch: EngineLaunch, mut inbox: mpsc::UnboundedReceiver<Order>, outbox: Outbox) {
    let info_path = launch.info_path();
    let mut supervisor = Supervisor::new(SystemProcesses::new(launch));
    let origin = Instant::now();
    let clock = || origin.elapsed().as_secs_f64();
    supervisor.start(clock());

    // The app connection's own links come through here too, for the supervisor.
    let (links, mut link_inbox) = mpsc::unbounded_channel::<Link>();
    let mut conns: HashMap<ConnId, (mpsc::UnboundedSender<ToConn>, tokio::task::JoinHandle<()>)> =
        HashMap::new();
    let spawn = |conn: ConnId, bound: Option<(DocId, String)>| {
        let (tx, rx) = mpsc::unbounded_channel();
        let task = Connection {
            id: conn,
            bound,
            info_path: info_path.clone(),
            inbox: rx,
            outbox: outbox.clone(),
            links: (conn == APP).then(|| links.clone()),
            epoch: 0,
            told: HashSet::new(),
        };
        (tx, tokio::spawn(task.run()))
    };
    conns.insert(APP, spawn(APP, None));
    let mut tick = tokio::time::interval(SUPERVISE_EVERY);
    let shutdown = loop {
        tokio::select! {
            order = inbox.recv() => match order {
                // The app is gone without a goodbye (its handle dropped): the engine plays on.
                None => break None,
                Some(Order::End { shutdown }) => break Some(shutdown),
                Some(Order::Open { conn, doc, token }) => {
                    conns.insert(conn, spawn(conn, Some((doc, token))));
                }
                Some(Order::Send { conn, epoch, message, timing }) => {
                    if let Some((tx, _)) = conns.get(&conn) {
                        let _ = tx.send(ToConn::Send { epoch, message, timing });
                    }
                }
                Some(Order::Reset(conn)) => {
                    if let Some((tx, _)) = conns.get(&conn) {
                        let _ = tx.send(ToConn::Reset);
                    }
                }
                Some(Order::Close(conn)) => {
                    if let Some((_, task)) = conns.remove(&conn) {
                        task.abort();
                    }
                }
            },
            Some(link) = link_inbox.recv() => supervisor.observe(&link, clock()),
            _ = tick.tick() => supervisor.poll(clock()),
        }
        for notice in supervisor.take_notices() {
            outbox.send(Event::Supervisor(notice));
        }
    };
    let Some(shutdown) = shutdown else { return };
    if shutdown {
        supervisor.quit();
    }
    if let Some((tx, mut task)) = conns.remove(&APP) {
        let _ = tx.send(ToConn::Goodbye { shutdown });
        if timeout(GOODBYE_WAIT, &mut task).await.is_err() {
            task.abort();
        }
    }
    for (_, task) in conns.into_values() {
        task.abort();
    }
}

type Socket = WebSocketStream<TcpStream>;

struct Connection {
    id: ConnId,
    /// The workspace and the engine run it is of; `None`: the app connection.
    bound: Option<(DocId, String)>,
    info_path: std::path::PathBuf,
    inbox: mpsc::UnboundedReceiver<ToConn>,
    outbox: Outbox,
    links: Option<mpsc::UnboundedSender<Link>>,
    epoch: u64,
    /// What was left out of the engine's messages so far, each told once: a cue's state can come many
    /// times a second.
    told: HashSet<String>,
}

/// How many different things left out are told of.
const MAX_TOLD: usize = 100;

/// How a connection's socket ended.
enum End {
    Failed(LinkFailure),
    /// The engine closed this connection's workspace.
    Closed,
    /// A goodbye was sent and the engine ended the connection, or there was none to say it to.
    Goodbye,
}

impl Connection {
    async fn run(mut self) {
        let mut attempt = 0u32;
        loop {
            self.link(Link::Connecting);
            let before = self.epoch;
            let failure = match self.connect_once().await {
                End::Goodbye => return,
                End::Closed => {
                    return self.ended(LinkFailure::NoWorkspace);
                }
                End::Failed(failure) => failure,
            };
            if self.epoch != before {
                attempt = 0;
            }
            let hopeless = matches!(failure, LinkFailure::Version(_) | LinkFailure::NoWorkspace);
            self.link(Link::Failed(failure.clone()));
            if hopeless {
                return self.ended(failure);
            }
            let delay = if failure == LinkFailure::NoEngineFile {
                FIRST_DELAY
            } else {
                (FIRST_DELAY * 2u32.saturating_pow(attempt.min(8))).min(LONGEST_DELAY)
            };
            attempt += 1;
            if self.wait(delay).await {
                return;
            }
        }
    }

    /// Waits between attempts; `true`: a goodbye came, with no one to say it to.
    async fn wait(&mut self, delay: Duration) -> bool {
        let sleeping = sleep(delay);
        tokio::pin!(sleeping);
        loop {
            tokio::select! {
                () = &mut sleeping => return false,
                order = self.inbox.recv() => match order {
                    None | Some(ToConn::Goodbye { .. }) => return true,
                    Some(_) => {}
                }
            }
        }
    }

    fn link(&self, link: Link) {
        if let Some(links) = &self.links {
            let _ = links.send(link.clone());
        }
        self.outbox.send(Event::Link {
            conn: self.id,
            epoch: self.epoch,
            link,
        });
    }

    fn ended(&self, why: LinkFailure) {
        self.outbox.send(Event::Ended { conn: self.id, why });
    }

    async fn connect_once(&mut self) -> End {
        let info = match read_info(&self.info_path) {
            Ok(info) => info,
            Err(_) => return End::Failed(LinkFailure::NoEngineFile),
        };
        if let Some((_, token)) = &self.bound
            && info.token != *token
        {
            return End::Failed(LinkFailure::NoWorkspace);
        }
        if info.stopping {
            return End::Failed(LinkFailure::Stopping);
        }
        let (mut socket, welcome) = match self.handshake(&info).await {
            Ok(opened) => opened,
            Err(failure) => return End::Failed(failure),
        };
        self.epoch += 1;
        if let Some(links) = &self.links {
            let _ = links.send(Link::Connected(info.clone()));
        }
        self.outbox.send(Event::Welcomed {
            conn: self.id,
            epoch: self.epoch,
            info,
            welcome: Box::new(welcome),
        });
        self.converse(&mut socket).await
    }

    async fn handshake(
        &mut self,
        info: &EngineInfo,
    ) -> Result<(Socket, ServerMessage), LinkFailure> {
        let transport = |e: &dyn std::fmt::Display| LinkFailure::Transport(e.to_string());
        let stream = timeout(CONNECT_WAIT, TcpStream::connect(("127.0.0.1", info.port)))
            .await
            .map_err(|e| transport(&e))?
            .map_err(|e| transport(&e))?;
        // A GO is a small frame: it must not wait for more to go with it.
        let _ = stream.set_nodelay(true);
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_SERVER_FRAME_BYTES + 1024))
            .max_frame_size(Some(MAX_SERVER_FRAME_BYTES + 1024));
        let url = format!("ws://127.0.0.1:{}/", info.port);
        let hello = encode_client(&ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: info.token.clone(),
            client_name: format!("openLab app {}", env!("CARGO_PKG_VERSION")),
            workspace: self.bound.as_ref().map(|(doc, _)| *doc),
            pid: Some(std::process::id()),
        })
        .map_err(|e| transport(&e))?;
        let told = &mut self.told;
        let outbox = &self.outbox;
        let shake = async {
            let (mut socket, _) = client_async_with_config(url, stream, Some(config))
                .await
                .map_err(|e| transport(&e))?;
            socket
                .send(Message::text(hello))
                .await
                .map_err(|e| transport(&e))?;
            loop {
                let Some(frame) = socket.next().await else {
                    return Err(LinkFailure::Lost);
                };
                let Message::Text(text) = frame.map_err(|e| transport(&e))? else {
                    continue;
                };
                return match read(&text, told, outbox) {
                    Ok(welcome @ ServerMessage::Welcome { .. }) => Ok((socket, welcome)),
                    Ok(ServerMessage::Error {
                        code: ErrorCode::ProtocolVersionMismatch,
                        protocol_version,
                        ..
                    }) => Err(LinkFailure::Version(Some(protocol_version))),
                    Ok(ServerMessage::Error {
                        code: ErrorCode::NoWorkspace,
                        ..
                    }) => Err(LinkFailure::NoWorkspace),
                    Ok(ServerMessage::Error { message, .. }) => Err(LinkFailure::Refused(message)),
                    Ok(_) => continue,
                    Err(e) => Err(transport(&e)),
                };
            }
        };
        timeout(HANDSHAKE_WAIT, shake)
            .await
            .unwrap_or(Err(LinkFailure::NoWelcome))
    }

    async fn converse(&mut self, socket: &mut Socket) -> End {
        let mut closed = false;
        let mut leaving = false;
        loop {
            tokio::select! {
                order = self.inbox.recv(), if !leaving => match order {
                    None => return End::Goodbye,
                    Some(ToConn::Reset) => return End::Failed(LinkFailure::Lost),
                    Some(ToConn::Goodbye { shutdown }) => {
                        leaving = true;
                        let Ok(text) = encode_client(&ClientMessage::Goodbye { shutdown }) else {
                            return End::Goodbye;
                        };
                        if socket.send(Message::text(text)).await.is_err() {
                            return End::Goodbye;
                        }
                    }
                    Some(ToConn::Send { epoch, message, timing }) => {
                        if epoch == self.epoch && !self.send(socket, &message, timing).await {
                            return End::Failed(LinkFailure::Lost);
                        }
                    }
                },
                frame = socket.next() => match frame {
                    Some(Ok(Message::Text(text))) => closed |= self.receive(&text),
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None if leaving => return End::Goodbye,
                    Some(Err(_)) | None if closed => return End::Closed,
                    Some(Err(_)) | None => return End::Failed(LinkFailure::Lost),
                }
            }
        }
    }

    async fn send(
        &self,
        socket: &mut Socket,
        message: &ClientMessage,
        timing: Option<Timing>,
    ) -> bool {
        match encode_client_timed(message, timing) {
            Ok(text) => socket.send(Message::text(text)).await.is_ok(),
            Err(e) => {
                if let Some(id) = request_id(message) {
                    self.outbox.send(Event::Failed {
                        conn: self.id,
                        id,
                        why: e.to_string(),
                    });
                }
                true
            }
        }
    }

    /// Passes a frame on; `true`: it closed this connection's workspace.
    fn receive(&mut self, text: &str) -> bool {
        match read(text, &mut self.told, &self.outbox) {
            Ok(message) => {
                let closed = matches!(
                    (&message, &self.bound),
                    (ServerMessage::Closed { doc }, Some((bound, _))) if doc == bound
                );
                self.outbox.send(Event::Message {
                    conn: self.id,
                    message: Box::new(message),
                });
                closed
            }
            // A newer engine's message this app does not know.
            Err(ProtocolError::UnknownType(_)) => false,
            Err(e) => {
                #[derive(serde::Deserialize)]
                struct Stub {
                    id: RequestId,
                }
                // A lost change shows as a gap; a lost answer would leave its request waiting.
                if let Ok(stub) = serde_json::from_str::<Stub>(text) {
                    self.outbox.send(Event::Failed {
                        conn: self.id,
                        id: stub.id,
                        why: e.to_string(),
                    });
                }
                self.outbox.send(Event::Supervisor(Notice::Log(format!(
                    "a message from the engine could not be read: {e}"
                ))));
                false
            }
        }
    }
}

/// Reads a frame, and says in the log what this app does not know in it, which is left out.
fn read(
    text: &str,
    told: &mut HashSet<String>,
    outbox: &Outbox,
) -> Result<ServerMessage, ProtocolError> {
    let (message, left) = decode_server_known(text)?;
    for part in left {
        if told.len() < MAX_TOLD && told.insert(part.clone()) {
            outbox.send(Event::Supervisor(Notice::Log(format!(
                "left out of the engine's messages, as this version does not know it: {part}"
            ))));
        }
    }
    Ok(message)
}

/// The id a message's `result` comes with.
pub fn request_id(message: &ClientMessage) -> Option<RequestId> {
    match message {
        ClientMessage::Command { id, .. }
        | ClientMessage::Transport { id, .. }
        | ClientMessage::Undo { id }
        | ClientMessage::Redo { id }
        | ClientMessage::Request { id, .. }
        | ClientMessage::Close { id, .. }
        | ClientMessage::Panic { id }
        | ClientMessage::Hotkey { id, .. } => Some(*id),
        ClientMessage::Hello { .. } | ClientMessage::Goodbye { .. } => None,
    }
}
