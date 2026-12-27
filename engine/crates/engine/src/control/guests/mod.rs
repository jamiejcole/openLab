// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration (NET-06) on the control thread: the people at other computers working on a show
//! open here. The link to each computer (its keys, codes and frames) is not here; it holds the
//! two ends of a place at the show ([`GuestLine`], [`GuestFeed`]), asked for at the
//! [`GuestDoor`].
//!
//! Nothing a guest sends is acted on as it arrives: the inbox only queues it, and a wake does a
//! bounded part of what is queued (`work`), after everything the show's own operator, OSC and
//! MIDI sent. Rights, Show Mode and a message's age are read when it is acted on
//! ([`openlab_core::admit`]). A file an edit names is looked up on the disk first, on another
//! thread, and then the edit is judged again.

mod asking;
mod files;
mod link;
mod seat;
pub(super) mod selections;
mod stills;
pub(crate) mod stops;
mod work;

use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, CollaborationState, ErrorBody, ErrorCode, GuestEntry, JoinCode, OkBody, Outcome,
    RemoteEnd, Request, RequestId, ResultData, ServerMessage, SharedShow,
};
use openlab_core::{
    COLLAB_PORT, CollabKey, CueId, Editor, GuestId, GuestRefusal, GuestRights, MachineSettings,
    MediaRef, RunId, ShowFileKind, ShowFiles, Still, WorkspaceId, computer_name_problem,
    may_only_stop, workspace_shown_name,
};
use tokio::sync::mpsc;

pub use asking::ASK_WAIT;
pub use files::{FileCheck, FileList, ListLimits, files_inside, show_files};
pub use link::{HostLink, Remember};
pub use seat::{
    GuestDoor, GuestFeed, GuestLine, GuestNotice, GuestOutput, HostClock, JoinAnswer, JoinRequest,
    Joining,
};

use super::inbox::{ReplyTx, reply, reply_channel};
use super::still_reader::StillMaker;
use super::{Control, Doc, DocCx, DocId, Engine, Flow, ProbeClock, fail, failed, ok};
use crate::net::collab::Bye;
use crate::persist::BoundedThreads;
use files::Checks;
use link::Book;
use seat::{Join, Shared, UndoState, seat};
pub(crate) use seat::{Lane, ShowStop};
use work::{Waiting, Wake};

/// Computers joined at once, over all shows.
pub const MAX_GUESTS: usize = 16;
/// What the control loop needs to take guests; without one it takes none.
#[derive(Clone)]
pub struct GuestConfig {
    pub(super) clock: HostClock,
    check: FileCheck,
    list: FileList,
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
            list: Arc::new(|folder, kind, stop| {
                show_files(folder, kind, ListLimits::default(), stop)
            }),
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

