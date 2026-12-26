// SPDX-License-Identifier: GPL-3.0-or-later

//! The small pictures of Video cues' files that guests' Geometry previews draw (`cue_still`).
//! None of it may cost the show anything:
//! - Making one runs a process of its own (`still_reader`), one at a time for the whole engine
//!   and at most one started a second; none while a show here is in Show Mode. The control
//!   thread only queues, and copies what was made.
//! - A guest is sent one piece for each request and all guests together one every
//!   [`PIECE_EVERY`], by a pace apart from that of edits and reads.
//!
//! A picture is kept by the catalog's record of its file, so a file replaced under its name,
//! which gets a new record, gets a new picture. That a file gives none is kept too, for a while:
//! a disk that failed for a moment looks the same from here. So is that reading it did not end in
//! its time, or each request would cost all of that time again.

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, bounded};
use openlab_core::protocol::{
    ClientMessage, ErrorBody, ErrorCode, LogLevel, OkBody, Outcome, Request, RequestId, ResultData,
    ServerMessage,
};
use openlab_core::video_probe::{ProbeReport, VideoCodec};
use openlab_core::{CueId, CueKind, GuestId, GuestRefusal, MAX_STILL_SOURCE_PIXELS, Still};

use super::super::inbox::{Inbox, ReplyTx, reply};
use super::super::media::PictureReady;
use super::super::still_reader::{LIMIT, StillMaker, to_send};
use super::super::{Control, DocId, failed};
use super::work::Waiting;
use super::{GuestMail, HostClock};

/// Between two pieces, of one guest or of several.
const PIECE_EVERY: Duration = Duration::from_millis(20);
/// Between two starts of the process.
const START_EVERY: Duration = Duration::from_secs(1);
/// Stills kept, and files known to have none.
const MAX_KEPT: usize = 32;
/// How long after the process should have been killed its thread is given up.
const GRACE: Duration = Duration::from_secs(2);
/// Files whose threads are given up and still stuck, before no more are started.
const MAX_STUCK: usize = 4;

/// How long a file that gave no picture, or not in time, is left alone: twice as long each time, to the most.
const TRY_AGAIN: Duration = Duration::from_secs(30);
const TRY_AGAIN_MOST: Duration = Duration::from_secs(600);

/// What was made of a file; `None`: it gives no picture.
type Made = Option<Arc<Still>>;

/// What is known of a file.
#[derive(Clone)]
enum Known {
    Picture(Arc<Still>),
    GivesNone,
    /// Reading it did not end in its time.
    Hangs,
}

struct Kept {
    file: Weak<PictureReady>,
    known: Known,
    /// Of a file without a picture: when it may be tried again, and how long it was left alone.
    again: Option<(Instant, Duration)>,
}

/// A guest's request that waits.
pub(super) struct Asked {
    pub(super) waiting: Waiting,
    /// The making it waits for.
    ticket: Option<u64>,
}

impl Asked {
    pub(super) fn new(waiting: Waiting) -> Self {
        Self {
            waiting,
            ticket: None,
        }
    }
}

struct Running {
    ticket: u64,
    file: Weak<PictureReady>,
    path: PathBuf,
    since: Instant,
    /// Dropped once nobody waits: the process is killed.
    wanted: Option<Sender<()>>,
}

/// The engine's stills.
pub(super) struct Stills {
    make: Option<StillMaker>,
    /// The one used longest ago first. The records are held weakly: their addresses stay theirs.
    kept: Vec<Kept>,
    running: Option<Running>,
    /// What the thread said, until the next tick.
    said: Vec<(u64, Result<Made, String>)>,
    next_ticket: u64,
    start_at: Option<Instant>,
    piece_at: Option<Instant>,
    /// Who was answered last, or had a picture begun: the next one's turn is after it, so that one
    /// who asks for another picture again and again keeps none waiting.
    turn: Option<GuestId>,
    /// The threads given up that have not come back, and the file each is stuck in: one for a file,
    /// as none is started for it meanwhile.
    stuck: Vec<(u64, PathBuf)>,
}

impl Stills {
    pub(super) fn new(make: Option<StillMaker>) -> Self {
        Self {
            make,
            kept: Vec::new(),
            running: None,
            said: Vec::new(),
            next_ticket: 0,
            start_at: None,
            piece_at: None,
            turn: None,
            stuck: Vec::new(),
        }
    }

    pub(super) fn said(&mut self, ticket: u64, made: Result<Made, String>) {
        self.said.push((ticket, made));
    }

