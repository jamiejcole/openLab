// SPDX-License-Identifier: GPL-3.0-or-later

//! The relay against a show computer the test plays, over the loopback: it says and leaves out
//! what no engine would. No time is measured; a [`GUARD`] only ends a test that hangs.

use std::sync::atomic::{AtomicU64, Ordering};

use openlab_core::protocol::{
    DocumentState, RuntimeChange, TransportAction, Upsert, decode_client, encode_server,
};
use openlab_core::{Command, Cue, CueProperty, Workspace};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::super::keys::{Side, new_code, stretch};
use super::super::link::{Link, host_tls};
use super::super::testing::{group, id, list, memo, show};
use super::super::wire::{Cut, FromHost, MAX_PART_FRAME_BYTES, Parts};
use super::super::wires::{Moved, Wires};
use super::*;
use crate::control::{ReplyRx, reply_channel};
use crate::net::hub::{Kind, Registration};

const GUARD: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(3600);

async fn guard<F: Future>(what: &str, f: F) -> F::Output {
    match timeout(GUARD, f).await {
        Ok(out) => out,
        Err(_) => panic!("hang: {what}"),
    }
}

/// What a control loop was asked for besides.
#[derive(Default)]
struct Asks {
    known: Vec<CollabHost>,
    joined: Vec<CollabHost>,
    /// Requests handed over from a remote show's window.
    beside: Vec<ClientMessage>,
    log: Vec<(LogLevel, String)>,
    /// Anything else, which nothing here may send.
    others: Vec<String>,
}

/// This computer: a hub, a control loop's part, and the relay.
struct Here {
    relay: Relay,
    hub: Arc<Hub>,
    asks: Arc<Mutex<Asks>>,
    inbox: Sender<Inbox>,
    _dir: tempfile::TempDir,
}

fn here(tune: impl FnOnce(&mut RelayConfig)) -> Here {
    let dir = tempfile::tempdir().unwrap();
    let mut config = RelayConfig::new(dir.path().join("collab.key"), "Laptop".into());
    config.connect_timeout = LONG;
    config.join_timeout = LONG;
    config.silence = LONG;
    config.write_timeout = LONG;
    config.settled = LONG;
    config.retry_after = vec![Duration::from_millis(1)];
    config.list_every = Duration::ZERO;
    tune(&mut config);
    let (hub, asks) = (
        Arc::new(Hub::default()),
        Arc::new(Mutex::new(Asks::default())),
    );
    let (inbox, mail) = crossbeam_channel::unbounded();
    let told = asks.clone();
    std::thread::spawn(move || {
        let docs = AtomicU64::new(5);
        for mail in mail {
            let mut asks = lock(&told);
            match mail {
                Inbox::Hosts(HostMail::Known(answer)) => {
                    let _ = answer.send(asks.known.clone());
                }
                Inbox::Hosts(HostMail::Joined(host)) => asks.joined.push(host),
                Inbox::Hosts(HostMail::NewDoc(answer)) => {
                    let _ = answer.send(DocId(docs.fetch_add(1, Ordering::SeqCst)));
                }
                Inbox::BesideRemote { message, .. } => asks.beside.push(message),
                Inbox::Log { level, message } => asks.log.push((level, message)),
                other => asks.others.push(format!("{other:?}")),
            }
        }
    });
    Here {
        relay: Relay::new(config, hub.clone(), inbox.clone()),
        inbox,
        hub,
        asks,
        _dir: dir,
    }
}

/// To join whatever show `host` shares, by its address.
fn asked(host: &Host, code: Option<CollabCode>) -> Wanted {
    Wanted {
        address: host.address(),
        code,
        workspace: None,
        found: None,
    }
}

impl Here {
    /// What the control loop was asked for up to now.
    fn asks(&self) -> std::sync::MutexGuard<'_, Asks> {
        let (answer, answered) = oneshot::channel();
        let _ = self.inbox.send(Inbox::Hosts(HostMail::Known(answer)));
        // Not on the test's own thread: it is an async one.
        std::thread::scope(|s| {
            s.spawn(|| answered.blocking_recv())
                .join()
                .unwrap()
                .unwrap()
        });
        lock(&self.asks)
    }

    async fn join(&self, host: &Host, code: Option<CollabCode>) -> Outcome {
        self.join_as(asked(host, code)).await
    }

    async fn join_as(&self, wanted: Wanted) -> Outcome {
        let (to, mut answers) = reply_channel();
        self.relay.join(RequestId(1), wanted, &to);
        match guard("an answer to join_show", answers.recv()).await {
            Some(ServerMessage::Result { outcome, .. }) => outcome,
            other => panic!("{other:?}"),
        }
    }

    /// Joins `host`, known from before, as it plays along: the window, and its end of the link.
    async fn joined(&self, host: &Host) -> (Window, Line) {
        self.joined_as(host, vec![memo(1), memo(2)]).await
    }

    async fn joined_as(&self, host: &Host, cues: Vec<Cue>) -> (Window, Line) {
        self.know(host);
        let (outcome, line) = tokio::join!(self.join(host, None), host.serve(cues));
        (self.window(opened(outcome)), line)
    }

    fn know(&self, host: &Host) {
        self.asks().known = vec![CollabHost {
            key: host.identity.key(),
            name: "Booth".into(),
            address: host.address(),
        }];
    }

    fn window(&self, doc: DocId) -> Window {
        let (to, answers) = reply_channel();
        Window {
            show: self.relay.show(doc).unwrap(),
            to,
            answers,
            broadcasts: self.hub.register(Some(doc), true),
            next: 0,
        }
    }

    fn list(&self) -> Vec<(String, bool)> {
        (self.hub.with_remote(&[]).into_iter())
            .map(|w| (w.name, w.dirty))
            .collect()
    }

    /// Nothing but its own business ever reached the control loop, and no warning.
    fn left_alone(&self) {
        let asks = self.asks();
        assert_eq!(asks.others, [""; 0]);
        let loud = |(level, _): &&(LogLevel, String)| *level != LogLevel::Info;
        assert_eq!(asks.log.iter().find(loud), None);
    }
}

