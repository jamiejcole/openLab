// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration (NET-06) on the control thread: the people at other computers working on a show
//! open here. The link to each computer (its keys, codes and frames) is not here; it holds the
//! two ends of a place at the show ([`GuestLine`], [`GuestFeed`]), asked for at the
//! [`GuestDoor`].
//!
//! Nothing a guest sends is acted on as it arrives: the inbox only queues it, and a wake does a
//! bounded part of what is queued ([`Control::guests_tick`]), after everything the show's own
//! operator, OSC and MIDI sent. So a GO here never waits for more than one piece of a guest's
//! work, and a guest cannot keep the loop from ticking.
//! - Transport actions go first, in each guest's order: at most [`STARTS_PER_TICK`] starts and
//!   [`STOPS_PER_TICK`] stops a wake over all guests.
//! - Everything else is one message a wake, the guests in turn, each at its pace, and after a
//!   costly one the guests' work rests for a while ([`rest_after`]).
//! - Rights, Show Mode and a message's age are read when it is acted on ([`admit`]). A file an
//!   edit names is looked up on the disk first, on another thread, and then the edit is judged
//!   again.

mod files;
mod link;
mod seat;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, CollaborationState, ErrorBody, ErrorCode, GuestEntry, JoinCode, OkBody, Outcome,
    RemoteEnd, Request, RequestId, ResultData, ServerMessage, SharedShow, TransportAction,
};
use openlab_core::{
    COLLAB_PORT, CollabKey, CollabRights, Command, CueId, Editor, GuestCx, GuestId, GuestRefusal,
    MachineSettings, MediaRef, RunId, WorkspaceId, admit, computer_name_problem, descendants,
    may_only_stop, release_only_stops, rights_in_force,
};
use tokio::sync::mpsc;

pub use files::{FileCheck, files_inside};
pub use link::{HostLink, Remember};
pub use seat::{
    GuestDoor, GuestFeed, GuestLine, GuestNotice, GuestOutput, HostClock, JoinAnswer, JoinRequest,
};

use super::docs::folder_of;
use super::inbox::{ReplyTx, reply, reply_channel};
use super::{Control, Doc, DocCx, DocId, Engine, Flow, ProbeClock, fail, failed, ok};
use crate::net::collab::Bye;
use crate::persist::BoundedThreads;
use files::Checks;
use link::Book;
use seat::{Join, Shared, UndoState, rest_after, seat};

/// Computers joined at once, over all shows.
pub const MAX_GUESTS: usize = 16;
/// Guests' starts and playhead moves, and their stops, carried out in one wake.
const STARTS_PER_TICK: usize = 4;
const STOPS_PER_TICK: usize = 16;
/// Between two edits or reads of one person, two saves, and two snapshots.
const WORK_EVERY: Duration = Duration::from_millis(20);
const SAVE_EVERY: Duration = Duration::from_secs(1);
const SNAPSHOT_EVERY: Duration = Duration::from_secs(5);
/// Waveforms being read for guests at once: the reader takes one file at a time, and the show
/// computer's own requests wait in the same queue.
const MAX_WAVEFORM_READS: usize = 2;
/// Most cues, and commands, in one edit of a guest's: a GO that comes as it is carried out waits
/// for it, and in a show of 10,000 cues one of 2000 cues took up to 67 ms.
const MAX_EDIT_ITEMS: usize = 500;
/// A look at the disk for an edit's files that takes longer fails the edit.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// What the control loop needs to take guests; without one it takes none.
#[derive(Clone)]
pub struct GuestConfig {
    pub(super) clock: HostClock,
    check: FileCheck,
    /// Every clone's, as the link is made with the loop's inbox and a [`GuestDoor`].
    link: Arc<OnceLock<Arc<dyn HostLink>>>,
    port: u16,
    book: Book,
}

impl GuestConfig {
    /// `clock`: what ages, paces and timeouts are measured on (tests inject one).
    pub fn new(clock: ProbeClock) -> Self {
        Self {
            clock: HostClock::new(clock),
            check: Arc::new(files_inside),
            link: Arc::default(),
            port: COLLAB_PORT,
            book: Book::default(),
        }
    }

    /// The link to use, for every clone of this; the first one given counts. Without one nobody
    /// can join from outside this process.
    pub fn set_link(&self, link: Arc<dyn HostLink>) {
        let _ = self.link.set(link);
    }

    /// With `port` to listen on in place of core's `COLLAB_PORT` (tests).
    pub fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// With `check` in place of the look at the disk (tests).
    pub fn with_check(mut self, check: FileCheck) -> Self {
        self.check = check;
        self
    }
}

impl std::fmt::Debug for GuestConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GuestConfig")
    }
}