    /// With `list` in place of the search of the show folder (tests).
    pub fn with_list(mut self, list: FileList) -> Self {
        self.list = list;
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
        /// Its place among the guest's messages.
        seq: u64,
        /// When it was sent, on the [`HostClock`].
        sent: Option<u64>,
        /// The guest is told how it went.
        answered: bool,
    },
    Checked {
        guest: GuestId,
        ticket: u64,
        /// Every file is in the show folder.
        inside: bool,
    },
    Listed {
        guest: GuestId,
        ticket: u64,
        /// The show folder's files; `None`: it could not be read.
        files: Option<ShowFiles>,
    },
    /// What came of making a still.
    Stilled {
        ticket: u64,
        made: Result<Option<Arc<Still>>, String>,
    },
    /// A guest stops the whole show.
    ShowStop {
        guest: GuestId,
        stop: ShowStop,
        /// Its place among the guest's messages: starts sent before it are called off.
        seq: u64,
        /// Under which id it is told how it went, if it is.
        answer: Option<RequestId>,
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

/// The show folder's files being listed for a guest, one list at a time.
struct Listing {
    ticket: u64,
    since: Instant,
    id: RequestId,
    kind: ShowFileKind,
    folder: PathBuf,
    /// Set when nobody waits for it any more: the search ends.
    stop: Arc<AtomicBool>,
    /// The answer, once it is there.
    found: Option<Option<ShowFiles>>,
}

impl Drop for Listing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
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
    /// The rights it was last told.
    told: Option<GuestRights>,
    /// What waits (`work` says in which order it is done): stops, what changes the show or what
    /// plays, and what reads or saves it.
    stops: VecDeque<Waiting>,
    effects: VecDeque<Waiting>,
    reads: VecDeque<Waiting>,
    /// The wakes that `effects`, and `reads`, waited since something of theirs was done last.
    effects_waited: u32,
    reads_waited: u32,
    /// Starts sent before this are called off: it stopped or paused the whole show then.
    called_off: u64,
    /// The whole show was stopped, not only paused: nothing sent before this has a cue left to stop.
    all_stopped: u64,
    checking: Option<Checking>,
    listing: Option<Listing>,
    /// Which colour stands for it on every computer.
    colour: u8,
    /// The cues it has selected, what it asked to be told in their place, and when it may next.
    selected: Vec<CueId>,
    selecting: Option<Waiting>,
    select_at: Option<Instant>,
    /// The picture it asked for a piece of.
    still: Option<stills::Asked>,
    /// The cues it started that letting go of the trigger stops, with the run it started.
    held: BTreeMap<CueId, RunId>,
}

impl Seat {
    fn queue_of(&mut self, message: &ClientMessage) -> &mut VecDeque<Waiting> {
        match message {
            ClientMessage::Transport { action, .. } if may_only_stop(action) => &mut self.stops,
            ClientMessage::Request { .. } => &mut self.reads,
            _ => &mut self.effects,
        }
    }

    /// The whole show was stopped after what was sent before `seq`.
    fn stopped_before(&mut self, seq: u64) {
        self.called_off = self.called_off.max(seq);
        self.all_stopped = self.all_stopped.max(seq);
    }

    /// It left: nothing else it sent is done any more, a save included, so the stops of its batches
    /// that were called off wait for nothing.
    fn stops_come_first(&mut self) {
        self.reads.clear();
        self.still = None;
        for mut stop in std::mem::take(&mut self.effects) {
            // One whose turn never came was not cut to its stops yet.
            let kept = stop.stops_left || (stop.seq < self.called_off && stop.keep_stops());
            if !kept || stop.seq < self.all_stopped {
                continue;
            }
            // Counted as the stops there are, which are taken off as they are done.
            if let ClientMessage::Transport { action, .. } = &stop.message {
                let cues = seat::stopped_cues(action);
                self.shared.cue_stops.fetch_add(cues, Ordering::AcqRel);
            }
            let at = self.stops.partition_point(|w| w.seq < stop.seq);
            self.stops.insert(at, stop);
        }
    }

    /// Puts `waiting` among the others in the place it was sent at.
    fn put_in_order(&mut self, waiting: Waiting) {
        let at = self.effects.partition_point(|w| w.seq < waiting.seq);
        self.effects.insert(at, waiting);
    }
}

/// The two of a seat's queues that have turns, in the order they go in if they waited equally long.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Queue {
    Effects,
    Reads,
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
    asking: asking::Asking,
    stills: stills::Stills,
    /// The link was told to listen.
    listening: bool,
    /// The shows it was told to announce: each one's id, stored name and file.
    announced: Vec<(WorkspaceId, String, Option<PathBuf>)>,
    paces: BTreeMap<CollabKey, Pace>,
    next_id: u64,
    next_ticket: u64,
    /// Stops took all of the last wake's time: the other work goes first in this one, so that
    /// stops without end do not keep it waiting.
    work_next: bool,
    /// The guest whose edit was done last: of stops that waited equally long, the next one's go
    /// first.
    turn: Option<GuestId>,
    /// No guest's work before this.
    rest_until: Option<Instant>,
    /// When the first stop of the whole show since the last wake's work was begun.
    stopped_from: Option<Instant>,
    /// What the messages of everybody else took since the last wake's work.
    others: Duration,
    /// An edit or a read was put off to leave the last wake to them: this one does it.
    put_off: bool,
    /// Who may join, or is joined, changed since the docs' clients were told.
    changed: bool,
}