fn opened(outcome: Outcome) -> DocId {
    match outcome {
        Outcome::Ok(OkBody {
            data: Some(ResultData::Opened { doc }),
            ..
        }) => doc,
        other => panic!("{other:?}"),
    }
}

fn refused(outcome: Outcome) -> ErrorCode {
    match outcome {
        Outcome::Error(e) => e.code,
        other => panic!("{other:?}"),
    }
}

/// A window onto a joined show.
struct Window {
    show: ShowHandle,
    to: ReplyTx,
    answers: ReplyRx,
    broadcasts: Registration,
    next: u64,
}

impl Window {
    fn ask(&mut self, make: impl FnOnce(RequestId) -> ClientMessage) -> u64 {
        self.next += 1;
        self.show.ask(make(RequestId(self.next)), None, &self.to);
        self.next
    }

    fn transport(&mut self, action: TransportAction) -> u64 {
        self.ask(|id| ClientMessage::Transport { id, action })
    }

    async fn answer(&mut self) -> (u64, Result<OkBody, ErrorCode>) {
        loop {
            match guard("an answer", self.answers.recv()).await.unwrap() {
                ServerMessage::Result { id, outcome } => {
                    return match outcome {
                        Outcome::Ok(ok) => (id.0, Ok(ok)),
                        Outcome::Error(e) => (id.0, Err(e.code)),
                    };
                }
                ServerMessage::Snapshot { .. } | ServerMessage::RemoteShow { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    async fn snapshot(&mut self) -> Snapshot {
        let request = Request::Snapshot;
        self.ask(|id| ClientMessage::Request { id, request });
        let mut answers = Vec::new();
        while !matches!(answers.last(), Some(ServerMessage::Result { .. })) {
            answers.push(guard("a snapshot", self.answers.recv()).await.unwrap());
        }
        match answers.swap_remove(0) {
            ServerMessage::Snapshot { snapshot } => *snapshot,
            other => panic!("{other:?}"),
        }
    }

    /// The next broadcast, as the app reads it.
    async fn next(&mut self) -> serde_json::Value {
        let broadcast = guard("a broadcast", self.broadcasts.rx.recv())
            .await
            .unwrap();
        serde_json::from_str(&broadcast.text).unwrap()
    }

    async fn next_of(&mut self, kind: &str) -> serde_json::Value {
        loop {
            let next = self.next().await;
            if next["type"] == kind {
                return next;
            }
        }
    }

    /// Reads on until the show is closed; why it was over.
    async fn end(&mut self) -> String {
        let mut reason = None;
        loop {
            let next = self.next().await;
            match next["type"].as_str().unwrap() {
                "remote_show" => {
                    reason = next["state"]["link"]["reason"].as_str().map(str::to_owned);
                }
                "closed" => return reason.expect("told why before it closes"),
                _ => {}
            }
        }
    }
}

/// The show computer.
struct Host {
    identity: Identity,
    tls: TlsAcceptor,
    socket: TcpListener,
    protocol: u32,
}

/// Its end of an accepted link.
struct Line {
    wires: Wires,
    ordered: Parts,
    urgent: Parts,
    revision: u64,
    /// What was heard while something was being said.
    early: std::collections::VecDeque<FromGuest>,
}

fn identity() -> Identity {
    let dir = tempfile::tempdir().unwrap();
    Identity::load_or_make(&dir.path().join("k")).unwrap().0
}

async fn host() -> Host {
    let identity = identity();
    Host {
        tls: host_tls(&identity).unwrap(),
        identity,
        socket: TcpListener::bind(("127.0.0.1", 0)).await.unwrap(),
        protocol: PROTOCOL_VERSION,
    }
}

fn snapshot_of(workspace: Workspace, revision: u64) -> Snapshot {
    Snapshot {
        revision,
        runtime_seq: 0,
        document: DocumentState::default(),
        workspace,
        cue_states: vec![],
        problems: vec![],
        group_warnings: vec![],
        playheads: vec![],
        active_list: None,
        auditioning: Vec::new(),
        previewing: vec![],
        previews_fading: Vec::new(),
        played: vec![],
        playlist_next: vec![],
        warnings: vec![],
        media_durations: vec![],
    }
}

impl Host {
    fn address(&self) -> String {
        self.socket.local_addr().unwrap().to_string()
    }

    /// The next caller, and its hello.
    async fn caller(&self) -> Result<(Link, Hello), LinkError> {
        let (tcp, _) = guard("a caller", self.socket.accept()).await.unwrap();
        let mut link = Link::accept(&self.tls, tcp).await?;
        let body = link.body().await?;
        match FromGuest::decode(&body)? {
            FromGuest::Hello(hello) => Ok((link, hello)),
            other => panic!("{other:?}"),
        }
    }

    fn me(&self) -> Hello {
        Hello {
            protocol: self.protocol,
            version: "9.9".into(),
            name: "Booth".into(),
            proof: None,
        }
    }

    async fn refuse(&self, why: Refusal) -> Hello {
        let (mut link, hello) = self.caller().await.unwrap();
        let refused = FromHost::Refused {
            why,
            protocol: self.protocol,
            version: "9.9".into(),
        };
        link.send(&refused.encode()).await.unwrap();
        link.close().await;
        hello
    }

    /// Lets the next caller in, up to its asking for a show.
    async fn accept(&self) -> Line {
        let (mut link, hello) = self.caller().await.unwrap();
        assert!(hello.proof.is_none(), "a code was given again");
        link.trust();
        link.send(&FromHost::Welcome(self.me()).encode())
            .await
            .unwrap();
        Line {
            wires: link.into_wires(LONG),
            ordered: Parts::of_guest(),
            urgent: Parts::of_guest(),
            revision: 1,
            early: Default::default(),
        }
    }

    /// Lets the next caller in and gives it a show of `cues`, with every right.
    async fn serve(&self, cues: Vec<Cue>) -> Line {
        let mut line = self.accept().await;
        line.seat().await;
        line.whole(show(cues)).await;
        line
    }
}

fn ok(id: RequestId, revision: Option<u64>) -> ServerMessage {
    let data = None;
    let outcome = Outcome::Ok(OkBody { revision, data });
    ServerMessage::Result { id, outcome }
}

impl Line {
    async fn frame(&mut self) -> Result<FromGuest, LinkError> {
        loop {
            if let Some(frame) = self.early.pop_front() {
                return Ok(frame);
            }
            if let Moved::Heard(body) = self.wires.next().await? {
                return Ok(FromGuest::decode(&body)?);
            }
        }
    }

    /// The next message, and when it was asked for.
    async fn message(&mut self) -> Result<(ClientMessage, Option<u64>), LinkError> {
        loop {
            match self.frame().await? {
                FromGuest::Part {
                    stream,
                    end,
                    sent,
                    bytes,
                } => {
                    let parts = match stream {
                        Stream::Ordered => &mut self.ordered,
                        Stream::Urgent => &mut self.urgent,
                    };
                    if let Some(text) = parts.add(end, &bytes)? {
                        return Ok((decode_client(&text).unwrap(), sent));
                    }
                }
                FromGuest::Pong { .. } => {}
                FromGuest::Bye => return Err(LinkError::Closed),
                other => panic!("{other:?}"),
            }
        }
    }

    async fn heard(&mut self) -> ClientMessage {
        guard("a message", self.message()).await.unwrap().0
    }

    /// Said, unless the other side hangs up on hearing it.
    async fn put(&mut self, frame: FromHost) {
        self.wires.put(frame.encode());
        while !self.wires.idle() {
            match guard("room", self.wires.next()).await {
                Err(_) => return,
                Ok(Moved::Room) => {}
                Ok(Moved::Heard(body)) => {
                    self.early.push_back(FromGuest::decode(&body).unwrap());
                }
            }
        }
    }

    async fn say(&mut self, message: &ServerMessage) {
        self.say_text(encode_server(message).unwrap()).await;
    }

    async fn say_text(&mut self, text: String) {
        let mut cut = Cut::new(text);
        loop {
            let (end, bytes) = cut.next_part();
            self.put(FromHost::Part { end, bytes }).await;
            if end == End::Whole {
                return;
            }
        }
    }

    async fn seat(&mut self) {
        let asked = guard("a join", self.frame()).await.unwrap();
        assert!(matches!(asked, FromGuest::Join { .. }), "{asked:?}");
        self.say(&ok(LINK_ID, None)).await;
        let clock_ms = 50_000;
        self.put(FromHost::Ping { seq: 1, clock_ms }).await;
        self.put(FromHost::Rights(openlab_core::GuestRights::new(
            CollabRights::ALL,
            false,
        )))
        .await;
    }

    async fn whole(&mut self, workspace: Workspace) {
        let ClientMessage::Request {
            id,
            request: Request::Snapshot,
        } = self.heard().await
        else {
            panic!("no snapshot asked for");
        };
        let snapshot = Box::new(snapshot_of(workspace, self.revision));
        self.say(&ServerMessage::Snapshot { snapshot }).await;
        self.say(&ok(id, None)).await;
    }

    async fn changed(&mut self, cue: Cue) {
        self.revision += 1;
        let message = ServerMessage::ModelChanged {
            revision: self.revision,
            upserts: vec![upsert(cue)],
            deletes: vec![],
        };
        self.say(&message).await;
    }

    /// The link closes without a word.
    fn vanish(self) {}
}

fn upsert(cue: Cue) -> Upsert {
    Upsert::Cue {
        list: list(),
        parent: None,
        index: 0,
        cue: Box::new(cue),
    }
}

fn rename(id_: RequestId, name: &str) -> ClientMessage {
    let property = CueProperty::Name { value: name.into() };
    let command = Command::SetCueProperty {
        id: id(1),
        property,
    };
    ClientMessage::Command {
        id: id_,
        command: Box::new(command),
        coalesce: None,
    }
}

fn go() -> TransportAction {
    TransportAction::Go {
        list: list(),
        audition: false,
    }
}

/// A code is used for the join it was typed for, and forgotten: when the link drops the show
/// computer is only ever met with its key, and asked for by its key it is found again. No code of
/// it is in any log line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_join_needs_the_code_and_every_later_one_the_key() {
    let (here, host) = (here(|_| {}), host().await);
    assert_eq!(refused(here.join(&host, None).await), ErrorCode::CodeNeeded);
    let code = new_code().unwrap();
    let letting_in = async {
        let (mut link, hello) = host.caller().await.unwrap();
        let session = link
            .session(link.peer().unwrap(), host.identity.public())
            .unwrap();
        let known = stretch(&code);
        assert!(known.check(Side::Joining, &session, &hello.proof.unwrap()));
        let proof = Some(known.prove(Side::Host, &session));
        let welcome = FromHost::Welcome(Hello { proof, ..host.me() });
        link.trust();
        link.send(&welcome.encode()).await.unwrap();
        let mut line = Line {
            wires: link.into_wires(LONG),
            ordered: Parts::of_guest(),
            urgent: Parts::of_guest(),
            revision: 1,
            early: Default::default(),
        };
        line.seat().await;
        line.whole(show(vec![memo(1)])).await;
        line
    };
    let (outcome, line) = tokio::join!(here.join(&host, Some(code.clone())), letting_in);
    let doc = opened(outcome);
    let mut window = here.window(doc);
    assert_eq!(window.snapshot().await.workspace.cue_lists[0].cues.len(), 1);
    let kept = here.asks().joined.clone();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (&kept[0].key, &kept[0].name),
        (&host.identity.key(), &"Booth".into())
    );
    assert_eq!(kept[0].address, host.address());

    // `accept` refuses to be shown a code.
    line.vanish();
    let mut line = host.serve(vec![memo(1), memo(2)]).await;
    assert_eq!(window.next_of("snapshot").await["type"], "snapshot");
    assert_eq!(window.snapshot().await.workspace.cue_lists[0].cues.len(), 2);

    // The same show again is the one that is joined.
    here.know(&host);
    assert_eq!(opened(here.join(&host, None).await), doc);
    window.transport(go());
    assert!(matches!(
        line.heard().await,
        ClientMessage::Transport { .. }
    ));
    here.left_alone();
    let log = format!("{:?}", here.asks().log);
    assert!(!log.contains(code.as_str()));
}

/// Another computer at the address, on the first join and on a retry: nothing is said to it, no
/// code tried, and the app is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_computer_at_the_address_ends_it() {
    let (here, mut host) = (here(|_| {}), host().await);
    let (mut window, line) = here.joined(&host).await;
    let real = std::mem::replace(&mut host.identity, identity());
    host.tls = host_tls(&host.identity).unwrap();
    line.vanish();
    assert!(host.caller().await.is_err(), "it said something");
    assert_eq!(window.end().await, "host_changed");
    assert_eq!(here.list(), []);

    here.asks().known[0].key = real.key();
    let (outcome, caller) = tokio::join!(here.join(&host, None), host.caller());
    assert_eq!(refused(outcome), ErrorCode::HostChanged);
    assert!(caller.is_err());
    here.left_alone();
}

/// A link that drops is tried again; one the show computer ends is not, and neither is one it
/// refuses to take back. Each is told to the app, and then the show is closed and gone from the
/// list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_link_that_dropped_is_tried_again() {
    for (bye, told) in [
        (Bye::Off, "access_ended"),
        (Bye::AccessEnded, "access_ended"),
        (Bye::Forgotten, "forgotten"),
        (Bye::Replaced, "replaced"),
        (Bye::ShowClosed, "show_closed"),
    ] {
        let (here, host) = (here(|_| {}), host().await);
        let (mut window, mut line) = here.joined(&host).await;
        assert_eq!(here.list().len(), 1);
        line.put(FromHost::Bye(bye)).await;
        assert_eq!(window.end().await, told);
        assert_eq!(here.list(), []);
        // Nobody calls: the next caller is this one.
        let again = tokio::join!(here.join(&host, None), host.refuse(Refusal::Full));
        assert_eq!(refused(again.0), ErrorCode::CommandRefused);
        assert!(futures_util::FutureExt::now_or_never(host.socket.accept()).is_none());
        window.transport(go());
        assert_eq!(window.answer().await.1, Err(ErrorCode::NoWorkspace));
        here.left_alone();
    }
    for (why, told) in [
        (Refusal::Version, "other_version"),
        (Refusal::CodeNeeded, "forgotten"),
        (Refusal::NoAccess, "access_ended"),
        (Refusal::Full, "refused"),
    ] {
        let (here, host) = (here(|_| {}), host().await);
        let (mut window, line) = here.joined(&host).await;
        line.vanish();
        // Told to wait, it tries again.
        host.refuse(Refusal::Wait).await;
        host.refuse(why).await;
        assert_eq!(window.end().await, told);
        here.left_alone();
    }
}