/// What a link, or a file check, has for the control loop.
#[derive(Debug)]
pub enum GuestMail {
    Join(Box<Join>),
    Message {
        guest: GuestId,
        message: Box<ClientMessage>,
        /// When it was sent, on the [`HostClock`].
        sent: Option<u64>,
    },
    Checked {
        guest: GuestId,
        ticket: u64,
        /// Every file is in the show folder.
        inside: bool,
    },
    /// The guest left, or its link dropped.
    Left(GuestId),
    Remember(Remember),
    /// The link's state changed: the port, the code.
    LinkChanged,
}

/// The files of the edit at the head of a guest's queue being looked up.
struct Checking {
    ticket: u64,
    since: Instant,
    folder: PathBuf,
    files: Vec<MediaRef>,
    /// The answer, once it is there.
    inside: Option<bool>,
}

/// One computer joined to one doc.
struct Seat {
    id: GuestId,
    doc: DocId,
    key: CollabKey,
    name: String,
    address: String,
    to: ReplyTx,
    notices: mpsc::UnboundedSender<GuestNotice>,
    shared: Arc<Shared>,
    /// The rights in force it was last told.
    told: Option<CollabRights>,
    /// Transport actions not carried out yet, each with when it was sent.
    transports: VecDeque<(ClientMessage, Option<u64>)>,
    waveforms: VecDeque<ClientMessage>,
    /// Everything else.
    work: VecDeque<ClientMessage>,
    checking: Option<Checking>,
    /// The cues it started that letting go of the trigger stops, with the run it started.
    held: BTreeMap<CueId, RunId>,
}

/// When a person may next have each kind of work done. By key, so joining again does not start
/// it afresh.
#[derive(Clone, Copy)]
struct Pace {
    work: Instant,
    save: Instant,
    snapshot: Instant,
}

pub(super) struct Guests {
    config: Option<(GuestConfig, Checks)>,
    seats: Vec<Seat>,
    joins: VecDeque<Join>,
    left: Vec<GuestId>,
    remembers: VecDeque<Remember>,
    /// The link was told to listen.
    listening: bool,
    paces: BTreeMap<CollabKey, Pace>,
    next_id: u64,
    next_ticket: u64,
    /// The guest whose work was done last: the next one's turn is after it.
    turn: Option<GuestId>,
    /// No guest's work before this.
    rest_until: Option<Instant>,
    /// Who may join, or is joined, changed since the docs' clients were told.
    changed: bool,
}

impl Guests {
    pub(super) fn new(config: Option<GuestConfig>, machine: &MachineSettings) -> Self {
        if let Some(config) = &config {
            config.book.follow(machine);
        }
        Self {
            config: config.map(|c| {
                let checks = Checks::new(Arc::clone(&c.check));
                (c, checks)
            }),
            seats: Vec::new(),
            joins: VecDeque::new(),
            left: Vec::new(),
            remembers: VecDeque::new(),
            listening: false,
            paces: BTreeMap::new(),
            next_id: 0,
            next_ticket: 0,
            turn: None,
            rest_until: None,
            changed: false,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.config.is_some()
    }

    fn link(&self) -> Option<&Arc<dyn HostLink>> {
        self.config.as_ref()?.0.link.get()
    }

    fn seat(&mut self, id: GuestId) -> Option<&mut Seat> {
        self.seats.iter_mut().find(|s| s.id == id)
    }

    /// Takes in what arrived: nothing but queues change.
    pub(super) fn mail(&mut self, mail: GuestMail) {
        match mail {
            GuestMail::Join(join) if self.enabled() => self.joins.push_back(*join),
            GuestMail::Join(join) => join.answer(JoinAnswer::Refused(ErrorBody::new(
                ErrorCode::Unsupported,
                "this engine does not share shows",
            ))),
            GuestMail::Message {
                guest,
                message,
                sent,
            } => {
                let Some(seat) = self.seat(guest) else {
                    return;
                };
                match *message {
                    message @ ClientMessage::Transport { .. } => {
                        seat.transports.push_back((message, sent));
                    }
                    message @ ClientMessage::Request {
                        request: Request::Waveform { .. },
                        ..
                    } => seat.waveforms.push_back(message),
                    message => seat.work.push_back(message),
                }
            }
            GuestMail::Checked {
                guest,
                ticket,
                inside,
            } => {
                if let Some(checking) = self.seat(guest).and_then(|s| s.checking.as_mut())
                    && checking.ticket == ticket
                {
                    checking.inside = Some(inside);
                }
            }
            GuestMail::Left(guest) => self.left.push(guest),
            // Dropped, and so refused, by an engine that takes no guests.
            GuestMail::Remember(new) if self.enabled() => self.remembers.push_back(new),
            GuestMail::Remember(_) => {}
            GuestMail::LinkChanged => self.changed = true,
        }
    }

    /// The seats in turn, the one after the last served first.
    fn in_turn(&self) -> Vec<GuestId> {
        let mut ids: Vec<GuestId> = self.seats.iter().map(|s| s.id).collect();
        let first = ids.iter().position(|id| Some(*id) > self.turn).unwrap_or(0);
        ids.rotate_left(first);
        ids
    }
}

/// How many cues and commands an edit holds.
fn edit_items(command: &Command) -> usize {
    match command {
        Command::Transaction { commands } => {
            commands.len() + commands.iter().map(edit_items).sum::<usize>()
        }
        Command::AddCue { cue, .. } => 1 + descendants(cue.children()).count(),
        Command::Paste { cues, .. } | Command::PasteClipboard { cues, .. } => {
            descendants(cues).count()
        }
        Command::BatchSet { ids, .. } | Command::Renumber { ids, .. } => ids.len(),
        Command::SetCueNumbers { numbers } => numbers.len(),
        _ => 1,
    }
}

/// The cues `action` starts, one by one or in a batch.
fn started(action: &TransportAction) -> Vec<CueId> {
    let one = |action: &TransportAction| match action {
        TransportAction::Start { cue } => Some(*cue),
        _ => None,
    };
    match action {
        TransportAction::Batch { actions } => actions.iter().filter_map(one).collect(),
        action => one(action).into_iter().collect(),
    }
}

/// What a guest's work turned out to be.
enum Ready {
    /// The head of its queue may be done now.
    Work,
    Waveform,
}

impl Engine {
    /// Whether anyone besides `who` can edit doc `doc` (as Show Mode is off): the show computer
    /// always can.
    pub(super) fn shared_with_editors(&self, doc: DocId, who: Editor) -> bool {
        who.is_some()
            || self.guests.seats.iter().any(|s| {
                s.doc == doc
                    && (self.config.machine.guest_rights(&s.key)).is_some_and(|rights| rights.edit)
            })
    }

