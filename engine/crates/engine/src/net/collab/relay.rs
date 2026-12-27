// SPDX-License-Identifier: GPL-3.0-or-later

//! Shows on other computers, joined from this one (NET-06): each is offered to the app here as
//! one more workspace. Everything runs on threads of its own, started by the first join. The
//! control thread has no part in it but to keep the list of show computers and hand out a doc
//! id, so nothing the network does reaches a show that is open here.
//!
//! - A window's messages go to the show's task through a [`ShowHandle`], and from there to the
//!   show computer (`outbox`); it is served from a copy of the show (`copy`), and gets broadcasts
//!   through the hub, as from a show here.
//! - A link that drops is tried again, a bounded number of times, always with the key the show
//!   computer was known by. One the show computer ended is not.
//! - Whatever a show computer sends passes the filter for guests here too
//!   ([`openlab_core::guest_message`]), so no path but one inside its show folder is ever named.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Sender;
use openlab_core::protocol::{
    ClientMessage, DocId, ErrorBody, ErrorCode, LogLevel, MAX_SHOWN_SELECTION, OkBody, Outcome,
    PROTOCOL_VERSION, PersonSelection, RemoteEnd, RemoteLink, RemoteShowState, Request, RequestId,
    ResultData, ServerMessage, SharedShow, Snapshot, Timing, TransportAction, WorkspaceInfo,
    encode_client,
};
use openlab_core::{
    CollabAddress, CollabCode, CollabHost, CollabKey, CollabRight, CollabRights, CueId, GuestClass,
    GuestRefusal, GuestRights, NEW_GUEST_RIGHTS, ShowTag, WorkspaceId, expires, guest_message,
    message_class, stops_of_batch, workspace_shown_name,
};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::copy::{Applied, Copy, Unusable};
use super::find::{is_of, tag_of};
use super::keys::{Identity, KeyFile};
use super::link::{Credential, Ended, HostInfo, JoinError, LinkError, connect};
use super::outbox::{Asked, NOT_SENT, Outbox};
use super::peer::{Peer, Said};
use super::wire::{
    Bye, End, FromGuest, Hello, Refusal, Stream, WireError, fit, shown_computer_name,
};
use crate::control::guests::{ASK_WAIT, MAX_GUESTS, started};
use crate::control::hosts::HostMail;
use crate::control::{Inbox, Outgoing, ReplyTx, reply, reply_channel};
use crate::lock;
use crate::net::hub::Hub;

/// Shows on other computers joined at once.
const MAX_REMOTE_SHOWS: usize = 4;
/// Joins under way at once.
const MAX_JOINS: usize = 4;
/// Of what a show computer calls a show, bytes.
const MAX_SHOWN_NAME: usize = 1024;
/// Shows of one computer to choose from; no engine has so many open.
const MAX_SHOWS_LISTED: usize = 64;
/// How long the control loop may take to answer the relay.
const CONTROL_WAIT: Duration = Duration::from_secs(10);
/// How long leaving a show politely may take.
const LEAVE_WAIT: Duration = Duration::from_secs(1);
/// The ids on the link that no window's message has: the answer to `Join`, the first snapshot.
const LINK_ID: RequestId = RequestId(0);

/// What joining shows needs. The durations are for production; tests shorten them.
#[derive(Clone, Debug)]
pub struct RelayConfig {
    /// This computer's key pair (`AppDirs::collab_key_path`).
    pub key_file: PathBuf,
    /// This computer's name, as the show computers see it.
    pub name: String,
    /// From a try to reach the address to the end of the hellos.
    pub connect_timeout: Duration,
    /// From there to having the whole show.
    pub join_timeout: Duration,
    /// How long to wait more once its operator is asked whether to let this computer in: longer
    /// than the show computer does.
    pub ask_timeout: Duration,
    /// A show computer that is not heard for this long is gone. It pings every 10 s.
    pub silence: Duration,
    /// Writing that makes no progress for this long ends the link.
    pub write_timeout: Duration,
    /// Before each new try after a link dropped; the last one is for all that follow. A joining
    /// that is told to wait tries after each of them once.
    pub retry_after: Vec<Duration>,
    /// Tries until the show is given up.
    pub tries: usize,
    /// A link that held for this long starts the tries afresh.
    pub settled: Duration,
    /// The app is told of a changed name or unsaved state at most this often.
    pub list_every: Duration,
}

impl RelayConfig {
    pub fn new(key_file: PathBuf, name: String) -> Self {
        Self {
            key_file,
            name,
            connect_timeout: Duration::from_secs(15),
            join_timeout: Duration::from_secs(120),
            ask_timeout: ASK_WAIT + Duration::from_secs(60),
            silence: Duration::from_secs(30),
            write_timeout: Duration::from_secs(10),
            // A show computer takes the same one again after a second at the soonest.
            retry_after: [2, 4, 8, 15, 30].map(Duration::from_secs).to_vec(),
            // About ten minutes: a show computer that is started again is back by then.
            tries: 20,
            settled: Duration::from_secs(60),
            list_every: Duration::from_millis(500),
        }
    }

    fn retry_after(&self, tried: usize) -> Duration {
        let after = self.retry_after.get(tried).or(self.retry_after.last());
        after.copied().unwrap_or_default()
    }
}

enum Threads {
    NotStarted,
    Running(tokio::runtime::Runtime),
    Stopped,
}

/// A joined show, as the others see it.
struct Entry {
    host: CollabKey,
    to: mpsc::UnboundedSender<FromApp>,
    info: WorkspaceInfo,
}

struct Shared {
    config: RelayConfig,
    hub: Arc<Hub>,
    inbox: Sender<Inbox>,
    threads: Mutex<Threads>,
    shows: Mutex<BTreeMap<DocId, Entry>>,
    joins: Arc<Semaphore>,
    /// The joins under way, to be given up.
    joining: Mutex<Vec<(Asked, Arc<Notify>)>>,
}

/// Every show on another computer. Dropping it leaves them.
pub(in crate::net) struct Relay(Arc<Shared>);