/// Joined again as an engine that was started anew does, and told to wait: it asks again until it is
/// let in or truly refused, and not for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joining_told_to_wait_asks_again_until_it_is_answered_or_the_tries_end() {
    let known = async || {
        let here = here(|c| c.retry_after = vec![Duration::from_millis(1); 4]);
        let host = host().await;
        here.know(&host);
        (here, host)
    };
    let wait = async |host: &Host, times| {
        for _ in 0..times {
            host.refuse(Refusal::Wait).await;
        }
    };
    let (here, host) = known().await;
    let serve = async {
        wait(&host, 4).await;
        host.serve(vec![memo(1)]).await
    };
    let (outcome, _line) = tokio::join!(here.join(&host, None), serve);
    opened(outcome);
    for (waits, last, told) in [
        (3, Refusal::CodeNeeded, ErrorCode::CodeNeeded),
        (3, Refusal::NoAccess, ErrorCode::NoAccess),
        (4, Refusal::Wait, ErrorCode::HostUnreachable),
    ] {
        let (here, host) = known().await;
        let refuse = async {
            wait(&host, waits).await;
            host.refuse(last).await;
        };
        let (outcome, ()) = tokio::join!(here.join(&host, None), refuse);
        assert_eq!(refused(outcome), told);
        assert!(futures_util::FutureExt::now_or_never(host.socket.accept()).is_none());
    }
}