    /// Whether the workspace `ws`, opened from `path`, is shared. One with no file never is: that
    /// it was is not kept.
    pub(super) fn is_shared(&self, ws: WorkspaceId, path: Option<&Path>) -> bool {
        self.guests.enabled()
            && path.is_some_and(|path| {
                let hash = crate::persist::path_key(path);
                self.config.machine.is_shared(ws, Some(&hash))
            })
    }

    /// Keeps whether `doc` is shared (`sharing`) for the file it has now, in this machine's
    /// settings. They hold one file for each workspace, so the file it had before is not shared
    /// any more.
    pub(super) fn sharing_at(&mut self, doc: &Doc, sharing: bool) {
        let (Some(path), ws) = (doc.show_path.as_deref(), doc.model.ws().id) else {
            return;
        };
        let hash = crate::persist::path_key(path);
        if self.guests.enabled() && self.config.machine.is_shared(ws, Some(&hash)) != sharing {
            self.config.machine.set_shared(ws, Some(&hash), sharing);
            self.save_machine();
        }
    }
}

impl DocCx<'_> {
    /// Each guest's undo state, for the `document` it is sent.
    pub(super) fn tell_undo_states(&mut self) {
        for seat in self
            .eng
            .guests
            .seats
            .iter()
            .filter(|s| s.doc == self.doc.id)
        {
            let own = self.doc.history.of(Some(seat.id));
            *crate::lock(&seat.shared.undo) = UndoState {
                can_undo: own.can_undo(),
                can_redo: own.can_redo(),
                undo_name: own.undo_name(),
                redo_name: own.redo_name(),
            };
        }
    }
}

impl Control {
    /// This wake's part of what guests sent (every tick, before the docs').
    pub(super) fn guests_tick(&mut self) {
        let Some(clock) = self
            .eng
            .guests
            .config
            .as_ref()
            .map(|(c, _)| c.clock.clone())
        else {
            return;
        };
        self.review_guests();
        // What a guest sent before it left counts: its last word may be a panic.
        self.guest_transports(&clock);
        self.guests_leave();
        self.guest_work(&clock);
        self.follow_sharing();
        if let Some(new) = self.eng.guests.remembers.pop_front() {
            // Sharing may have gone off since it was let in.
            let kept = if self.docs.iter().any(|d| d.sharing) {
                self.keep_guest(&new.key, &new.name).map_err(|e| e.message)
            } else {
                Err("no show is shared any more".to_owned())
            };
            let _ = new.answer.try_send(kept);
        }
        if let Some(join) = self.eng.guests.joins.pop_front() {
            let answer = self.join(&join);
            join.answer(answer);
        }
        self.tell_collaboration();
    }

    /// The link listens while a show is shared, and not otherwise.
    fn follow_sharing(&mut self) {
        let wanted = self.docs.iter().any(|d| d.sharing);
        let guests = &mut self.eng.guests;
        if guests.listening != wanted {
            guests.listening = wanted;
            guests.changed = true;
            if let Some((config, _)) = &guests.config
                && let Some(link) = config.link.get()
            {
                link.set(wanted.then_some(config.port));
            }
        }
    }

    /// Takes away the places of guests that left.
    fn guests_leave(&mut self) {
        for guest in std::mem::take(&mut self.eng.guests.left) {
            self.unseat(guest, None);
        }
    }

