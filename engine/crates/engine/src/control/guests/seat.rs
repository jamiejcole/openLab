// SPDX-License-Identifier: GPL-3.0-or-later

//! The two ends of a guest's place at a show (NET-06) that the link to the other computer holds:
//! [`GuestLine`] takes what the guest sends, [`GuestFeed`] gives what the guest is sent. Neither
//! waits for the control thread. A guest has a bounded number of messages in flight, counted
//! until their answers are taken from the feed: one that sends without end, or never reads, is
//! refused here and costs the control thread nothing.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use openlab_core::protocol::{
    ClientMessage, ErrorBody, ErrorCode, Mover, RemoteEnd, Request, RequestId, RuntimeChange,
    ServerMessage, SharedShow, TransportAction,
};
use openlab_core::{
    CollabKey, GuestId, GuestRights, StepName, WorkspaceId, guest_message, may_only_stop,
};
use tokio::sync::{mpsc, oneshot};

use super::super::inbox::{Inbox, Outgoing, ReplyRx};
use super::super::{DocId, ProbeClock, failed};
use super::link::Book;
use super::{GuestConfig, GuestMail};

/// Messages of one guest whose answers are not taken yet, by what they are.
const MAX_STARTS: usize = 8;
const MAX_WAVEFORMS: usize = 2;
const MAX_LISTS: usize = 1;
const MAX_SELECTIONS: usize = 1;
/// The second calls off the first.
const MAX_STILLS: usize = 2;
const MAX_OTHERS: usize = 8;
/// A stop is never refused for these limits. Past this many of a guest's whose answers it has not
/// read, the next ones are carried out and not answered.
const MAX_STOP_ANSWERS: usize = 64;
/// Cues one message may stop: it is carried out whole, in one wake.
const MAX_CUES_STOPPED: usize = 1000;
/// Cues to stop that one guest's messages may name before the control thread gets to them: some
/// wakes' worth. The stops of the whole show do not count, and wait for none of these.
const MAX_CUE_STOPS_WAITING: usize = 16_384;
/// Joins the control thread has not answered yet, over all links.
const MAX_JOINS_WAITING: usize = 16;

/// The clock a message's age is measured on: this computer's, monotonic, in milliseconds since
/// the engine started. The link's pings carry it, and a guest dates what it sends by the last
/// one it got.
#[derive(Clone)]
pub struct HostClock {
    clock: ProbeClock,
    epoch: Instant,
}

impl HostClock {
    pub(super) fn new(clock: ProbeClock) -> Self {
        let epoch = clock.now();
        Self { clock, epoch }
    }

    pub(super) fn now(&self) -> Instant {
        self.clock.now()
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.now().saturating_duration_since(self.epoch)
    }

    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// How long ago `sent` was; `u64::MAX` when that is not known: not said, or in the future.
    pub(super) fn age_ms(&self, sent: Option<u64>) -> u64 {
        sent.and_then(|sent| self.now_ms().checked_sub(sent))
            .unwrap_or(u64::MAX)
    }
}

/// Another computer asking to join a show shared here, its key proven by the link and known to
/// this machine's settings.
#[derive(Clone, Debug)]
pub struct JoinRequest {
    pub key: CollabKey,
    /// The name it gives itself.
    pub name: String,
    /// Where it is, for the show computer's operator.
    pub address: String,
    /// Which of the shared shows; `None`: the only one.
    pub workspace: Option<WorkspaceId>,
}

/// The answer to a [`JoinRequest`].
#[derive(Debug)]
pub enum JoinAnswer {
    Joined(GuestLine, GuestFeed),
    /// Several shows are shared and the request names none.
    Shows(Vec<SharedShow>),
    Refused(ErrorBody),
}

/// Counts one waiting join until it is answered or dropped.
#[derive(Debug)]
struct JoinTicket(Arc<AtomicUsize>);

impl Drop for JoinTicket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug)]
pub struct Join {
    pub(super) request: JoinRequest,
    answer: oneshot::Sender<JoinAnswer>,
    /// Told once if somebody has to be asked first.
    asked: Option<oneshot::Sender<()>>,
    /// Until it is answered or somebody is asked: then only its link waits, and those are few.
    ticket: Option<JoinTicket>,
}

/// The way to the answer to a [`JoinRequest`].
#[derive(Debug)]
pub struct Joining {
    pub answer: oneshot::Receiver<JoinAnswer>,
    /// The operator is asked whether to let the computer in: the answer can take minutes.
    pub asked: oneshot::Receiver<()>,
}

impl Join {
    /// A link gone meanwhile drops the answer, and with it the seat.
    pub(super) fn answer(self, answer: JoinAnswer) {
        let _ = self.answer.send(answer);
    }

    /// Somebody is asked first.
    pub(super) fn ask(&mut self) {
        self.ticket = None;
        if let Some(asked) = self.asked.take() {
            let _ = asked.send(());
        }
    }