/// The tries end, and the app is told. A link that comes up and drops again and again counts as
/// one that is down; meanwhile the show is shown as it was, and nothing that is asked is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tries_end_and_nothing_is_kept_for_later() {
    let (here, host) = (here(|c| c.tries = 3), host().await);
    let (mut window, line) = here.joined(&host).await;
    line.vanish();
    let state = window.next_of("remote_show").await;
    assert_eq!(state["state"]["link"]["type"], "retrying");
    let rights = &state["state"]["rights"];
    assert_eq!(
        (&rights["view"], &rights["edit"]),
        (&true.into(), &false.into())
    );
    assert_eq!(rights["control"], false);
    // The first try hangs while the test asks for things.
    let (half, _) = host.socket.accept().await.unwrap();
    for (ask, n) in [(go(), 1), (TransportAction::Panic, 2)] {
        assert_eq!(window.transport(ask), n);
        assert_eq!(window.answer().await, (n, Err(ErrorCode::HostUnreachable)));
    }
    window.ask(|id| rename(id, "x"));
    assert_eq!(window.answer().await.1, Err(ErrorCode::HostUnreachable));
    assert_eq!(window.snapshot().await.workspace.cue_lists[0].cues.len(), 2);
    drop(half);
    // The second is good, for a moment. Nothing asked for meanwhile arrives.
    let mut line = host.serve(vec![memo(1)]).await;
    let state = loop {
        let state = window.next_of("remote_show").await;
        if state["state"]["link"]["type"] == "connected" {
            break state;
        }
    };
    assert_eq!(state["state"]["rights"]["control"], true);
    window.transport(TransportAction::StopAll);
    let ClientMessage::Transport { action, .. } = line.heard().await else {
        panic!("something from before");
    };
    assert_eq!(action, TransportAction::StopAll);
    line.vanish();
    let (last, _) = host.socket.accept().await.unwrap();
    drop(last);
    assert_eq!(window.end().await, "unreachable");
    here.left_alone();
}