    /// Takes a guest's place away: the cues it holds are let go, its undo steps and everything
    /// it was still waiting for are dropped. `why`: what it is told, if it is still there.
    fn unseat(&mut self, guest: GuestId, why: Option<RemoteEnd>) {
        let guests = &mut self.eng.guests;
        let Some(index) = guests.seats.iter().position(|s| s.id == guest) else {
            return;
        };
        let seat = guests.seats.remove(index);
        guests.changed = true;
        seat.shared.over.store(true, Ordering::Release);
        if let Some(why) = why {
            let _ = seat.notices.send(GuestNotice::Ended(why));
        }
        if let Some(mut cx) = self.cx_of(seat.doc) {
            let now = cx.now();
            for (cue, run) in seat.held {
                if cx.doc.model.engine().run_of(cue) == Some(run) {
                    cx.transport(TransportAction::TriggerReleased { cue }, now);
                }
            }
            cx.doc.history.leave(guest);
            cx.doc.waveforms.let_go(&seat.to);
            cx.log(
                openlab_core::protocol::LogLevel::Info,
                format!("\"{}\" ({}) left the show", seat.name, seat.address),
            );
        }
    }

    /// Lets go whoever may not be here any more, tells the others what they may do, and forgets
    /// held cues that ended.
    fn review_guests(&mut self) {
        let mut over = Vec::new();
        for seat in &mut self.eng.guests.seats {
            let doc = self.docs.iter().find(|d| d.id == seat.doc);
            let rights = self.eng.config.machine.guest_rights(&seat.key);
            let end = match (doc, rights) {
                (None, _) => Some(RemoteEnd::ShowClosed),
                (Some(_), None) => Some(RemoteEnd::Forgotten),
                (Some(doc), Some(rights)) if !doc.sharing || !rights.view => {
                    Some(RemoteEnd::AccessEnded)
                }
                _ => None,
            };
            if let Some(end) = end {
                over.push((seat.id, end));
                continue;
            }
            if let (Some(doc), Some(rights)) = (doc, rights) {
                let now = rights_in_force(rights, doc.show_mode);
                if seat.told != Some(now) {
                    seat.told = Some(now);
                    let _ = seat.notices.send(GuestNotice::Rights(now));
                }
                let engine = doc.model.engine();
                seat.held
                    .retain(|cue, run| engine.run_of(*cue) == Some(*run));
            }
        }
        for (guest, end) in over {
            self.unseat(guest, Some(end));
        }
    }

    /// Carries out waiting transport actions, each guest's in order and the guests in turn, up to
    /// this wake's share. A start past it stays, and what its sender sent after it.
    fn guest_transports(&mut self, clock: &HostClock) {
        let (mut starts, mut stops) = (STARTS_PER_TICK, STOPS_PER_TICK);
        let mut waiting = self.eng.guests.in_turn();
        while !waiting.is_empty() {
            waiting.retain(|&guest| {
                let next = self.eng.guests.seat(guest).and_then(|seat| {
                    let (message, _) = seat.transports.front()?;
                    let ClientMessage::Transport { action, .. } = message else {
                        return None;
                    };
                    let left = if may_only_stop(action) {
                        &mut stops
                    } else {
                        &mut starts
                    };
                    *left = left.checked_sub(1)?;
                    seat.transports.pop_front()
                });
                let Some((message, sent)) = next else {
                    return false;
                };
                self.guest_transport(guest, message, clock.age_ms(sent));
                true
            });
        }
    }

    fn guest_transport(&mut self, guest: GuestId, message: ClientMessage, age_ms: u64) {
        let Some((doc, id, to)) = self.sender(guest, &message) else {
            return;
        };
        let message = match self.admit_guest_message(guest, message, age_ms) {
            Ok((message, _)) => message,
            Err(refusal) => return reply(&to, failed(id, refusal.into())),
        };
        let ClientMessage::Transport { action, .. } = &message else {
            return;
        };
        let starts = started(action);
        let released = match action {
            TransportAction::TriggerReleased { cue } => Some(*cue),
            _ => None,
        };
        // Shown in the show log as an input from here is.
        let name = self.eng.guests.seat(guest).map(|s| s.name.clone());
        let detail = crate::net::describe(&message);
        self.eng
            .observe_trigger(format!("computer \"{}\"", name.unwrap_or_default()), detail);
        let mut held = Vec::new();
        if let Some(mut cx) = self.cx_of(doc) {
            // One that runs already is not this press's.
            let engine = cx.doc.model.engine();
            let starts: Vec<CueId> = (starts.into_iter())
                .filter(|cue| !engine.state(*cue).is_active())
                .collect();
            cx.client(Some(guest), message, &to);
            let model = &cx.doc.model;
            held.extend(starts.into_iter().filter_map(|cue| {
                let stops = release_only_stops(model.ws().find_cue(cue)?);
                Some((cue, model.engine().run_of(cue).filter(|_| stops)?))
            }));
        }
        if let Some(seat) = self.eng.guests.seat(guest) {
            seat.held.extend(held);
            if let Some(cue) = released {
                seat.held.remove(&cue);
            }
        }
    }