/// From a window here to a show's task. As many wait as its connection has unanswered.
enum FromApp {
    Ask {
        message: ClientMessage,
        asked: Asked,
        at: Instant,
        /// Its sender waits for the answer no longer.
        overdue: bool,
    },
    Leave(Asked),
}

/// The way to one show's task.
#[derive(Clone)]
pub(in crate::net) struct ShowHandle(mpsc::UnboundedSender<FromApp>);

impl ShowHandle {
    /// Hands over what a window asks for; it is answered on `to`, whatever becomes of it.
    /// `timing`: what it says of when it was sent, which may be long ago if this computer stood still.
    pub(in crate::net) fn ask(&self, message: ClientMessage, timing: Option<Timing>, to: &ReplyTx) {
        let Some(id) = message.request_id() else {
            return;
        };
        let asked = Asked { id, to: to.clone() };
        let clock = timing.and_then(|timing| Some((timing, openlab_adapters::steady_ms()?)));
        let (at, overdue) = clock.map_or((Instant::now(), false), |(timing, now_ms)| {
            let age = Duration::from_millis(now_ms.saturating_sub(timing.sent_ms));
            let now = Instant::now();
            (
                now.checked_sub(age).unwrap_or(now),
                now_ms >= timing.until_ms,
            )
        });
        self.send(FromApp::Ask {
            message,
            asked,
            at,
            overdue,
        });
    }

    /// Leaves the show: on its own computer it goes on.
    pub(in crate::net) fn leave(&self, id: RequestId, to: &ReplyTx) {
        self.send(FromApp::Leave(Asked { id, to: to.clone() }));
    }

    fn send(&self, message: FromApp) {
        if let Err(back) = self.0.send(message) {
            back.0.too_late();
        }
    }
}

impl FromApp {
    /// The show was left or ended meanwhile.
    fn too_late(self) {
        match self {
            Self::Ask { asked, .. } | Self::Leave(asked) => {
                asked.refuse(ErrorCode::NoWorkspace, "that show is not joined any more");
            }
        }
    }
}

/// What `join_show` asks for.
pub(in crate::net) struct Wanted {
    pub address: String,
    pub code: Option<CollabCode>,
    pub workspace: Option<WorkspaceId>,
    /// The announcement it was chosen by. It is not believed: it says which key to ask for, and
    /// which of several shows is meant.
    pub found: Option<ShowTag>,
}

impl Relay {
    /// Starts nothing: the first join does.
    pub(in crate::net) fn new(config: RelayConfig, hub: Arc<Hub>, inbox: Sender<Inbox>) -> Self {
        Self(Arc::new(Shared {
            config,
            hub,
            inbox,
            threads: Mutex::new(Threads::NotStarted),
            shows: Mutex::default(),
            joins: Arc::new(Semaphore::new(MAX_JOINS)),
            joining: Mutex::default(),
        }))
    }

    /// The show `doc`, if it is one of these.
    pub(in crate::net) fn show(&self, doc: DocId) -> Option<ShowHandle> {
        (lock(&self.0.shows).get(&doc)).map(|show| ShowHandle(show.to.clone()))
    }

    /// `join_show`, answered on `to`.
    pub(in crate::net) fn join(&self, id: RequestId, wanted: Wanted, to: &ReplyTx) {
        let asked = Asked { id, to: to.clone() };
        let Ok(place) = self.0.joins.clone().try_acquire_owned() else {
            let why = "this computer is joining other shows";
            return asked.refuse(ErrorCode::CommandRefused, why);
        };
        let handle = match self.0.runtime() {
            Ok(handle) => handle,
            Err(why) => return asked.refuse(ErrorCode::Internal, &why),
        };
        let shared = Arc::clone(&self.0);
        let under_way = UnderWay::new(&self.0, &asked);
        handle.spawn(async move {
            let waiting = |host: &str| {
                let host = host.to_owned();
                reply(&asked.to, ServerMessage::JoinWaiting { join: id, host });
            };
            let joined = tokio::select! {
                // Nobody waits for the show any more.
                () = asked.to.closed() => return,
                () = under_way.given_up.notified() => {
                    return asked.refuse(ErrorCode::Cancelled, "joining was given up");
                }
                joined = shared.join(wanted, &waiting) => joined,
            };
            drop(under_way);
            drop(place);
            let ok = |data| {
                let (revision, data) = (None, Some(data));
                asked.answer(Outcome::Ok(OkBody { revision, data }));
            };
            match joined {
                Err(error) => asked.answer(Outcome::Error(error)),
                Ok(Joined::Choose(shows)) => ok(ResultData::SharedShows { shows }),
                Ok(Joined::Already(doc)) => ok(ResultData::Opened { doc }),
                Ok(Joined::Show(show, peer)) => {
                    let doc = show.listed.doc;
                    ok(ResultData::Opened { doc });
                    show.run(*peer).await;
                }
            }
        });
    }

    /// `cancel_join`: gives up the join asked for as `join` on the connection of `to`.
    pub(in crate::net) fn cancel(&self, id: RequestId, join: RequestId, to: &ReplyTx) {
        for (asked, given_up) in lock(&self.0.joining).iter() {
            if asked.id == join && asked.to.same_channel(to) {
                given_up.notify_one();
            }
        }
        Asked { id, to: to.clone() }.answer(Outcome::Ok(OkBody::default()));
    }