/// A message is sent once. When the link dies, what was sent is said to be unknown and what was
/// not is said to be not sent, each once; on the next link none of it comes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_go_is_made_once_or_not_at_all() {
    let (here, host) = (here(|_| {}), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    window.transport(go());
    let first = line.heard().await;
    assert!(matches!(&first, ClientMessage::Transport { action, .. } if *action == go()));
    line.say(&ok(first.request_id().unwrap(), None)).await;
    assert_eq!(window.answer().await, (1, Ok(OkBody::default())));
    // Answered twice, or for nothing that was asked: nobody hears it.
    line.say(&ok(first.request_id().unwrap(), None)).await;
    line.say(&ok(RequestId(999), None)).await;

    window.transport(go());
    assert!(matches!(
        line.heard().await,
        ClientMessage::Transport { .. }
    ));
    line.vanish();
    assert_eq!(window.answer().await, (2, Err(ErrorCode::OutcomeUnknown)));
    let mut line = host.serve(vec![memo(1)]).await;
    window.next_of("snapshot").await;
    window.ask(|id| rename(id, "x"));
    assert!(matches!(line.heard().await, ClientMessage::Command { .. }));
    assert!(window.answers.try_recv().is_err());
    here.left_alone();
}

/// What a window asks for just as its show is over is answered too: whether it came before the
/// show took no more, after it, or was on its way in at that moment. The windows' handles live on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_asked_while_a_show_ends_is_answered() {
    const EACH: u64 = 8;
    let (go_on, rounds) = (std::sync::Barrier::new(3), 0..20_000);
    let (hand_out, windows): (Vec<_>, Vec<_>) = (0..2).map(|_| std::sync::mpsc::channel()).unzip();
    std::thread::scope(|threads| {
        for shows in windows {
            let go_on = &go_on;
            threads.spawn(move || {
                for (show, to) in shows {
                    let show: ShowHandle = show;
                    go_on.wait();
                    for id in 0..EACH {
                        show.leave(RequestId(id), &to);
                    }
                }
            });
        }
        tokio::task::block_in_place(|| {
            for round in rounds {
                let (to, mut from_app) = mpsc::unbounded_channel();
                let show = ShowHandle(to);
                let (reply, mut answers) = reply_channel();
                for window in &hand_out {
                    window.send((show.clone(), reply.clone())).unwrap();
                }
                drop(reply);
                go_on.wait();
                let handle = tokio::runtime::Handle::current();
                handle.block_on(guard("the show to end", turn_away(&mut from_app)));
                // With the queue, what was lost in it goes, and the count comes out short.
                drop((from_app, show));
                let mut answered = 0;
                while handle.block_on(answers.recv()).is_some() {
                    answered += 1;
                }
                assert_eq!(answered, 2 * EACH, "round {round}");
            }
            drop(hand_out);
        });
    });
}

/// An app's own order holds over the link: an edit's change is there before its answer, in the
/// copy's numbers, also after the show computer has begun its own anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_and_changes_keep_their_order_and_numbers() {
    let (here, host) = (here(|_| {}), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    let mut last = window.snapshot().await.revision;
    for round in 0..2 {
        for name in ["a", "b"] {
            window.ask(|id| rename(id, name));
            let asked = line.heard().await.request_id().unwrap();
            line.changed(Cue {
                name: name.into(),
                ..memo(1)
            })
            .await;
            line.say(&ok(asked, Some(line.revision))).await;
            // The hub had the change before the answer was given.
            let (_, answer) = window.answer().await;
            let change = loop {
                let next = window.broadcasts.rx.try_recv().expect("the change first");
                if let Kind::Revision(revision) = next.kind {
                    break revision;
                }
            };
            assert_eq!(answer.unwrap().revision, Some(change));
            assert_eq!(change, last + 1);
            last = change;
        }
        assert_eq!(window.snapshot().await.revision, last);
        if round == 0 {
            line.vanish();
            line = host.serve(vec![memo(1), memo(2)]).await;
            let again = window.next_of("snapshot").await;
            last += 1;
            assert_eq!(again["snapshot"]["revision"], last);
        }
    }
    // One change is lost: the copy asks for the show anew, once, and is right again.
    line.revision += 1;
    line.changed(memo(1)).await;
    line.changed(memo(1)).await;
    line.whole(show(vec![memo(7)])).await;
    window.next_of("snapshot").await;
    let now = window.snapshot().await;
    assert_eq!(now.workspace.cue_lists[0].cues, [memo(7)]);
    assert!(now.revision > last);
    here.left_alone();
}