    /// Where a guest's message is for and where its answer goes.
    fn sender(
        &mut self,
        guest: GuestId,
        message: &ClientMessage,
    ) -> Option<(DocId, RequestId, ReplyTx)> {
        let seat = self.eng.guests.seat(guest)?;
        Some((seat.doc, message.request_id()?, seat.to.clone()))
    }

    /// Whether the message may be carried out now, and the files whose place is to be checked.
    fn admit_guest_message(
        &mut self,
        guest: GuestId,
        message: ClientMessage,
        age_ms: u64,
    ) -> Result<(ClientMessage, Vec<MediaRef>), GuestRefusal> {
        let guests = &self.eng.guests;
        let (Some(seat), docs) = (guests.seats.iter().find(|s| s.id == guest), &self.docs) else {
            return Err(GuestRefusal::NoAccess);
        };
        let Some(doc) = docs.iter().find(|d| d.id == seat.doc) else {
            return Err(GuestRefusal::NoAccess);
        };
        let held: BTreeSet<CueId> = seat.held.keys().copied().collect();
        let cx = GuestCx {
            rights: (self.eng.config.machine.guest_rights(&seat.key)).unwrap_or(CollabRights::NONE),
            show_mode: doc.show_mode,
            age_ms,
            saved: doc.show_path.is_some(),
            held: &held,
            workspace: doc.model.ws(),
        };
        admit(message, &cx).map(|admitted| (admitted.message, admitted.new_files))
    }

    /// Does one piece of the guests' other work, if one is due.
    fn guest_work(&mut self, clock: &HostClock) {
        let now = clock.now();
        if self.eng.guests.rest_until.is_some_and(|until| now < until) {
            return;
        }
        let seats = &self.eng.guests.seats;
        if (seats.iter()).all(|s| s.work.is_empty() && s.waveforms.is_empty()) {
            return;
        }
        for guest in self.eng.guests.in_turn() {
            let Some(ready) = self.work_ready(guest, now) else {
                continue;
            };
            self.eng.guests.turn = Some(guest);
            match ready {
                Ready::Work => self.do_guest_work(guest, now),
                Ready::Waveform => self.guest_waveform(guest),
            }
            let done = clock.now();
            let cost = done.saturating_duration_since(now);
            self.eng.guests.rest_until = done.checked_add(rest_after(cost));
            return;
        }
    }

    /// Whether a guest has work that is due.
    fn work_ready(&mut self, guest: GuestId, now: Instant) -> Option<Ready> {
        let guests = &self.eng.guests;
        let seat = guests.seats.iter().find(|s| s.id == guest)?;
        let pace = guests.paces.get(&seat.key);
        let due = |at: fn(&Pace) -> Instant| pace.is_none_or(|p| at(p) <= now);
        let work = match (seat.work.front(), &seat.checking) {
            (None, _) => false,
            (Some(_), Some(checking)) => {
                checking.inside.is_some()
                    || now.saturating_duration_since(checking.since) >= CHECK_TIMEOUT
            }
            (Some(message), None) => match message {
                ClientMessage::Request {
                    request: Request::Snapshot,
                    ..
                } => due(|p| p.snapshot),
                ClientMessage::Request {
                    request: Request::Save,
                    ..
                } => due(|p| p.save),
                _ => due(|p| p.work),
            },
        };
        if work {
            return Some(Ready::Work);
        }
        let reads = |doc: &Doc| {
            doc.waveforms
                .waiting_for(|to| guests.seats.iter().any(|s| s.to.same_channel(to)))
        };
        (!seat.waveforms.is_empty()
            && due(|p| p.work)
            && self.docs.iter().map(reads).sum::<usize>() < MAX_WAVEFORM_READS)
            .then_some(Ready::Waveform)
    }

    /// A person had work done at `now`: when the next of it is due. Pace of people gone, once it
    /// holds nothing back, is dropped.
    fn pace(&mut self, guest: GuestId, now: Instant, set: impl FnOnce(&mut Pace)) {
        let guests = &mut self.eng.guests;
        guests
            .paces
            .retain(|_, p| p.work > now || p.save > now || p.snapshot > now);
        let Some(key) = guests
            .seats
            .iter()
            .find(|s| s.id == guest)
            .map(|s| s.key.clone())
        else {
            return;
        };
        let pace = guests.paces.entry(key).or_insert(Pace {
            work: now,
            save: now,
            snapshot: now,
        });
        pace.work = now.checked_add(WORK_EVERY).unwrap_or(now);
        set(pace);
    }