    pub(in crate::net) fn stop(&self) {
        let before = std::mem::replace(&mut *lock(&self.0.threads), Threads::Stopped);
        if let Threads::Running(runtime) = before {
            // Every link's socket closes with it, which is all a show computer needs.
            runtime.shutdown_background();
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A join's place among those that can be given up.
struct UnderWay {
    shared: Arc<Shared>,
    given_up: Arc<Notify>,
}

impl UnderWay {
    fn new(shared: &Arc<Shared>, asked: &Asked) -> Self {
        let given_up = Arc::new(Notify::new());
        let (id, to) = (asked.id, asked.to.clone());
        lock(&shared.joining).push((Asked { id, to }, Arc::clone(&given_up)));
        Self {
            shared: Arc::clone(shared),
            given_up,
        }
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let mut joining = lock(&self.shared.joining);
        joining.retain(|(_, given_up)| !Arc::ptr_eq(given_up, &self.given_up));
    }
}

/// Told the name of a show computer whose operator is asked whether to let this one in.
type Waiting<'a> = &'a (dyn Fn(&str) + Send + Sync);

enum Joined {
    Show(Box<Show>, Box<Peer>),
    /// The computer shares several.
    Choose(Vec<SharedShow>),
    /// That show is joined.
    Already(DocId),
}

impl Shared {
    fn runtime(&self) -> Result<tokio::runtime::Handle, String> {
        let mut threads = lock(&self.threads);
        if matches!(*threads, Threads::NotStarted) {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("openlab-join")
                // Reading the key, stretching a code, looking a name up.
                .max_blocking_threads(8)
                .enable_io()
                .enable_time()
                .build()
                .map_err(|e| format!("shows cannot be joined: {e}"))?;
            *threads = Threads::Running(runtime);
        }
        match &*threads {
            Threads::Running(runtime) => Ok(runtime.handle().clone()),
            _ => Err("the engine is shutting down".into()),
        }
    }

    fn log(&self, level: LogLevel, message: String) {
        let _ = self.inbox.send(Inbox::Log { level, message });
    }

    /// Asks the control loop.
    async fn control<T>(&self, mail: impl FnOnce(oneshot::Sender<T>) -> HostMail) -> Option<T> {
        let (answer, answered) = oneshot::channel();
        let _ = self.inbox.send(Inbox::Hosts(mail(answer)));
        timeout(CONTROL_WAIT, answered).await.ok()?.ok()
    }

    /// Tells the app connections which shows there are. In step with every change of the list.
    fn change_list(&self, change: impl FnOnce(&mut BTreeMap<DocId, Entry>)) {
        let mut shows = lock(&self.shows);
        change(&mut shows);
        self.hub
            .set_remote(shows.values().map(|show| show.info.clone()).collect());
    }

    async fn join(
        self: &Arc<Self>,
        wanted: Wanted,
        waiting: Waiting<'_>,
    ) -> Result<Joined, ErrorBody> {
        let Wanted {
            address: typed,
            code,
            workspace,
            found,
        } = wanted;
        let typed = typed.trim();
        let error = |code, why: &str| ErrorBody::new(code, why);
        let Some(address) = CollabAddress::parse(typed) else {
            return Err(error(ErrorCode::BadRequest, "not an address"));
        };
        let no_answer = || error(ErrorCode::Internal, "the engine did not answer");
        // A code is only ever used because it was typed. Without one the computer that was at
        // this address must be there again: its key says so. A show found on the network may be
        // one of a computer that had another address then.
        let credential = match code {
            Some(code) => Credential::Code(code),
            None => {
                let known = self.control(HostMail::Known).await.ok_or_else(no_answer)?;
                let same = |host: &CollabHost| {
                    CollabAddress::parse(&host.address).is_some_and(|known| {
                        known.port == address.port && known.host.eq_ignore_ascii_case(&address.host)
                    })
                };
                let claimed =
                    |host: &&CollabHost| found.as_ref().is_some_and(|f| is_of(f, &host.key));
                let host = known
                    .iter()
                    .find(claimed)
                    .or_else(|| known.iter().find(|h| same(h)));
                match host.cloned() {
                    Some(host) => Credential::Known(host.key),
                    None => {
                        let why = "a join code is needed the first time";
                        return Err(error(ErrorCode::CodeNeeded, why));
                    }
                }
            }
        };
        {
            let shows = lock(&self.shows);
            if let Credential::Known(key) = &credential
                && let Some((doc, show)) = shows.iter().find(|(_, show)| show.host == *key)
            {
                // It takes one link of each computer: a second would end the first.
                let there = show.info.workspace_id;
                if workspace.is_none_or(|wanted| wanted == there)
                    && found.as_ref().is_none_or(|f| tag_of(key, there) == *f)
                {
                    return Ok(Joined::Already(*doc));
                }
                let why = "another show on that computer is joined: leave it first";
                return Err(error(ErrorCode::CommandRefused, why));
            }
            if shows.len() >= MAX_REMOTE_SHOWS {
                return Err(too_many());
            }
        }
        let identity = self.identity().await?;
        let mut way = Way {
            identity,
            address,
            credential,
            workspace,
            typed: Some(typed.to_owned()),
        };
        let mut waited = 0;
        let up = loop {
            match self.link_up(&way, waiting).await {
                Ok(Found::Show(up)) => {
                    let (host, there) = (&up.host.key, &up.snapshot.workspace);
                    // The show that was chosen has gone meanwhile: another is not opened unasked.
                    if way.workspace.is_none()
                        && found.as_ref().is_some_and(|f| tag_of(host, there.id) != *f)
                    {
                        return Ok(Joined::Choose(vec![SharedShow {
                            workspace_id: there.id,
                            name: there.name.clone(),
                        }]));
                    }
                    break up;
                }
                Ok(Found::Choose(host, shows)) => {
                    let chosen = |show: &&SharedShow| {
                        found
                            .as_ref()
                            .is_some_and(|f| tag_of(&host, show.workspace_id) == *f)
                    };
                    match shows
                        .iter()
                        .find(chosen)
                        .filter(|_| way.workspace.is_none())
                    {
                        Some(show) => way.workspace = Some(show.workspace_id),
                        None => return Ok(Joined::Choose(shows)),
                    }
                    // The code is used up: this computer is known there now.
                    way.credential = Credential::Known(host);
                }
                // It joined a moment ago, to choose a show say, or before its engine was started
                // again: an app closes the window of a show that cannot be joined again.
                Err(NoLink { busy: true, .. }) if waited < self.config.retry_after.len() => {
                    sleep(self.config.retry_after(waited)).await;
                    waited += 1;
                }
                Err(no) => return Err(no.error),
            }
        };
        let doc = self.control(HostMail::NewDoc).await.ok_or_else(no_answer)?;
        way.typed = None;
        way.credential = Credential::Known(up.host.key.clone());
        way.workspace = Some(up.snapshot.workspace.id);
        let copy = Copy::new(up.snapshot, None).map_err(|Unusable| NoLink::lost().error)?;
        let (to, from_app) = mpsc::unbounded_channel();
        let show = Show {
            listed: Listed {
                shared: Arc::clone(self),
                doc,
                host: up.host.name,
                key: up.host.key.clone(),
            },
            address: typed.to_owned(),
            way,
            copy,
            rights: up.rights,
            chosen: None,
            pressed: BTreeSet::new(),
            up: true,
            outbox: Outbox::default(),
            from_app,
            tried: 0,
            selections: Vec::new(),
            snapshot_asked: false,
            list_at: None,
        };
        let mut entry = Some(Entry {
            host: up.host.key,
            to,
            info: show.info(),
        });
        self.change_list(|shows| {
            // Others may have been joined side by side.
            if shows.len() < MAX_REMOTE_SHOWS {
                shows.extend(entry.take().map(|entry| (doc, entry)));
            }
        });
        if entry.is_some() {
            return Err(too_many());
        }
        self.log(
            LogLevel::Info,
            format!("joined \"{}\" on {}", show.info().name, show.listed.host),
        );
        Ok(Joined::Show(Box::new(show), Box::new(up.peer)))
    }

    async fn identity(&self) -> Result<Arc<Identity>, ErrorBody> {
        let path = self.config.key_file.clone();
        let read = tokio::task::spawn_blocking(move || Identity::load_or_make(&path)).await;
        let io = |why: String| ErrorBody::new(ErrorCode::Io, why);
        let (identity, found) = read
            .map_err(|_| io("this computer's collaboration key could not be read".into()))?
            .map_err(|e| io(format!("shows cannot be joined: {e}")))?;
        if found == KeyFile::Replaced {
            let why = "this computer's collaboration key was damaged and has been replaced: every \
                       show computer needs a code again";
            self.log(LogLevel::Warn, why.into());
        }
        Ok(Arc::new(identity))
    }

    /// One try: to the show computer, a place at the show, and the whole of it.
    async fn link_up(&self, way: &Way, waiting: Waiting<'_>) -> Result<Found, NoLink> {
        let me = Hello {
            protocol: PROTOCOL_VERSION,
            version: env!("CARGO_PKG_VERSION").into(),
            name: self.config.name.clone(),
            proof: None,
        };
        let (host, port) = (way.address.host.as_str(), way.address.port);
        let limit = self.config.connect_timeout;
        let joined = connect(host, port, &way.identity, &way.credential, &me, limit).await?;
        let host = CollabHost {
            key: joined.host.key.clone(),
            name: joined.host.name.clone(),
            address: way.typed.clone().unwrap_or_default(),
        };
        let wires = joined.link.into_wires(self.config.write_timeout);
        let peer = Peer::new(wires, self.config.silence);
        let mut asked = false;
        let (at_once, let_in) = (self.config.join_timeout, self.config.ask_timeout);
        let seated = take_place(
            peer,
            way.workspace,
            joined.host,
            (at_once, let_in),
            |name| {
                asked = name.is_some();
                if let Some(name) = name {
                    waiting(name);
                }
            },
        )
        .await;
        // Also when it failed: the code is used up, and this computer is known there now. Not if
        // it was never let in.
        if way.typed.is_some() && !asked {
            let _ = self.inbox.send(Inbox::Hosts(HostMail::Joined(host)));
        }
        seated
    }
}

fn too_many() -> ErrorBody {
    let why = format!("at most {MAX_REMOTE_SHOWS} shows can be joined at once");
    ErrorBody::new(ErrorCode::CommandRefused, why)
}

/// How to reach a show.
#[derive(Clone)]
struct Way {
    identity: Arc<Identity>,
    address: CollabAddress,
    /// After the first join the key the show computer has proved: the code is forgotten.
    credential: Credential,
    workspace: Option<WorkspaceId>,
    /// On a first try, the address as it was typed, to be kept.
    typed: Option<String>,
}

struct Up {
    peer: Peer,
    host: HostInfo,
    rights: GuestRights,
    snapshot: Snapshot,
}

enum Found {
    Show(Box<Up>),
    /// With the key of the computer that has them.
    Choose(CollabKey, Vec<SharedShow>),
}

/// Why a try failed.
struct NoLink {
    /// For whoever asked to join.
    error: ErrorBody,
    /// That is the end of the show; `None`: it may work the next time.
    end: Option<RemoteEnd>,
    /// The show computer only asks to wait a moment.
    busy: bool,
}

impl NoLink {
    fn over(code: ErrorCode, why: impl Into<String>, end: RemoteEnd) -> Self {
        Self {
            error: ErrorBody::new(code, why),
            end: Some(end),
            busy: false,
        }
    }

    fn again(why: impl Into<String>) -> Self {
        Self {
            error: ErrorBody::new(ErrorCode::HostUnreachable, why),
            end: None,
            busy: false,
        }
    }

    fn lost() -> Self {
        Self::again("the show computer did not send the show")
    }
}

impl From<JoinError> for NoLink {
    fn from(error: JoinError) -> Self {
        let why = error.to_string();
        match error {
            JoinError::Unreachable(_) | JoinError::TimedOut | JoinError::Link(_) => {
                Self::again(why)
            }
            JoinError::NotTheKnownComputer => {
                Self::over(ErrorCode::HostChanged, why, RemoteEnd::HostChanged)
            }
            JoinError::HostUnproven => {
                Self::over(ErrorCode::WrongCode, why, RemoteEnd::HostChanged)
            }
            JoinError::Refused {
                why: refusal,
                version,
                ..
            } => match refusal {
                Refusal::Version => {
                    let mut no = Self::over(ErrorCode::OtherVersion, why, RemoteEnd::OtherVersion);
                    no.error.version = Some(version);
                    no
                }
                Refusal::CodeNeeded => Self::over(ErrorCode::CodeNeeded, why, RemoteEnd::Forgotten),
                Refusal::WrongCode => Self::over(ErrorCode::WrongCode, why, RemoteEnd::Forgotten),
                Refusal::Locked => Self::over(ErrorCode::JoinLocked, why, RemoteEnd::Forgotten),
                Refusal::NoAccess => Self::over(ErrorCode::NoAccess, why, RemoteEnd::AccessEnded),
                Refusal::Wait => Self {
                    busy: true,
                    ..Self::again(why)
                },
                Refusal::Full | Refusal::NotKept => {
                    Self::over(ErrorCode::CommandRefused, why, RemoteEnd::Refused)
                }
            },
        }
    }
}

/// Why a show the show computer ended is over.
fn end_of(bye: Bye) -> RemoteEnd {
    match bye {
        Bye::ShowClosed => RemoteEnd::ShowClosed,
        Bye::Off | Bye::AccessEnded => RemoteEnd::AccessEnded,
        Bye::Forgotten => RemoteEnd::Forgotten,
        Bye::Replaced => RemoteEnd::Replaced,
    }
}

/// Asks for a place at `workspace` and for the whole show, for as long as `limits` says: to be
/// answered or sent the show, and to be let in. `letting_in` is told the show computer's name
/// when its operator is asked, and `None` when they said yes.
async fn take_place(
    mut peer: Peer,
    workspace: Option<WorkspaceId>,
    host: HostInfo,
    limits: (Duration, Duration),
    mut letting_in: impl FnMut(Option<&str>),
) -> Result<Found, NoLink> {
    peer.put(&FromGuest::Join { workspace });
    let (mut placed, mut asked, mut waits) = (false, false, false);
    let mut until = Instant::now() + limits.0;
    // Until it says more.
    let mut rights = GuestRights::new(NEW_GUEST_RIGHTS, false);
    loop {
        if placed && !asked && peer.room() {
            asked = true;
            peer.put(&snapshot_request());
        }
        let said = tokio::time::timeout_at(until, peer.next());
        let message = match said.await.map_err(|_| NoLink::lost())? {
            Ok(Said::Room) => continue,
            // Once: another would put off the end.
            Ok(Said::Asked) if !placed && !waits => {
                waits = true;
                until = Instant::now() + limits.1;
                letting_in(Some(&host.name));
                continue;
            }
            Ok(Said::Asked) => continue,
            Ok(Said::Rights(now)) => {
                rights = now;
                continue;
            }
            Ok(Said::Message(message, _)) => *message,
            Err(Ended::Bye(why)) => {
                let text = "the show computer ended the link";
                return Err(NoLink::over(ErrorCode::NoAccess, text, end_of(why)));
            }
            Err(Ended::Lost(_) | Ended::Silent) => return Err(NoLink::lost()),
        };
        // The one answer the filter for guests' messages does not let through.
        if let ServerMessage::Result {
            id: LINK_ID,
            outcome:
                Outcome::Ok(OkBody {
                    data: Some(ResultData::SharedShows { shows }),
                    ..
                }),
        } = message
        {
            letting_in(None);
            let shown = shows.into_iter().take(MAX_SHOWS_LISTED);
            let shown = shown.map(|show| SharedShow {
                name: fit(&show.name, MAX_SHOWN_NAME),
                ..show
            });
            return Ok(Found::Choose(host.key, shown.collect()));
        }
        match guest_message(message) {
            Some(ServerMessage::Result {
                id: LINK_ID,
                outcome,
            }) if !placed => match outcome {
                Outcome::Ok(_) => {
                    placed = true;
                    until = Instant::now() + limits.0;
                    letting_in(None);
                }
                Outcome::Error(e) => {
                    return Err(match e.code {
                        ErrorCode::NoAccess => {
                            NoLink::over(e.code, e.message, RemoteEnd::AccessEnded)
                        }
                        ErrorCode::CodeNeeded => {
                            NoLink::over(e.code, e.message, RemoteEnd::Forgotten)
                        }
                        code @ (ErrorCode::NotLetIn | ErrorCode::NobodyAnswered) => {
                            NoLink::over(code, e.message, RemoteEnd::Refused)
                        }
                        _ => NoLink::over(ErrorCode::CommandRefused, e.message, RemoteEnd::Refused),
                    });
                }
            },
            Some(ServerMessage::Snapshot { snapshot }) if asked => {
                let snapshot = *snapshot;
                return Ok(Found::Show(Box::new(Up {
                    peer,
                    host,
                    rights,
                    snapshot,
                })));
            }
            // Nothing means anything before the snapshot.
            _ => {}
        }
    }
}

fn snapshot_request() -> FromGuest {
    let message = ClientMessage::Request {
        id: LINK_ID,
        request: Request::Snapshot,
    };
    FromGuest::Part {
        stream: Stream::Ordered,
        end: End::Whole,
        sent: None,
        bytes: encode_client(&message).unwrap_or_default().into_bytes(),
    }
}

/// A show's place in the list. However its task ends, by a fault too, its windows are told that
/// it is closed and it is in the list no more.
struct Listed {
    shared: Arc<Shared>,
    doc: DocId,
    /// The show computer's name and its key.
    host: String,
    key: CollabKey,
}

impl Drop for Listed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let text = "a fault ended a show joined on another computer; everything else goes on";
            self.shared.log(LogLevel::Error, text.into());
        }
        let doc = self.doc;
        self.shared.change_list(|shows| {
            shows.remove(&doc);
        });
        self.deliver(ServerMessage::Closed { doc });
    }
}