/// Esc in the window goes out as the show's own panic, between the parts of a long edit and ahead
/// of the rest, though the show computer reads nothing for a while; and it is dated when it was
/// pressed, on the show computer's clock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_overtakes_what_waits_for_a_show_computer_that_does_not_read() {
    let (here, host) = (here(|_| {}), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    // More than the sockets hold: the show computer does not read.
    let notes = "x".repeat(900_000);
    for _ in 0..8 {
        let property = CueProperty::Notes {
            value: notes.clone(),
            runs: Vec::new(),
        };
        let command = Box::new(Command::SetCueProperty {
            id: id(1),
            property,
        });
        window.ask(|id| ClientMessage::Command {
            id,
            command,
            coalesce: None,
        });
    }
    let go_asked = window.transport(go());
    window.ask(|id| ClientMessage::Panic { id });
    // Called off at once, though nothing can be sent.
    let (off, how) = window.answer().await;
    assert_eq!((off, how), (go_asked, Err(ErrorCode::CommandRefused)));
    let mut edits = 0;
    let sent = loop {
        match guard("a message", line.message()).await.unwrap() {
            (ClientMessage::Command { .. }, _) => edits += 1,
            (ClientMessage::Transport { action, .. }, sent) => {
                assert_eq!(action, TransportAction::Panic);
                break sent;
            }
            (other, _) => panic!("{other:?}"),
        }
    };
    assert!(edits < 8, "it waited for {edits} edits");
    let sent = sent.expect("dated");
    assert!((49_000..50_000 + 60_000).contains(&sent), "{sent}");
    here.left_alone();
}

/// A press that lay here unread, as this computer stood still, is dated when the app sent it: the show
/// computer sees how old it is. One the app has given up on goes nowhere, but for a stop, also one beside a
/// start in a batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_read_late_here_is_as_old_as_it_is() {
    let (here, host) = (here(|_| {}), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    let steady = openlab_adapters::steady_ms().unwrap();
    let pressed = |id, action, ago| {
        let sent_ms = steady - ago;
        let timing = Timing {
            sent_ms,
            until_ms: sent_ms + 10_000,
        };
        let id = RequestId(id);
        let message = ClientMessage::Transport { id, action };
        window.show.ask(message, Some(timing), &window.to);
    };
    pressed(1, go(), 30_000);
    pressed(2, TransportAction::StopAll, 30_000);
    pressed(3, go(), 5000);
    pressed(4, go(), 0);
    let pause = TransportAction::Pause { cue: id(1) };
    let stop = TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    };
    let start = TransportAction::Start {
        cue: id(3),
        audition: false,
    };
    let actions = vec![pause.clone(), start, stop.clone()];
    pressed(5, TransportAction::Batch { actions }, 30_000);
    assert_eq!(window.answer().await, (1, Err(ErrorCode::Overdue)));
    assert_eq!(window.answer().await, (5, Err(ErrorCode::Overdue)));
    let mut dates = Vec::new();
    for wanted in [TransportAction::StopAll, go(), go()] {
        let (message, sent) = guard("a message", line.message()).await.unwrap();
        assert!(matches!(&message, ClientMessage::Transport { action, .. } if *action == wanted));
        dates.push(sent.expect("dated"));
    }
    let apart = dates[2] - dates[1];
    assert!((4990..6000).contains(&apart), "{dates:?}");
    let (stops, _) = guard("the stops", line.message()).await.unwrap();
    let actions = vec![pause, stop];
    assert!(
        matches!(&stops, ClientMessage::Transport { action, .. } if *action == TransportAction::Batch { actions: actions.clone() }),
        "{stops:?}"
    );
    here.left_alone();
}

/// A window may ask about this computer too, and gets that from here; what only the show
/// computer may do is refused without a word to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_about_this_computer_never_crosses_the_link() {
    let (here, host) = (here(|_| {}), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    let request = Request::ListDevices;
    window.ask(|id| ClientMessage::Request { id, request });
    window.ask(|id| ClientMessage::Hotkey {
        id,
        key: "a".into(),
        modifiers: Default::default(),
        phase: Default::default(),
    });
    assert_eq!(window.answer().await, (2, Err(ErrorCode::HostOnly)));
    window.transport(TransportAction::StopAll);
    assert!(matches!(
        line.heard().await,
        ClientMessage::Transport { .. }
    ));
    let beside = here.asks().beside.clone();
    assert_eq!(beside.len(), 1);
    // Leaving says so to the show computer, and closes the window.
    window.show.leave(RequestId(77), &window.to.clone());
    let left = guard("the end", line.message()).await;
    assert!(matches!(left, Err(LinkError::Closed)), "{left:?}");
    window.next_of("closed").await;
    let answers: Vec<_> = [window.answer().await, window.answer().await].into();
    assert_eq!(answers[0], (3, Err(ErrorCode::OutcomeUnknown)));
    assert_eq!(answers[1], (77, Ok(OkBody::default())));
    assert_eq!(here.list(), []);
    here.left_alone();
}

/// A show computer that lets nobody change its settings, as one of an older openLab, says so to
/// whoever tries: here nothing has changed, and the show goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_show_computer_that_refuses_its_settings_leaves_them_as_they_are_here() {
    let (here, host) = (here(|_| {}), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    let before = window.snapshot().await.workspace.settings;
    let setting = openlab_core::WorkspaceSetting::PanicDuration { value: 9.0 };
    let command = Box::new(Command::SetWorkspaceSetting { setting });
    let asked = window.ask(|id| ClientMessage::Command {
        id,
        command,
        coalesce: None,
    });
    let request = Request::ListPatchMappings;
    let listed = window.ask(|id| ClientMessage::Request { id, request });
    for _ in 0..2 {
        let id = line.heard().await.request_id().unwrap();
        let outcome = Outcome::Error(GuestRefusal::HostOnly.into());
        line.say(&ServerMessage::Result { id, outcome }).await;
    }
    let mut answers = [window.answer().await, window.answer().await];
    answers.sort_by_key(|(id, _)| *id);
    assert_eq!(answers[0], (asked, Err(ErrorCode::HostOnly)));
    assert_eq!(answers[1], (listed, Err(ErrorCode::HostOnly)));
    assert_eq!(window.snapshot().await.workspace.settings, before);
    here.left_alone();
}