impl Guests {
    /// See [`super::Control::stills_unseen`].
    pub(super) fn stills_unseen(&self) -> usize {
        self.stills.unseen()
    }

    /// The time, if work of guests may be there to be timed.
    pub(super) fn now(&self) -> Option<Instant> {
        let (config, _) = self.config.as_ref()?;
        (!self.seats.is_empty()).then(|| config.clock.now())
    }

    /// A message that is no guest's was carried out since `began` ([`Self::now`]).
    pub(super) fn others_took(&mut self, began: Option<Instant>) {
        if let (Some(began), Some(now)) = (began, self.now()) {
            let took = now.saturating_duration_since(began);
            self.others = self.others.saturating_add(took);
        }
    }

    /// `still`: how a small picture of a file is made; `None`: there is no way here.
    pub(super) fn new(
        config: Option<GuestConfig>,
        machine: &MachineSettings,
        still: Option<StillMaker>,
    ) -> Self {
        if let Some(config) = &config {
            config.book.follow(machine);
        }
        Self {
            config: config.map(|c| {
                let checks = Checks::new(Arc::clone(&c.check), Arc::clone(&c.list));
                (c, checks)
            }),
            seats: Vec::new(),
            joins: VecDeque::new(),
            left: Vec::new(),
            remembers: VecDeque::new(),
            asking: asking::Asking::default(),
            stills: stills::Stills::new(still),
            listening: false,
            announced: Vec::new(),
            paces: BTreeMap::new(),
            next_id: 0,
            next_ticket: 0,
            work_next: false,
            turn: None,
            rest_until: None,
            stopped_from: None,
            others: Duration::ZERO,
            put_off: false,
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

    /// Whether something a person at another computer sent for `doc` waits.
    pub(super) fn waits_in(&self, doc: DocId) -> bool {
        (self.seats.iter()).any(|s| s.doc == doc && !s.effects.is_empty())
    }

    /// Everything was stopped in these docs: the starts that wait there are called off.
    pub(super) fn call_off_starts(&mut self, stopped: &super::ahead::Stopped) {
        for seat in &mut self.seats {
            if stopped.iter().any(|(doc, _)| *doc == seat.doc)
                && let Some(last) = seat.effects.back()
            {
                seat.stopped_before(last.seq.saturating_add(1));
            }
        }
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
                seq,
                sent,
                answered,
            } => {
                let waiting = Waiting {
                    seq,
                    message: *message,
                    sent,
                    answered,
                    stops_left: false,
                    wakes: 0,
                };
                let lane = Lane::of(&waiting.message);
                if let Some(seat) = self.seat(guest) {
                    // Only the latest means anything, and it waits for nothing.
                    if lane == Lane::Selection {
                        seat.selecting = Some(waiting);
                        return;
                    }
                    if lane == Lane::Still {
                        let asked = stills::Asked::new(waiting);
                        if let Some(before) = seat.still.replace(asked)
                            && let Some(id) = before.waiting.message.request_id()
                        {
                            let why = "another picture was asked for";
                            fail(&seat.to, id, ErrorCode::Cancelled, why);
                        }
                        return;
                    }
                    seat.queue_of(&waiting.message).push_back(waiting);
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
            GuestMail::Listed {
                guest,
                ticket,
                files,
            } => {
                if let Some(listing) = self.seat(guest).and_then(|s| s.listing.as_mut())
                    && listing.ticket == ticket
                {
                    listing.found = Some(files);
                }
            }
            GuestMail::Stilled { ticket, made } => self.stills.said(ticket, made),
            // Carried out as it comes (`Control::guest_mail`).
            GuestMail::ShowStop { .. } => {}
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

    /// The queues of all guests with something in them but stops, the one that waited longest since
    /// something of its own was done first, this wake counted; of equals, what changes the show or
    /// plays before the reads. Whichever has its turn goes behind all that wait, so each waits for
    /// one turn of every other at most, whatever they hold and however fast they fill.
    fn queues(&mut self) -> Vec<(GuestId, Queue)> {
        let mut queues = Vec::new();
        for seat in &mut self.seats {
            for (queue, waiting, waited) in [
                (Queue::Effects, &seat.effects, &mut seat.effects_waited),
                (Queue::Reads, &seat.reads, &mut seat.reads_waited),
            ] {
                if waiting.is_empty() {
                    *waited = 0;
                } else {
                    *waited = waited.saturating_add(1);
                    queues.push((Reverse(*waited), queue, seat.id));
                }
            }
        }
        queues.sort_by_key(|(waited, queue, _)| (*waited, *queue));
        queues
            .into_iter()
            .map(|(_, queue, id)| (id, queue))
            .collect()
    }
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
        let guests = &mut self.eng.guests;
        let stopped = guests.stopped_from.take();
        let others = std::mem::take(&mut guests.others);
        let mut wake = Wake::new(&clock, stopped, others, guests.put_off);
        let work_first = std::mem::take(&mut self.eng.guests.work_next);
        if work_first {
            self.guest_work(&mut wake);
        }
        let worked = wake.any();
        self.guest_stops(&mut wake);
        self.eng.guests.work_next = !worked && wake.over();
        self.guests_leave();
        if !work_first {
            self.guest_work(&mut wake);
        }
        self.eng.guests.put_off = wake.puts_off();
        self.guest_lists(&clock);
        self.guest_selections(&clock);
        self.guest_stills(&clock);
        self.follow_sharing();
        self.announce_shows();
        if let Some(new) = self.eng.guests.remembers.pop_front() {
            // Sharing may have gone off since it was let in.
            let kept = if self.docs.iter().any(|d| d.sharing) {
                self.take_in(&new.key, &new.name).map_err(|e| e.message)
            } else {
                Err("no show is shared any more".to_owned())
            };
            let _ = new.answer.try_send(kept);
        }
        if let Some(join) = self.eng.guests.joins.pop_front() {
            self.join_or_ask(join);
        }
        self.review_asking();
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

    /// Has the shared shows announced by the names their windows have, again when one changes.
    fn announce_shows(&mut self) {
        let shared = || self.docs.iter().filter(|d| d.sharing);
        let told = &self.eng.guests.announced;
        let same = shared().count() == told.len()
            && shared().zip(told).all(|(doc, (id, name, path))| {
                let ws = doc.model.ws();
                ws.id == *id && ws.name == *name && doc.show_path == *path
            });
        if same {
            return;
        }
        let now: Vec<_> = shared()
            .map(|d| {
                (
                    d.model.ws().id,
                    d.model.ws().name.clone(),
                    d.show_path.clone(),
                )
            })
            .collect();
        if let Some(link) = self.eng.guests.link() {
            let shows = now.iter().map(|(id, name, path)| {
                let path = path.as_deref().map(Path::to_string_lossy);
                SharedShow {
                    workspace_id: *id,
                    name: workspace_shown_name(name, path.as_deref()),
                }
            });
            link.announce(shows.collect());
        }
        self.eng.guests.announced = now;
    }

    /// Takes away the places of guests that left, once their stops are carried out.
    fn guests_leave(&mut self) {
        for guest in std::mem::take(&mut self.eng.guests.left) {
            let waits = (self.eng.guests.seat(guest)).is_some_and(|seat| {
                seat.stops_come_first();
                !seat.stops.is_empty()
            });
            if waits {
                self.eng.guests.left.push(guest);
            } else {
                self.unseat(guest, None);
            }
        }
    }

    /// Takes a guest's place away: its undo steps and everything it was still waiting for are
    /// dropped. The cues it started play on, one it played by holding its trigger too: that looks
    /// the same from here as one it clicked, and a cue that goes silent as a link drops is worse
    /// than one that has to be stopped here. `why`: what it is told, if it is still there.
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
            cx.doc.selections.changed = true;
            cx.doc.history.leave(guest);
            cx.doc.own_moves.leave(Some(guest));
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
                let now = GuestRights::new(rights, doc.show_mode);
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

    /// Gives a computer its place at a show, or says why not.
    fn join(&mut self, join: &Join) -> JoinAnswer {
        let request = &join.request;
        let refuse = |code, text: &str| JoinAnswer::Refused(ErrorBody::new(code, text));
        if let Some(problem) = computer_name_problem(&request.name) {
            return refuse(ErrorCode::BadRequest, problem);
        }
        let known = self.eng.config.machine.guest_rights(&request.key);
        let Some(rights) = known else {
            return refuse(
                ErrorCode::CodeNeeded,
                "a join code is needed the first time",
            );
        };
        if !rights.view {
            return JoinAnswer::Refused(GuestRefusal::NoAccess.into());
        }
        let shared: Vec<(DocId, bool, SharedShow)> = (self.docs.iter().filter(|d| d.sharing))
            .map(|d| {
                let ws = d.model.ws();
                let show = SharedShow {
                    workspace_id: ws.id,
                    name: ws.name.clone(),
                };
                (d.id, d.show_mode, show)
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
            (Some(wanted), _) => shared.iter().find(|(_, _, s)| s.workspace_id == wanted),
            (None, [only]) => Some(only),
            (None, _) => {
                return JoinAnswer::Shows(shared.into_iter().map(|(_, _, show)| show).collect());
            }
        };
        let Some(&(doc, show_mode, _)) = doc else {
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
        let rights = GuestRights::new(rights, show_mode);
        let guests = &mut self.eng.guests;
        let taken: Vec<u8> = (guests.seats.iter().filter(|s| s.doc == doc))
            .map(|s| s.colour)
            .collect();
        let colour = (1..=u8::MAX).find(|c| !taken.contains(c)).unwrap_or(1);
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
            told: Some(rights),
            stops: VecDeque::new(),
            effects: VecDeque::new(),
            reads: VecDeque::new(),
            effects_waited: 0,
            reads_waited: 0,
            called_off: 0,
            all_stopped: 0,
            checking: None,
            listing: None,
            colour,
            selected: Vec::new(),
            selecting: None,
            select_at: None,
            still: None,
            held: BTreeMap::new(),
        });
        guests.changed = true;
        if let Some(mut cx) = self.cx_of(doc) {
            cx.log(
                openlab_core::protocol::LogLevel::Info,
                format!("\"{}\" ({}) joined the show", request.name, request.address),
            );
        }
        JoinAnswer::Joined(line, feed, rights)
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
            Request::SetSelection { cues } => {
                let Some(doc) = self.docs.iter_mut().find(|d| Some(d.id) == doc) else {
                    fail(to, id, ErrorCode::NoWorkspace, "no workspace is open");
                    return Some(Flow::Continue);
                };
                doc.selections.own(to, cues);
                Ok(())
            }
            Request::SetGuestRights { key, rights } => self.eng.change_guest(key, |machine| {
                machine
                    .set_guest_rights(key, *rights)
                    .map_err(|why| ErrorBody::new(ErrorCode::BadRequest, why))
            }),
            Request::SetAskFirst { on } => self.eng.set_ask_first(*on),
            Request::AnswerGuest { key, rights } => self.answer_guest(key, *rights),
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
            ask_first: !self.config.machine.collaboration.unasked,
            asking: self.guests.asking.at(doc),
        }
    }
}
