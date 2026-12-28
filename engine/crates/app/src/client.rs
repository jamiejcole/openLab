// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's side of the engine: the open workspaces, what was asked and what was answered. The UI
//! reads [`Client::docs`] and sends through the methods here; [`Client::pump`] takes in what the
//! engine sent. No UI, and no waiting: an answer is looked for in its [`Call`] on a later frame.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use openlab_core::protocol::{
    ClientMessage, DocId, ErrorBody, ErrorCode, MAX_BATCH_ACTIONS, OkBody, Outcome, RecoveryChoice,
    RemoteEnd, RemoteLink, Request, RequestId, ResultData, ServerMessage, Standby, Timing,
    TransportAction, WaveformChannel, WorkspaceInfo,
};
use openlab_core::{Command, CueId, CueListId};

use crate::applog;
use crate::press::Presses;
use crate::processes::EngineInfo;
use crate::reattach::{Reattach, Reattached, Rejoin};
use crate::session::{APP, ConnId, Event, Session, request_id};
use crate::store::{Applied, Press, Store};
use crate::strings;
use crate::supervisor::{Alarm, Link, LinkFailure, Notice};

/// How long a live request (transport, edit, a question the control thread answers at once) may
/// wait: above the engine's 5 s hold of a GO on a file still being read.
const REQUEST_WAIT: f64 = 10.0;
/// The engine is told this much less, in seconds: the app's clock is read once a frame and rounded, and a GO
/// just carried out as the app gave it up would be told as failed.
const TIMING_SLACK: f64 = 0.05;
/// Live requests in a row with no answer that mark a connection dead.
const DEAD_AFTER: u32 = 2;
/// The engine does one document request at a time; a refusal for that is tried again.
const BUSY_RETRIES: u32 = 5;
const BUSY_DELAY: f64 = 0.5;

/// Why a request came to nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Engine(ErrorBody),
    /// There is no engine to ask right now.
    NotConnected,
    /// The connection went before the answer: it may or may not have been done.
    Disconnected,
    Timeout,
    Unreadable(String),
    /// Never sent: everything was stopped first.
    CalledOff,
    /// The workspace is in Show Mode: the app, not the engine, keeps its cues from being edited.
    ShowMode,
}

impl Failure {
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Engine(body) => Some(body.code),
            _ => None,
        }
    }
}

pub type Answer = Result<OkBody, Failure>;

/// The columns of a waveform read so far.
#[derive(Clone, Debug, PartialEq)]
pub struct PartialWaveform {
    pub duration: f64,
    pub start: f64,
    pub end: f64,
    pub buckets: u32,
    pub channels: Vec<WaveformChannel>,
}

/// An answer that came before the news it tells of: the store is still behind what it names, and
/// who asked would take the state from before for what they made of it (a playhead's old move for
/// a new one, the cues that stood where cues were pasted).
struct Early {
    conn: ConnId,
    id: RequestId,
    call: Call,
    answer: Answer,
    upto: UpTo,
    /// When it is waited for no longer, however far the store is.
    until: f64,
}

/// The runtime `seq` and the revision an answer names.
#[derive(Clone, Copy, Default)]
struct UpTo {
    seq: Option<u64>,
    revision: Option<u64>,
}

impl UpTo {
    fn is_in(self, store: &Store) -> bool {
        self.seq.is_none_or(|s| store.runtime_seq() >= s)
            && self.revision.is_none_or(|r| store.revision() >= r)
    }
}

#[derive(Debug, Default)]
struct CallState {
    answer: Option<Answer>,
    ended: bool,
    partial: Option<PartialWaveform>,
    /// The id it was sent with.
    id: Option<RequestId>,
    /// The show computer whose operator is asked (`join_show`).
    waits_for: Option<String>,
}

/// A request's answer to come, given once what it did is in the store as well: the answer to an edit
/// or a playhead move that overtakes its news waits for it, [`REQUEST_WAIT`] at most. Cloning gives
/// another handle on the same answer.
#[derive(Clone, Debug, Default)]
pub struct Call(Rc<RefCell<CallState>>);

impl Call {
    fn answered(answer: Answer) -> Self {
        let call = Self::default();
        call.answer(answer);
        call
    }

    pub(crate) fn answer(&self, answer: Answer) {
        let mut state = self.0.borrow_mut();
        state.answer = Some(answer);
        state.ended = true;
    }

    /// Whether the answer has come and was not taken yet.
    pub fn is_answered(&self) -> bool {
        self.0.borrow().answer.is_some()
    }

    /// Whether the answer has come, taken since or not.
    pub fn has_ended(&self) -> bool {
        self.0.borrow().ended
    }

    /// The answer, once it has come; only the first caller gets it.
    pub fn take(&self) -> Option<Answer> {
        self.0.borrow_mut().answer.take()
    }

    /// The request's id, once it was sent.
    pub fn id(&self) -> Option<RequestId> {
        self.0.borrow().id
    }

    /// Of a `join_show`: the show computer whose operator is asked whether to let this one in.
    pub fn waits_for(&self) -> Option<String> {
        self.0.borrow().waits_for.clone()
    }

    /// The newest part of a waveform still being read.
    pub fn take_partial(&self) -> Option<PartialWaveform> {
        self.0.borrow_mut().partial.take()
    }
}

/// Names an open workspace for as long as its window lives, engine restarts included (the
/// engine's own [`DocId`] is of one run).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocKey(pub u64);

/// Where a workspace was when its engine went.
struct LeftAt {
    lists: Standby,
    /// The list this app's GO fires.
    go_list: Option<CueListId>,
}

/// An open workspace.
pub struct Doc {
    pub key: DocKey,
    pub store: Store,
    /// Things that went wrong or were done, for the window's footer, oldest first.
    pub notices: VecDeque<String>,
    /// How many there have been: a window shows each as it comes.
    pub notice_count: u64,
    /// What was typed before Show Mode came on is being sent: its lock does not hold that back.
    pub(crate) sending_typed: bool,
    /// How many edits the engine refused or never answered, those a caller looks after left out.
    pub edits_refused: u64,
    /// As `edits_refused`, for the settings' edits a caller looks after.
    pub settings_refused: u64,
    pub(crate) id: DocId,
    pub(crate) conn: ConnId,
    /// The engine it was open in is gone and it is not open in the new one yet.
    pub(crate) detached: bool,
    /// It was in Show Mode when its engine went: the new one is told.
    pub(crate) restore_show_mode: bool,
    /// Where its lists stood by when its engine went, until it is linked to another that opened it with
    /// them: engines can go one after the other.
    restore_standby: Option<LeftAt>,
    /// Where the operator last sent a list's playhead, by the message that did, until the store has
    /// it: an engine that goes first has the next one stand there, not on the cue before.
    heads_sent: HashMap<CueListId, (RequestId, Option<CueId>)>,
    /// Autosaves (by their time) the operator chose not to open.
    pub(crate) turned_down: HashSet<i64>,
    /// Copied from a template and never saved, or not listed yet: it may hold cues that are in no
    /// file although nothing is unsaved.
    pub(crate) maybe_template: bool,
    snapshot_asked: bool,
    /// When its engine last said anything about it (UTC ms).
    heard_ms: Option<i64>,
    /// Another computer's show: why the last thing asked of it was not done, and how many such
    /// there have been. The window says it on its strip.
    pub refused: Option<String>,
    /// What that refusal rests on (`Doc::note_untrue_refusal`).
    pub(crate) refused_for: Option<ErrorCode>,
    /// That is over: the refusal goes once it could be read.
    pub(crate) refusal_over: bool,
    pub refused_count: u64,
    /// Another computer's show: whether the playhead follows what is selected here, and it the
    /// playhead, while Control allows it. `None`: as the show's setting has it, on the show
    /// computer too. Of this window alone, never kept.
    pub follows_here: Option<bool>,
    /// This app asked for it to be closed: its end is no news.
    closing: bool,
}

const MAX_NOTICES: usize = 100;

/// The time now as the engine dates things: UTC, ms since 1970.
fn now_ms() -> Option<i64> {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    i64::try_from(since.ok()?.as_millis()).ok()
}

#[cfg(test)]
impl Doc {
    /// A workspace open in no engine, for the unit tests of what reads one.
    pub(crate) fn unattached(store: Store) -> Self {
        Self {
            key: DocKey(1),
            store,
            notices: VecDeque::new(),
            notice_count: 0,
            edits_refused: 0,
            settings_refused: 0,
            id: DocId(1),
            conn: ConnId(1),
            detached: false,
            restore_show_mode: false,
            restore_standby: None,
            heads_sent: HashMap::new(),
            turned_down: HashSet::new(),
            maybe_template: false,
            snapshot_asked: false,
            heard_ms: None,
            refused: None,
            refused_for: None,
            refusal_over: false,
            sending_typed: false,
            refused_count: 0,
            follows_here: None,
            closing: false,
        }
    }
}