impl Listed {
    /// To the show's windows here.
    fn deliver(&self, message: ServerMessage) {
        self.shared.hub.deliver(&Outgoing::doc(self.doc, message));
    }
}

/// How a show's time with a link, or without one, is over.
enum Over {
    /// It was left from here.
    Left(Asked),
    Dropped(Ended),
    Ended(RemoteEnd),
}

/// A joined show: the task that serves its windows and holds its link.
struct Show {
    listed: Listed,
    /// As it was typed.
    address: String,
    way: Way,
    copy: Copy,
    /// What the show computer said last.
    rights: GuestRights,
    /// The rights chosen here, where they are fewer than those given. Never more than were given
    /// since: it follows them down, and not up again. Kept over a lost link, not over a new join.
    chosen: Option<CollabRights>,
    /// The cues started from here while that was allowed and not let go of since: the end of such a
    /// press goes on to the show computer whatever is chosen meanwhile, or the cue would sound on.
    pressed: BTreeSet<CueId>,
    /// The link is up.
    up: bool,
    outbox: Outbox,
    from_app: mpsc::UnboundedReceiver<FromApp>,
    /// Tries since a link last held.
    tried: usize,
    /// What the others there have selected.
    selections: Vec<PersonSelection>,
    /// The copy is behind until the snapshot asked for is there.
    snapshot_asked: bool,
    /// When the changed entry of the list is told.
    list_at: Option<Instant>,
}