    fn guest_waveform(&mut self, guest: GuestId) {
        let now = self.eng.guests.config.as_ref().map(|(c, _)| c.clock.now());
        let next = (self.eng.guests.seat(guest)).and_then(|seat| seat.waveforms.pop_front());
        let (Some(message), Some(now)) = (next, now) else {
            return;
        };
        self.pace(guest, now, |_| {});
        let Some((doc, id, to)) = self.sender(guest, &message) else {
            return;
        };
        match self.admit_guest_message(guest, message, u64::MAX) {
            Ok((message, _)) => {
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.client(Some(guest), message, &to);
                }
            }
            Err(refusal) => reply(&to, failed(id, refusal.into())),
        }
    }

    /// Does the work at the head of a guest's queue, or sends its files to be checked.
    fn do_guest_work(&mut self, guest: GuestId, now: Instant) {
        let Some(seat) = self.eng.guests.seat(guest) else {
            return;
        };
        let checked = seat.checking.take();
        let Some(message) = seat.work.pop_front() else {
            return;
        };
        let Some((doc, id, to)) = self.sender(guest, &message) else {
            return;
        };
        if let ClientMessage::Command { command, .. } = &message
            && edit_items(command) > MAX_EDIT_ITEMS
        {
            let text =
                format!("one edit from another computer can change at most {MAX_EDIT_ITEMS} cues");
            return fail(&to, id, ErrorCode::BadRequest, text);
        }
        // As the guest sent it: judged again after its files were looked up.
        let sent = matches!(message, ClientMessage::Command { .. }).then(|| message.clone());
        let (message, new_files) = match self.admit_guest_message(guest, message, u64::MAX) {
            Ok(admitted) => admitted,
            Err(refusal) => return reply(&to, failed(id, refusal.into())),
        };
        if !new_files.is_empty() {
            let folder = (self.docs.iter().find(|d| d.id == doc))
                .and_then(|d| d.show_path.as_deref().and_then(folder_of));
            let (Some(folder), Some(sent)) = (folder, sent) else {
                return reply(&to, failed(id, GuestRefusal::FileOutsideShow.into()));
            };
            match checked {
                Some(Checking { inside: None, .. }) => {
                    let text = "the disk with the show did not answer";
                    return fail(&to, id, ErrorCode::Io, text);
                }
                // What was looked up has to be what is about to be stored, where it would be.
                Some(checking)
                    if checking.inside != Some(true)
                        || checking.folder != folder
                        || new_files.iter().any(|f| !checking.files.contains(f)) =>
                {
                    return reply(&to, failed(id, GuestRefusal::FileOutsideShow.into()));
                }
                Some(_) => {}
                None => return self.check_files(guest, sent, (folder, new_files), now),
            }
        }
        match &message {
            ClientMessage::Request {
                request: Request::Save,
                ..
            } => {
                self.pace(guest, now, |p| {
                    p.save = now.checked_add(SAVE_EVERY).unwrap_or(now);
                });
                // As a save of the show computer's own: a copy of media finishes first.
                self.flush_retargets(doc);
                self.save(doc, id, Request::Save, &to);
            }
            ClientMessage::Request {
                request: Request::Snapshot,
                ..
            } => {
                self.pace(guest, now, |p| {
                    p.snapshot = now.checked_add(SNAPSHOT_EVERY).unwrap_or(now);
                });
                self.guest_message(guest, doc, message, &to);
            }
            ClientMessage::Command { .. }
            | ClientMessage::Undo { .. }
            | ClientMessage::Redo { .. }
            | ClientMessage::Request {
                request: Request::SequenceSpan { .. },
                ..
            } => {
                self.pace(guest, now, |_| {});
                self.guest_message(guest, doc, message, &to);
            }
            // Core gives a class to every message; what this loop does for a guest is listed
            // here, so a message core lets in one day is still refused until it is added.
            _ => reply(&to, failed(id, GuestRefusal::HostOnly.into())),
        }
    }

    fn guest_message(&mut self, guest: GuestId, doc: DocId, message: ClientMessage, to: &ReplyTx) {
        if let Some(mut cx) = self.cx_of(doc) {
            cx.client(Some(guest), message, to);
        }
    }

    /// Has an edit's files looked up; it stays at the head of its sender's queue meanwhile.
    fn check_files(
        &mut self,
        guest: GuestId,
        message: ClientMessage,
        (folder, files): (PathBuf, Vec<MediaRef>),
        now: Instant,
    ) {
        let inbox = self.eng.inbox.clone();
        let guests = &mut self.eng.guests;
        guests.next_ticket += 1;
        let ticket = guests.next_ticket;
        let started = guests.config.as_ref().is_some_and(|(_, checks)| {
            checks.start(guest, ticket, folder.clone(), files.clone(), inbox)
        });
        let Some(seat) = guests.seat(guest) else {
            return;
        };
        if !started {
            if let Some(id) = message.request_id() {
                let text = "the disk with the show does not answer";
                fail(&seat.to, id, ErrorCode::Io, text);
            }
            return;
        }
        seat.work.push_front(message);
        seat.checking = Some(Checking {
            ticket,
            since: now,
            folder,
            files,
            inside: None,
        });
    }

    /// Gives a computer its place at a show, or says why not.
    fn join(&mut self, join: &Join) -> JoinAnswer {
        let request = &join.request;
        let refuse = |code, text: &str| JoinAnswer::Refused(ErrorBody::new(code, text));
        if let Some(problem) = computer_name_problem(&request.name) {
            return refuse(ErrorCode::BadRequest, problem);
        }
        let known = self.eng.config.machine.guest_rights(&request.key);
        if known.is_none() {
            return refuse(
                ErrorCode::CodeNeeded,
                "a join code is needed the first time",
            );
        }
        if known.is_some_and(|rights| !rights.view) {
            return JoinAnswer::Refused(GuestRefusal::NoAccess.into());
        }
        let shared: Vec<(DocId, SharedShow)> = (self.docs.iter().filter(|d| d.sharing))
            .map(|d| {
                let ws = d.model.ws();
                let show = SharedShow {
                    workspace_id: ws.id,
                    name: ws.name.clone(),
                };
                (d.id, show)
            })
            .collect();
        if shared.is_empty() {
            return refuse(ErrorCode::NoAccess, "no show is shared");
        }
        // It may have another name by now.
        if let Err(error) = self.keep_guest(&request.key, &request.name) {
            return JoinAnswer::Refused(error);
        }
        let doc = match (request.workspace, shared.as_slice()) {
            (Some(wanted), _) => shared.iter().find(|(_, s)| s.workspace_id == wanted),
            (None, [only]) => Some(only),
            (None, _) => {
                return JoinAnswer::Shows(shared.into_iter().map(|(_, show)| show).collect());
            }
        };
        let Some(&(doc, _)) = doc else {
            return refuse(ErrorCode::NoAccess, "that show is not shared");
        };
        // The same computer again: its old link is dead, whether that was noticed or not.
        let old = |s: &&Seat| s.key == request.key && s.doc == doc;
        if let Some(old) = self.eng.guests.seats.iter().find(old).map(|s| s.id) {
            self.unseat(old, None);
        }
        if self.eng.guests.seats.len() >= MAX_GUESTS {
            return JoinAnswer::Refused(ErrorBody::new(
                ErrorCode::CommandRefused,
                format!("at most {MAX_GUESTS} computers can be joined at once"),
            ));
        }
        let guests = &mut self.eng.guests;
        guests.next_id += 1;
        let id = GuestId(guests.next_id);
        let (to, replies) = reply_channel();
        let (shared, notices, line, feed) = seat(id, doc, self.eng.inbox.clone(), replies);
        guests.seats.push(Seat {
            id,
            doc,
            key: request.key.clone(),
            name: request.name.clone(),
            address: request.address.clone(),
            to,
            notices,
            shared,
            told: None,
            transports: VecDeque::new(),
            waveforms: VecDeque::new(),
            work: VecDeque::new(),
            checking: None,
            held: BTreeMap::new(),
        });
        guests.changed = true;
        if let Some(mut cx) = self.cx_of(doc) {
            cx.log(
                openlab_core::protocol::LogLevel::Info,
                format!("\"{}\" ({}) joined the show", request.name, request.address),
            );
        }
        JoinAnswer::Joined(line, feed)
    }

    /// Keeps a computer that joins, or its new name, in this machine's settings. The rights a
    /// known one has stay.
    fn keep_guest(&mut self, key: &CollabKey, name: &str) -> Result<(), ErrorBody> {
        let machine = &mut self.eng.config.machine;
        let kept = machine.collaboration.guests.get(key);
        if kept.is_some_and(|guest| guest.name == name) {
            return Ok(());
        }
        if kept.is_none() {
            // A computer that is not kept would need another code the next time.
            self.eng.require_saveable()?;
        }
        (self.eng.config.machine)
            .admit_guest(key.clone(), name)
            .map_err(|why| ErrorBody::new(ErrorCode::CommandRefused, why))?;
        self.eng.guests_kept();
        Ok(())
    }

    /// The collaboration requests of this computer's own app. `None`: not one of them, or this
    /// engine takes no guests.
    pub(super) fn collaboration_request(
        &mut self,
        doc: Option<DocId>,
        id: RequestId,
        request: &Request,
        to: &ReplyTx,
    ) -> Option<Flow> {
        if !self.eng.guests.enabled() {
            return None;
        }
        let answer = match request {
            Request::Collaboration | Request::SetSharing { .. } => {
                let Some(doc) = self.docs.iter_mut().find(|d| Some(d.id) == doc) else {
                    fail(to, id, ErrorCode::NoWorkspace, "no workspace is open");
                    return Some(Flow::Continue);
                };
                match request {
                    Request::SetSharing { on } => self.eng.set_sharing(doc, *on),
                    _ => {
                        let state = self.eng.collaboration_state(doc);
                        let data = ResultData::Collaboration(Box::new(state));
                        reply(
                            to,
                            ServerMessage::Result {
                                id,
                                outcome: Outcome::Ok(OkBody {
                                    revision: None,
                                    data: Some(data),
                                }),
                            },
                        );
                        return Some(Flow::Continue);
                    }
                }
            }
            Request::SetGuestRights { key, rights } => self.eng.change_guest(key, |machine| {
                machine
                    .set_guest_rights(key, *rights)
                    .map_err(|why| ErrorBody::new(ErrorCode::BadRequest, why))
            }),
            Request::ForgetGuest { key } => {
                (self.eng).change_guest(key, |machine| Ok(machine.forget_guest(key)))
            }
            _ => return None,
        };
        // Everyone it lets go is let go before anything else is done for them.
        self.review_guests();
        reply(
            to,
            match answer {
                Ok(()) => ok(id, None),
                Err(error) => failed(id, error),
            },
        );
        Some(Flow::Continue)
    }

    /// Who may join each show, to its own clients, when it changed.
    fn tell_collaboration(&mut self) {
        if !std::mem::take(&mut self.eng.guests.changed) {
            return;
        }
        for doc in &self.docs {
            let state = Box::new(self.eng.collaboration_state(doc));
            let message = ServerMessage::Collaboration { state };
            // Again at the next tick if it did not fit.
            self.eng.guests.changed |= !self.eng.out.send_state(Some(doc.id), message);
        }
    }
}