    /// Nobody waits for the answer any more.
    pub(super) fn is_gone(&self) -> bool {
        self.answer.is_closed()
    }
}

/// Where links ask for a place at a show.
#[derive(Clone)]
pub struct GuestDoor {
    pub(super) inbox: Sender<Inbox>,
    pub(super) clock: HostClock,
    pub(super) book: Book,
    joins: Arc<AtomicUsize>,
}

impl GuestDoor {
    /// The door of the control loop that has `config` and reads `inbox`.
    pub fn new(config: &GuestConfig, inbox: Sender<Inbox>) -> Self {
        Self {
            inbox,
            clock: config.clock.clone(),
            book: config.book.clone(),
            joins: Arc::default(),
        }
    }

    pub fn clock(&self) -> &HostClock {
        &self.clock
    }

    /// Asks to join; the answer comes at the control loop's next turn. An answer dropped unread
    /// gives the place back. One that has to be let in first waits for the operator.
    pub fn join(&self, request: JoinRequest) -> Joining {
        let (answer, answered) = oneshot::channel();
        let (asked, is_asked) = oneshot::channel();
        let joining = Joining {
            answer: answered,
            asked: is_asked,
        };
        let ticket = JoinTicket(Arc::clone(&self.joins));
        if self.joins.fetch_add(1, Ordering::AcqRel) >= MAX_JOINS_WAITING {
            let _ = answer.send(JoinAnswer::Refused(busy()));
            return joining;
        }
        let _ = self.inbox.send(Inbox::Guest(GuestMail::Join(Box::new(Join {
            request,
            answer,
            asked: Some(asked),
            ticket: Some(ticket),
        }))));
        joining
    }
}

/// Which allowance a message counts against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Stop,
    Start,
    Waveform,
    /// A list of the show folder's files.
    List,
    /// Its selection, for the others to see.
    Selection,
    /// A piece of a cue's picture.
    Still,
    Other,
}

impl Lane {
    pub(crate) fn of(message: &ClientMessage) -> Self {
        match message {
            ClientMessage::Transport { action, .. } if may_only_stop(action) => Self::Stop,
            ClientMessage::Transport { .. } => Self::Start,
            ClientMessage::Request {
                request: Request::Waveform { .. },
                ..
            } => Self::Waveform,
            ClientMessage::Request {
                request: Request::ListShowFiles { .. },
                ..
            } => Self::List,
            ClientMessage::Request {
                request: Request::SetSelection { .. },
                ..
            } => Self::Selection,
            ClientMessage::Request {
                request: Request::CueStill { .. },
                ..
            } => Self::Still,
            _ => Self::Other,
        }
    }

    pub(crate) fn limit(self) -> usize {
        match self {
            Self::Stop => usize::MAX,
            Self::Start => MAX_STARTS,
            Self::Waveform => MAX_WAVEFORMS,
            Self::List => MAX_LISTS,
            Self::Selection => MAX_SELECTIONS,
            Self::Still => MAX_STILLS,
            Self::Other => MAX_OTHERS,
        }
    }
}

/// The guest's own undo state, which stands in every `document` it is sent for the host's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct UndoState {
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_name: Option<StepName>,
    pub redo_name: Option<StepName>,
}

/// What the control thread and the two ends share.
#[derive(Debug, Default)]
pub(super) struct Shared {
    in_flight: Mutex<VecDeque<(RequestId, Lane)>>,
    /// The stops of the whole show the guest asked for and the control thread has not taken.
    pub(super) show_stops: Mutex<ShowStops>,
    /// Cues the stops handed in name.
    pub(super) cue_stops: AtomicUsize,
    /// Messages sent: each has its place among the guest's by this.
    sent: AtomicU64,
    pub(super) undo: Mutex<UndoState>,
    /// The guest's place is gone.
    pub(super) over: AtomicBool,
}

/// A stop of everything that plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ShowStop {
    PauseAll,
    StopAll,
    HardStopAll,
    Panic,
}

impl ShowStop {
    fn of(message: &ClientMessage) -> Option<Self> {
        match message {
            ClientMessage::Transport { action, .. } => Self::of_action(action),
            _ => None,
        }
    }

    pub(crate) fn of_action(action: &TransportAction) -> Option<Self> {
        match action {
            TransportAction::PauseAll => Some(Self::PauseAll),
            TransportAction::StopAll => Some(Self::StopAll),
            TransportAction::HardStopAll => Some(Self::HardStopAll),
            TransportAction::Panic => Some(Self::Panic),
            _ => None,
        }
    }

    pub(super) fn action(self) -> TransportAction {
        match self {
            Self::PauseAll => TransportAction::PauseAll,
            Self::StopAll => TransportAction::StopAll,
            Self::HardStopAll => TransportAction::HardStopAll,
            Self::Panic => TransportAction::Panic,
        }
    }