    /// Answers no turn of the loop has looked at yet.
    pub(super) fn unseen(&self) -> usize {
        self.said.len()
    }

    /// What is known of `file`'s picture. `None`: nothing yet, or it has none and is to be tried
    /// again.
    fn known(&mut self, file: &Arc<PictureReady>, now: Instant) -> Option<Known> {
        let i = (self.kept.iter()).position(|k| k.file.as_ptr() == Arc::as_ptr(file))?;
        let kept = self.kept.remove(i);
        let due = kept.again.is_some_and(|(at, _)| now >= at);
        let known = (!due).then(|| kept.known.clone());
        self.kept.push(kept);
        known
    }

    fn keep(&mut self, file: Weak<PictureReady>, known: Known, now: Instant) {
        let before = (self.kept.iter()).find(|k| k.file.ptr_eq(&file));
        let left = before.and_then(|k| k.again).map_or(TRY_AGAIN, |(_, left)| {
            left.saturating_mul(2).min(TRY_AGAIN_MOST)
        });
        let again = (!matches!(known, Known::Picture(_)))
            .then(|| (now.checked_add(left).unwrap_or(now), left));
        self.kept
            .retain(|k| k.file.strong_count() > 0 && !k.file.ptr_eq(&file));
        self.kept.push(Kept { file, known, again });
        let over = self.kept.len().saturating_sub(MAX_KEPT);
        self.kept.drain(..over);
    }

    /// The making of `file`'s still: the one under way, or one started now if it may be. `None`:
    /// not yet.
    fn making(
        &mut self,
        file: &Arc<PictureReady>,
        now: Instant,
        inbox: &Sender<Inbox>,
    ) -> Result<Option<u64>, String> {
        if let Some(running) = &self.running {
            let same = running.file.as_ptr() == Arc::as_ptr(file) && running.wanted.is_some();
            return Ok(same.then_some(running.ticket));
        }
        if self.stuck.iter().any(|(_, path)| *path == file.path) {
            return Err("the disk with the file does not answer".into());
        }
        if self.stuck.len() >= MAX_STUCK {
            return Err("disks with files did not answer: no more are read".into());
        }
        let Some(make) = self.make.clone() else {
            return Err("the stage host is not there".into());
        };
        if self.start_at.is_some_and(|at| now < at) {
            return Ok(None);
        }
        self.next_ticket += 1;
        self.start_at = now.checked_add(START_EVERY);
        let ticket = self.next_ticket;
        let (path, still) = (
            file.path.clone(),
            matches!(file.report, ProbeReport::Still { .. }),
        );
        let (wanted, over) = bounded(0);
        let inbox = inbox.clone();
        // Never joined: one stuck on a dead disk must not hang shutdown.
        std::thread::Builder::new()
            .name("openlab-still".to_owned())
            .spawn(move || {
                let made = std::panic::AssertUnwindSafe(|| {
                    make.make(&path, still, &over)
                        .map(|frame| frame.and_then(|f| to_send(&f)).map(Arc::new))
                });
                let made = std::panic::catch_unwind(made)
                    .unwrap_or_else(|_| Err("reading it failed".into()));
                let _ = inbox.send(Inbox::Guest(GuestMail::Stilled { ticket, made }));
            })
            .map_err(|e| format!("there was no thread to read it on ({e})"))?;
        self.running = Some(Running {
            ticket,
            file: Arc::downgrade(file),
            path: file.path.clone(),
            since: now,
            wanted: Some(wanted),
        });
        Ok(Some(ticket))
    }
}

/// What a request comes to now.
enum Outlook {
    Answer(Box<ServerMessage>),
    /// It waits: for the making with this ticket, or for something else.
    Wait(Option<u64>),
}

impl Control {
    /// Makes stills and sends pieces of them, one a wake at most.
    pub(super) fn guest_stills(&mut self, clock: &HostClock) {
        let guests = &self.eng.guests;
        // Nothing to do is the rule: no look at the clock then.
        if guests.stills.running.is_none() && guests.seats.iter().all(|s| s.still.is_none()) {
            return;
        }
        let now = clock.now();
        self.take_stills(now);
        if (self.eng.guests.stills.piece_at).is_none_or(|at| now >= at) {
            self.next_piece(now);
        }
        let guests = &mut self.eng.guests;
        if let Some(running) = &mut guests.stills.running {
            let waits = |s: &super::Seat| {
                (s.still.as_ref()).is_some_and(|asked| asked.ticket == Some(running.ticket))
            };
            if !guests.seats.iter().any(waits) {
                running.wanted = None;
            }
        }
    }