impl Engine {
    fn set_sharing(&mut self, doc: &mut Doc, on: bool) -> Result<(), ErrorBody> {
        if doc.sharing == on {
            return Ok(());
        }
        // A show with no file is shared until it is closed; its first save keeps it.
        if doc.show_path.is_some() {
            self.require_saveable()?;
        }
        doc.sharing = on;
        self.sharing_at(doc, on);
        self.guests.changed = true;
        Ok(())
    }

    /// A change to a computer kept in this machine's settings; `change` says whether it is there.
    fn change_guest(
        &mut self,
        key: &CollabKey,
        change: impl FnOnce(&mut MachineSettings) -> Result<bool, ErrorBody>,
    ) -> Result<(), ErrorBody> {
        self.require_saveable()?;
        if !change(&mut self.config.machine)? {
            let text = "that computer has not joined here";
            return Err(ErrorBody::new(ErrorCode::NotFound, text));
        }
        // The list first: a link that comes up in between already finds itself refused.
        self.guests_kept();
        let end = match self.config.machine.guest_rights(key) {
            None => Some(Bye::Forgotten),
            Some(rights) if !rights.view => Some(Bye::AccessEnded),
            Some(_) => None,
        };
        if let (Some(end), Some(link)) = (end, self.guests.link()) {
            link.let_go(key, end);
        }
        Ok(())
    }