    /// How often at one moment does more than once: a second panic cuts the fade of the first.
    pub(crate) fn most(self) -> usize {
        if self == Self::Panic { 2 } else { 1 }
    }
}

/// The stops of the whole show one guest asked for since the control thread last looked. They
/// wait in no queue, so nothing it sent, and no number of them, keeps one out: a kind asked for
/// more often than does anything is done as often as does.
#[derive(Debug, Default)]
pub(super) struct ShowStops {
    /// Each kind asked for and how often, in the order first asked for.
    pub(super) asked: Vec<(ShowStop, usize)>,
    /// Who is to be answered.
    pub(super) ids: Vec<(ShowStop, RequestId)>,
    /// The place of the last among the guest's messages: starts sent before it are called off.
    pub(super) seq: u64,
}

/// How many cues a stop names.
pub(super) fn stopped_cues(stop: &TransportAction) -> usize {
    match stop {
        TransportAction::Batch { actions } => actions.len(),
        _ => 1,
    }
}

/// What the guest is told besides the engine's messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestNotice {
    /// What it may do from now on.
    Rights(GuestRights),
    /// Its place is gone; nothing follows.
    Ended(RemoteEnd),
}

/// One thing for the link to send to the guest.
#[derive(Clone, Debug, PartialEq)]
pub enum GuestOutput {
    Message(Box<ServerMessage>),
    Notice(GuestNotice),
}

/// The control thread's end of a new place, and the link's two.
pub(super) fn seat(
    id: GuestId,
    doc: DocId,
    inbox: Sender<Inbox>,
    replies: ReplyRx,
) -> (
    Arc<Shared>,
    mpsc::UnboundedSender<GuestNotice>,
    GuestLine,
    GuestFeed,
) {
    let shared = Arc::new(Shared::default());
    let (tx, notices) = mpsc::unbounded_channel();
    let line = GuestLine {
        id,
        inbox,
        shared: Arc::clone(&shared),
    };
    let feed = GuestFeed {
        id,
        doc,
        shared: Arc::clone(&shared),
        replies,
        notices,
        ended: false,
    };
    (shared, tx, line, feed)
}

/// Takes what a guest sends. Dropping it is the guest leaving, whatever it was in the middle of.
pub struct GuestLine {
    id: GuestId,
    inbox: Sender<Inbox>,
    shared: Arc<Shared>,
}

impl fmt::Debug for GuestLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GuestLine({:?})", self.id)
    }
}

impl GuestLine {
    /// Hands the control loop a message the guest sent at `sent` on this computer's clock
    /// ([`HostClock::now_ms`]; `None`: not known). Its answer comes from the feed; one given
    /// back here goes to the guest as it is: the message was refused and nothing happens.
    pub fn send(&self, message: ClientMessage, sent: Option<u64>) -> Result<(), ServerMessage> {
        let Some(id) = message.request_id() else {
            // A `hello` or `goodbye`: the link's own business.
            return Ok(());
        };
        if let Err(e) = message.validate() {
            let error = ErrorBody::new(ErrorCode::BadRequest, e.to_string());
            return Err(refused_here(id, error));
        }
        if self.shared.over.load(Ordering::Acquire) {
            let error = ErrorBody::new(ErrorCode::NoAccess, "the show is not shared any more");
            return Err(refused_here(id, error));
        }
        let seq = self.shared.sent.fetch_add(1, Ordering::AcqRel) + 1;
        let lane = Lane::of(&message);
        if let ClientMessage::Transport { action, .. } = &message
            && lane == Lane::Stop
            && ShowStop::of(&message).is_none()
        {
            let cues = stopped_cues(action);
            if cues > MAX_CUES_STOPPED {
                let text = format!("one message can stop at most {MAX_CUES_STOPPED} cues");
                return Err(refused_here(
                    id,
                    ErrorBody::new(ErrorCode::BadRequest, text),
                ));
            }
            let count =
                |waiting: usize| Some(waiting + cues).filter(|all| *all <= MAX_CUE_STOPS_WAITING);
            let stops = &self.shared.cue_stops;
            if (stops.try_update(Ordering::AcqRel, Ordering::Acquire, count)).is_err() {
                return Err(refused_here(id, busy()));
            }
        }
        let answered = {
            let mut in_flight = crate::lock(&self.shared.in_flight);
            let waiting = in_flight.iter().filter(|(_, l)| *l == lane).count();
            if waiting >= lane.limit() {
                return Err(refused_here(id, busy()));
            }
            let answered = lane != Lane::Stop || waiting < MAX_STOP_ANSWERS;
            if answered {
                in_flight.push_back((id, lane));
            }
            answered
        };
        if let Some(stop) = ShowStop::of(&message) {
            let mut stops = crate::lock(&self.shared.show_stops);
            let first = stops.asked.is_empty();
            match stops.asked.iter_mut().find(|(kind, _)| *kind == stop) {
                Some((_, times)) => *times = (*times + 1).min(stop.most()),
                None => stops.asked.push((stop, 1)),
            }
            if answered {
                stops.ids.push((stop, id));
            }
            stops.seq = seq;
            if first {
                let _ = self.inbox.send(Inbox::Guest(GuestMail::ShowStop));
            }
            return Ok(());
        }
        let _ = self.inbox.send(Inbox::Guest(GuestMail::Message {
            guest: self.id,
            message: Box::new(message),
            seq,
            sent,
            answered,
        }));
        Ok(())
    }
}