    /// Takes in what the thread said, and gives it up once it had its time.
    fn take_stills(&mut self, now: Instant) {
        let stills = &mut self.eng.guests.stills;
        let mut said = std::mem::take(&mut stills.said);
        // Come back after all.
        (stills.stuck).retain(|(stuck, _)| said.iter().all(|(ticket, _)| ticket != stuck));
        // One whose answer is here is not stuck, however late it is seen: the computer may have slept.
        let late = |r: &Running| {
            now.saturating_duration_since(r.since) >= LIMIT + GRACE
                && said.iter().all(|(ticket, _)| *ticket != r.ticket)
        };
        let given_up = (stills.running.as_ref()).is_some_and(late);
        if given_up && let Some(running) = &stills.running {
            stills.stuck.push((running.ticket, running.path.clone()));
            said.push((running.ticket, Err("its disk does not answer".into())));
        }
        for (ticket, made) in said {
            let stills = &mut self.eng.guests.stills;
            let Some(running) = stills.running.take_if(|r| r.ticket == ticket) else {
                continue;
            };
            let why = match made {
                Ok(Some(still)) => {
                    stills.keep(running.file, Known::Picture(still), now);
                    None
                }
                Ok(None) => {
                    stills.keep(running.file, Known::GivesNone, now);
                    Some("it cannot be drawn".to_owned())
                }
                Err(why) => {
                    if now.saturating_duration_since(running.since) >= LIMIT {
                        stills.keep(running.file, Known::Hangs, now);
                    }
                    self.still_failed(ticket);
                    running.wanted.is_some().then_some(why)
                }
            };
            if let Some(why) = why {
                let level = if given_up {
                    LogLevel::Error
                } else {
                    LogLevel::Info
                };
                let file = running.path.display();
                let message = format!("no picture of {file} for the joined computers: {why}");
                self.eng.log(level, message);
            }
        }
    }

    /// Those who wait for the making `ticket` are told that it failed.
    fn still_failed(&mut self, ticket: u64) {
        for seat in &mut self.eng.guests.seats {
            let failed_too = |asked: &mut Asked| asked.ticket == Some(ticket);
            if let Some(asked) = seat.still.take_if(failed_too)
                && let Some(id) = asked.waiting.message.request_id()
            {
                let why = "the file could not be read";
                reply(&seat.to, refused(id, ErrorCode::Io, why));
            }
        }
    }

    /// Answers one request of those that can be, the guests in turn.
    fn next_piece(&mut self, now: Instant) {
        let guests = &self.eng.guests;
        let mut waiting: Vec<GuestId> = (guests.seats.iter())
            .filter(|s| s.still.is_some())
            .map(|s| s.id)
            .collect();
        let after = |id: &GuestId| Some(*id) > guests.stills.turn;
        let first = waiting.iter().position(after).unwrap_or(0);
        waiting.rotate_left(first);
        for guest in waiting {
            let Some((message, to)) = self.still_asked(guest) else {
                continue;
            };
            let begun = self.eng.guests.stills.next_ticket;
            let outlook = self.still_outlook(guest, message, now);
            let stills = &mut self.eng.guests.stills;
            if stills.next_ticket != begun {
                stills.turn = Some(guest);
            }
            let Some(seat) = self.eng.guests.seat(guest) else {
                continue;
            };
            match outlook {
                Outlook::Wait(ticket) => {
                    if let Some(asked) = &mut seat.still {
                        asked.ticket = ticket;
                    }
                }
                Outlook::Answer(answer) => {
                    seat.still = None;
                    let stills = &mut self.eng.guests.stills;
                    stills.piece_at = now.checked_add(PIECE_EVERY);
                    stills.turn = Some(guest);
                    return reply(&to, *answer);
                }
            }
        }
    }

    /// A guest's request, unless something it sent before that is still to be done: it may set
    /// the very file.
    fn still_asked(&mut self, guest: GuestId) -> Option<(ClientMessage, ReplyTx)> {
        let seat = self.eng.guests.seat(guest)?;
        let asked = &seat.still.as_ref()?.waiting;
        let before = seat.effects.front().map_or(u64::MAX, |w| w.seq);
        (asked.seq < before).then(|| (asked.message.clone(), seat.to.clone()))
    }