impl Doc {
    /// Takes in what the engine says of the workspace. In another computer's show a change of what
    /// is allowed, or of the link, ends a refusal it makes untrue.
    pub fn receive(&mut self, message: ServerMessage) -> Applied {
        self.heard_ms = now_ms();
        let before = self.is_remote().then(|| self.standing());
        let applied = self.store.apply(message);
        if before.is_some_and(|b| b != self.standing()) {
            self.note_untrue_refusal();
        }
        applied
    }

    /// Says why something asked of another computer's show was not done.
    /// `code`: what it rests on; `None`: it stays its time.
    pub fn refuse(&mut self, text: impl Into<String>, code: Option<ErrorCode>) {
        // What the show computer allows is not to be asked for there.
        let own = code.filter(|c| self.gave_up(*c));
        let text = own.map_or_else(|| text.into(), |c| strings::collab::given_up(c).to_owned());
        applog::log(&text);
        self.refused = Some(text);
        self.refused_for = code;
        self.refusal_over = false;
        self.refused_count += 1;
    }

    /// Says that something was not done, as nobody knew what it was for: a press of the
    /// operator's own before it is on its way.
    pub(crate) fn not_known(&mut self) {
        let text = crate::strings::collab::NOT_KNOWN;
        if self.is_remote() {
            self.refuse(text, None);
        } else {
            self.notice(text);
        }
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        let text = text.into();
        applog::log(&text);
        self.notices.push_back(text);
        self.notice_count += 1;
        if self.notices.len() > MAX_NOTICES {
            self.notices.pop_front();
        }
    }

    pub fn show_mode(&self) -> bool {
        self.store.document.show_mode
    }

    /// The playhead move `id` of a list is in the store, or was not made.
    fn head_settled(&mut self, id: RequestId) {
        self.heads_sent.retain(|_, (sent, _)| *sent != id);
    }

    /// Where the lists stand by, a move the engine has not told of yet counted as made.
    fn standby(&self) -> Standby {
        let mut standby = self.store.standby();
        for head in &mut standby.playheads {
            if let Some((_, cue)) = self.heads_sent.get(&head.list)
                && cue.is_none_or(|c| self.store.cue(c).is_some())
            {
                head.cue = *cue;
            }
        }
        standby.last_heard_ms = self.heard_ms;
        standby
    }

    /// Where its lists stood by in the engine that is gone, while it waits for another.
    pub(crate) fn left_at(&self) -> Option<Standby> {
        let left = self.restore_standby.as_ref().filter(|_| self.detached)?;
        Some(left.lists.clone())
    }

    /// The name in titles: another computer's show names that computer.
    pub fn titled(&self) -> String {
        match &self.store.host {
            Some(host) => crate::strings::collab::on_host(self.name(), host),
            None => self.name().to_owned(),
        }
    }

    /// The shown name: the file's without its extension, else the one stored in the show.
    pub fn name(&self) -> &str {
        match &self.store.document.path {
            Some(path) => {
                let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
                file.rsplit_once('.').map_or(file, |(stem, _)| stem)
            }
            None => &self.store.workspace().name,
        }
    }
}

/// What the app has to act on.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    /// An engine answers. `offer_recovery`: the one before ended uncleanly.
    Ready {
        offer_recovery: bool,
    },
    Alarm(Alarm),
    /// The windows are bound to the new engine run, or could not be.
    Reattached(Reattached),
    /// Another computer's show has closed here by itself: its name, that computer's, and why.
    RemoteEnded {
        show: String,
        host: String,
        reason: RemoteEnd,
    },
    /// A request answered to nobody in particular was refused, with no workspace to show it in.
    Failed(Failure),
}

/// What a failure is told as, when nothing waits for the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Report {
    /// Somebody looks at the [`Call`].
    No,
    Footer,
    /// Every workspace's footer, whichever connection it went on.
    All,
    /// The app's log alone.
    Log,
    /// The footer, and [`Doc::edits_refused`] counts it.
    Edit,
    /// Somebody looks at the [`Call`], and [`Doc::settings_refused`] counts it.
    Setting,
}

/// What a message kept back brings with it: the [`Call`] its caller has, and its number, counted as
/// it was asked for: a transport message's in the workspace's [`crate::lists::GoList`], a cue
/// hotkey's among those.
#[derive(Default)]
pub(crate) struct Given {
    pub call: Call,
    pub sent: Option<u64>,
    pub hotkey: Option<u64>,
}

struct Pending {
    call: Call,
    deadline: Option<f64>,
    /// The engine, or the show computer, answers it at once.
    prompt: bool,
    report: Report,
    snapshot: bool,
    /// A playhead move.
    moves: bool,
    /// A transport message, by its number in the workspace's [`crate::lists::GoList`].
    transport: Option<u64>,
    /// A cue hotkey, by its number in every workspace's store.
    hotkey: Option<u64>,
}

#[derive(Default)]
struct ConnState {
    epoch: u64,
    connected: bool,
    timeouts: u32,
    /// When the last answer to a request came, or the connection was made.
    heard: f64,
}

impl ConnState {
    /// When it is given up, unless an answer comes first: [`DEAD_AFTER`] requests ran out in a row, and by
    /// then it has said nothing for as long as a request may wait. Requests sent together run out together
    /// though the engine may be working through them: closing then would throw away what it has yet to
    /// read, a GO among it.
    fn given_up_at(&self) -> Option<f64> {
        (self.timeouts >= DEAD_AFTER).then_some(self.heard + REQUEST_WAIT)
    }
}

struct DocRequest {
    request: Request,
    call: Call,
    tries: u32,
}

pub struct Client {
    session: Session,
    /// Set by [`Client::times_are_steady`].
    steady: bool,
    docs: Vec<Doc>,
    /// Connections whose first `welcome` has not come, with their workspace as last listed.
    opening: HashMap<ConnId, WorkspaceInfo>,
    /// Workspaces whose window had not come yet when their engine went, waiting for the next.
    pub(crate) unshown: Vec<WorkspaceInfo>,
    /// Workspaces the engine said it opened for this app that have no connection yet: what each
    /// is called, and its place in the engine's list once that names it.
    awaited: HashMap<DocId, (String, Option<WorkspaceInfo>)>,
    /// Workspaces that cannot be opened again, by name, and why: told with the next report.
    pub(crate) lost: Vec<(String, String)>,
    conns: HashMap<ConnId, ConnState>,
    pending: HashMap<(ConnId, RequestId), Pending>,
    /// Answers that came ahead of their news, oldest first.
    early: Vec<Early>,
    events: Vec<ClientEvent>,
    link: Link,
    run: Option<EngineInfo>,
    pub(crate) workspaces: Vec<WorkspaceInfo>,
    pub(crate) reattach: Option<Reattach>,
    /// Windows on other computers' shows being joined again in a new engine run.
    pub(crate) rejoins: Vec<Rejoin>,
    /// Those of this run joined again after their window was closed, and left at once: a list sent
    /// before the engine had closed one still names it, and must not bring its window back.
    pub(crate) left: HashSet<DocId>,
    pub(crate) presses: Presses,
    queue: VecDeque<DocRequest>,
    queue_call: Option<(Call, DocRequest)>,
    queue_wait_until: f64,
    /// Autosaves offered for a path, by the path asked for.
    offered: HashMap<String, i64>,
    turned_down: HashMap<DocId, i64>,
    next_id: u64,
    next_key: u64,
    now: f64,
}