impl Show {
    async fn run(mut self, mut peer: Peer) {
        loop {
            let since = Instant::now();
            let ended = match self.linked(&mut peer).await {
                Over::Left(asked) => {
                    self.left(&asked).await;
                    let _ = timeout(LEAVE_WAIT, peer.leave()).await;
                    return;
                }
                Over::Ended(end) => return self.ended(end).await,
                Over::Dropped(Ended::Bye(why)) => return self.ended(end_of(why)).await,
                Over::Dropped(Ended::Lost(why)) => why.to_string(),
                Over::Dropped(Ended::Silent) => "nothing was heard from it".to_owned(),
            };
            // Its socket closes, and with it the place at the show: what the show computer has
            // not begun of what was asked is never done.
            drop(peer);
            if since.elapsed() >= self.listed.shared.config.settled {
                self.tried = 0;
            }
            self.up = false;
            self.snapshot_asked = false;
            self.outbox.fail();
            self.tell();
            // Who is at what there is not known any more.
            self.selections.clear();
            self.tell_selections();
            // No warning: nothing of this computer's shows is wrong. The show's window says it.
            self.log(format!("the link to {} dropped: {ended}", self.listed.host));
            peer = match self.link_again().await {
                Ok(peer) => peer,
                Err(Over::Left(asked)) => return self.left(&asked).await,
                Err(Over::Ended(end)) => return self.ended(end).await,
                Err(Over::Dropped(_)) => return self.ended(RemoteEnd::Unreachable).await,
            };
            self.log(format!("the link to {} is back", self.listed.host));
        }
    }