    fn still_outlook(&mut self, guest: GuestId, message: ClientMessage, now: Instant) -> Outlook {
        let answer = |message| Outlook::Answer(Box::new(message));
        let Some(id) = message.request_id() else {
            return Outlook::Wait(None);
        };
        // For every piece: its rights may have changed since the last.
        let message = match self.admit_guest_message(guest, message, u64::MAX) {
            Ok((message, _)) => message,
            Err(refusal) => return answer(failed(id, refusal.into())),
        };
        let doc = self.eng.guests.seat(guest).map(|s| s.doc);
        let (
            Some(doc),
            ClientMessage::Request {
                request: Request::CueStill { cue, have, from },
                ..
            },
        ) = (doc, message)
        else {
            return answer(failed(id, GuestRefusal::HostOnly.into()));
        };
        let file = match self.still_file(doc, cue) {
            Ok(Some(file)) => file,
            // It is being read.
            Ok(None) => return Outlook::Wait(None),
            Err((code, why)) => return answer(refused(id, code, why)),
        };
        if let Some(known) = self.eng.guests.stills.known(&file, now) {
            return answer(match known {
                Known::Picture(still) => ServerMessage::Result {
                    id,
                    outcome: Outcome::Ok(OkBody {
                        revision: None,
                        data: Some(ResultData::CueStill(Box::new(
                            still.piece(have.as_deref(), from),
                        ))),
                    }),
                },
                Known::GivesNone => {
                    refused(id, ErrorCode::Unsupported, "the file gives no picture")
                }
                Known::Hangs => refused(id, ErrorCode::Io, "the file could not be read in time"),
            });
        }
        let show = self.docs.iter().find(|d| d.id == doc);
        if show.is_some_and(|d| d.show_mode) {
            let why = "in Show Mode no new pictures are made";
            return answer(refused(id, ErrorCode::ShowModeViewOnly, why));
        }
        // Nor beside another show in it, of which the guest is told nothing: its request waits
        // until that ends.
        if self.docs.iter().any(|d| d.show_mode) {
            return Outlook::Wait(None);
        }
        if show.is_some_and(|d| d.media.volume_stalled(&file.path)) {
            let why = "the disk with the file does not answer";
            return answer(refused(id, ErrorCode::Io, why));
        }
        let inbox = &self.eng.inbox;
        match self.eng.guests.stills.making(&file, now, inbox) {
            Ok(ticket) => Outlook::Wait(ticket),
            Err(why) => answer(refused(id, ErrorCode::Io, &why)),
        }
    }

    /// The file of a Video cue, as it was read: one that a still can be made of. `None`: it is being
    /// read, for the first time, or again as it was replaced.
    fn still_file(
        &self,
        doc: DocId,
        cue: CueId,
    ) -> Result<Option<Arc<PictureReady>>, (ErrorCode, &'static str)> {
        let none = |why| Err((ErrorCode::Unsupported, why));
        let Some(doc) = self.docs.iter().find(|d| d.id == doc) else {
            return Err((ErrorCode::NoWorkspace, "no workspace is open"));
        };
        let media = match doc.media.index().locate(doc.model.ws(), cue) {
            None => return Err((ErrorCode::NotFound, "no such cue")),
            Some(cue) => match &cue.kind {
                CueKind::Video { media, .. } => media.as_ref(),
                _ => return none("only a Video cue has a file with a picture"),
            },
        };
        let Some(media) = media else {
            return none("the cue has no file");
        };
        if doc.media.picture_awaited(media.as_str()) {
            return Ok(None);
        }
        let Some(file) = doc.media.picture(media.as_str()) else {
            return none("the file is missing or cannot be played");
        };
        let (width, height) = match &file.report {
            ProbeReport::Video {
                codec: VideoCodec::Hap | VideoCodec::HapAlpha | VideoCodec::HapQ,
                ..
            } => return none("a HAP movie is not drawn small"),
            ProbeReport::Video { width, height, .. } | ProbeReport::Still { width, height, .. } => {
                (*width, *height)
            }
            ProbeReport::Missing | ProbeReport::Unsupported { .. } => {
                return none("the file gives no picture");
            }
        };
        if u64::from(width) * u64::from(height) > MAX_STILL_SOURCE_PIXELS {
            return none("the picture is too large to make a small one of");
        }
        Ok(Some(Arc::clone(file)))
    }
}

fn refused(id: RequestId, code: ErrorCode, why: &str) -> ServerMessage {
    failed(id, ErrorBody::new(code, why))
}