/// Whatever the show computer sends, only this show is affected: it is dropped and tried again.
/// Nothing it said that no engine says reaches a window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hostile_show_computer_costs_its_own_show_only() {
    let (here, host) = (here(|c| c.tries = 100), host().await);
    let (mut window, mut line) = here.joined(&host).await;
    let too_long = u32::try_from(MAX_PART_FRAME_BYTES + 1)
        .unwrap()
        .to_be_bytes();
    let bad: Vec<Vec<u8>> = vec![
        too_long.to_vec(),
        vec![0, 0, 0, 1, 99],
        FromHost::Welcome(host.me()).encode(),
        FromHost::Part {
            end: End::Whole,
            bytes: b"{\"type\":\"nothing\"}".to_vec(),
        }
        .encode(),
        FromHost::Part {
            end: End::Whole,
            bytes: vec![0xff; 9],
        }
        .encode(),
        FromHost::Part {
            end: End::Whole,
            bytes: "[".repeat(16_000).into_bytes(),
        }
        .encode(),
        // More pings than are ever answered at once.
        (0..200_000)
            .flat_map(|seq| FromHost::Ping { seq, clock_ms: 0 }.encode())
            .collect(),
    ];
    for bytes in bad {
        line.wires.put(bytes);
        // Until the link is ended from the other side.
        let end = async { while line.wires.next().await.is_ok() {} };
        guard("the link to be dropped", end).await;
        line = host.serve(vec![memo(1)]).await;
        window.next_of("snapshot").await;
    }
    // A show no engine has, on a link that is up and on a new one.
    let twice = || show(vec![group(1, vec![memo(1)])]);
    let snapshot = Box::new(snapshot_of(twice(), 9));
    line.say(&ServerMessage::Snapshot { snapshot }).await;
    let mut line = host.accept().await;
    line.seat().await;
    line.whole(twice()).await;
    let mut line = host.serve(vec![memo(1)]).await;
    while window.next_of("remote_show").await["state"]["link"]["type"] != "connected" {}
    assert_eq!(
        window.snapshot().await.workspace.cue_lists[0].cues,
        [memo(1)]
    );

    // Paths, and what is none of a guest's business.
    let mut cue = memo(1);
    cue.notes = "/etc/passwd".into();
    line.changed(cue).await;
    let document = DocumentState {
        path: Some("/etc/passwd".into()),
        ..DocumentState::default()
    };
    line.say(&ServerMessage::Document { document }).await;
    let doc = DocId(0);
    line.say(&ServerMessage::Closed { doc }).await;
    line.say(&ServerMessage::Workspaces { workspaces: vec![] })
        .await;
    line.say(&ServerMessage::Log {
        level: LogLevel::Error,
        message: "x".into(),
    })
    .await;
    line.say(&ServerMessage::Meters {
        outputs: vec![],
        cues: vec![],
    })
    .await;
    assert_eq!(
        window.next_of("document").await["document"]["path"],
        ":/passwd"
    );
    assert_eq!(window.next().await["type"], "meters");
    here.left_alone();
}

/// A show computer that sends without end is read at a bounded rate, whatever it sends; and a
/// window that does not keep up is only marked to take the show anew, as with a show here. The
/// apps' list is told of a changing name now and then, not every time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_fills_nothing_here() {
    let every = Duration::from_secs(3600);
    let (here, host) = (here(|c| c.list_every = every), host().await);
    let mut app = here.hub.register(None, false);
    let (mut window, mut line) = here.joined(&host).await;
    let before = std::iter::from_fn(|| app.rx.try_recv().ok()).count();
    assert_eq!(before, 1, "the joined show");
    window.transport(go());
    let asked = line.heard().await.request_id().unwrap();
    for seq in 1..=3000 {
        let changes = vec![RuntimeChange::GoProtection { active: true }];
        line.say(&ServerMessage::Runtime { seq, changes }).await;
        let document = DocumentState {
            dirty: seq % 2 == 0,
            ..DocumentState::default()
        };
        line.say(&ServerMessage::Document { document }).await;
    }
    line.say(&ok(asked, None)).await;
    window.answer().await.1.unwrap();
    assert!(window.broadcasts.lagged.load(Ordering::Acquire));
    assert!(window.broadcasts.rx.len() <= crate::net::hub::CLIENT_QUEUE);
    assert_eq!(window.snapshot().await.runtime_seq, 3001);
    assert!(app.rx.try_recv().is_err() && !app.lagged.load(Ordering::Acquire));
    here.left_alone();
}

/// Nobody waits for ever: a show computer that says nothing is dropped, and so is one that does
/// not read; joining one that does not answer ends, as does joining from a window that is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn silence_is_an_answer() {
    let short = Duration::from_millis(50);
    let (here_, host_) = (here(|c| c.silence = short), host().await);
    let (mut window, line) = here_.joined(&host_).await;
    let state = window.next_of("remote_show").await;
    assert_eq!(state["state"]["link"]["type"], "retrying");
    drop(line);
    here_.left_alone();

    let (here_, host_) = (here(|c| c.connect_timeout = short), host().await);
    here_.know(&host_);
    let outcome = here_.join(&host_, None).await;
    assert_eq!(refused(outcome), ErrorCode::HostUnreachable);

    let (here_, host_) = (here(|_| {}), host().await);
    here_.know(&host_);
    let (to, answers) = reply_channel();
    here_.relay.join(RequestId(1), asked(&host_, None), &to);
    let (tcp, _) = guard("the caller", host_.socket.accept()).await.unwrap();
    drop((to, answers));
    let gone = async {
        let mut byte = [0; 4096];
        loop {
            tcp.readable().await.unwrap();
            match tcp.try_read(&mut byte) {
                Ok(0) => return,
                Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => return,
                _ => {}
            }
        }
    };
    guard("the caller to hang up", gone).await;
}