    fn log(&self, message: String) {
        self.listed.shared.log(LogLevel::Info, message);
    }

    /// Serves the windows and the link until the link is over or the show is left.
    async fn linked(&mut self, peer: &mut Peer) -> Over {
        loop {
            if peer.room()
                && let Some(part) = self.outbox.next_part(|at| peer.time.date(at))
            {
                peer.put(&part);
            }
            tokio::select! {
                // What is asked here first: there may be a stop in it.
                biased;
                Some(message) = self.from_app.recv() => {
                    if let Some(asked) = self.act_on(message) {
                        return Over::Left(asked);
                    }
                }
                said = peer.next() => match said {
                    // Asked: it has let this computer in long ago.
                    Ok(Said::Room | Said::Asked) => {}
                    Ok(Said::Rights(rights)) => {
                        if self.rights != rights {
                            self.given(rights);
                            self.tell();
                        }
                    }
                    Ok(Said::Message(message, length)) => {
                        let began = Instant::now();
                        if self.heard(*message, length).is_err() {
                            // No engine sends that: what it says next is worth no more.
                            let broken = LinkError::Wire(WireError::Message);
                            return Over::Dropped(Ended::Lost(broken));
                        }
                        peer.cost(began.elapsed());
                    }
                    Err(ended) => return Over::Dropped(ended),
                },
                () = due(self.list_at) => self.tell_list(),
            }
        }
    }

    /// Tries until the link is back, serving the windows meanwhile.
    async fn link_again(&mut self) -> Result<Peer, Over> {
        let shared = Arc::clone(&self.listed.shared);
        while self.tried < shared.config.tries {
            let wait = shared.config.retry_after(self.tried);
            self.tried += 1;
            let (shared, way) = (Arc::clone(&shared), self.way.clone());
            let attempt = async move {
                sleep(wait).await;
                shared.link_up(&way, &|_| {}).await
            };
            tokio::pin!(attempt);
            let found = loop {
                tokio::select! {
                    biased;
                    Some(message) = self.from_app.recv() => {
                        if let Some(asked) = self.act_on(message) {
                            return Err(Over::Left(asked));
                        }
                    }
                    found = &mut attempt => break found,
                    () = due(self.list_at) => self.tell_list(),
                }
            };
            let up = match found {
                Ok(Found::Show(up)) => *up,
                // It named the show.
                Ok(Found::Choose(..)) => return Err(Over::Ended(RemoteEnd::AccessEnded)),
                Err(NoLink { end: Some(end), .. }) => return Err(Over::Ended(end)),
                Err(NoLink { end: None, .. }) => continue,
            };
            if self.take_over(up.snapshot).is_err() {
                continue;
            }
            self.given(up.rights);
            self.up = true;
            self.tell_all();
            return Ok(up.peer);
        }
        Err(Over::Ended(RemoteEnd::Unreachable))
    }

    /// The show as `snapshot` has it from now on.
    fn take_over(&mut self, snapshot: Snapshot) -> Result<(), Unusable> {
        self.copy = Copy::new(snapshot, Some(&self.copy))?;
        Ok(())
    }

    /// The rights the show computer says this one has.
    fn given(&mut self, rights: GuestRights) {
        self.rights = rights;
        self.chosen = self.chosen.map(|chosen| chosen.and(rights.given));
    }

    /// The rights as they are here: those given, or the fewer chosen.
    fn own_rights(&self) -> GuestRights {
        let within = self.chosen.unwrap_or(CollabRights::ALL);
        GuestRights {
            now: self.rights.now.and(within),
            given: self.rights.given.and(within),
        }
    }