    /// The computers kept in this machine's settings changed: saved, and told to the link.
    fn guests_kept(&mut self) {
        if let Some((config, _)) = &self.guests.config {
            config.book.follow(&self.config.machine);
        }
        self.save_machine();
        self.guests.changed = true;
    }

    /// Ends the link on a thread of its own, which the caller waits for: it takes up to
    /// [`STOP_WAIT`](crate::net::collab::STOP_WAIT), and a shutdown has other things to wait for
    /// meanwhile.
    pub(super) fn stop_link(&self) -> BoundedThreads {
        let mut threads = BoundedThreads::new();
        if let Some(link) = self.guests.link().cloned() {
            // Without a thread the process ends the links by ending.
            let _ = threads.spawn("openlab-collab-stop", move || link.stop());
        }
        threads
    }

    fn collaboration_state(&self, doc: &Doc) -> CollaborationState {
        let joined = |key: &CollabKey| {
            (self.guests.seats.iter())
                .find(|s| s.doc == doc.id && s.key == *key)
                .map(|s| s.address.clone())
        };
        let mut guests: Vec<GuestEntry> = (self.config.machine.collaboration.guests.iter())
            .map(|(key, guest)| GuestEntry {
                key: key.clone(),
                name: guest.name.clone(),
                rights: guest.rights.consistent(),
                address: joined(key),
            })
            .collect();
        guests.sort_by(|a, b| a.name.cmp(&b.name));
        let link = self.guests.link().filter(|_| doc.sharing);
        let state = link.map(|l| l.state()).unwrap_or_default();
        let expires_in = link.and_then(|l| l.code_expires_in());
        CollaborationState {
            sharing: doc.sharing,
            // Not worked out yet (#949).
            addresses: Vec::new(),
            error: state.problem,
            // For this computer's own screen: `guest_message` withholds the whole message.
            code: state.code.zip(expires_in).map(|(code, left)| JoinCode {
                code,
                expires_in: u32::try_from(left.as_secs()).unwrap_or(u32::MAX),
            }),
            guests,
        }
    }
}