impl Drop for GuestLine {
    fn drop(&mut self) {
        let _ = self.inbox.send(Inbox::Guest(GuestMail::Left(self.id)));
    }
}

/// Gives what a guest is sent: nothing of the engine's reaches it another way.
pub struct GuestFeed {
    id: GuestId,
    doc: DocId,
    shared: Arc<Shared>,
    replies: ReplyRx,
    notices: mpsc::UnboundedReceiver<GuestNotice>,
    ended: bool,
}

impl fmt::Debug for GuestFeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GuestFeed({:?})", self.doc)
    }
}

impl GuestFeed {
    /// The doc whose broadcasts the guest gets.
    pub fn doc(&self) -> DocId {
        self.doc
    }

    /// The next answer or notice; `None`: the place is gone, and its end was given.
    pub async fn next(&mut self) -> Option<GuestOutput> {
        std::future::poll_fn(|cx| self.poll(cx)).await
    }

    /// [`Self::next`], if there is one now.
    pub fn try_next(&mut self) -> Option<GuestOutput> {
        match self.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(output) => output,
            Poll::Pending => None,
        }
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<GuestOutput>> {
        if self.ended {
            return Poll::Ready(None);
        }
        // Answers first: the end comes after all of them.
        while let Poll::Ready(Some(message)) = self.replies.poll_recv(cx) {
            if let ServerMessage::Result { id, .. } = &message {
                let mut in_flight = crate::lock(&self.shared.in_flight);
                if let Some(i) = in_flight.iter().position(|(of, _)| of == id) {
                    in_flight.remove(i);
                }
            }
            if let Some(message) = self.as_sent(message) {
                return Poll::Ready(Some(GuestOutput::Message(Box::new(message))));
            }
        }
        match self.notices.poll_recv(cx) {
            Poll::Ready(Some(notice)) => {
                self.ended = matches!(notice, GuestNotice::Ended(_));
                Poll::Ready(Some(GuestOutput::Notice(notice)))
            }
            // The engine has stopped.
            Poll::Ready(None) => {
                self.ended = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }

    /// What the guest is sent of a broadcast; `None`: nothing.
    pub fn broadcast(&self, out: &Outgoing) -> Option<ServerMessage> {
        if self.ended || out.doc.is_some_and(|doc| doc != self.doc) {
            return None;
        }
        self.as_sent(out.message.clone())
    }

    fn as_sent(&self, mut message: ServerMessage) -> Option<ServerMessage> {
        let document = match &mut message {
            ServerMessage::Document { document } => Some(document),
            ServerMessage::Snapshot { snapshot } => Some(&mut snapshot.document),
            _ => None,
        };
        if let Some(document) = document {
            let own = *crate::lock(&self.shared.undo);
            document.can_undo = own.can_undo;
            document.can_redo = own.can_redo;
            document.undo_name = own.undo_name;
            document.redo_name = own.redo_name;
        }
        if let ServerMessage::Selections { people } = &mut message {
            people.retain(|p| p.person != self.id.0);
        }
        if let ServerMessage::Runtime { changes, .. } = &mut message {
            for change in changes {
                if let RuntimeChange::Playhead { by: Some(by), .. } = change {
                    *by = match *by {
                        // The show computer's own.
                        Mover::You => Mover::Person(0),
                        Mover::Person(id) if id == self.id.0 => Mover::You,
                        other => other,
                    };
                }
            }
        }
        guest_message(message)
    }
}

/// An answer the guest gets without the control loop's: what it is sent is one rule's
/// ([`guest_message`]), so this goes through it too.
fn refused_here(id: RequestId, error: ErrorBody) -> ServerMessage {
    let refused = failed(id, error);
    guest_message(refused).unwrap_or_else(|| failed(id, busy()))
}

/// The refusal of one message too many.
fn busy() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::CommandRefused,
        "too many messages from this computer are waiting for the show computer",
    )
}

/// How long the control thread leaves guests' work alone after a piece of it took `cost`.
pub(super) fn rest_after(cost: Duration) -> Duration {
    cost.saturating_mul(4)
}