    /// `set_remote_rights`: never more than was given.
    fn choose(&mut self, wanted: CollabRights) {
        if wanted != self.own_rights().given {
            let given = self.rights.given;
            self.chosen = (wanted != given).then(|| wanted.and(given));
            self.tell();
        }
    }

    /// Why `message` is not passed on although the show computer might do it: what it needs was
    /// given up here. Everything a window asks of the show comes by here.
    fn given_up(&mut self, message: &ClientMessage) -> Option<GuestRefusal> {
        let class = message_class(message, self.copy.workspace());
        let released = match message {
            ClientMessage::Transport {
                action: TransportAction::TriggerReleased { cue },
                ..
            } => self.pressed.remove(cue) && class == GuestClass::Stop,
            _ => false,
        };
        let right = class.right()?;
        if released || self.chosen.is_none_or(|chosen| chosen.allows(right)) {
            if let ClientMessage::Transport { action, .. } = message {
                self.pressed.extend(started(action));
            }
            return None;
        }
        Some(match right {
            CollabRight::View => GuestRefusal::NoAccess,
            CollabRight::Edit => GuestRefusal::NeedsEdit,
            CollabRight::Control => GuestRefusal::NeedsControl,
        })
    }

    /// From a window; gives back who asked to leave.
    fn act_on(&mut self, message: FromApp) -> Option<Asked> {
        let (message, asked, at, overdue) = match message {
            FromApp::Leave(asked) => return Some(asked),
            FromApp::Ask {
                message,
                asked,
                at,
                overdue,
            } => (message, asked, at, overdue),
        };
        let message = match message {
            // Esc in this show's window is for this show; those here have their own.
            ClientMessage::Panic { id } => ClientMessage::Transport {
                id,
                action: TransportAction::PANIC,
            },
            ClientMessage::Request {
                request: Request::SetRemoteRights { rights },
                ..
            } => {
                self.choose(rights);
                asked.answer(Outcome::Ok(OkBody::default()));
                return None;
            }
            message => message,
        };
        if let Some(refusal) = self.given_up(&message) {
            asked.answer(Outcome::Error(refusal.into()));
            return None;
        }
        if let ClientMessage::Transport { action, .. } = &message
            && overdue
            && expires(action, self.copy.workspace())
        {
            self.overdue(action, &asked, at);
            return None;
        }
        if let ClientMessage::Request {
            request: Request::Snapshot,
            ..
        } = &message
        {
            self.give_snapshot(&asked);
        } else if message_class(&message, self.copy.workspace()) == GuestClass::HostOnly {
            match message {
                // It may be about this computer: the control loop knows.
                message @ ClientMessage::Request { .. } => {
                    let reply = asked.to;
                    let _ = (self.listed.shared.inbox).send(Inbox::BesideRemote { message, reply });
                }
                _ => asked.answer(Outcome::Error(GuestRefusal::HostOnly.into())),
            }
        } else if self.up {
            let show = (self.copy.workspace(), self.copy.index());
            self.outbox.ask(message, asked, at, show);
        } else {
            asked.refuse(ErrorCode::HostUnreachable, NOT_SENT);
        }
        None
    }

    /// Answers a start read here after its sender had stopped waiting. The stops beside it in a batch go
    /// on to the show computer; what keeps them from it is the answer then.
    fn overdue(&mut self, action: &TransportAction, asked: &Asked, at: Instant) {
        if let Some(action) = stops_of_batch(action) {
            if !self.up {
                return asked.refuse(ErrorCode::HostUnreachable, NOT_SENT);
            }
            let (to, mut answers) = reply_channel();
            let id = asked.id;
            let show = (self.copy.workspace(), self.copy.index());
            let message = ClientMessage::Transport { id, action };
            (self.outbox).ask(message, Asked { id, to }, at, show);
            if let Ok(ServerMessage::Result { outcome, .. }) = answers.try_recv() {
                return asked.answer(outcome);
            }
        }
        let why = "it was read here after its sender had stopped waiting";
        asked.refuse(ErrorCode::Overdue, why);
    }

    /// The show as it is known here, at once and whatever the link does.
    fn give_snapshot(&mut self, asked: &Asked) {
        let snapshot = Box::new(self.copy.snapshot());
        reply(&asked.to, ServerMessage::Snapshot { snapshot });
        reply(&asked.to, self.state_message());
        if !self.selections.is_empty() {
            let people = self.selections.clone();
            reply(&asked.to, ServerMessage::Selections { people });
        }
        asked.answer(Outcome::Ok(OkBody::default()));
        if let Some(message) = self.copy.timecode_again() {
            self.listed.deliver(message);
        }
    }

    /// A message of the show computer's, `length` long on the wire.
    fn heard(&mut self, message: ServerMessage, length: usize) -> Result<(), Unusable> {
        // As its own engine filters it. Nothing else has any business here.
        let Some(message) = guest_message(message) else {
            return Ok(());
        };
        match message {
            ServerMessage::Snapshot { snapshot } => {
                self.take_over(*snapshot)?;
                self.snapshot_asked = false;
                self.tell_all();
            }
            ServerMessage::ModelChanged {
                revision,
                upserts,
                deletes,
            } => {
                let applied = self
                    .copy
                    .model_changed(revision, upserts, deletes, length)?;
                self.applied(applied);
                self.list_later();
            }
            ServerMessage::Runtime { seq, changes } => {
                let applied = self.copy.runtime(seq, changes, length)?;
                self.applied(applied);
            }
            ServerMessage::Document { document } => {
                self.copy.document = document.clone();
                self.copy.grew(length)?;
                self.listed.deliver(ServerMessage::Document { document });
                self.list_later();
            }
            ServerMessage::Selections { people } => {
                self.selections = shown_people(people);
                self.tell_selections();
            }
            ServerMessage::Warnings { warnings } => {
                self.copy.warnings.clone_from(&warnings);
                self.copy.grew(length)?;
                self.listed.deliver(ServerMessage::Warnings { warnings });
            }
            message @ (ServerMessage::Progress { .. }
            | ServerMessage::Meters { .. }
            | ServerMessage::Status { .. }
            | ServerMessage::MediaCopyProgress { .. }
            | ServerMessage::MediaCopied { .. }) => self.listed.deliver(message),
            ServerMessage::WaveformPartial {
                id,
                cue,
                duration,
                start,
                end,
                buckets,
                channels,
            } => {
                for asked in self.outbox.partial(id, length) {
                    let channels = channels.clone();
                    let partial = ServerMessage::WaveformPartial {
                        id: asked.id,
                        cue,
                        duration,
                        start,
                        end,
                        buckets,
                        channels,
                    };
                    reply(&asked.to, partial);
                }
            }
            ServerMessage::Result { id, outcome } => {
                let outcome = self.in_own_numbers(outcome);
                self.outbox.answered(id, &outcome, length);
            }
            // The link says when the show is closed; the rest is no answer to anything asked.
            _ => {}
        }
        Ok(())
    }