/// How many can be joined is limited, each refusal of a join has its code, and of several shows
/// the app is asked which.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_refusal_of_a_join_has_its_code() {
    let (here, host) = (here(|_| {}), host().await);
    here.know(&host);
    for (why, code) in [
        (Refusal::Version, ErrorCode::OtherVersion),
        (Refusal::CodeNeeded, ErrorCode::CodeNeeded),
        (Refusal::WrongCode, ErrorCode::WrongCode),
        (Refusal::Locked, ErrorCode::JoinLocked),
        (Refusal::NoAccess, ErrorCode::NoAccess),
        (Refusal::Full, ErrorCode::CommandRefused),
        (Refusal::NotKept, ErrorCode::CommandRefused),
    ] {
        let (outcome, hello) = tokio::join!(here.join(&host, None), host.refuse(why));
        assert_eq!(hello.name, "Laptop");
        if let Outcome::Error(e) = &outcome {
            let version = (why == Refusal::Version).then_some("9.9");
            assert_eq!(e.version.as_deref(), version);
        }
        assert_eq!(refused(outcome), code);
    }
    let choose = async {
        let mut line = host.accept().await;
        line.frame().await.unwrap();
        let shows = (0..100)
            .map(|n| SharedShow {
                workspace_id: WorkspaceId(uuid::Uuid::from_u128(n)),
                name: format!("a\u{202e}{n}"),
            })
            .collect();
        let data = Some(ResultData::SharedShows { shows });
        let revision = None;
        let outcome = Outcome::Ok(OkBody { revision, data });
        let id = LINK_ID;
        line.say(&ServerMessage::Result { id, outcome }).await;
        line
    };
    let (outcome, _line) = tokio::join!(here.join(&host, None), choose);
    let Outcome::Ok(OkBody {
        data: Some(ResultData::SharedShows { shows }),
        ..
    }) = outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        (shows.len(), shows[7].name.as_str()),
        (MAX_SHOWS_LISTED, "a7")
    );

    let mut lines = Vec::new();
    for _ in 0..MAX_REMOTE_SHOWS {
        let host = super::tests::host().await;
        lines.push((here.joined(&host).await, host));
    }
    here.know(&host);
    assert_eq!(
        refused(here.join(&host, None).await),
        ErrorCode::CommandRefused
    );
    here.left_alone();
}

/// A computer joined before is found by its key though it has another address now, with no code.
/// An announcement that only claims to be it gains nothing: whoever answers there has another
/// key, and is told nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_found_show_is_joined_by_the_key_of_its_computer_and_a_false_one_is_refused() {
    let (here, booth, thief) = (here(|_| {}), host().await, host().await);
    here.know(&booth);
    here.asks().known[0].address = "192.0.2.10".into();
    let tag = tag_of(&booth.identity.key(), show(vec![]).id);
    let found = |at: &Host| Wanted {
        found: Some(tag.clone()),
        ..asked(at, None)
    };
    let meet = async {
        let (tcp, _) = thief.socket.accept().await.unwrap();
        assert!(Link::accept(&thief.tls, tcp).await.is_err(), "it hung up");
    };
    let (outcome, ()) = tokio::join!(here.join_as(found(&thief)), meet);
    assert_eq!(refused(outcome), ErrorCode::HostChanged);

    let (outcome, _line) = tokio::join!(here.join_as(found(&booth)), booth.serve(vec![memo(1)]));
    let doc = opened(outcome);
    assert_eq!(opened(here.join_as(found(&booth)).await), doc, "it is open");
    // Another show of that computer is not the one that is open.
    let other = tag_of(
        &booth.identity.key(),
        WorkspaceId(uuid::Uuid::from_u128(99)),
    );
    let other = Wanted {
        found: Some(other),
        ..asked(&booth, None)
    };
    assert_eq!(
        refused(here.join_as(other).await),
        ErrorCode::CommandRefused
    );
    // A computer that was never joined needs a code, whatever it is called.
    let stranger = Wanted {
        found: Some(tag_of(&thief.identity.key(), show(vec![]).id)),
        ..asked(&thief, None)
    };
    assert_eq!(refused(here.join_as(stranger).await), ErrorCode::CodeNeeded);
    here.left_alone();
}

/// The show that was chosen in the list has gone meanwhile and its computer shares one other: that
/// one is offered, never opened unasked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_show_than_the_chosen_one_is_offered_and_not_opened() {
    let (here, booth) = (here(|_| {}), host().await);
    here.know(&booth);
    let gone = WorkspaceId(uuid::Uuid::from_u128(99));
    let wanted = Wanted {
        found: Some(tag_of(&booth.identity.key(), gone)),
        ..asked(&booth, None)
    };
    let (outcome, _line) = tokio::join!(here.join_as(wanted), booth.serve(vec![memo(1)]));
    let Outcome::Ok(OkBody {
        data: Some(ResultData::SharedShows { shows }),
        ..
    }) = outcome
    else {
        panic!("{outcome:?}");
    };
    let offered: Vec<_> = shows.iter().map(|s| s.workspace_id).collect();
    assert_eq!(offered, [show(vec![]).id]);
    assert_eq!(here.list(), [], "nothing was opened");
    here.left_alone();
}