impl Client {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            steady: false,
            docs: Vec::new(),
            opening: HashMap::new(),
            unshown: Vec::new(),
            awaited: HashMap::new(),
            lost: Vec::new(),
            conns: HashMap::new(),
            pending: HashMap::new(),
            early: Vec::new(),
            events: Vec::new(),
            link: Link::Connecting,
            run: None,
            workspaces: Vec::new(),
            reattach: None,
            rejoins: Vec::new(),
            left: HashSet::new(),
            presses: Presses::default(),
            queue: VecDeque::new(),
            queue_call: None,
            queue_wait_until: 0.0,
            offered: HashMap::new(),
            turned_down: HashMap::new(),
            next_id: 0,
            next_key: 0,
            now: 0.0,
        }
    }

    // Reading

    /// The open workspaces, in the order they were opened.
    pub fn docs(&self) -> &[Doc] {
        &self.docs
    }

    pub fn doc(&self, key: DocKey) -> Option<&Doc> {
        self.docs.iter().find(|d| d.key == key)
    }

    /// The shows open on this computer.
    pub(crate) fn own_docs_mut(&mut self) -> impl Iterator<Item = &mut Doc> {
        self.docs.iter_mut().filter(|d| !d.is_remote())
    }

    pub fn doc_mut(&mut self, key: DocKey) -> Option<&mut Doc> {
        self.docs.iter_mut().find(|d| d.key == key)
    }

    /// How many workspaces the engine says are open.
    pub fn listed(&self) -> usize {
        self.workspaces.len()
    }

    /// Whether the engine says this workspace is open.
    pub fn lists(&self, id: DocId) -> bool {
        self.workspaces.iter().any(|w| w.doc == id)
    }

    /// The app connection's state.
    pub fn link(&self) -> &Link {
        &self.link
    }

    /// As [`Session::app_support`].
    pub fn app_support(&self) -> &std::path::Path {
        self.session.app_support()
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.link, Link::Connected(_))
    }

    /// Which of the app's own connections, one after the other, is up.
    pub(crate) fn app_link(&self) -> Option<u64> {
        self.conns
            .get(&APP)
            .filter(|c| c.connected)
            .map(|c| c.epoch)
    }

    /// Whether windows on shows of this computer wait to be bound to a new engine run. Another
    /// computer's may take long to answer, so nothing waits for one.
    pub fn is_reattaching(&self) -> bool {
        self.docs.iter().any(|d| d.detached && !d.is_remote()) || !self.unshown.is_empty()
    }

    /// Whether every show that runs on this computer is known here: the engine has told of its workspaces, and
    /// none waits for its first state. Until then one may be running unseen.
    pub(crate) fn knows_its_shows(&self) -> bool {
        self.is_connected()
            && !self.is_reattaching()
            && self.opening.is_empty()
            && self.awaited.is_empty()
    }

    /// Whether `doc`'s own connection is up, so that a command can reach the engine.
    pub fn is_bound(&self, doc: DocKey) -> bool {
        self.doc(doc)
            .filter(|d| !d.detached)
            .and_then(|d| self.conns.get(&d.conn))
            .is_some_and(|c| c.connected)
    }

    /// How many messages the engine has not answered yet. What an answer tells of was told first.
    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    /// Whether `doc`'s connection has a message the engine answers at once still unanswered: an
    /// edit sent and not answered yet may still make the workspace unsaved, and its change comes
    /// before its answer. Bounded: each such message fails at its deadline or with its connection.
    pub fn answering(&self, doc: DocKey) -> bool {
        self.doc(doc).is_some_and(|d| {
            self.pending
                .iter()
                .any(|((conn, _), p)| *conn == d.conn && p.prompt)
        })
    }

    /// The number of the last message asked for so far, for [`Self::edits_out`].
    pub fn last_asked(&self) -> u64 {
        self.next_id
    }

    /// Whether an edit of `doc` (with `settings`, one of its settings too) sent up to message
    /// `last` is not answered yet. Ones sent after it
    /// do not count, so a wait for them ends; on a connection to this computer's engine each
    /// fails at its deadline or with the connection.
    pub fn edits_out(&self, doc: DocKey, last: u64, settings: bool) -> bool {
        self.doc(doc).is_some_and(|d| {
            self.pending.iter().any(|((conn, id), p)| {
                let counts = p.report == Report::Edit || settings && p.report == Report::Setting;
                *conn == d.conn && id.0 <= last && counts
            })
        })
    }

    /// What the app has to act on since the last call.
    pub fn take_events(&mut self) -> Vec<ClientEvent> {
        std::mem::take(&mut self.events)
    }

    // Asking

    /// Opens an empty workspace.
    pub fn new_workspace(&mut self) -> Call {
        self.document_request(Request::New {})
    }

    /// Opens a show file; `recovery` answers an offer this made before for the same path. One whose
    /// window waits for a new engine opens with its lists where they stood.
    pub fn open(&mut self, path: &str, recovery: Option<RecoveryChoice>) -> Call {
        self.document_request(Request::Open {
            path: path.to_owned(),
            recovery,
            standby: (self.docs.iter())
                .filter(|d| d.store.document.path.as_deref() == Some(path))
                .find_map(Doc::left_at)
                .map(Box::new),
        })
    }

    /// One of the requests the engine works on one at a time (`new`, `open`, `open_recovery`,
    /// `scan_recovery`, `discard_recovery`, `inspect_qlab`, `import_qlab`), in turn.
    pub fn document_request(&mut self, request: Request) -> Call {
        let call = Call::default();
        self.queue.push_back(DocRequest {
            request,
            call: call.clone(),
            tries: 0,
        });
        self.advance_queue();
        call
    }

    /// An app-wide request (`list_devices`, `preferences`, ...).
    pub fn app_request(&mut self, request: Request) -> Call {
        self.ask(APP, Report::No, |id| ClientMessage::Request { id, request })
    }

    /// The stages stand back under the app's windows, or cover again. This computer's alone: it goes
    /// over the app's own connection, whichever show's window asks something.
    pub(crate) fn set_stand_back(&mut self, on: bool) -> Call {
        self.app_request(Request::SetStandBack { on })
    }

    /// A model edit: one undo step, joined with the one before that has the same `coalesce` key.
    /// A refusal goes to the window's footer.
    /// In Show Mode nothing is sent: this is the one place that holds the lock, whatever key,
    /// menu or field asked.
    /// The call is answered when the engine has answered, or at once when nothing was sent.
    pub fn edit(&mut self, doc: DocKey, command: Command, coalesce: Option<String>) -> Call {
        if self.locked(doc, Report::Footer) {
            return Call::answered(Err(Failure::ShowMode));
        }
        self.edit_settings(doc, command, coalesce)
    }

    /// As [`Client::edit`] for the workspace's settings, which Show Mode does not lock.
    pub fn edit_settings(
        &mut self,
        doc: DocKey,
        command: Command,
        coalesce: Option<String>,
    ) -> Call {
        self.ask_doc(doc, Report::Edit, |id| ClientMessage::Command {
            id,
            command: Box::new(command),
            coalesce,
        })
    }

    /// As [`Client::edit`], for a caller that looks at the answer.
    pub fn edit_call(&mut self, doc: DocKey, command: Command) -> Call {
        self.edit_joined(doc, command, None)
    }

    /// As [`Client::edit_call`], one undo step with the edits of the same name before it.
    pub fn edit_joined(&mut self, doc: DocKey, command: Command, coalesce: Option<String>) -> Call {
        if self.locked(doc, Report::No) {
            return Call::answered(Err(Failure::ShowMode));
        }
        self.ask_doc(doc, Report::No, |id| ClientMessage::Command {
            id,
            command: Box::new(command),
            coalesce,
        })
    }

    /// As [`Client::edit_settings`], for a caller that looks at the answer.
    pub fn settings_call(
        &mut self,
        doc: DocKey,
        command: Command,
        coalesce: Option<String>,
    ) -> Call {
        self.ask_doc(doc, Report::Setting, |id| ClientMessage::Command {
            id,
            command: Box::new(command),
            coalesce,
        })
    }

    pub fn undo(&mut self, doc: DocKey) -> Call {
        if self.locked(doc, Report::Footer) {
            return Call::answered(Err(Failure::ShowMode));
        }
        self.ask_doc(doc, Report::Footer, |id| ClientMessage::Undo { id })
    }

    pub fn redo(&mut self, doc: DocKey) -> Call {
        if self.locked(doc, Report::Footer) {
            return Call::answered(Err(Failure::ShowMode));
        }
        self.ask_doc(doc, Report::Footer, |id| ClientMessage::Redo { id })
    }

    /// Show Mode's lock on a show of ours. Another computer's is judged by its rights as anything
    /// is sent ([`Client::ask_doc`]).
    fn locked(&mut self, doc: DocKey, report: Report) -> bool {
        let locks = |d: &&mut Doc| d.show_mode() && !d.is_remote() && !d.sending_typed;
        let Some(doc) = self.doc_mut(doc).filter(locks) else {
            return false;
        };
        if report == Report::Footer {
            doc.notice(crate::strings::failure(&Failure::ShowMode));
        }
        true
    }

    /// Sends a transport action whose turn has come. A refusal goes to the window's footer.
    pub(crate) fn send_transport(
        &mut self,
        doc: DocKey,
        action: TransportAction,
        given: Given,
    ) -> Call {
        self.ask_doc_as(doc, Report::Footer, given, |id| ClientMessage::Transport {
            id,
            action,
        })
    }

    /// The cue that starts as a workspace opens or closes: no press of the operator's, so sent at
    /// once whatever waits. The refusal is left to the caller.
    pub fn transport_quiet(&mut self, doc: DocKey, action: TransportAction) -> Call {
        self.ask_doc(doc, Report::No, |id| ClientMessage::Transport {
            id,
            action,
        })
    }

    /// Per-cue actions carried out at one moment, so cues started together start on one sample. What a
    /// batch may not carry (`RevertFade`) goes in messages of its own.
    pub fn transport_all(&mut self, doc: DocKey, actions: Vec<TransportAction>) {
        let (mut actions, single): (Vec<_>, Vec<_>) =
            (actions.into_iter()).partition(|a| a.batch_cue().is_some());
        for action in single {
            self.transport(doc, action);
        }
        let mut seen = HashSet::new();
        actions.retain(|a| a.batch_cue().is_some_and(|cue| seen.insert(cue)));
        if actions.len() == 1 {
            if let Some(only) = actions.pop() {
                self.transport(doc, only);
            }
            return;
        }
        for chunk in actions.chunks(MAX_BATCH_ACTIONS) {
            self.transport(
                doc,
                TransportAction::Batch {
                    actions: chunk.to_vec(),
                },
            );
        }
    }

    /// A request about one workspace.
    pub fn request(&mut self, doc: DocKey, request: Request) -> Call {
        self.ask_doc(doc, Report::No, |id| ClientMessage::Request { id, request })
    }

    /// As [`Client::request`], for a caller that does not look: a refusal goes to the footer.
    pub fn tell(&mut self, doc: DocKey, request: Request) {
        self.ask_doc(doc, Report::Footer, |id| ClientMessage::Request {
            id,
            request,
        });
    }

    /// Switches always audition: the window shows it, and GO sends it, from now. A refusal goes to
    /// the footer; the caller gives the answer to [`Store::always_audition_answered`].
    pub fn set_always_audition(&mut self, doc: DocKey, on: bool) -> Call {
        if let Some(doc) = self.doc_mut(doc) {
            doc.store.switch_always_audition(on);
        }
        self.ask_doc(doc, Report::Footer, |id| ClientMessage::Request {
            id,
            request: Request::SetAlwaysAudition { on },
        })
    }

    /// Closes a workspace: refused with `unsaved_changes` unless `discard`. Its [`Doc`] goes when
    /// the engine says it is closed.
    pub fn close(&mut self, doc: DocKey, discard: bool) -> Call {
        let Some(d) = self.doc(doc) else {
            return Call::answered(Err(Failure::NotConnected));
        };
        if d.detached {
            // No engine has it: nothing to close but the window. A show being joined again is left
            // once it has been (`advance_rejoins`).
            self.docs.retain(|d| d.key != doc);
            return Call::answered(Ok(OkBody::default()));
        }
        let id = d.id;
        if let Some(d) = self.doc_mut(doc) {
            d.closing = true;
        }
        self.ask(APP, Report::No, |request| ClientMessage::Close {
            id: request,
            doc: Some(id),
            discard_changes: discard,
        })
    }

    /// Closes another computer's show that no window here is to have.
    pub(crate) fn leave(&mut self, id: DocId) {
        self.left.insert(id);
        self.ask(APP, Report::No, |request| ClientMessage::Close {
            id: request,
            doc: Some(id),
            discard_changes: true,
        });
    }

    /// Ends the session. `shutdown`: the engine quits too; otherwise it plays on. Waits for the
    /// goodbye to arrive, two seconds at most.
    pub fn end(&mut self, shutdown: bool) {
        self.session.end(shutdown);
    }

    fn ask_doc(
        &mut self,
        doc: DocKey,
        report: Report,
        message: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Call {
        self.ask_doc_as(doc, report, Given::default(), message)
    }

    fn ask_doc_as(
        &mut self,
        doc: DocKey,
        report: Report,
        given: Given,
        message: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Call {
        let call = given.call.clone();
        let Some(d) = self.doc(doc) else {
            call.answer(Err(Failure::NotConnected));
            return call;
        };
        let conn = d.conn;
        if !d.is_remote() {
            self.ask_if(conn, report, given, message, |_, _| true);
            return call;
        }
        // What the show computer is known to refuse is not sent: the operator is told at once, and
        // nothing asked for while the link is down can happen later.
        let mut refusal = None;
        let sent = self.ask_if(conn, report, given, message, |d, message| {
            refusal = d.and_then(|d| d.refusal_of(message));
            refusal.is_none()
        });
        if !sent {
            let code = refusal.unwrap_or(ErrorCode::HostUnreachable);
            let failure = Failure::Engine(ErrorBody::new(code, String::new()));
            self.report(conn, report, &failure);
            call.answer(Err(failure));
        }
        call
    }

    pub(crate) fn ask(
        &mut self,
        conn: ConnId,
        report: Report,
        message: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Call {
        let given = Given::default();
        let call = given.call.clone();
        self.ask_if(conn, report, given, message, |_, _| true);
        call
    }

    /// As [`Client::ask`], for one that was counted as it was pressed.
    pub(crate) fn ask_given(
        &mut self,
        conn: ConnId,
        report: Report,
        given: Given,
        message: impl FnOnce(RequestId) -> ClientMessage,
    ) {
        self.ask_if(conn, report, given, message, |_, _| true);
    }

    /// As [`Client::ask`], unless `may` (given the connection's workspace and the message) says
    /// no: then nothing is sent, and `false`. Otherwise `given`'s call gets the answer.
    fn ask_if(
        &mut self,
        conn: ConnId,
        report: Report,
        given: Given,
        message: impl FnOnce(RequestId) -> ClientMessage,
        may: impl FnOnce(Option<&Doc>, &ClientMessage) -> bool,
    ) -> bool {
        self.next_id += 1;
        let id = RequestId(self.next_id);
        let message = message(id);
        let doc = self.docs.iter().find(|d| d.conn == conn);
        let remote = doc.is_some_and(Doc::is_remote);
        if !may(doc, &message) {
            return false;
        }
        let snapshot = matches!(
            message,
            ClientMessage::Request {
                request: Request::Snapshot,
                ..
            }
        );
        let epoch = match self.conns.get(&conn) {
            Some(c) if c.connected => c.epoch,
            _ => {
                let failure = Failure::NotConnected;
                self.report(conn, report, &failure);
                let doc = self.docs.iter_mut().find(|d| d.conn == conn);
                if let (Some(sent), Some(doc)) = (given.sent, doc) {
                    doc.store.transport_answered(sent, None);
                }
                self.hotkey_answered(given.hotkey, &Err(failure.clone()));
                given.call.answer(Err(failure));
                return true;
            }
        };
        let prompt = has_deadline(&message);
        let head = match &message {
            ClientMessage::Transport {
                action: TransportAction::SetPlayhead { list, cue },
                ..
            } => Some((*list, *cue)),
            _ => None,
        };
        if let Some((list, cue)) = head
            && let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn)
        {
            doc.heads_sent.insert(list, (id, cue));
        }
        let transport = if given.sent.is_some() {
            given.sent
        } else if let ClientMessage::Transport { action, .. } = &message {
            let doc = self.docs.iter_mut().find(|d| d.conn == conn);
            doc.map(|d| d.store.transport_sent(action))
        } else {
            None
        };
        let timing = self.timing(conn);
        given.call.0.borrow_mut().id = Some(id);
        self.presses.sent((conn, id), &message, !remote);
        self.pending.insert(
            (conn, id),
            Pending {
                call: given.call,
                // Another computer's answer can take long over a slow link, and must not read as
                // this computer's engine gone: the engine answers when that link drops.
                deadline: (prompt && !remote).then_some(self.now + REQUEST_WAIT),
                prompt,
                report,
                snapshot,
                moves: head.is_some(),
                transport,
                hotkey: given.hotkey,
            },
        );
        // A message built without the id it was given could never be matched to its answer, and
        // the call would wait out its deadline; said in the log the same in every build.
        if request_id(&message) != Some(id) {
            applog::log(&format!("request {} was sent without its id", id.0));
        }
        self.session.send(conn, epoch, message, timing);
        true
    }

    /// Until when who sends something on `conn` now waits for its answer: then they are told that there was
    /// none, or sooner, if by then the connection is given up; a little less ([`TIMING_SLACK`]). `None`: `pump` is not given times that the
    /// engine can read.
    fn timing(&self, conn: ConnId) -> Option<Timing> {
        if !self.steady {
            return None;
        }
        let mut until = self.now + REQUEST_WAIT;
        if let Some(state) = self.conns.get(&conn) {
            let mut runs_out: Vec<f64> = (self.pending.iter())
                .filter(|((c, _), _)| *c == conn)
                .filter_map(|(_, p)| p.deadline)
                .collect();
            runs_out.sort_by(f64::total_cmp);
            let gives_up = match DEAD_AFTER.saturating_sub(state.timeouts) {
                0 => Some(0.0),
                more => runs_out.get(more as usize - 1).copied(),
            };
            if let Some(at) = gives_up {
                until = until.min(at.max(state.heard + REQUEST_WAIT));
            }
        }
        let ms = |seconds: f64| (seconds * 1000.0).round() as u64;
        Some(Timing {
            sent_ms: ms(self.now),
            until_ms: ms((until - TIMING_SLACK).max(0.0)),
        })
    }

    /// The times `pump` is given are of the computer's steady clock ([`openlab_adapters::steady_ms`]), so
    /// the engine can go by them.
    pub fn times_are_steady(&mut self) {
        self.steady = true;
    }

    /// Whether `id`, sent on `conn`, is not answered yet.
    pub(crate) fn awaits(&self, conn: ConnId, id: RequestId) -> bool {
        self.pending.contains_key(&(conn, id))
    }

    pub(crate) fn report(&mut self, conn: ConnId, report: Report, failure: &Failure) {
        if report == Report::Setting
            && let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn)
        {
            doc.settings_refused += 1;
        }
        if matches!(report, Report::No | Report::Setting) {
            return;
        }
        let text = crate::strings::edit_failure(failure);
        if report == Report::Log {
            applog::log(&text);
        } else if conn == APP || report == Report::All {
            // Meant for every workspace (a panic, a hotkey).
            if self.docs.is_empty() {
                self.events.push(ClientEvent::Failed(failure.clone()));
            }
            for doc in &mut self.docs {
                doc.notice(text.clone());
            }
        } else if let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn) {
            doc.edits_refused += u64::from(report == Report::Edit);
            if doc.is_remote() {
                doc.refuse(text, failure.code());
            } else {
                doc.notice(text);
            }
        }
    }

    // Taking in

    /// Takes in what the engine sent since the last call. `now`: seconds on any steady clock.
    /// Answers whether anything came.
    pub fn pump(&mut self, now: f64) -> bool {
        self.now = now;
        let mut any = false;
        while let Some(event) = self.session.poll() {
            any = true;
            self.take_in(event);
        }
        self.expire();
        self.give_early();
        self.advance_panics();
        self.advance_queue();
        self.advance_reattach();
        self.advance_rejoins();
        any
    }

    /// When `pump` has something to do though no event comes: seconds from now.
    pub fn next_wake(&self) -> Option<f64> {
        let deadline = self.pending.values().filter_map(|p| p.deadline);
        let retry =
            (!self.queue.is_empty() && self.queue_call.is_none()).then_some(self.queue_wait_until);
        deadline
            .chain(retry)
            .chain(self.early.iter().map(|e| e.until))
            .chain(self.conns.values().filter_map(ConnState::given_up_at))
            .map(|at| (at - self.now).max(0.0))
            .reduce(f64::min)
    }

    fn take_in(&mut self, event: Event) {
        match event {
            Event::Supervisor(Notice::Log(text)) => applog::log(&text),
            Event::Supervisor(Notice::Alarm(alarm)) => {
                applog::log(&format!("alarm: {alarm:?}"));
                if matches!(alarm, Alarm::EngineStopped { .. }) {
                    for doc in &mut self.docs {
                        doc.store.clear_runtime();
                    }
                }
                self.events.push(ClientEvent::Alarm(alarm));
            }
            Event::Supervisor(Notice::Ready { offer_recovery }) => {
                self.events.push(ClientEvent::Ready { offer_recovery });
            }
            Event::Link { conn, epoch, link } => self.linked(conn, epoch, link),
            Event::Welcomed {
                conn,
                epoch,
                info,
                welcome,
            } => {
                self.received(conn, *welcome);
                self.linked(conn, epoch, Link::Connected(info));
            }
            Event::Message { conn, message } => self.received(conn, *message),
            Event::Failed { conn, id, why } => {
                self.press_unreadable((conn, id));
                self.answer(conn, id, Err(Failure::Unreadable(why)));
            }
            Event::Ended { conn, why } => {
                applog::log(&format!("connection {} ended: {why:?}", conn.0));
                self.conns.remove(&conn);
                // Its engine may be gone before the app's own connection says so.
                if let Some(info) = self.opening.remove(&conn)
                    && !self.is_connected()
                {
                    self.unshown.push(info);
                }
                if conn != APP && why == LinkFailure::NoWorkspace {
                    // Closed, or of a run that is gone: the app connection then says which.
                    let gone = self
                        .docs
                        .iter()
                        .find(|d| d.conn == conn && !d.detached)
                        .is_some_and(|d| {
                            let link = d.store.remote.as_ref().map(|r| r.link);
                            matches!(link, Some(RemoteLink::Ended { .. }))
                                || !self.workspaces.iter().any(|w| w.doc == d.id)
                        });
                    if gone && self.is_connected() {
                        self.drop_where(|d| d.conn == conn);
                    }
                }
            }
        }
    }

    fn linked(&mut self, conn: ConnId, epoch: u64, link: Link) {
        let state = self.conns.entry(conn).or_default();
        state.connected = matches!(link, Link::Connected(_));
        state.epoch = epoch;
        (state.timeouts, state.heard) = (0, self.now);
        if !matches!(link, Link::Connected(_)) {
            self.fail_all(conn);
            if let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn) {
                doc.snapshot_asked = false;
            }
        }
        if conn == APP {
            if let Link::Connected(info) = &link {
                self.connected_to(info.clone());
            }
            self.link = link;
        } else if matches!(link, Link::Connected(_))
            && let Some(doc) = self
                .docs
                .iter_mut()
                .find(|d| d.conn == conn && !d.is_remote())
        {
            let key = doc.key;
            doc.heads_sent.clear();
            // Its first state is in: the engine has the lists where they stood.
            if let Some(list) = doc.restore_standby.take().and_then(|left| left.go_list) {
                doc.store.go_to(list);
            }
            if std::mem::take(&mut doc.restore_show_mode) {
                doc.store.document.show_mode = true;
                self.tell(key, Request::SetShowMode { on: true });
            }
            // Who may join it, for the question before a delete nobody could undo; later changes
            // come by themselves. An engine without collaboration says so, and nobody joins it.
            self.request(key, Request::Collaboration);
        }
    }

    fn connected_to(&mut self, info: EngineInfo) {
        let new_run = self.run.as_ref().is_some_and(|r| r.token != info.token);
        self.run = Some(info);
        if new_run {
            self.detach_all();
        } else {
            // Of this very run: they are still listed, and asked for again.
            self.unshown.clear();
        }
        self.sync_docs();
        self.begin_reattach();
    }

    /// The doc ids of the old run mean nothing in the new one: every window waits to be bound.
    fn detach_all(&mut self) {
        let conns: Vec<ConnId> = self
            .docs
            .iter()
            .filter(|d| !d.detached)
            .map(|d| d.conn)
            .chain(self.opening.keys().copied())
            .collect();
        for conn in conns {
            self.drop_conn(conn);
        }
        // One with no window yet is taken up again too, or it would be gone without a word.
        let opening = std::mem::take(&mut self.opening);
        self.unshown.extend(opening.into_values());
        // Nor one opened while the windows were being bound, or that no list has named yet.
        if let Some(own) = self.reattach.take().and_then(Reattach::opened) {
            self.awaited.remove(&own);
        }
        for (name, listed) in std::mem::take(&mut self.awaited).into_values() {
            match listed {
                Some(info) => self.unshown.push(info),
                None => (self.lost).push((name, strings::REATTACH_NOT_SEEN.to_owned())),
            }
        }
        // Another computer's show is not in this one's files.
        self.unshown.retain(|w| w.host.is_none());
        self.offered.clear();
        self.turned_down.clear();
        for doc in &mut self.docs {
            if !doc.detached {
                doc.detached = true;
                doc.restore_show_mode |= doc.store.document.show_mode && !doc.is_remote();
                if doc.restore_standby.is_none() && !doc.is_remote() {
                    doc.restore_standby = Some(LeftAt {
                        lists: doc.standby(),
                        go_list: doc.store.go_list.now(),
                    });
                }
                doc.store.clear_runtime();
                // Nothing is allowed in another computer's show until it is joined again.
                if let Some(remote) = &mut doc.store.remote {
                    remote.link = RemoteLink::Retrying;
                }
            }
        }
        self.rejoins.clear();
        self.left.clear();
    }

    fn drop_conn(&mut self, conn: ConnId) {
        self.session.close(conn);
        self.conns.remove(&conn);
        self.fail_all(conn);
    }

    fn received(&mut self, conn: ConnId, message: ServerMessage) {
        match message {
            ServerMessage::Result { id, outcome } => {
                if let Some(state) = self.conns.get_mut(&conn) {
                    (state.timeouts, state.heard) = (0, self.now);
                }
                self.press_answered((conn, id), &outcome);
                let answer = match outcome {
                    Outcome::Ok(body) => Ok(body),
                    Outcome::Error(body) => Err(Failure::Engine(body)),
                };
                self.answer(conn, id, answer);
            }
            ServerMessage::WaveformPartial {
                id,
                duration,
                start,
                end,
                buckets,
                channels,
                ..
            } => {
                if let Some(pending) = self.pending.get(&(conn, id)) {
                    pending.call.0.borrow_mut().partial = Some(PartialWaveform {
                        duration,
                        start,
                        end,
                        buckets,
                        channels,
                    });
                }
            }
            ServerMessage::JoinWaiting { join, host } => {
                if let Some(pending) = self.pending.get(&(conn, join)) {
                    pending.call.0.borrow_mut().waits_for = Some(host);
                }
            }
            ServerMessage::Error { code, message, .. } => {
                applog::log(&format!("engine error {code:?}: {message}"));
            }
            message if conn == APP => self.app_message(message),
            message => self.doc_message(conn, message),
        }
    }

    fn app_message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Welcome { workspaces, .. } => {
                // Docs are made once the link says which run this is.
                self.workspaces = workspaces.unwrap_or_default();
            }
            ServerMessage::Workspaces { workspaces } => {
                self.workspaces = workspaces;
                self.sync_docs();
            }
            ServerMessage::Closed { doc } => {
                // Another computer's show says why it ended on its own connection, which this can
                // overtake: that one's `closed` closes its window.
                let remote = |d: &Doc| d.id == doc && !d.detached && d.is_remote();
                if self.docs.iter().any(remote) {
                    self.workspaces.retain(|w| w.doc != doc);
                } else {
                    self.closed(doc);
                }
            }
            _ => {}
        }
    }

    fn doc_message(&mut self, conn: ConnId, message: ServerMessage) {
        if let Some(id) = self.opening.get(&conn).map(|w| w.doc) {
            if let ServerMessage::Welcome {
                snapshot: Some(snapshot),
                effects,
                ..
            } = message
            {
                self.opening.remove(&conn);
                self.next_key += 1;
                let mut store = Store::new(*snapshot).with_effects(effects.map(|e| *e));
                let listed = self.workspaces.iter().find(|w| w.doc == id);
                store.host = listed.and_then(|w| w.host.clone());
                self.docs.push(Doc {
                    key: DocKey(self.next_key),
                    store,
                    notices: VecDeque::new(),
                    notice_count: 0,
                    edits_refused: 0,
                    settings_refused: 0,
                    id,
                    conn,
                    detached: false,
                    restore_show_mode: false,
                    restore_standby: None,
                    heads_sent: HashMap::new(),
                    turned_down: self.turned_down.remove(&id).into_iter().collect(),
                    maybe_template: self.maybe_template(id),
                    snapshot_asked: false,
                    heard_ms: now_ms(),
                    refused: None,
                    refused_for: None,
                    refusal_over: false,
                    sending_typed: false,
                    refused_count: 0,
                    follows_here: None,
                    closing: false,
                });
            }
            return;
        }
        if let ServerMessage::Closed { doc } = message {
            self.closed(doc);
            return;
        }
        let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn) else {
            return;
        };
        if doc.receive(message) == Applied::Gap {
            self.resync(conn);
        }
    }

    fn closed(&mut self, id: DocId) {
        self.workspaces.retain(|w| w.doc != id);
        self.awaited.remove(&id);
        self.drop_where(|d| d.id == id && !d.detached);
    }

    /// The first of these workspaces is gone from the engine: its window goes. Another computer's
    /// show that ended by itself is told of.
    fn drop_where(&mut self, which: impl Fn(&Doc) -> bool) {
        let Some(at) = self.docs.iter().position(which) else {
            return;
        };
        let doc = self.docs.remove(at);
        self.drop_conn(doc.conn);
        if let Some(host) = doc.store.host.clone().filter(|_| !doc.closing) {
            let reason = match doc.store.remote.as_ref().map(|r| r.link) {
                Some(RemoteLink::Ended { reason }) => reason,
                _ => RemoteEnd::ShowClosed,
            };
            self.events.push(ClientEvent::RemoteEnded {
                show: doc.name().to_owned(),
                host,
                reason,
            });
        }
    }

    /// Asks for the whole state again: a change was missed. One at a time: while it is under way
    /// the engine holds everything else back.
    fn resync(&mut self, conn: ConnId) {
        let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn) else {
            return;
        };
        if !std::mem::replace(&mut doc.snapshot_asked, true) {
            applog::log("a change was missed: asking for the workspace again");
            self.ask(conn, Report::No, |id| ClientMessage::Request {
                id,
                request: Request::Snapshot,
            });
        }
    }

    fn maybe_template(&self, id: DocId) -> bool {
        let listed = self.workspaces.iter().find(|w| w.doc == id);
        listed.is_none_or(|w| w.from_template)
    }

    /// Every listed workspace has a [`Doc`], or one on its way. Not while windows wait to be bound
    /// to a new run: a listed one may be theirs, reopened.
    pub(crate) fn sync_docs(&mut self) {
        for doc in self.docs.iter_mut().filter(|d| !d.detached) {
            if let Some(listed) = self.workspaces.iter().find(|w| w.doc == doc.id) {
                doc.maybe_template = listed.from_template;
            }
        }
        for info in self.opening.values_mut() {
            if let Some(listed) = self.workspaces.iter().find(|w| w.doc == info.doc) {
                *info = listed.clone();
            }
        }
        for (id, (_, info)) in &mut self.awaited {
            if let Some(listed) = self.workspaces.iter().find(|w| w.doc == *id) {
                *info = Some(listed.clone());
            }
        }
        if self.is_reattaching() {
            return;
        }
        let known: HashSet<DocId> = self
            .docs
            .iter()
            .filter(|d| !d.detached)
            .map(|d| d.id)
            .chain(self.opening.values().map(|w| w.doc))
            .collect();
        // One of another computer's listed while such windows wait may be theirs, joined again.
        let rejoining =
            !self.rejoins.is_empty() || self.docs.iter().any(|d| d.detached && d.is_remote());
        let missing: Vec<WorkspaceInfo> = self
            .workspaces
            .iter()
            .filter(|w| !(rejoining && w.host.is_some()))
            .filter(|w| !known.contains(&w.doc) && !self.left.contains(&w.doc))
            .cloned()
            .collect();
        for info in missing {
            self.connect(info);
        }
    }

    /// Asks for a workspace of this run; its [`Doc`] is made when it answers.
    pub(crate) fn connect(&mut self, info: WorkspaceInfo) {
        if let Some(token) = self.run.as_ref().map(|r| r.token.clone()) {
            let conn = self.session.open(info.doc, &token);
            self.awaited.remove(&info.doc);
            self.opening.insert(conn, info);
        }
    }

    /// Whether workspace `id` of this run has a window, or one on its way.
    pub(crate) fn is_taken(&self, id: DocId) -> bool {
        self.docs.iter().any(|d| !d.detached && d.id == id)
            || self.opening.values().any(|w| w.doc == id)
    }

    /// Binds a detached window to workspace `id` of this run.
    pub(crate) fn bind(&mut self, key: DocKey, id: DocId) {
        let Some(token) = self.run.as_ref().map(|r| r.token.clone()) else {
            return;
        };
        let conn = self.session.open(id, &token);
        self.awaited.remove(&id);
        let maybe_template = self.maybe_template(id);
        if let Some(doc) = self.doc_mut(key) {
            doc.id = id;
            doc.conn = conn;
            doc.detached = false;
            doc.maybe_template = maybe_template;
            doc.snapshot_asked = false;
        }
    }

    pub(crate) fn drop_doc(&mut self, key: DocKey) {
        self.docs.retain(|d| d.key != key);
    }

    pub(crate) fn push_event(&mut self, event: ClientEvent) {
        self.events.push(event);
    }

    fn answer(&mut self, conn: ConnId, id: RequestId, answer: Answer) {
        let Some(pending) = self.pending.remove(&(conn, id)) else {
            return;
        };
        if pending.snapshot
            && let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn)
        {
            doc.snapshot_asked = false;
        }
        if let Some(sent) = pending.transport
            && let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn)
        {
            let seq = match &answer {
                Ok(OkBody {
                    data: Some(ResultData::Transport { seq }),
                    ..
                }) => Some(*seq),
                _ => None,
            };
            doc.store.transport_answered(sent, seq);
        }
        self.hotkey_answered(pending.hotkey, &answer);
        let mut upto = UpTo::default();
        match &answer {
            Ok(body) => {
                upto.revision = body.revision;
                // Only a playhead move is looked at in the store. No other action waits: what was
                // pressed after an Esc goes out as soon as that is answered.
                if pending.moves
                    && let Some(ResultData::Transport { seq }) = body.data
                {
                    upto.seq = Some(seq);
                }
                if let Some(ResultData::Collaboration(state)) = &body.data
                    && let Some(doc) = self.docs.iter_mut().find(|d| d.conn == conn)
                {
                    doc.store.set_collaboration((**state).clone());
                }
                // A change comes before the answer that names its revision, or was missed.
                let behind = body.revision.is_some_and(|r| {
                    self.docs
                        .iter()
                        .any(|d| d.conn == conn && d.store.revision() < r)
                });
                if behind {
                    self.resync(conn);
                }
            }
            Err(failure) => self.report(conn, pending.report, failure),
        }
        let mut doc = self.docs.iter_mut().find(|d| d.conn == conn);
        if doc.as_ref().is_none_or(|d| upto.is_in(&d.store)) {
            if pending.moves
                && answer != Err(Failure::Disconnected)
                && let Some(doc) = &mut doc
            {
                doc.head_settled(id);
            }
            pending.call.answer(answer);
        } else {
            self.early.push(Early {
                conn,
                id,
                call: pending.call,
                answer,
                upto,
                until: self.now + REQUEST_WAIT,
            });
        }
    }

    /// Gives the answers whose news is in. One that has waited long enough is a failure for who asked,
    /// as none that came would be: what it names cannot be read from the store.
    fn give_early(&mut self) {
        for early in std::mem::take(&mut self.early) {
            let Some(doc) = self.docs.iter_mut().find(|d| d.conn == early.conn) else {
                early.call.answer(Err(Failure::Disconnected));
                continue;
            };
            if early.upto.is_in(&doc.store) {
                doc.head_settled(early.id);
                early.call.answer(early.answer);
            } else if early.until <= self.now {
                applog::log("an answer's news never came");
                doc.head_settled(early.id);
                early.call.answer(Err(Failure::Timeout));
            } else {
                self.early.push(early);
            }
        }
    }

    /// A cue hotkey was answered: what it did in each workspace here is in that one's runtime
    /// message of the number told.
    pub(crate) fn hotkey_answered(&mut self, hotkey: Option<u64>, answer: &Answer) {
        let Some(nr) = hotkey else { return };
        let acted = match answer {
            Ok(OkBody {
                data: Some(ResultData::Acted { docs }),
                ..
            }) => docs.as_slice(),
            _ => &[],
        };
        for doc in &mut self.docs {
            let own = acted.iter().find(|a| a.doc == doc.id);
            (doc.store).head_answered(Press::Hotkey(nr), own.map(|a| a.seq));
        }
    }

    fn fail_all(&mut self, conn: ConnId) {
        self.presses.dropped(conn);
        let ids: Vec<RequestId> = self
            .pending
            .keys()
            .filter(|(c, _)| *c == conn)
            .map(|(_, id)| *id)
            .collect();
        for id in ids {
            self.answer(conn, id, Err(Failure::Disconnected));
        }
        // Nor does the news of what was answered come on this connection any more.
        let (lost, early) =
            (std::mem::take(&mut self.early).into_iter()).partition(|e| e.conn == conn);
        self.early = early;
        for one in lost {
            one.call.answer(Err(Failure::Disconnected));
        }
    }

    fn expire(&mut self) {
        let late: Vec<(ConnId, RequestId)> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline.is_some_and(|d| d <= self.now))
            .map(|(key, _)| *key)
            .collect();
        for (conn, id) in late {
            self.presses.overdue((conn, id));
            self.answer(conn, id, Err(Failure::Timeout));
            if let Some(state) = self.conns.get_mut(&conn) {
                state.timeouts += 1;
            }
        }
        for (conn, state) in &mut self.conns {
            if state.given_up_at().is_some_and(|at| at <= self.now) {
                state.timeouts = 0;
                applog::log("the engine stopped answering on an open connection");
                self.session.reset(*conn);
            }
        }
    }

    fn advance_queue(&mut self) {
        if let Some((call, mut request)) = self.queue_call.take() {
            match call.take() {
                None => {
                    self.queue_call = Some((call, request));
                    return;
                }
                Some(Err(Failure::Engine(body)))
                    if request.tries < BUSY_RETRIES
                        && body.code == ErrorCode::CommandRefused
                        && body.message.contains("another document request") =>
                {
                    request.tries += 1;
                    self.queue_wait_until = self.now + BUSY_DELAY;
                    self.queue.push_front(request);
                }
                Some(answer) => {
                    self.note_offer(&request.request, &answer);
                    self.note_opened(&request.request, &answer);
                    request.call.answer(answer);
                }
            }
        }
        if self.now < self.queue_wait_until {
            return;
        }
        if let Some(next) = self.queue.pop_front() {
            let call = self.app_request(next.request.clone());
            self.queue_call = Some((call, next));
        }
    }

    /// Remembers a workspace the engine opened until its window is on its way, so that it does not
    /// go without a word when the engine does first.
    fn note_opened(&mut self, request: &Request, answer: &Answer) {
        let Ok(body) = answer else { return };
        let Some(ResultData::Opened { doc }) = body.data else {
            return;
        };
        if self.is_taken(doc) {
            return;
        }
        let name = match request {
            Request::NewFromTemplate { name: Some(name) } => name.clone(),
            Request::Open { path, .. } | Request::ImportQlab { path, .. } => {
                let file = std::path::Path::new(path).file_stem();
                file.map_or_else(|| path.clone(), |s| s.to_string_lossy().into_owned())
            }
            _ => strings::LAUNCH_NEW.to_owned(),
        };
        let listed = self.workspaces.iter().find(|w| w.doc == doc).cloned();
        self.awaited.insert(doc, (name, listed));
    }

    /// Remembers which autosave the operator turned down, so a window's later edits are not taken
    /// for that autosave's if the engine goes.
    fn note_offer(&mut self, request: &Request, answer: &Answer) {
        let (Request::Open { path, recovery, .. }, Ok(body)) = (request, answer) else {
            return;
        };
        match &body.data {
            Some(ResultData::RecoveryOffer { modified_ms, .. }) => {
                self.offered.insert(path.clone(), *modified_ms);
            }
            Some(ResultData::Opened { doc }) => {
                let offered = self.offered.remove(path);
                if let (Some(ms), Some(RecoveryChoice::Ignore)) = (offered, recovery) {
                    // The workspace list can have come first.
                    match self.docs.iter_mut().find(|d| d.id == *doc && !d.detached) {
                        Some(d) => {
                            d.turned_down.insert(ms);
                        }
                        None => {
                            self.turned_down.insert(*doc, ms);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Whether the engine answers at once: the others it bounds itself (disk work).
fn has_deadline(message: &ClientMessage) -> bool {
    match message {
        ClientMessage::Hello { .. }
        | ClientMessage::Goodbye { .. }
        | ClientMessage::Close { .. } => false,
        ClientMessage::Request { request, .. } => !matches!(
            request,
            Request::New {}
                | Request::NewFromTemplate { .. }
                | Request::ListTemplates
                | Request::SaveTemplate { .. }
                | Request::RenameTemplate { .. }
                | Request::DeleteTemplate { .. }
                | Request::SetDefaultTemplate { .. }
                | Request::Open { .. }
                | Request::OpenRecovery { .. }
                | Request::ScanRecovery
                | Request::DiscardRecovery { .. }
                | Request::Save
                | Request::SaveAs { .. }
                | Request::Relink { .. }
                | Request::Waveform { .. }
                | Request::InspectQlab { .. }
                | Request::ImportQlab { .. }
                | Request::ListShowFiles { .. }
                | Request::CueStill { .. }
                // Another computer is asked; the engine bounds it.
                | Request::JoinShow { .. }
        ),
        _ => true,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A client whose engine never comes: what it says is given by hand.
    fn client(dir: &std::path::Path) -> Client {
        let launch = crate::processes::EngineLaunch {
            program: dir.join("no engine"),
            app_support: dir.to_owned(),
            arguments: Vec::new(),
            ends_with_app: true,
        };
        Client::new(Session::start(launch, std::sync::Arc::new(|| {})).unwrap())
    }

    /// The app connection reaches the engine run `token`, which has `workspaces` open.
    fn run(client: &mut Client, token: &str, workspaces: Vec<WorkspaceInfo>) {
        client.workspaces = workspaces;
        client.take_in(Event::Link {
            conn: APP,
            epoch: 1,
            link: Link::Connected(EngineInfo {
                port: 1,
                token: token.to_owned(),
                pid: 1,
                stopping: false,
            }),
        });
    }

    /// Asks for a copy of the template Tour, which the engine says it opened as doc 7.
    fn open_tour(client: &mut Client) {
        client.document_request(Request::NewFromTemplate {
            name: Some("Tour".into()),
        });
        let (conn, id) = *client.pending.keys().next().unwrap();
        let body = serde_json::json!({ "data": { "type": "opened", "doc": 7 } });
        client.answer(conn, id, Ok(serde_json::from_value(body).unwrap()));
        client.advance_queue();
    }

    fn empty_show() -> openlab_core::protocol::Snapshot {
        let id = |n| uuid::Uuid::from_u128(n);
        let workspace = openlab_core::Workspace::new_empty(
            openlab_core::WorkspaceId(id(1)),
            CueListId(id(2)),
            openlab_core::PatchId(id(3)),
            openlab_core::NetworkPatchId(id(4)),
        );
        let snapshot = serde_json::json!({
            "revision": 1, "runtime_seq": 0,
            "document": openlab_core::protocol::DocumentState::default(),
            "workspace": workspace, "cue_states": [], "problems": [], "playheads": [],
            "warnings": [], "group_warnings": [], "previewing": [], "previews_fading": [],
            "played": [], "playlist_next": [], "media_durations": [], "auditioning": []
        });
        serde_json::from_value(snapshot).unwrap()
    }

    /// The next engine is told when the one that is gone was last heard from, so that it can say which
    /// times of day came since.
    #[test]
    fn a_window_whose_engine_went_says_when_it_was_last_heard_from() {
        // Its session looks for an engine to start.
        let _starts = crate::processes::tests::no_starts();
        let dir = tempfile::tempdir().unwrap();
        let mut client = client(dir.path());
        run(&mut client, "one", Vec::new());
        let mut doc = Doc::unattached(Store::new(empty_show()));
        let before = now_ms();
        doc.receive(ServerMessage::Warnings {
            warnings: Vec::new(),
        });
        let after = now_ms();
        client.docs.push(doc);
        run(&mut client, "two", Vec::new());
        let heard = client.docs[0].left_at().unwrap().last_heard_ms;
        assert!(before <= heard && heard <= after, "{heard:?}");
        client.end(false);
    }

    /// The answer to a playhead move or an edit is given once its news is in the store, and is let go
    /// when that never comes: the wait is over, the link is lost or the workspace is gone. A refusal
    /// and the answer to an Esc, which what was pressed after it waits for, are given at once.
    #[test]
    fn an_answer_ahead_of_its_news_is_given_with_it_or_given_up() {
        // Its session looks for an engine to start.
        let _starts = crate::processes::tests::no_starts();
        let dir = tempfile::tempdir().unwrap();
        let mut client = client(dir.path());
        client.docs.push(Doc::unattached(Store::new(empty_show())));
        let key = client.docs[0].key;
        let conn = client.docs[0].conn;
        client.conns.insert(
            conn,
            ConnState {
                connected: true,
                ..ConnState::default()
            },
        );
        let list = client.docs[0].store.workspace().cue_lists[0].id;
        let to_top = TransportAction::SetPlayhead { list, cue: None };
        let ask = |client: &mut Client, action, outcome: serde_json::Value| {
            let call = client.transport(key, action);
            let id = RequestId(client.next_id);
            let outcome = serde_json::from_value(outcome).unwrap();
            client.received(conn, ServerMessage::Result { id, outcome });
            call
        };
        let upto =
            |seq| serde_json::json!({ "ok": { "data": { "type": "transport", "seq": seq } } });
        let news = |client: &mut Client, seq| {
            let changes = Vec::new();
            client.received(conn, ServerMessage::Runtime { seq, changes });
        };

        let first = ask(&mut client, to_top.clone(), upto(1));
        let second = ask(&mut client, to_top.clone(), upto(2));
        let esc = ask(&mut client, TransportAction::PANIC, upto(2));
        assert!(esc.is_answered());
        client.pump(1.0);
        assert!(!first.is_answered() && !second.is_answered());
        news(&mut client, 1);
        client.pump(1.0);
        assert!(matches!(first.take(), Some(Ok(_))) && !second.is_answered());
        news(&mut client, 2);
        client.pump(1.0);
        assert!(matches!(second.take(), Some(Ok(_))));

        let refused = serde_json::json!({ "error": { "code": "not_found", "message": "" } });
        let refused = ask(&mut client, to_top.clone(), refused);
        assert!(matches!(refused.take(), Some(Err(Failure::Engine(_)))));

        let edit = ask(
            &mut client,
            to_top.clone(),
            serde_json::json!({ "ok": { "revision": 2 } }),
        );
        client.pump(1.0);
        assert!(!edit.is_answered());
        client.received(
            conn,
            ServerMessage::ModelChanged {
                revision: 2,
                upserts: Vec::new(),
                deletes: Vec::new(),
            },
        );
        client.pump(1.0);
        assert!(matches!(edit.take(), Some(Ok(_))));

        let never = ask(&mut client, to_top.clone(), upto(9));
        assert_eq!(client.next_wake(), Some(REQUEST_WAIT));
        client.pump(1.0 + REQUEST_WAIT);
        assert_eq!(never.take(), Some(Err(Failure::Timeout)));
        let cut_off = ask(&mut client, to_top.clone(), upto(9));
        client.fail_all(conn);
        assert_eq!(cut_off.take(), Some(Err(Failure::Disconnected)));
        let gone = ask(&mut client, to_top, upto(9));
        client.drop_doc(key);
        client.pump(1.0 + REQUEST_WAIT);
        assert_eq!(gone.take(), Some(Err(Failure::Disconnected)));
        client.end(false);
    }

    /// Requests sent together run out together. An engine that answered another since is working through
    /// them, so its connection is kept until it has been silent as long as a request may wait.
    #[test]
    fn requests_that_run_out_together_do_not_drop_an_engine_that_still_answers() {
        let _starts = crate::processes::tests::no_starts();
        let dir = tempfile::tempdir().unwrap();
        let mut client = client(dir.path());
        run(&mut client, "one", Vec::new());
        // The session has no engine and says so: the clock is moved without taking that in.
        let at = |client: &mut Client, now| {
            client.now = now;
            client.expire();
        };
        let ask = |client: &mut Client| {
            let call = client.app_request(Request::ListPatchMappings);
            let (_, id) = *client.pending.keys().max_by_key(|(_, id)| id.0).unwrap();
            (call, id)
        };
        let calls = [ask(&mut client), ask(&mut client), ask(&mut client)];
        at(&mut client, 4.0);
        client.times_are_steady();
        // The app gives those up at ten seconds, and what is sent now with them.
        let wait = client.timing(APP).map(|t| (t.sent_ms, t.until_ms));
        assert_eq!(
            wait,
            Some((4000, 9950)),
            "the engine is done a little before"
        );
        let ok = serde_json::from_value(
            serde_json::json!({ "type": "result", "id": calls[0].1, "ok": {} }),
        );
        client.received(APP, ok.unwrap());
        at(&mut client, REQUEST_WAIT);
        for (call, _) in &calls[1..] {
            assert_eq!(call.take(), Some(Err(Failure::Timeout)));
        }
        assert_eq!(client.conns[&APP].timeouts, 2, "it is not given up yet");
        assert_eq!(client.next_wake(), Some(4.0));
        at(&mut client, 4.0 + REQUEST_WAIT);
        assert_eq!(client.conns[&APP].timeouts, 0, "silent since: it is");
        client.end(false);
    }

    /// An engine that dies between saying that a copy is open and listing it leaves nothing to
    /// open again: the operator is told. One it had listed is opened again.
    #[test]
    fn a_copy_no_window_came_for_is_told_of_or_opened_again() {
        // Its session looks for an engine to start.
        let _starts = crate::processes::tests::no_starts();
        let dir = tempfile::tempdir().unwrap();
        let mut client = client(dir.path());
        run(&mut client, "one", Vec::new());
        open_tour(&mut client);
        run(&mut client, "two", Vec::new());
        client.advance_reattach();
        let lost = ("Tour".to_owned(), strings::REATTACH_NOT_SEEN.to_owned());
        assert!(
            client.take_events().iter().any(
                |e| matches!(e, ClientEvent::Reattached(told) if told.failed == [lost.clone()])
            )
        );

        // Listed while other windows wait to be bound, so with no connection of its own yet.
        let listed: WorkspaceInfo = serde_json::from_value(serde_json::json!({
            "doc": 7, "workspace_id": uuid::Uuid::from_u128(1), "name": "Tour", "path": null,
            "dirty": false, "from_template": true
        }))
        .unwrap();
        client.unshown = vec![WorkspaceInfo {
            doc: DocId(1),
            ..listed.clone()
        }];
        open_tour(&mut client);
        client.app_message(ServerMessage::Workspaces {
            workspaces: vec![listed.clone()],
        });
        run(&mut client, "three", Vec::new());
        assert!(client.unshown.contains(&listed));
        assert!(client.lost.is_empty());
        client.end(false);
    }

    /// A show whose first state has not come may be running: until then it is not known that none is.
    #[test]
    fn a_show_on_its_way_in_is_not_taken_for_none() {
        // Its session looks for an engine to start.
        let _starts = crate::processes::tests::no_starts();
        let dir = tempfile::tempdir().unwrap();
        let mut client = client(dir.path());
        assert!(!client.knows_its_shows(), "no engine yet");
        run(&mut client, "one", Vec::new());
        assert!(client.knows_its_shows());
        open_tour(&mut client);
        assert!(!client.knows_its_shows(), "opened, and not listed yet");
        let listed: WorkspaceInfo = serde_json::from_value(serde_json::json!({
            "doc": 7, "workspace_id": uuid::Uuid::from_u128(1), "name": "Tour", "path": null,
            "dirty": false, "from_template": true
        }))
        .unwrap();
        client.app_message(ServerMessage::Workspaces {
            workspaces: vec![listed],
        });
        assert!(client.awaited.is_empty() && !client.opening.is_empty());
        assert!(!client.knows_its_shows(), "listed, with no state yet");
        client.end(false);
    }
}