    /// An answer with the copy's revision and seq in place of the show computer's.
    fn in_own_numbers(&self, outcome: Outcome) -> Outcome {
        let Outcome::Ok(mut ok) = outcome else {
            return outcome;
        };
        ok.revision = ok.revision.map(|r| self.copy.revision_of(r));
        if let Some(ResultData::Transport { seq }) = &mut ok.data {
            *seq = self.copy.seq_of(*seq);
        }
        Outcome::Ok(ok)
    }

    fn applied(&mut self, applied: Applied) {
        match applied {
            Applied::News(message) => self.listed.deliver(message),
            Applied::Gap if !self.snapshot_asked => {
                self.snapshot_asked = true;
                self.outbox.ask_snapshot(Instant::now());
            }
            Applied::Gap | Applied::Stale => {}
        }
    }

    fn link(&self) -> RemoteLink {
        if self.up {
            RemoteLink::Connected
        } else {
            RemoteLink::Retrying
        }
    }

    fn state(&self, link: RemoteLink) -> ServerMessage {
        let own = self.own_rights();
        let rights = match link {
            RemoteLink::Connected => own.now,
            _ => CollabRights {
                view: own.now.view,
                ..CollabRights::NONE
            },
        };
        let connected = link == RemoteLink::Connected;
        ServerMessage::RemoteShow {
            state: Box::new(RemoteShowState {
                host: self.listed.host.clone(),
                key: self.listed.key.clone(),
                address: self.address.clone(),
                rights,
                given: (connected && own.given != rights).then_some(own.given),
                allowed: (connected && own.given != self.rights.given).then_some(self.rights.given),
                link,
            }),
        }
    }

    fn state_message(&self) -> ServerMessage {
        self.state(self.link())
    }

    fn tell_selections(&self) {
        let people = self.selections.clone();
        self.listed.deliver(ServerMessage::Selections { people });
    }

    fn tell(&self) {
        self.listed.deliver(self.state_message());
    }

    /// After a snapshot of the show computer's.
    fn tell_all(&mut self) {
        let snapshot = Box::new(self.copy.snapshot());
        self.listed.deliver(ServerMessage::Snapshot { snapshot });
        self.tell();
        self.list_later();
    }

    fn info(&self) -> WorkspaceInfo {
        let (show, document) = (self.copy.workspace(), &self.copy.document);
        let name = workspace_shown_name(&show.name, document.path.as_deref());
        WorkspaceInfo {
            doc: self.listed.doc,
            workspace_id: show.id,
            name: fit(&name, MAX_SHOWN_NAME),
            path: None,
            dirty: document.dirty,
            path_hash: None,
            from_template: false,
            host: Some(self.listed.host.clone()),
        }
    }

    /// The show's name or unsaved state may have changed: told after a moment, once for all that
    /// change until then.
    fn list_later(&mut self) {
        let every = self.listed.shared.config.list_every;
        self.list_at.get_or_insert_with(|| Instant::now() + every);
    }

    fn tell_list(&mut self) {
        self.list_at = None;
        let (doc, info) = (self.listed.doc, self.info());
        let shared = &self.listed.shared;
        let same = |show: &Entry| show.info == info;
        if !lock(&shared.shows).get(&doc).is_some_and(same) {
            shared.change_list(|shows| {
                if let Some(show) = shows.get_mut(&doc) {
                    show.info = info;
                }
            });
        }
    }

    /// The show computer ended it, or it could not be got back.
    async fn ended(mut self, reason: RemoteEnd) {
        self.log(format!(
            "the show on {} is over: {reason:?}",
            self.listed.host
        ));
        self.listed
            .deliver(self.state(RemoteLink::Ended { reason }));
        self.settle().await;
    }

    async fn left(mut self, asked: &Asked) {
        self.settle().await;
        asked.answer(Outcome::Ok(OkBody::default()));
        self.log(format!("left the show on {}", self.listed.host));
    }

    /// Answers everything that was asked for. Dropping the show then closes its windows.
    async fn settle(&mut self) {
        self.outbox.fail();
        turn_away(&mut self.from_app).await;
    }
}

/// Takes no more from the windows, and answers everything they had sent. A message that has its
/// place in the queue but is not in it yet is waited for, where `try_recv` would find it empty;
/// a window's handle that lives on holds nothing up, as the closed queue gives out no more places.
async fn turn_away(from_app: &mut mpsc::UnboundedReceiver<FromApp>) {
    from_app.close();
    while let Some(message) = from_app.recv().await {
        message.too_late();
    }
}

/// What a show computer says others have selected, held to what an engine sends.
fn shown_people(mut people: Vec<PersonSelection>) -> Vec<PersonSelection> {
    people.truncate(MAX_GUESTS);
    for person in &mut people {
        person.cues.truncate(MAX_SHOWN_SELECTION);
        person.name = (person.name.take()).map(|name| shown_computer_name(&name));
    }
    people
}

/// Resolves at `at`; never, if there is none.
async fn due(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests;
