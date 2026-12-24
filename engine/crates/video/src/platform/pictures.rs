// SPDX-License-Identifier: GPL-3.0-or-later

//! The pictures Video cues play, the same on every platform. Every open and decode runs on a decode thread of the
//! picture's own (`openlab-stage-decode`), never on the main thread, which draws every stage
//! and answers the engine's pings: a file on a slow or stalled volume, or one slow to decode,
//! holds up only its own picture.
//!
//! The decode thread owns the file, read by the platform's [`Source`]. A still is decoded once;
//! a movie is read in order (by the platform's hardware decoders where it has them), one BGRA
//! frame at a time. A HAP movie's frames are read as the file holds them (no platform decoder) and
//! unwrapped here ([`crate::hap`]) into the block-compressed texture the GPU draws as it is.
//! The main thread posts the position it wants (the newest only: an older ask is
//! dropped, never queued) and takes the newest decoded frame from a one-slot mailbox (a newer
//! frame replaces one not yet taken), uploads it to one of the picture's two textures and
//! draws. The frame for a position is the last whose time is at or before it, so the picture
//! follows the engine's clock and never runs ahead of it. A position more than a frame behind
//! the frame held, or far past it, starts reading again there (load to time, a
//! resume after a pause elsewhere); a smaller step back (the clock corrected by a few
//! milliseconds) holds the frame.
//!
//! An open or decode that fails, or does not answer within its limit, fails the picture alone
//! (the main thread finds it when it polls). A movie whose reader fails after its open (a
//! decoder fault, a media-services reset) is first opened again, once, on its decode thread at
//! the newest position asked ([`REOPEN_SETTLE`]); only if that fails too does the picture fail,
//! so a damaged file is still reported. A decode thread stuck in the platform's code
//! cannot be stopped: it is left to end by itself, and the number of decode threads alive is
//! capped, so a dead volume cannot use up the process.
//!
//! A movie that loops (a play count or an infinite loop over its trims, VID-07) jumps back at
//! each seam. The main thread passes the jump on with the position it asks for, up to a second
//! before the seam: the decode thread then opens a second reader at the loop's start (a frame
//! early, passing over without copying any frame before the one on show there) and reads that
//! frame ahead (`prime`), after answering the frame asked for, and swaps it in at the seam
//! instead of opening one then. Until the next pass's first frame is ready the frame shown
//! stays up (the main thread never waits and never draws a picture without a frame), so a seam
//! is never a black frame.
//!
//! Memory per picture: a still holds its pixels once while decoding and then one texture; a
//! movie at most six frames of its size (two textures, the mailbox, the decode thread's frame
//! in hand, the one read past it, and a looping movie's next pass's first frame), besides the
//! platform's own decoder buffers. A second decode thread beside one that stands still
//! ([`Picture::unstick`]) holds up to four more, and each one left stuck keeps up to three
//! until its read returns ([`MAX_DECODERS`] threads in all). A picture is at most `MAX_PICTURE_PIXELS` (checked before
//! anything of its size is allocated).
//!
//! The file was probed in a process of its own before it gets here (`--probe`); a read that
//! still fails here is reported, and the picture goes.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use openlab_core::stage_link::{FileId, GUEST_PICTURES, MAX_PICTURES};
use openlab_core::video_probe::{MAX_PICTURE_PIXELS, picture_size_plays};

use super::paint::{Colour, Graphics, Pictures, TextureFormat, hap_texture};
use crate::hap::Variant;
use crate::host::{CuePicture, PictureEvent};
#[cfg(feature = "test-support")]
use fault::media_call;

/// How a platform reads the files Video cues play, on their decode threads.
pub trait Source: Sized {
    /// Reads a movie in order from a place in it.
    type Reader;
    /// A frame read, its pixels not yet copied out.
    type Sample;
    /// Decodes a still whole.
    fn still(file: &str) -> Result<Frame, String>;
    /// Opens a movie (its tracks, not its frames).
    fn open(file: &str) -> Result<Self, String>;
    fn size(&self) -> (u32, u32);
    /// One frame's time, in seconds, as its file says.
    fn frame_time(&self) -> f64;
    /// A reader whose first frames may be dated well before `start` seconds, but never after
    /// the first frame dated at or after it.
    fn reader(&self, start: f64) -> Result<Self::Reader, String>;
    /// The reader's next frame and its time in seconds (not finite when it has none); `None` at
    /// the movie's end.
    fn next(&self, reader: &Self::Reader) -> Result<Option<(f64, Self::Sample)>, String>;
    /// Copies the frame's pixels out.
    fn copy(&self, sample: Self::Sample, time: f64) -> Result<Frame, String>;
    /// Stops a reader no longer wanted.
    fn cancel(reader: Self::Reader);
}

/// A movie's calls into the platform's media framework (its open, frame reads, primes and
/// letting go) are each
/// made under one of these, never nested. Only a test crash switch waits on them; a shipped
/// stage host has nothing to wait for.
#[cfg(not(feature = "test-support"))]
struct MediaCall;

#[cfg(not(feature = "test-support"))]
fn media_call() -> MediaCall {
    MediaCall
}

/// How far past the frame held a position may be before reading starts again there instead of
/// reading every frame in between (a jump, or a decoder that fell behind: it skips to where the
/// clock is rather than showing every late frame).
const SKIP_AHEAD: f64 = 0.5;

/// A step back of up to this many frames holds the frame shown instead of reading again from
/// the keyframe before it: the clock the picture follows is corrected backwards by a few
/// milliseconds now and then, and that must never restart the reader or show an earlier frame.
const BACK_HOLD_FRAMES: f64 = 1.0;

/// A movie whose reader failed and was opened again may be opened again at a later failure
/// only after reading this many seconds of its frames without one: a fault that comes back at
/// once (a damaged part of the file, a decoder that keeps failing) breaks the cue at its second
/// failure instead of re-opening the movie over and over.
pub const REOPEN_SETTLE: f64 = 10.0;

/// What an open is doing, named in the reason it failed when it took too long: a stall on a
/// show machine (a volume, the system's media services, the decoder) says where it was.
const READING_STILL: &str = "reading the image";
const READING_TRACKS: &str = "reading the movie's tracks";
const DECODING_FIRST: &str = "decoding its first frame";

/// The most times one open opens a movie whose file is replaced each time while it does.
const OPEN_TRIES: u32 = 3;

/// Decode threads alive at once, stuck ones included: past this a new picture is refused
/// instead of starting another thread.
const MAX_DECODERS: usize = 2 * (MAX_PICTURES + GUEST_PICTURES);

/// Decode threads alive now.
static DECODERS: AtomicUsize = AtomicUsize::new(0);

/// How long an open, and a frame asked for, may take before the picture fails.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub open: Duration,
    pub frame: Duration,
}

/// The limits a show runs with: an open on a slow disk (a 2014 Mac with a hard disk reading a
/// movie's index while other cues stream) is well under 10 s, and a frame, even read from the
/// keyframe before a jump, well under 5 s. A picture past them is on a stalled volume or a
/// decoder that hung.
pub const LIMITS: Limits = Limits {
    open: Duration::from_secs(10),
    frame: Duration::from_secs(5),
};

/// Rounding allowed when a frame's time plus the frame period is compared with a place: far
/// below `HOLD_BEFORE_END`, so a held end, a microsecond before the next frame, never counts
/// as that frame's. Too little only costs a frame copied that is then passed over.
const FRAME_TIME_SLACK: f64 = 1e-9;

/// How far ahead of the clock a picture drawn on a real display is asked for: it is shown at
/// the display's next refresh.
pub const FRAME_AHEAD: f64 = 1.0 / 60.0;

/// A texture to draw, its picture's pixel size, and how it holds its colour.
pub type Drawable<T> = (T, (u32, u32), Colour);

/// What a picture is drawn with now: nothing while no frame of it is ready. An error: there is no
/// room for its texture now.
pub type Asked<T> = Result<Option<Drawable<T>>, String>;

/// How long an offscreen probe waits between looks at a picture's decode thread.
const WAIT_SLICE: Duration = Duration::from_millis(5);
/// The most real time an offscreen probe waits for one picture, whatever the media clock does
/// (longer when the picture's open and frame limits together are longer: test support).
const PROBE_GUARD: Duration = Duration::from_secs(60);

/// The time the media limits are measured on: the system's, or (test support, with
/// `--media-clock-by-hand`) a clock a test moves.
fn now() -> Instant {
    #[cfg(feature = "test-support")]
    if let Some(t) = fault::hand_now() {
        return t;
    }
    Instant::now()
}

/// Why a picture whose frame overran `limits` failed.
fn frame_overrun(limit: Duration) -> String {
    format!(
        "a frame took longer than {} s to decode",
        limit.as_secs_f64()
    )
}

/// How long it is on the media clock since `t`.
fn since(t: Instant) -> Duration {
    now().saturating_duration_since(t)
}

/// What the main thread learns of a picture when it polls.
pub enum Polled {
    Opened(Option<FileId>),
    Failed(String),
}

/// One decoded frame: its time in the movie (0 for a still), its size, and its BGRA pixels in
/// rows of `stride` bytes, or (`hap`) a HAP flavour's texture in rows of 4 x 4 blocks.
pub struct Frame {
    pub time: f64,
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
    pub stride: usize,
    /// Its pixels carry no alpha of their own (they are drawn opaque).
    pub opaque: bool,
    pub hap: Option<Variant>,
}

impl Frame {
    /// The texture format the frame is uploaded into, and how it holds its colour.
    fn texture(&self) -> (TextureFormat, Colour) {
        let plain = if self.opaque {
            Colour::Opaque
        } else {
            Colour::Premultiplied
        };
        self.hap.map_or((TextureFormat::Bgra, plain), hap_texture)
    }
}

/// What the main thread and a picture's decode thread share.
#[derive(Default)]
struct Mail {
    /// Main to decoder: the newest position wanted, numbered, and the pass of the picture's plan
    /// it is in (a new pass is a seam: the reader starts again there however near it is).
    want: Option<(u64, f64, u64)>,
    /// Main to decoder: where the picture jumps to when the pass it is in ends (a loop's start),
    /// once that is near.
    upcoming: Option<f64>,
    /// The number of the last position the decoder answered.
    answered: u64,
    /// Since when a position has been wanted and not answered.
    waiting_since: Option<Instant>,
    /// The picture's size, once its file is open.
    opened: Option<(u32, u32)>,
    /// Which file a movie's is.
    file: Option<FileId>,
    /// Decoder to main: the newest frame not yet taken.
    frame: Option<Frame>,
    failed: Option<String>,
    /// Decoder to main: what the open is doing, for the reason given when it takes too long.
    opening: &'static str,
    /// Decoder to main: the movie was opened again after its reader failed, and why (for the
    /// show log), not yet taken.
    reopened: Option<String>,
    /// Decoder to main: seconds of frames read since the movie was opened.
    good: f64,
    /// A second decode thread reads the movie beside this one: the disk they share makes this
    /// one's read slower, so it has half the frame limit more.
    beside: bool,
    /// Main to decoder: the frame read at the open was of a place the picture has left since:
    /// reading starts again at the position wanted, which so always gets a frame.
    afresh: bool,
    /// The main thread let the picture go: the decode thread ends.
    closed: bool,
    /// Test support: the hand-moved media clock when it was let go.
    #[cfg(feature = "test-support")]
    closed_at: Option<Instant>,
}

impl Mail {
    /// How long a frame asked for may take now, none read since.
    fn frame_limit(&self, limits: Limits) -> Duration {
        if self.beside {
            limits.frame.saturating_add(limits.frame / 2)
        } else {
            limits.frame
        }
    }

    /// Leaves `note` for the show log, after one not taken yet.
    fn note(&mut self, note: String) {
        self.reopened = Some(match self.reopened.take() {
            Some(before) => format!("{before}; {note}"),
            None => note,
        });
    }
}

struct Shared {
    mail: Mutex<Mail>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Mail> {
        // A decode thread that panicked leaves the mail as it was; it is still read.
        self.mail.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&self, why: String) {
        let mut mail = self.lock();
        mail.failed.get_or_insert(why);
        self.wake.notify_all();
    }

    /// The main thread lets the decode thread go.
    fn close(&self) {
        let mut mail = self.lock();
        mail.closed = true;
        #[cfg(feature = "test-support")]
        {
            mail.closed_at = fault::hand_now();
        }
        mail.frame = None;
        self.wake.notify_all();
    }
}

/// Starts a decode thread ([`start`]).
type Start = fn(&str, bool, f64, Limits, Instant) -> Result<Arc<Shared>, String>;

/// A second decode thread, and the position and pass wanted when it was started.
struct Second {
    shared: Arc<Shared>,
    position: f64,
    pass: u64,
}

/// One of a picture's two textures, and the draw that last used it: a texture
/// is written only when that draw is done with it, so a frame never changes under the GPU.
struct Slot<G: Graphics> {
    texture: G::Texture,
    colour: Colour,
    used_by: Option<G::Fence>,
}

impl<G: Graphics> Slot<G> {
    fn free(&self) -> bool {
        self.used_by.as_ref().is_none_or(G::done)
    }
}

/// A picture as the main thread holds it.
pub struct Picture<G: Graphics> {
    shared: Arc<Shared>,
    /// A movie's file, and how a second decode thread is started on it.
    again: Option<(String, Start)>,
    /// The second decode thread, opening the movie beside one that stands still.
    spare: Option<Second>,
    /// `shared` was such a second one.
    replaced: bool,
    still: bool,
    started: Instant,
    told_open: bool,
    slots: [Option<Slot<G>>; 2],
    /// The slot drawn from, once one holds a frame.
    front: Option<usize>,
    /// The number of the last position posted, and the position.
    asked: (u64, Option<(f64, u64)>),
    /// Where it was to be shown from.
    #[cfg(windows)]
    start: f64,
    /// The last jump passed on.
    told_upcoming: Option<f64>,
    /// Its last frame failed for want of a texture to hold it, and was put back.
    no_room: bool,
    /// How long its open and frames may take.
    limits: Limits,
    /// Test support: its file's name asks its decoder to hang, so a probe does not wait for it.
    hangs: bool,
    /// An audition's, beside the show's: its textures go before the show does without.
    guest: bool,
}

/// Ends the count of a decode thread when it ends, however it ends.
struct Alive;

impl Drop for Alive {
    fn drop(&mut self) {
        DECODERS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl<G: Graphics> Picture<G> {
    /// A picture whose pixels are drawn already (a Text cue's), size `size`, in rows of
    /// `size.0 * 4` bytes: open at once, with no file and no decode thread.
    pub fn drawn(size: (u32, u32), pixels: Vec<u8>) -> Self {
        let mail = Mail {
            opened: Some(size),
            frame: Some(Frame {
                time: 0.0,
                size,
                pixels,
                stride: size.0 as usize * 4,
                opaque: false,
                hap: None,
            }),
            ..Mail::default()
        };
        Self {
            shared: Arc::new(Shared {
                mail: Mutex::new(mail),
                wake: Condvar::new(),
            }),
            again: None,
            spare: None,
            replaced: false,
            still: true,
            started: now(),
            told_open: false,
            slots: [None, None],
            front: None,
            asked: (0, None),
            #[cfg(windows)]
            start: 0.0,
            told_upcoming: None,
            no_room: false,
            limits: LIMITS,
            hangs: false,
            guest: false,
        }
    }

    /// Starts opening `file` on a decode thread of its own; returns at once. A movie's open
    /// includes decoding its frame at `offset` seconds, so a file that cannot be decoded (or
    /// crashes the decoder) does so before the picture is said to be open.
    pub fn open<S: Source>(
        file: &str,
        still: bool,
        offset: f64,
        limits: Limits,
    ) -> Result<Self, String> {
        let started = now();
        let shared = start::<S>(file, still, offset, limits, started)?;
        #[cfg(feature = "test-support")]
        let hangs = [
            fault::HANG_OPEN,
            fault::HANG_FIRST_FRAME,
            fault::HANG_DECODE,
            fault::CRASH_AFTER_HANG,
        ]
        .iter()
        .any(|f| file.contains(f));
        #[cfg(not(feature = "test-support"))]
        let hangs = false;
        Ok(Self {
            shared,
            again: (!still).then(|| (file.to_owned(), start::<S> as Start)),
            spare: None,
            replaced: false,
            still,
            started,
            told_open: false,
            slots: [None, None],
            front: None,
            asked: (0, None),
            #[cfg(windows)]
            start: offset,
            told_upcoming: None,
            no_room: false,
            limits,
            hangs,
            guest: false,
        })
    }

    /// Whether the file opened (said once), or the picture failed: its open or decode failed,
    /// or took longer than `limits`.
    pub fn poll(&mut self) -> Option<Polled> {
        self.unstick();
        let limits = self.limits;
        let mail = self.shared.lock();
        if let Some(why) = &mail.failed {
            return Some(Polled::Failed(why.clone()));
        }
        if mail.opened.is_none() {
            return (since(self.started) >= limits.open).then(|| {
                Polled::Failed(format!(
                    "its file took longer than {} s to open ({})",
                    limits.open.as_secs_f64(),
                    mail.opening
                ))
            });
        }
        let limit = mail.frame_limit(limits);
        if mail.waiting_since.is_some_and(|t| since(t) >= limit) {
            return Some(Polled::Failed(frame_overrun(limit)));
        }
        if self.told_open {
            return None;
        }
        self.told_open = true;
        Some(Polled::Opened(mail.file))
    }

    /// A frame asked for with none read for half the frame limit: the decode thread may be stuck
    /// in the platform's code (macOS's movie reader was seen never to return from a read of a
    /// good file). A second one opens the same movie beside it, and takes its place once it has
    /// a frame to show, if the first still stands still then; the last frame stays up meanwhile.
    /// The two share the disk, at worst halving the first's speed for the half of its limit left:
    /// with a second started it has half the limit more ([`Mail::frame_limit`]), so a read that
    /// would have come through alone still does. Neither by then, counted from the last frame
    /// read: the picture fails, as on a stalled volume. One that took the place is itself replaced only after
    /// [`REOPEN_SETTLE`] of frames.
    fn unstick(&mut self) {
        let Some((file, start)) = &self.again else {
            return;
        };
        let mut old = self.shared.lock();
        let waited = old.waiting_since.map(since).unwrap_or_default();
        if old.failed.is_some() || old.opened.is_none() || waited < self.limits.frame / 2 {
            if let Some(spare) = self.spare.take() {
                spare.shared.close();
                old.beside = false;
            }
            return;
        }
        let Some((_, position, pass)) = old.want else {
            return;
        };
        let Some(spare) = &self.spare else {
            // With no thread for it the first is waited for to the limit.
            if waited < self.limits.frame
                && (!self.replaced || old.good >= REOPEN_SETTLE)
                && let Ok(shared) = start(file, false, position, self.limits, now())
            {
                old.beside = true;
                self.spare = Some(Second {
                    shared,
                    position,
                    pass,
                });
            }
            return;
        };
        let mut new = spare.shared.lock();
        if new.opened.is_none() && new.failed.is_none() {
            return;
        }
        // Another movie put there since is not this picture's: its sound is the old one's. With
        // none to take its place the first is alone again, and has its own limit.
        if new.failed.is_some() || new.opened != old.opened || new.file != old.file {
            old.beside = false;
            return;
        }
        new.want = old.want;
        new.upcoming = old.upcoming;
        new.waiting_since = Some(now());
        // A seek, a loop's jump or a long open since: what it read is not to be shown.
        let ahead = position - spare.position;
        if pass != spare.pass || !(0.0..=SKIP_AHEAD).contains(&ahead) {
            new.frame = None;
            new.afresh = true;
        }
        let note = format!(
            "reading {} stood still for {:.1} s; opened it again at {position:.2} s",
            file_name(file),
            waited.as_secs_f64()
        );
        new.reopened = old.reopened.take();
        new.note(note);
        spare.shared.wake.notify_all();
        drop(new);
        drop(old);
        self.replaced = true;
        if let Some(spare) = self.spare.take() {
            std::mem::replace(&mut self.shared, spare.shared).close();
        }
    }

    /// Why the movie was opened again after its reader failed or stood still, once, if it was
    /// since the last call: one line for the show log.
    pub fn take_reopened(&mut self) -> Option<String> {
        self.shared.lock().reopened.take()
    }

    /// The texture to draw at `position` seconds and its pixel size, if a frame has been
    /// decoded: the newest the decode thread has, uploaded when a texture is free. Asks the
    /// decode thread for `position` (in its plan's pass `pass`), and tells it where the picture
    /// jumps next (`upcoming`, a
    /// loop's start near the end of a pass) so it can have that frame ready. With `wait`
    /// (offscreen probes only, never on real displays), waits within `limits` for the frame at
    /// `position` first.
    pub fn frame(
        &mut self,
        device: &G,
        position: f64,
        pass: u64,
        upcoming: Option<f64>,
        wait: bool,
    ) -> Asked<G::Texture> {
        let mut mail = self.shared.lock();
        if !self.still && upcoming != self.told_upcoming {
            self.told_upcoming = upcoming;
            mail.upcoming = upcoming;
            self.shared.wake.notify_all();
        }
        if !self.still && self.asked.1 != Some((position, pass)) {
            self.asked = (self.asked.0 + 1, Some((position, pass)));
            mail.want = Some((self.asked.0, position, pass));
            mail.waiting_since.get_or_insert_with(now);
            self.shared.wake.notify_all();
        }
        if wait && !self.hangs {
            let limits = self.limits;
            // On the media clock (moved by hand in some tests), looked at every few
            // milliseconds; `PROBE_GUARD` of real time (or the limits together, if longer)
            // bounds the wait whatever that clock does.
            let guard = Instant::now() + PROBE_GUARD.max(limits.open.saturating_add(limits.frame));
            while mail.failed.is_none() && mail.opened.is_none() {
                if since(self.started) >= limits.open || Instant::now() >= guard {
                    break;
                }
                mail = self.wait(mail, WAIT_SLICE);
            }
            if !self.still && mail.opened.is_some() {
                let asked = self.asked.0;
                // The limit runs from the decode thread's last frame: a slow one that keeps
                // decoding is waited for.
                while mail.failed.is_none() && mail.answered < asked {
                    drop(mail);
                    self.unstick();
                    mail = self.shared.lock();
                    let limit = mail.frame_limit(limits);
                    if mail.waiting_since.is_some_and(|t| since(t) >= limit)
                        || Instant::now() >= guard
                    {
                        break;
                    }
                    mail = self.wait(mail, WAIT_SLICE);
                }
            }
        }
        if let Some(why) = &mail.failed {
            return Err(why.clone());
        }
        let back = match self.front {
            None => 0,
            Some(front) => 1 - front.min(1),
        };
        let free = self
            .slots
            .get(back)
            .and_then(Option::as_ref)
            .is_none_or(Slot::free);
        let frame = if free { mail.frame.take() } else { None };
        drop(mail);
        if let Some(mut frame) = frame {
            if let Err(why) = self.make_slot(device, back, &frame) {
                self.no_room = true;
                self.shared.lock().frame.get_or_insert(frame);
                return Err(why);
            }
            self.upload(device, back, &mut frame)?;
            self.front = Some(back);
        }
        Ok(self
            .front
            .and_then(|f| self.slots.get(f))
            .and_then(Option::as_ref)
            .zip(self.size())
            .map(|(slot, size)| (slot.texture.clone(), size, slot.colour)))
    }

    /// `cue`'s texture at its position (plus `ahead` seconds, unless its position is already the
    /// one at the refresh it is shown at), if a frame is ready. With `wait`, waits for the frame
    /// (offscreen probes). An error: the picture is over, and what to tell the host of it. An
    /// error within: there is no room for its texture now, unless this is the `last` time.
    pub fn drawn_for(
        &mut self,
        device: &G,
        cue: &CuePicture,
        ahead: f64,
        wait: bool,
        last: bool,
    ) -> Result<Asked<G::Texture>, Vec<PictureEvent>> {
        // Already where it is when shown: nothing more ahead.
        let ahead = if cue.at_refresh { 0.0 } else { ahead };
        let drawn = self.frame(
            device,
            cue.position_after(ahead),
            cue.pass_after(ahead),
            cue.upcoming(),
            wait,
        );
        let no_room = std::mem::take(&mut self.no_room);
        match drawn {
            Ok(frame) => Ok(Ok(frame)),
            Err(why) if no_room && !last => Ok(Err(why)),
            Err(why) => {
                let reopened = self.take_reopened();
                Err((reopened.into_iter())
                    .map(|note| PictureEvent::Reopened(cue.picture, note))
                    .chain([PictureEvent::Failed(cue.picture, why)])
                    .collect())
            }
        }
    }

    /// It is an audition's beside the show's, if `guest`.
    pub fn of_guest(mut self, guest: bool) -> Self {
        self.guest = guest;
        self
    }

    /// What became of it since the last call, as the host is told of picture `id`, and whether
    /// it is over.
    pub fn events(&mut self, id: u64) -> (Vec<PictureEvent>, bool) {
        // Before a failure it may have led to: said even when the picture then goes.
        let mut events: Vec<PictureEvent> = (self.take_reopened().into_iter())
            .map(|why| PictureEvent::Reopened(id, why))
            .collect();
        let mut over = false;
        match self.poll() {
            Some(Polled::Opened(file)) => events.push(PictureEvent::Opened(id, file)),
            Some(Polled::Failed(why)) => {
                over = true;
                events.push(PictureEvent::Failed(id, why));
            }
            None => {}
        }
        (events, over)
    }

    /// Where it is: the position last asked, or the one it was opened at.
    #[cfg(windows)]
    pub fn place(&self) -> f64 {
        self.asked.1.map_or(self.start, |(at, _)| at)
    }

    /// It takes the place of `old`, read again since what it was drawn with is gone: what the
    /// host was told of `old`, it is not told again.
    #[cfg(windows)]
    pub fn in_place_of(mut self, old: &Self) -> Self {
        self.told_open = old.told_open;
        self.guest = old.guest;
        self
    }

    fn wait<'a>(&self, mail: MutexGuard<'a, Mail>, left: Duration) -> MutexGuard<'a, Mail> {
        self.shared
            .wake
            .wait_timeout(mail, left)
            .map_or_else(|e| e.into_inner().0, |(m, _)| m)
    }

    fn size(&self) -> Option<(u32, u32)> {
        self.shared.lock().opened
    }

    /// Makes slot `slot`'s texture for `frame` if it has none.
    fn make_slot(&mut self, device: &G, slot: usize, frame: &Frame) -> Result<(), String> {
        let Some(place) = self.slots.get_mut(slot) else {
            return Err("no texture slot".into());
        };
        let (format, colour) = frame.texture();
        if place
            .as_ref()
            .is_none_or(|s| G::format(&s.texture) != format)
        {
            let (w, h) = frame.size;
            *place = Some(Slot {
                texture: device.empty(w as usize, h as usize, format)?,
                colour,
                used_by: None,
            });
        }
        Ok(())
    }

    /// Writes `frame` into slot `slot`, which has its texture.
    fn upload(&mut self, device: &G, slot: usize, frame: &mut Frame) -> Result<(), String> {
        let Some(place) = self.slots.get_mut(slot).and_then(Option::as_mut) else {
            return Err("no texture slot".into());
        };
        device.replace(&place.texture, frame.size, &mut frame.pixels, frame.stride)?;
        place.used_by = None;
        Ok(())
    }

    /// The texture drawn from was drawn by `draw`: it is not written again until `draw` is done.
    /// (Direct3D's driver keeps a texture being drawn from itself.)
    #[cfg(target_os = "macos")]
    pub fn drawn_with(&mut self, draw: G::Fence) {
        if let Some(slot) = self
            .front
            .and_then(|f| self.slots.get_mut(f))
            .and_then(Option::as_mut)
        {
            slot.used_by = Some(draw);
        }
    }

    /// The position last asked, for a test of what the decode thread was asked.
    #[cfg(test)]
    fn asked(&self) -> Option<f64> {
        self.asked.1.map(|(p, _)| p)
    }
}

/// What a platform keeps for a cue's picture.
pub trait Holds<G: Graphics> {
    fn picture(&mut self) -> &mut Picture<G>;
}

impl<G: Graphics> Holds<G> for Picture<G> {
    fn picture(&mut self) -> &mut Picture<G> {
        self
    }
}

/// Every cue picture there is, drawn on a target or not, as a plan asks for them
/// ([`Pictures`]). One that is over is taken out of `media`, and `failed` says why (the host
/// reports it and drops the picture).
pub struct Shown<'a, G: Graphics, H> {
    pub device: &'a G,
    pub media: &'a mut HashMap<u64, H>,
    pub failed: &'a mut Vec<PictureEvent>,
    /// Seconds from now to when the frame is shown.
    pub ahead: f64,
    /// Waits for each frame (offscreen probes).
    pub wait: bool,
    /// Those asked for.
    pub drawn: Vec<u64>,
}

impl<'a, G: Graphics, H> Shown<'a, G, H> {
    pub fn new(
        device: &'a G,
        media: &'a mut HashMap<u64, H>,
        failed: &'a mut Vec<PictureEvent>,
        ahead: f64,
        wait: bool,
    ) -> Self {
        Self {
            device,
            media,
            failed,
            ahead,
            wait,
            drawn: Vec::new(),
        }
    }
}

impl<G: Graphics, H: Holds<G>> Pictures<G::Texture> for Shown<'_, G, H> {
    fn drawn(&mut self, cue: &CuePicture, last: bool) -> Asked<G::Texture> {
        let Some(held) = self.media.get_mut(&cue.picture) else {
            return Ok(None);
        };
        self.drawn.push(cue.picture);
        let picture = held.picture();
        match picture.drawn_for(self.device, cue, self.ahead, self.wait, last) {
            Ok(frame) => frame,
            Err(events) => {
                self.media.remove(&cue.picture);
                self.failed.extend(events);
                Ok(None)
            }
        }
    }

    fn size(&mut self, cue: &CuePicture) -> Option<(u32, u32)> {
        self.media.get_mut(&cue.picture)?.picture().size()
    }

    fn is_up(&self, picture: u64) -> bool {
        self.media.contains_key(&picture)
    }

    fn holding(&mut self) -> Vec<(u64, usize, bool)> {
        (self.media.iter_mut())
            .map(|(id, held)| (*id, held.picture()))
            .map(|(id, p)| (id, p.slots.iter().flatten().count(), p.guest))
            .filter(|(_, textures, _)| *textures > 0)
            .collect()
    }

    fn end(&mut self, picture: u64, why: &str) {
        if self.media.remove(&picture).is_some() {
            (self.failed).push(PictureEvent::Failed(picture, why.to_owned()));
        }
    }
}

/// Pictures as `drawn` gives them, all of them the show's.
#[cfg(all(test, feature = "test-support"))]
pub fn given<T, F: FnMut(&CuePicture, bool) -> Asked<T>>(drawn: F) -> impl Pictures<T> {
    struct Given<F>(F);
    impl<T, F: FnMut(&CuePicture, bool) -> Asked<T>> Pictures<T> for Given<F> {
        fn drawn(&mut self, cue: &CuePicture, last: bool) -> Asked<T> {
            self.0(cue, last)
        }
        fn size(&mut self, cue: &CuePicture) -> Option<(u32, u32)> {
            Some(self.0(cue, false).ok()??.1)
        }
        fn is_up(&self, _: u64) -> bool {
            true
        }
        fn holding(&mut self) -> Vec<(u64, usize, bool)> {
            Vec::new()
        }
        fn end(&mut self, _: u64, _: &str) {}
    }
    Given(drawn)
}

impl<G: Graphics> Drop for Picture<G> {
    fn drop(&mut self) {
        self.shared.close();
        if let Some(spare) = &self.spare {
            spare.shared.close();
        }
    }
}

/// Starts a decode thread for `file` ([`decode`]), within [`MAX_DECODERS`].
fn start<S: Source>(
    file: &str,
    still: bool,
    offset: f64,
    limits: Limits,
    started: Instant,
) -> Result<Arc<Shared>, String> {
    if DECODERS.fetch_add(1, Ordering::AcqRel) >= MAX_DECODERS {
        DECODERS.fetch_sub(1, Ordering::AcqRel);
        return Err("too many pictures are still being read".into());
    }
    let alive = Alive;
    let shared = Arc::new(Shared {
        mail: Mutex::new(Mail {
            opening: if still { READING_STILL } else { READING_TRACKS },
            ..Mail::default()
        }),
        wake: Condvar::new(),
    });
    let theirs = Arc::clone(&shared);
    let file = file.to_owned();
    std::thread::Builder::new()
        .name("openlab-stage-decode".into())
        .spawn(move || {
            let _alive = alive;
            decode::<S>(&theirs, &file, still, offset, limits, started);
        })
        .map_err(|e| format!("no thread to read the file ({e})"))?;
    Ok(shared)
}

/// The decode thread: opens the file (a movie's frame at `offset` decoded), then answers each
/// position the main thread wants with its frame until the picture is let go. `started` is
/// when the load was taken (the media clock then).
fn decode<S: Source>(
    shared: &Shared,
    file: &str,
    still: bool,
    offset: f64,
    limits: Limits,
    started: Instant,
) {
    #[cfg(not(feature = "test-support"))]
    let _ = started;
    #[cfg(feature = "test-support")]
    {
        fault::hang_if(shared, file, fault::HANG_OPEN);
        fault::crash_after_hang_if(shared, file);
        fault::slow_open_if(shared, file, started);
    }
    if still {
        match S::still(file) {
            Ok(frame) => {
                let mut mail = shared.lock();
                mail.opened = Some(frame.size);
                mail.frame = Some(frame);
                shared.wake.notify_all();
            }
            Err(why) => shared.fail(why),
        }
        return;
    }
    #[cfg(feature = "test-support")]
    fault::crash_if(file, fault::CRASH_OPEN);
    let mut movie = match Movie::<S>::open(file) {
        Ok(m) => m,
        Err(why) => return shared.fail(why),
    };
    // Each frame read is progress: the frame limit times a decoder that stopped, not a
    // catch-up of many frames.
    // A frame read after the limit had passed since the last one is too late: the picture
    // fails, as the main thread would have found when it polled in between.
    let progress = || {
        let mut mail = shared.lock();
        let limit = mail.frame_limit(limits);
        match mail.waiting_since {
            Some(t) if since(t) >= limit => {
                mail.failed.get_or_insert_with(|| frame_overrun(limit));
                shared.wake.notify_all();
            }
            Some(_) => mail.waiting_since = Some(now()),
            None => {}
        }
    };
    #[cfg(feature = "test-support")]
    {
        movie.slow = file.contains(fault::SLOW_DECODE);
    }
    shared.lock().opening = DECODING_FIRST;
    #[cfg(feature = "test-support")]
    {
        shared.wake.notify_all();
        fault::hang_if(shared, file, fault::HANG_FIRST_FRAME);
    }
    // The open's own frame is under the open's limit, not the frames'.
    let first = match movie.frame_at(offset, 0, &|| {}) {
        Ok(frame) => frame,
        Err(why) => return shared.fail(why),
    };
    {
        let mut mail = shared.lock();
        mail.opened = Some(movie.source.size());
        mail.file = movie.file;
        mail.frame = first;
        // A position asked while the file opened is timed from now: the open had its own limit.
        if mail.waiting_since.is_some() {
            mail.waiting_since = Some(now());
        }
        shared.wake.notify_all();
    }
    loop {
        let (asked, position, pass, afresh) = {
            let mut mail = shared.lock();
            loop {
                if mail.closed {
                    return;
                }
                match mail.want {
                    Some((n, p, pass)) if n > mail.answered => {
                        break (n, p, pass, std::mem::take(&mut mail.afresh));
                    }
                    _ => {}
                }
                // Nothing asked: the next pass's first frame is read ahead, if a jump is near.
                if let Some(next) = mail.upcoming
                    && !movie.primed(next)
                {
                    drop(mail);
                    movie.prime(next);
                    mail = shared.lock();
                    continue;
                }
                mail = shared
                    .wake
                    .wait(mail)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if afresh {
            movie.let_go();
        }
        #[cfg(feature = "test-support")]
        fault::hang_if(shared, file, fault::HANG_DECODE);
        #[cfg(feature = "test-support")]
        fault::stall_if(shared, file, position);
        #[cfg(feature = "test-support")]
        fault::crash_if(file, fault::CRASH_DECODE);
        let (asked, frame) = match movie.frame_at(position, pass, &progress) {
            Ok(frame) => (asked, frame),
            Err(why) => match reopen(shared, file, &mut movie, why, &progress) {
                Ok(answer) => answer,
                Err(why) => return shared.fail(why),
            },
        };
        let mut mail = shared.lock();
        if mail.failed.is_some() || mail.closed {
            return;
        }
        if frame.is_some() {
            mail.frame = frame;
        }
        mail.answered = asked;
        mail.good = movie.good_seconds();
        mail.waiting_since = match mail.want {
            Some((n, ..)) if n > asked => Some(now()),
            _ => None,
        };
        shared.wake.notify_all();
    }
}

/// After `movie`'s reader failed (`why`) mid-stream: opens its file again, at the newest
/// position asked, and reads the frame there; returns that ask's number and frame. A fresh
/// source and reader, as a reset media service or decoder needs; the system picks the decoder
/// again.
///
/// Allowed once per failure ([`REOPEN_SETTLE`]); the time it takes counts against the frame
/// limit of the position waiting (the main thread fails the picture past it, as for any slow
/// frame). An error when it is not allowed or fails too: the picture then fails, and a damaged
/// file is reported as before.
fn reopen<S: Source>(
    shared: &Shared,
    file: &str,
    movie: &mut Movie<S>,
    why: String,
    progress: &dyn Fn(),
) -> Result<(u64, Option<Frame>), String> {
    if !movie.may_reopen() {
        return Err(format!(
            "{why}; it failed again {:.1} s of frames after it was opened again",
            movie.good_seconds()
        ));
    }
    let (asked, position, pass) = {
        let mail = shared.lock();
        // Let go, or already failed (a frame past its limit on a stalled volume): nothing to
        // open again for, and no line saying it was.
        if mail.closed || mail.failed.is_some() {
            return Err(why);
        }
        mail.want.ok_or_else(|| why.clone())?
    };
    let failed_again = |e: String| format!("{why}; opening it again failed: {e}");
    // The failed readers and the frames read ahead go first: a picture never holds more than
    // its share of frames, opening again or not.
    movie.let_go();
    let mut fresh = Movie::<S>::open(file).map_err(failed_again)?;
    if fresh.source.size() != movie.source.size() {
        return Err(failed_again("the file changed".into()));
    }
    fresh.reopened = true;
    #[cfg(feature = "test-support")]
    {
        fresh.slow = movie.slow;
    }
    let frame = fresh
        .frame_at(position, pass, progress)
        .map_err(failed_again)?;
    let name = file_name(file);
    let note = format!("reading {name} failed ({why}); opened it again at {position:.2} s");
    *movie = fresh;
    let mut mail = shared.lock();
    mail.note(note);
    mail.file = movie.file;
    drop(mail);
    Ok((asked, frame))
}

/// The name of `file`, for the show log.
fn file_name(file: &str) -> std::borrow::Cow<'_, str> {
    Path::new(file)
        .file_name()
        .map_or_else(|| file.into(), |n| n.to_string_lossy())
}

/// A picture's size if it is within the limits, else why not.
pub fn picture_size(w: usize, h: usize) -> Result<(u32, u32), String> {
    match (u32::try_from(w), u32::try_from(h)) {
        (Ok(width), Ok(height)) if picture_size_plays(width, height) => Ok((width, height)),
        _ => Err(format!(
            "the picture is {w} x {h} pixels; at most {MAX_PICTURE_PIXELS} pixels in all play"
        )),
    }
}

/// Opens movie `file` with `open`, and tells which file that was: the platform opens it by its
/// path, so it is the one found there both before and after. Another put there meanwhile: opened
/// again.
fn open_known<S>(
    file: &str,
    open: impl Fn(&str) -> Result<S, String>,
) -> Result<(S, Option<FileId>), String> {
    let there = || {
        let about = std::fs::metadata(file).ok()?;
        FileId::of(&about)
    };
    let mut before = there();
    let mut tries = 1;
    loop {
        let source = open(file);
        let after = there();
        if after == before || tries >= OPEN_TRIES {
            return Ok((source?, after));
        }
        before = after;
        tries += 1;
    }
}

/// A second reader opened at a jump's place ahead of the jump, with its first frame read.
struct Spare<R> {
    from: f64,
    reader: R,
    first: Option<Frame>,
}

/// A movie read in order on its decode thread.
struct Movie<S: Source> {
    source: S,
    /// Which file `source` is.
    file: Option<FileId>,
    reader: Option<S::Reader>,
    /// The next pass's reader, ready before a loop's seam.
    spare: Option<Spare<S::Reader>>,
    /// A place a reader could not be primed at: not tried again until another is asked for.
    prime_failed: Option<f64>,
    /// The plan's pass of the position last asked for.
    pass: u64,
    /// The time of the frame last handed out, if one was.
    shown: Option<f64>,
    /// The frame read past the position last asked for.
    next: Option<Frame>,
    /// Where reading last started again: the next read passes over the frames before the one
    /// on show there.
    skip: Option<f64>,
    /// The reader has no frame after `next`.
    ended: bool,
    /// Since reading last started, a reader that ended with no frame was followed back to the
    /// movie's last frame ([`Movie::last_frame_before`]); not done again until the next start.
    looked_back: bool,
    /// One frame's time, in seconds, as its file says.
    frame: f64,
    /// This movie was opened again after the reader of the one before it failed.
    reopened: bool,
    /// Frames read since it was opened.
    good: u32,
    /// Times reading started again, and of those how many took a reader primed ahead (tests).
    #[cfg(test)]
    restarts: u32,
    #[cfg(test)]
    spares_taken: u32,
    /// Frames copied out of the decoder (tests).
    #[cfg(test)]
    copied: std::cell::Cell<u32>,
    /// Test support: each frame takes `fault::SLOW_FRAME` to read.
    #[cfg(feature = "test-support")]
    slow: bool,
    /// Test support: the reader failures its file's name asks for, and the frames asked of it
    /// so far (the open's own first).
    #[cfg(feature = "test-support")]
    fault: Option<fault::Fail>,
    #[cfg(feature = "test-support")]
    asks: u32,
}

impl<S: Source> Movie<S> {
    fn open(file: &str) -> Result<Self, String> {
        let _call = media_call();
        if !Path::new(file).is_file() {
            return Err("the file is not there".into());
        }
        let (source, id) = open_known(file, S::open)?;
        Ok(Self {
            file: id,
            frame: source.frame_time(),
            source,
            reader: None,
            spare: None,
            prime_failed: None,
            pass: 0,
            shown: None,
            next: None,
            skip: None,
            ended: false,
            looked_back: false,
            reopened: false,
            good: 0,
            #[cfg(test)]
            restarts: 0,
            #[cfg(test)]
            spares_taken: 0,
            #[cfg(test)]
            copied: std::cell::Cell::new(0),
            #[cfg(feature = "test-support")]
            slow: false,
            #[cfg(feature = "test-support")]
            fault: fault::fail_of(file),
            #[cfg(feature = "test-support")]
            asks: 0,
        })
    }

    /// Seconds of frames read since it was opened.
    fn good_seconds(&self) -> f64 {
        f64::from(self.good) * self.frame
    }

    /// Whether a reader failure may open the movie again: the first time, or once the movie
    /// opened again has read [`REOPEN_SETTLE`] of frames without one.
    fn may_reopen(&self) -> bool {
        !self.reopened || self.good_seconds() >= REOPEN_SETTLE
    }

    /// Starts reading at `from` seconds: with the reader primed for there when there is one.
    fn restart(&mut self, from: f64) -> Result<(), String> {
        if let Some(reader) = self.reader.take() {
            S::cancel(reader);
        }
        self.next = None;
        self.skip = None;
        self.ended = false;
        self.looked_back = false;
        #[cfg(test)]
        {
            self.restarts += 1;
        }
        // A reader primed at or a little before `from` (within one frame) reads on to it.
        if let Some(spare) = self.spare.take() {
            if from >= spare.from - self.frame && from < spare.from + SKIP_AHEAD {
                #[cfg(test)]
                {
                    self.spares_taken += 1;
                }
                self.reader = Some(spare.reader);
                self.next = spare.first;
                return Ok(());
            }
            S::cancel(spare.reader);
        }
        self.reader = Some(self.open_reader(from)?);
        self.skip = Some(from);
        Ok(())
    }

    /// Whether a reader is primed at `from`, or priming one there already failed (the jump then
    /// opens its own; trying again at once would only fail again, over and over).
    fn primed(&self, from: f64) -> bool {
        self.prime_failed == Some(from) || self.spare.as_ref().is_some_and(|s| s.from == from)
    }

    /// Opens a second reader at `from` and reads its first frame, for a jump there. A failure
    /// leaves none: the jump then opens one itself, and reports what fails then.
    fn prime(&mut self, from: f64) {
        let _call = media_call();
        if let Some(old) = self.spare.take() {
            S::cancel(old.reader);
        }
        self.prime_failed = None;
        let Ok(reader) = self.open_reader(from) else {
            self.prime_failed = Some(from);
            return;
        };
        let Ok(first) = self.read_from(&reader, from, &|| {}) else {
            S::cancel(reader);
            self.prime_failed = Some(from);
            return;
        };
        self.spare = Some(Spare {
            from,
            reader,
            first,
        });
    }

    /// A reader of the frames from the one on show at `from` seconds on. A platform's reader may
    /// start at the first frame dated at or after the place asked, so a place inside a
    /// frame would skip that frame and show the next (past an end trim, when `from` is in the
    /// range's last frame): it is asked for a frame earlier, and the first read passes over
    /// the frames before the one on show at `from` (`read_from`).
    fn open_reader(&self, from: f64) -> Result<S::Reader, String> {
        self.source.reader((from - self.frame).max(0.0))
    }

    /// Reads the next frame; `None` at the end of the movie.
    fn read(&mut self, progress: &dyn Fn()) -> Result<Option<Frame>, String> {
        let before = self.skip.take().unwrap_or(f64::NEG_INFINITY);
        match &self.reader {
            Some(reader) => self.read_from(reader, before, progress),
            None => Ok(None),
        }
    }

    /// Reads `reader`'s next frame at or after the one on show at `before` seconds; `None` at
    /// its end. A reader opens a frame early (`open_reader`): a frame whose successor, a frame
    /// period on, is at or before `before` is passed over without copying its pixels, so a
    /// seam or a jump copies no more frames than a reader opened at the place itself would.
    /// The last frame there is is kept, whatever its time. `progress` is called for each frame
    /// read, passed over or not: a long run of them is a decoder working, not a stalled one.
    fn read_from(
        &self,
        reader: &S::Reader,
        before: f64,
        progress: &dyn Fn(),
    ) -> Result<Option<Frame>, String> {
        let mut passed = None;
        let (time, sample) = loop {
            #[cfg(feature = "test-support")]
            if self.slow {
                fault::slow_frame();
            }
            let next = self.source.next(reader);
            progress();
            let Some((time, sample)) = next? else {
                match passed {
                    Some(last) => break last,
                    None => return Ok(None),
                }
            };
            if time + self.frame <= before + FRAME_TIME_SLACK {
                passed = Some((time, sample));
                continue;
            }
            break (time, sample);
        };
        #[cfg(test)]
        self.copied.set(self.copied.get() + 1);
        if !time.is_finite() {
            return Err("a frame has no time".into());
        }
        self.source.copy(sample, time).map(Some)
    }

    /// The frame at `position` seconds: the last whose time is at or before it (the first
    /// frame before the first frame's time); `None` when the frame handed out last is still the
    /// one (a step back of up to [`BACK_HOLD_FRAMES`] included). A position in another `pass`
    /// of the picture's plan that is behind the frame shown is a seam (a loop's start again):
    /// reading starts there however small the step back, so a loop of a frame or two still
    /// goes round.
    fn frame_at(
        &mut self,
        position: f64,
        pass: u64,
        progress: &dyn Fn(),
    ) -> Result<Option<Frame>, String> {
        let _call = media_call();
        #[cfg(feature = "test-support")]
        {
            let ask = self.asks;
            self.asks += 1;
            if let Some(fault) = self.fault
                && fault.fails(ask, position, self.reopened, self.good_seconds())
            {
                return Err("the movie could not be read (test fault)".into());
            }
        }
        let seam = pass != self.pass;
        self.pass = pass;
        let back = self.shown.is_some_and(|t| {
            position < t - BACK_HOLD_FRAMES * self.frame || (seam && position < t)
        });
        // Past a reader's clean end there is nothing to read: its last frame holds (a movie's
        // picture may end well before its length: a still tail, a longer sound track).
        let far = !self.ended && self.shown.is_some_and(|t| position > t + SKIP_AHEAD);
        if self.reader.is_none() || back || far {
            self.restart(position)?;
            self.shown = None;
        }
        let mut best: Option<Frame> = None;
        loop {
            let frame = match self.next.take() {
                Some(f) => Some(f),
                None if self.ended => None,
                None => {
                    let read = self.read(progress)?;
                    progress();
                    if read.is_some() {
                        self.good = self.good.saturating_add(1);
                    }
                    read
                }
            };
            let Some(frame) = frame else {
                self.ended = true;
                break;
            };
            // The first frame read always counts: a position before it shows it.
            if frame.time <= position || (self.shown.is_none() && best.is_none()) {
                best = Some(frame);
            } else {
                self.next = Some(frame);
                break;
            }
        }
        // A reader opened past the movie's last frame (in its still tail, or past a picture
        // track shorter than the movie) ends at once with none: the frame on show there is
        // that last frame. A file cut short or damaged under the reader is not this: its
        // reader fails (`read_from`), and the picture fails as it always has.
        if best.is_none() && self.shown.is_none() && self.ended && !self.looked_back {
            self.looked_back = true;
            best = self.last_frame_before(position, progress)?;
        }
        if let Some(f) = &best {
            self.shown = Some(f.time);
        }
        Ok(best)
    }

    /// The movie's last frame at or before `position`, for a reader that found none from there
    /// on: read again from a second before it, then twice as far back each time, to the start
    /// at most. The reader is left at its end.
    fn last_frame_before(
        &mut self,
        position: f64,
        progress: &dyn Fn(),
    ) -> Result<Option<Frame>, String> {
        let mut back = 1.0;
        loop {
            let from = (position - back).max(0.0);
            let reader = self.open_reader(from)?;
            let found = self.read_from(&reader, position, progress);
            if let Some(old) = self.reader.replace(reader) {
                S::cancel(old);
            }
            match found? {
                Some(frame) => {
                    self.good = self.good.saturating_add(1);
                    return Ok(Some(frame));
                }
                None if from <= 0.0 => return Ok(None),
                None => back *= 2.0,
            }
        }
    }
}

/// The HAP flavour a track's code names (`None` for any other codec), or why a HAP flavour
/// openLab does not play is refused.
pub fn hap_variant(code: u32) -> Result<Option<Variant>, String> {
    if let Some(name) = Variant::unplayed(code) {
        return Err(format!(
            "{name} movies are not supported; use HAP, HAP Alpha or HAP Q"
        ));
    }
    Ok(Variant::of_code(code))
}

/// Whether a HAP movie's first frame reads and unwraps as the stage host would read it: the
/// probe's check that a HAP file plays (no platform decoder can say so).
#[cfg(target_os = "macos")]
pub fn first_hap_frame<S: Source>(file: &str) -> Result<(), String> {
    let mut movie = Movie::<S>::open(file)?;
    match movie.frame_at(0.0, 0, &|| {})? {
        Some(_) => Ok(()),
        None => Err("it has no frames".into()),
    }
}

impl<S: Source> Movie<S> {
    /// Cancels its readers and drops the frames it read ahead.
    fn let_go(&mut self) {
        let _call = media_call();
        self.next = None;
        self.skip = None;
        let spare = self.spare.take().map(|s| s.reader);
        for reader in self.reader.take().into_iter().chain(spare) {
            S::cancel(reader);
        }
    }
}

impl<S: Source> Drop for Movie<S> {
    fn drop(&mut self) {
        self.let_go();
    }
}

/// Test support: faults a decode thread runs into when its file's name asks for one, so tests
/// can make an open or a frame decode hang (until the picture is let go) or crash the stage
/// host. Never in a shipped stage host.
#[cfg(feature = "test-support")]
pub mod fault {
    use super::Shared;
    use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

    pub const HANG_OPEN: &str = "openlab-test-hang-open";
    pub const HANG_DECODE: &str = "openlab-test-hang-decode";
    /// Hangs once the movie's tracks are read, before its first frame is decoded.
    pub const HANG_FIRST_FRAME: &str = "openlab-test-hang-first-frame";
    /// Crashes while the file opens (its first frame decoded).
    pub const CRASH_OPEN: &str = "openlab-test-crash-open";
    /// Crashes at the first frame asked for after the open.
    pub const CRASH_DECODE: &str = "openlab-test-crash-decode";
    /// Hangs the open until the picture is let go (its open limit passed), then crashes the
    /// stage host once the hand-moved media clock moves on again: a decoder stuck past its
    /// limit that brings the process down later, after the failure was reported.
    pub const CRASH_AFTER_HANG: &str = "openlab-test-crash-after-hang";
    /// Reads every frame slowly: each moves the hand-moved media clock on by `SLOW_FRAME`, a
    /// decoder slower than real time that keeps going, whatever the machine's speed.
    pub const SLOW_DECODE: &str = "openlab-test-slow-decode";
    /// Opens slowly: the open goes on only once the hand-moved media clock has moved
    /// `SLOW_OPEN` on from its start (a file on a slow disk, however fast the machine).
    pub const SLOW_OPEN_FILE: &str = "openlab-test-slow-open";
    /// The reader fails at the first frame asked at or past [`FAIL_FROM`] seconds after the
    /// open; the movie opened again reads on.
    pub const FAIL_DECODE_ONCE: &str = "openlab-test-fail-decode-once";
    /// As `FAIL_DECODE_ONCE`, and the movie opened again fails the same way at the next frame
    /// asked after the one it opened at.
    pub const FAIL_DECODE_AGAIN: &str = "openlab-test-fail-decode-again";
    /// Each movie (the one opened first, and each opened again) fails at the first frame asked
    /// once it has read a second more than `REOPEN_SETTLE` of frames.
    pub const FAIL_DECODE_OFTEN: &str = "openlab-test-fail-decode-often";
    /// The decoder stands still at the first frame asked at or past [`STALL_FROM`], once in the
    /// stage host's life, until its picture lets it go.
    pub const STALL_DECODE_ONCE: &str = "openlab-test-stall-decode-once";
    /// Where `STALL_DECODE_ONCE` stands still: a while after `FAIL_FROM`, so that a movie opened
    /// again after a failure can be made to stall too.
    pub const STALL_FROM: f64 = 2.0;
    /// How far a stall moves the hand-moved media clock: past half the frame limit tests give
    /// fault files, short of the whole.
    const STALL: std::time::Duration = std::time::Duration::from_millis(300);
    static STALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    /// Where `FAIL_DECODE_ONCE` and `FAIL_DECODE_AGAIN` fail: mid-stream, well after the open.
    pub const FAIL_FROM: f64 = 1.0;

    /// A reader failure a file's name asks for.
    #[derive(Clone, Copy, Debug)]
    pub enum Fail {
        Once,
        Again,
        Often,
    }

    pub(super) fn fail_of(file: &str) -> Option<Fail> {
        [
            (FAIL_DECODE_ONCE, Fail::Once),
            (FAIL_DECODE_AGAIN, Fail::Again),
            (FAIL_DECODE_OFTEN, Fail::Often),
        ]
        .into_iter()
        .find(|(name, _)| file.contains(name))
        .map(|(_, fail)| fail)
    }

    impl Fail {
        /// Whether the frame asked (`ask`: 0 is the one the movie opened at, never failed) at
        /// `position` fails, on a movie opened again or not, with `good` seconds of frames read.
        pub(super) fn fails(self, ask: u32, position: f64, reopened: bool, good: f64) -> bool {
            ask > 0
                && match self {
                    Self::Once => !reopened && position >= FAIL_FROM,
                    Self::Again => position >= FAIL_FROM,
                    Self::Often => good >= super::REOPEN_SETTLE + 1.0,
                }
        }
    }

    /// The hand-moved media clock: its origin, and how far it has been moved.
    static HAND: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static HAND_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// Measures the media limits on a clock only `advance` (and slow frames) move.
    pub fn use_hand_clock() {
        let _ = HAND.set(std::time::Instant::now());
    }

    /// Moves the hand clock on by `ms`.
    pub fn advance(ms: u64) {
        HAND_MS.fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
    }

    pub(super) fn hand_now() -> Option<std::time::Instant> {
        HAND.get().map(|base| {
            *base
                + std::time::Duration::from_millis(
                    HAND_MS.load(std::sync::atomic::Ordering::SeqCst),
                )
        })
    }

    /// One slow frame: `SLOW_FRAME` of the hand clock (nothing without one: the fault is for
    /// tests on a hand-moved media clock).
    pub(super) fn slow_frame() {
        advance(SLOW_FRAME.as_millis() as u64);
    }

    pub const SLOW_FRAME: std::time::Duration = std::time::Duration::from_millis(400);

    /// How long a `SLOW_OPEN_FILE` open takes on the hand-moved media clock (inside the open
    /// limit tests give fault files).
    pub const SLOW_OPEN: std::time::Duration = std::time::Duration::from_millis(300);

    /// Holds a `SLOW_OPEN_FILE` open until the hand clock has moved `SLOW_OPEN` on from
    /// `started` (when the main thread took the load, so a clock moved after the load was sent
    /// counts whenever this thread runs), or the picture is let go. Without a hand clock it
    /// does nothing: the fault is for tests that move that clock.
    pub(super) fn slow_open_if(shared: &Shared, file: &str, started: std::time::Instant) {
        if !file.contains(SLOW_OPEN_FILE) || hand_now().is_none() {
            return;
        }
        let until = started + SLOW_OPEN;
        let mut mail = shared.lock();
        while !mail.closed && hand_now().is_some_and(|t| t < until) {
            // The hand clock moves without waking this thread: look again shortly.
            mail = shared
                .wake
                .wait_timeout(mail, std::time::Duration::from_millis(5))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Whether `file`'s name asks for a fault.
    pub fn named(file: &str) -> bool {
        file.contains("openlab-test-")
    }

    pub(super) fn hang_if(shared: &Shared, file: &str, fault: &str) {
        if !file.contains(fault) {
            return;
        }
        let mut mail = shared.lock();
        while !mail.closed {
            mail = shared
                .wake
                .wait(mail)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// `STALL_DECODE_ONCE`: the clock moves on by `STALL` with no frame read.
    pub(super) fn stall_if(shared: &Shared, file: &str, position: f64) {
        if file.contains(STALL_DECODE_ONCE)
            && position >= STALL_FROM
            && !STALLED.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            advance(STALL.as_millis() as u64);
            hang_if(shared, file, STALL_DECODE_ONCE);
        }
    }

    /// The decode threads' calls into the media framework in flight, and whether a crash switch is
    /// waiting for them to end.
    pub(super) struct Calls {
        state: Mutex<CallState>,
        ended: Condvar,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub(super) struct CallState {
        pub(super) in_flight: usize,
        pub(super) crashing: bool,
    }

    /// One call into the media framework in flight; it ends when dropped.
    pub(super) struct Call<'a>(&'a Calls);

    impl Drop for Call<'_> {
        fn drop(&mut self) {
            let mut state = self.0.lock();
            state.in_flight = state.in_flight.saturating_sub(1);
            self.0.ended.notify_all();
        }
    }

    impl Calls {
        pub(super) const fn new() -> Self {
            Self {
                state: Mutex::new(CallState {
                    in_flight: 0,
                    crashing: false,
                }),
                ended: Condvar::new(),
            }
        }

        fn lock(&self) -> MutexGuard<'_, CallState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        #[cfg(test)]
        pub(super) fn state(&self) -> CallState {
            *self.lock()
        }

        /// Starts a call; once a crash switch is waiting, none starts (the thread waits for
        /// the crash).
        pub(super) fn enter(&self) -> Call<'_> {
            let mut state = self.lock();
            while state.crashing {
                state = self
                    .ended
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            state.in_flight += 1;
            Call(self)
        }

        /// Lets no call start and returns once every call in flight has ended. Called from a
        /// thread with no call of its own in flight.
        pub(super) fn quiesce(&self) {
            let mut state = self.lock();
            state.crashing = true;
            while state.in_flight > 0 {
                state = self
                    .ended
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    static CALLS: Calls = Calls::new();

    pub(super) fn media_call() -> Call<'static> {
        CALLS.enter()
    }

    /// As `hang_if`, then the `CRASH_AFTER_HANG` crash: it waits until the hand clock moves on
    /// from where the main thread let the picture go (at once without a hand clock), so a test
    /// can see the picture gone before the crash, however late this thread wakes.
    pub(super) fn crash_after_hang_if(shared: &Shared, file: &str) {
        if !file.contains(CRASH_AFTER_HANG) {
            return;
        }
        hang_if(shared, file, CRASH_AFTER_HANG);
        let let_go = shared.lock().closed_at;
        while let_go.is_some_and(|t| hand_now().is_some_and(|now| now <= t)) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        crash_if(file, CRASH_AFTER_HANG);
    }

    /// Crashes the stage host as a decoder crash would (SIGABRT), but only once no decode
    /// thread is inside the media framework: a client dying mid-call may leave the system's shared
    /// media services stuck for the processes after it (opens and probes then wait on them),
    /// which a test crash must not do to the tests that run after it. The crash is still in
    /// this picture's open or frame read, at the same point of the engine's flow.
    pub(super) fn crash_if(file: &str, fault: &str) {
        if file.contains(fault) {
            CALLS.quiesce();
            std::process::abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::native::{Device, MOVIE_KIND, Reads, testmedia};

    type Picture = super::Picture<Device>;
    type Movie = super::Movie<Reads>;

    /// Another file put at the path while the movie is opened: it is opened again, so which file
    /// is told is the one opened.
    #[test]
    fn a_movie_replaced_while_it_is_opened_is_opened_again_as_the_one_told() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, new) = (dir.path().join("a.mov"), dir.path().join("new.mov"));
        std::fs::write(&movie, "old").unwrap();
        std::fs::write(&new, "the new one").unwrap();
        let id = |p: &Path| FileId::of(&std::fs::metadata(p).unwrap());
        let second = id(&new);
        assert_ne!(id(&movie), second);
        let opens = std::cell::Cell::new(0);
        let open = |file: &str| {
            opens.set(opens.get() + 1);
            let read = std::fs::read_to_string(file).map_err(|e| e.to_string());
            if opens.get() == 1 {
                std::fs::rename(&new, &movie).unwrap();
            }
            read
        };
        let (read, told) = open_known(movie.to_str().unwrap(), open).unwrap();
        assert_eq!((read.as_str(), told), ("the new one", second));
        assert_eq!(opens.get(), 2);
    }

    /// A crash switch waits for every decode thread's media framework call in flight to end
    /// before it crashes the stage host: it never returns while one is in flight, and does
    /// once the last ends.
    #[test]
    fn a_test_crash_waits_for_the_media_calls_in_flight() {
        use std::sync::atomic::AtomicBool;
        let calls = fault::Calls::new();
        let crashed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let first = calls.enter();
            let second = calls.enter();
            let crash = scope.spawn(|| {
                calls.quiesce();
                crashed.store(true, Ordering::SeqCst);
            });
            while !calls.state().crashing {
                std::thread::yield_now();
            }
            // The crash is waiting now, and stays waiting while a call is in flight.
            drop(first);
            assert_eq!(calls.state().in_flight, 1);
            assert!(!crashed.load(Ordering::SeqCst), "it crashed mid-call");
            drop(second);
            crash.join().unwrap();
        });
        assert!(crashed.load(Ordering::SeqCst));
        assert_eq!(
            calls.state(),
            fault::CallState {
                in_flight: 0,
                crashing: true
            }
        );
    }

    /// A picture whose file is not there fails on its own thread, reported when polled; the
    /// main thread is never held.
    #[test]
    fn an_open_that_fails_is_reported_when_polled() {
        let limits = Limits {
            open: Duration::from_secs(30),
            frame: Duration::from_secs(30),
        };
        let mut p =
            Picture::open::<Reads>("/nonexistent/openlab/clip.mov", false, 0.0, limits).unwrap();
        let device = Device::system().unwrap();
        let got = p.frame(&device, 0.0, 0, None, true);
        assert_eq!(got.err().as_deref(), Some("the file is not there"));
        assert!(matches!(p.poll(), Some(Polled::Failed(_))));
        assert_eq!(p.asked(), Some(0.0));
        assert_eq!(
            p.take_reopened(),
            None,
            "an open that fails is not tried again"
        );
    }

    /// An open past its limit says what it was doing, so a stall on a show machine (the
    /// file's tracks never read, or its first frame never decoded) says where it stopped.
    #[cfg(feature = "test-support")]
    #[test]
    fn an_open_past_its_limit_says_where_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let none = Limits {
            open: Duration::ZERO,
            frame: Duration::from_secs(60),
        };
        let failed = |p: &mut Picture| match p.poll() {
            Some(Polled::Failed(why)) => why,
            _ => panic!("the open did not fail past its limit"),
        };
        let tracks = clip(dir.path(), "openlab-test-hang-open.mov", 5);
        let mut p = Picture::open::<Reads>(&tracks, false, 0.0, none).unwrap();
        assert_eq!(
            failed(&mut p),
            "its file took longer than 0 s to open (reading the movie's tracks)"
        );
        let first = clip(dir.path(), "openlab-test-hang-first-frame.mov", 5);
        let mut p = Picture::open::<Reads>(&first, false, 0.0, none).unwrap();
        {
            // Bounded: the decode thread reads five frames' tracks in well under this.
            let mut mail = p.shared.lock();
            let mut rounds = 600;
            while mail.opening != DECODING_FIRST && mail.failed.is_none() && rounds > 0 {
                rounds -= 1;
                mail = p
                    .shared
                    .wake
                    .wait_timeout(mail, Duration::from_millis(100))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            assert_eq!(mail.failed, None);
            assert_eq!(mail.opening, DECODING_FIRST, "the tracks were never read");
        }
        assert_eq!(
            failed(&mut p),
            "its file took longer than 0 s to open (decoding its first frame)"
        );
    }

    /// A movie of `frames` at 25 fps in `dir`, under `name` (a fault switch's, for some).
    fn clip(dir: &Path, name: &str, frames: u16) -> String {
        let file = dir.join(name).to_str().unwrap().to_owned();
        testmedia::make(&[
            MOVIE_KIND.into(),
            file.clone(),
            frames.to_string(),
            "25".into(),
        ])
        .unwrap();
        file
    }

    /// Asks `p` for the frame at each position in turn, as a probe does (waiting for it):
    /// whether each was answered with a picture, and the re-open notes said meanwhile.
    fn play_through(p: &mut Picture, positions: impl Iterator<Item = f64>) -> Vec<String> {
        let device = Device::system().unwrap();
        let mut notes = Vec::new();
        for at in positions {
            let got = p.frame(&device, at, 0, None, true);
            notes.extend(p.take_reopened());
            assert!(
                matches!(got, Ok(Some(_))),
                "at {at} s: {:?} after {notes:?}",
                got.err()
            );
            assert!(
                !matches!(p.poll(), Some(Polled::Failed(_))),
                "failed at {at} s"
            );
        }
        notes
    }

    const FOREVER: Limits = Limits {
        open: Duration::from_secs(60),
        frame: Duration::from_secs(60),
    };

    /// A reader that fails mid-stream: the decode thread opens the movie again at the position
    /// asked and answers it there, says so once, and the picture plays on.
    #[test]
    fn a_reader_failure_mid_stream_opens_the_movie_again_once_and_it_plays_on() {
        let dir = tempfile::tempdir().unwrap();
        let file = clip(dir.path(), "openlab-test-fail-decode-once.mov", 75);
        let mut p = Picture::open::<Reads>(&file, false, 0.0, FOREVER).unwrap();
        let notes = play_through(&mut p, (0..60).map(|i| f64::from(i) * 0.04));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("openlab-test-fail-decode-once.mov")
                && notes[0].contains("at 1.00 s")
                && notes[0].contains("opened it again"),
            "{}",
            notes[0]
        );
        assert_eq!(p.asked(), Some(59.0 * 0.04));
    }

    /// The movie opened again fails again before it has read a stretch of good frames: the
    /// picture fails, with both reasons, and the movie is not opened a third time.
    #[test]
    fn a_movie_that_fails_again_after_it_was_opened_again_fails_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let file = clip(dir.path(), "openlab-test-fail-decode-again.mov", 75);
        let mut p = Picture::open::<Reads>(&file, false, 0.0, FOREVER).unwrap();
        let device = Device::system().unwrap();
        let mut notes = Vec::new();
        let mut failed = None;
        for i in 0..60 {
            let at = f64::from(i) * 0.04;
            match p.frame(&device, at, 0, None, true) {
                Ok(_) => notes.extend(p.take_reopened()),
                Err(why) => {
                    notes.extend(p.take_reopened());
                    failed = Some((at, why));
                    break;
                }
            }
        }
        let (at, why) = failed.expect("the picture failed");
        assert_eq!(notes.len(), 1, "opened again once: {notes:?}");
        assert!((at - 1.04).abs() < 1e-9, "at the next frame asked: {at}");
        assert!(why.contains("opened again"), "{why}");
        assert!(matches!(p.poll(), Some(Polled::Failed(_))));
    }

    /// After the movie opened again has read `REOPEN_SETTLE` of good frames, a later failure
    /// may open it again: a fault every eleven seconds never breaks a picture.
    #[test]
    fn the_movie_may_be_opened_again_after_a_stretch_of_good_frames() {
        let dir = tempfile::tempdir().unwrap();
        let file = clip(dir.path(), "openlab-test-fail-decode-often.mov", 750);
        let mut p = Picture::open::<Reads>(&file, false, 0.0, FOREVER).unwrap();
        // Every frame read, a frame at a time, to 29 s: failures at about 11 s and 22 s.
        let notes = play_through(&mut p, (0..725).map(|i| f64::from(i) * 0.04));
        assert_eq!(notes.len(), 2, "{notes:?}");
    }

    /// A picture that already failed (a frame past its limit) is not opened again when its
    /// reader then fails too: no note says it was, and the reason is the reader's.
    #[test]
    fn a_picture_that_already_failed_is_not_opened_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = clip(dir.path(), "clip.mov", 5);
        let mut movie = Movie::open(&file).unwrap();
        let shared = Shared {
            mail: Mutex::new(Mail::default()),
            wake: Condvar::new(),
        };
        {
            let mut mail = shared.lock();
            mail.want = Some((1, 0.04, 0));
            mail.failed = Some(frame_overrun(LIMITS.frame));
        }
        let got = reopen(&shared, &file, &mut movie, "reader failed".into(), &|| {});
        assert_eq!(got.err().as_deref(), Some("reader failed"));
        assert_eq!(shared.lock().reopened, None);
        assert!(!movie.reopened);
        // Not failed: the same call opens it again.
        shared.lock().failed = None;
        let got = reopen(&shared, &file, &mut movie, "reader failed".into(), &|| {});
        assert!(matches!(got, Ok((1, Some(_)))), "{:?}", got.err());
        assert!(movie.reopened && shared.lock().reopened.is_some());
    }

    /// What the decode threads of a [`StandIn`] movie do, by how many opened it before.
    #[derive(Default)]
    struct Gates {
        opens: usize,
        /// The time each open's reads stop at until it is raised, and whether one waits there.
        reads_to: Vec<f64>,
        waits: Vec<bool>,
    }

    static GATES: Mutex<std::collections::BTreeMap<String, Gates>> =
        Mutex::new(std::collections::BTreeMap::new());
    static GATE_MOVED: Condvar = Condvar::new();

    /// Waits (bounded, for a broken test) until `ready` holds of `file`'s gates, then changes them.
    fn at_gate<T>(
        file: &str,
        ready: impl Fn(&Gates) -> bool,
        then: impl FnOnce(&mut Gates) -> T,
    ) -> T {
        let gates = GATES.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut gates, late) = GATE_MOVED
            .wait_timeout_while(gates, Duration::from_secs(60), |g| {
                !g.get(file).is_some_and(&ready)
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!late.timed_out(), "a decode thread never got there");
        let out = then(gates.get_mut(file).unwrap());
        GATE_MOVED.notify_all();
        out
    }

    /// A stand-in for a platform's movie: 25 frames a second for ever, each read held at its
    /// gate, so that a test says when a disk or a decoder answers.
    struct StandIn {
        file: String,
        nth: usize,
    }

    impl Source for StandIn {
        type Reader = std::cell::Cell<u32>;
        type Sample = ();

        fn still(_: &str) -> Result<Frame, String> {
            Err("a movie".into())
        }

        fn open(file: &str) -> Result<Self, String> {
            let nth = at_gate(
                file,
                |_| true,
                |g| {
                    g.opens += 1;
                    g.opens - 1
                },
            );
            Ok(Self {
                file: file.into(),
                nth,
            })
        }

        fn size(&self) -> (u32, u32) {
            (4, 4)
        }

        fn frame_time(&self) -> f64 {
            0.04
        }

        fn reader(&self, start: f64) -> Result<Self::Reader, String> {
            Ok(std::cell::Cell::new((start / 0.04).ceil() as u32))
        }

        fn next(&self, reader: &Self::Reader) -> Result<Option<(f64, ())>, String> {
            let time = f64::from(reader.replace(reader.get() + 1)) * 0.04;
            let n = self.nth;
            at_gate(&self.file, |_| true, |g| g.waits[n] = time > g.reads_to[n]);
            at_gate(
                &self.file,
                |g| time <= g.reads_to[n],
                |g| g.waits[n] = false,
            );
            Ok(Some((time, ())))
        }

        fn copy(&self, (): (), time: f64) -> Result<Frame, String> {
            Ok(Frame {
                time,
                size: (4, 4),
                pixels: vec![0; 64],
                stride: 16,
                opaque: false,
                hap: None,
            })
        }

        fn cancel(_: Self::Reader) {}
    }

    /// A picture of a stand-in movie whose first decode thread is stuck at the frame after
    /// 0.2 s, and whose second reads up to `second` seconds.
    fn stuck(dir: &Path, second: f64) -> (Picture, String) {
        let file = dir.join("stand-in.mov").to_str().unwrap().to_owned();
        std::fs::write(&file, "a movie").unwrap();
        GATES.lock().unwrap_or_else(PoisonError::into_inner).insert(
            file.clone(),
            Gates {
                opens: 0,
                reads_to: vec![0.21, second],
                waits: vec![false; 2],
            },
        );
        let limits = Limits {
            open: Duration::from_secs(60),
            frame: Duration::from_secs(60),
        };
        let mut p = Picture::open::<StandIn>(&file, false, 0.0, limits).unwrap();
        ask(&mut p, 0.3, 0);
        at_gate(&file, |g| g.waits[0], |_| ());
        (p, file)
    }

    fn ask(p: &mut Picture, at: f64, pass: u64) {
        p.frame(&Device::system().unwrap(), at, pass, None, false)
            .unwrap();
    }

    /// The frame asked for has been waited for `part` of the frame limit; the main thread looks.
    fn waited(p: &mut Picture, part: f64) -> Option<Polled> {
        let limit = p.limits.frame;
        let since = now().checked_sub(limit.mul_f64(part)).unwrap();
        p.shared.lock().waiting_since = Some(since);
        p.poll()
    }

    /// Waits until a decode thread has done `done` with its mail; what `then` reads there.
    fn mail<T>(shared: &Shared, done: impl Fn(&Mail) -> bool, then: impl Fn(&Mail) -> T) -> T {
        let (mail, late) = shared
            .wake
            .wait_timeout_while(shared.lock(), Duration::from_secs(60), |m| !done(m))
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!late.timed_out(), "the decode thread never got there");
        then(&mail)
    }

    /// A second decode thread opens the movie at 0.8 s; before it takes the stuck one's place
    /// the picture is sought far ahead, or a pass comes round to the very frame it read, or it
    /// plays on. Sought, the frame from before is never shown: the next is the one at the new
    /// position. Playing on, it is shown at once.
    #[test]
    fn a_second_decoders_frame_from_before_a_seek_is_never_shown() {
        for (to, pass, kept) in [
            (60.0, 1, false),
            (0.8, 1, false),
            (0.1, 1, false),
            (1.0, 0, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut p, file) = stuck(dir.path(), 0.85);
            ask(&mut p, 0.8, 0);
            assert!(matches!(
                waited(&mut p, 0.6),
                None | Some(Polled::Opened(_))
            ));
            let second = Arc::clone(&p.spare.as_ref().unwrap().shared);
            let read = mail(
                &second,
                |m| m.opened.is_some(),
                |m| m.frame.as_ref().map(|f| f.time),
            );
            assert!((read.unwrap() - 0.8).abs() < 1e-6, "{read:?}");
            // Nothing it reads from here on comes before the test has looked.
            at_gate(&file, |_| true, |g| g.reads_to[1] = 0.0);
            ask(&mut p, to, pass);
            assert!(p.poll().is_none());
            assert!(Arc::ptr_eq(&p.shared, &second), "it took the place");
            let shown = second.lock().frame.as_ref().map(|f| f.time);
            assert_eq!(shown.is_some(), kept, "{to} s: {shown:?}");
            at_gate(&file, |_| true, |g| g.reads_to[1] = 100.0);
            let next = mail(
                &second,
                |m| m.answered > 0,
                |m| m.frame.as_ref().map(|f| f.time),
            );
            assert!((next.unwrap() - to).abs() < 0.04, "{to} s: {next:?}");
            at_gate(&file, |_| true, |g| g.reads_to[0] = 100.0);
        }
    }

    /// A slow read, not a stuck one: with a second decode thread at work beside it on the same
    /// disk it takes longer than the frame limit it would have kept alone. It is waited for, half
    /// the limit more and no longer, and the picture plays on.
    #[test]
    fn a_slow_read_made_slower_by_the_second_decoder_still_comes_through() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, file) = stuck(dir.path(), 0.0);
        assert!(matches!(
            waited(&mut p, 0.6),
            None | Some(Polled::Opened(_))
        ));
        at_gate(&file, |g| g.waits[1], |_| ());
        for part in [1.0, 1.2] {
            let failed = match waited(&mut p, part) {
                Some(Polled::Failed(why)) => Some(why),
                _ => None,
            };
            assert_eq!(failed, None, "after {part} of the limit");
        }
        let first = Arc::clone(&p.shared);
        at_gate(&file, |_| true, |g| g.reads_to[0] = 100.0);
        let read = mail(
            &first,
            |m| m.answered > 0 || m.failed.is_some(),
            |m| (m.frame.as_ref().map(|f| f.time), m.failed.clone()),
        );
        assert!(
            (read.0.unwrap() - 0.28).abs() < 1e-6 && read.1.is_none(),
            "{read:?}"
        );
        assert!(p.poll().is_none());
        assert!(p.spare.is_none() && Arc::ptr_eq(&p.shared, &first));
        assert!(!first.lock().beside, "the next frame has the plain limit");
        at_gate(&file, |_| true, |g| g.reads_to[1] = 100.0);

        // One that never comes fails the picture at one and a half times the limit.
        let dir = tempfile::tempdir().unwrap();
        let (mut p, file) = stuck(dir.path(), 0.0);
        assert!(matches!(
            waited(&mut p, 0.6),
            None | Some(Polled::Opened(_))
        ));
        assert!(matches!(waited(&mut p, 1.5), Some(Polled::Failed(_))));
        at_gate(&file, |_| true, |g| g.reads_to = vec![100.0; 2]);
    }

    /// The movie is gone, or another is in its place, when the second decode thread opens it: the
    /// stuck one is alone again, so the picture fails at the plain frame limit.
    #[test]
    fn a_second_decoder_with_nothing_to_show_leaves_the_plain_limit() {
        for gone in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (mut p, file) = stuck(dir.path(), 100.0);
            if gone {
                std::fs::remove_file(&file).unwrap();
            } else {
                let other = dir.path().join("other.mov");
                std::fs::write(&other, "another movie").unwrap();
                std::fs::rename(&other, &file).unwrap();
            }
            assert!(matches!(
                waited(&mut p, 0.6),
                None | Some(Polled::Opened(_))
            ));
            let second = Arc::clone(&p.spare.as_ref().unwrap().shared);
            mail(
                &second,
                |m| m.opened.is_some() || m.failed.is_some(),
                |_| (),
            );
            assert!(
                waited(&mut p, 0.9).is_none(),
                "gone {gone}: its limit is not up"
            );
            assert!(
                matches!(waited(&mut p, 1.0), Some(Polled::Failed(_))),
                "gone {gone}: failed at the limit"
            );
            at_gate(&file, |_| true, |g| g.reads_to[0] = 100.0);
        }
    }

    /// A movie opened again has its allowance back only after `REOPEN_SETTLE` of frames read.
    #[test]
    fn a_movie_opened_again_may_be_opened_again_only_after_the_settle() {
        let dir = tempfile::tempdir().unwrap();
        let file = clip(dir.path(), "clip.mov", 5);
        let mut m = Movie::open(&file).unwrap();
        assert!(m.may_reopen(), "the first failure");
        m.reopened = true;
        assert!(!m.may_reopen(), "at once again");
        m.good = (REOPEN_SETTLE * 25.0) as u32 - 1;
        assert!(!m.may_reopen(), "a frame short of the settle");
        m.good += 1;
        assert!(m.may_reopen());
    }

    /// A test movie of 50 frames at 25 fps ending as `tail` says (`~still:100`: its last frame
    /// held four more seconds; `~sound:100+pcm:2:48000`: its sound track runs four seconds past
    /// its last frame), so 6 s long.
    fn tailed(dir: &Path, tail: &str) -> String {
        let file = dir.join("tail.mov").to_str().unwrap().to_owned();
        testmedia::make(&[
            format!("{MOVIE_KIND}{tail}"),
            file.clone(),
            "50".into(),
            "25".into(),
        ])
        .unwrap();
        file
    }

    /// #770: a movie whose last frame is shown for seconds (a screen recording whose screen
    /// stood still), or whose sound track runs past its picture, ends its reader cleanly well
    /// before the movie's length: that is no damage. Played through, its last frame holds to
    /// the end with no error, and a reader opened in that tail (a load to time, a re-open, a
    /// restarted stage host) starts on that last frame.
    #[test]
    fn a_movie_whose_picture_ends_before_its_length_holds_its_last_frame() {
        for tail in ["~still:100", "~sound:100+pcm:2:48000"] {
            let dir = tempfile::tempdir().unwrap();
            let file = tailed(dir.path(), tail);
            let mut m = Movie::open(&file).unwrap();
            let length = m.source.length();
            assert!((length - 6.0).abs() < 1e-6, "{tail}: {length}");
            let mut last = None;
            for i in 0..150 {
                let at = f64::from(i) * 0.04;
                match m.frame_at(at, 0, &|| {}) {
                    Ok(Some(f)) => last = card_of(&f),
                    Ok(None) => {}
                    Err(why) => panic!("{tail}: at {at} s: {why}"),
                }
            }
            assert_eq!(last, Some(49), "{tail}: the last frame is held");
            let mut fresh = Movie::open(&file).unwrap();
            for at in [4.0, 5.9, 2.5] {
                let f = fresh.frame_at(at, 0, &|| {});
                let shown = f.as_ref().ok().and_then(|f| f.as_ref().and_then(card_of));
                assert_eq!(shown, Some(49), "{tail}: opened at {at} s: {:?}", f.err());
                fresh = Movie::open(&file).unwrap();
            }
        }
    }

    /// A reader opened far into a sound track that runs past the picture reads back for the last
    /// frame, every frame it passes counted as progress: a long way back is a working decoder,
    /// never timed out as a stalled one by the frame limit.
    #[test]
    fn reading_back_for_the_last_frame_counts_each_frame_as_progress() {
        let dir = tempfile::tempdir().unwrap();
        let file = tailed(dir.path(), "~sound:100+pcm:2:48000");
        let mut m = Movie::open(&file).unwrap();
        let reads = std::cell::Cell::new(0u32);
        let f = m.frame_at(5.9, 0, &|| reads.set(reads.get() + 1)).unwrap();
        assert_eq!(f.as_ref().and_then(card_of), Some(49));
        // Three readers opened (from 4.9, 3.9 and 1.9 s): more counts than that, one for each
        // frame read from 1.9 s on.
        assert!(reads.get() >= 6, "{} reads counted", reads.get());
    }

    /// The frame number a decoded test-card frame shows in its barcode (BGRA pixels).
    fn card_of(frame: &Frame) -> Option<u16> {
        let cells: Vec<[u8; 4]> = (0..crate::card::CELLS)
            .map(|cell| {
                let at = 8 * frame.stride + (cell * 16 + 8) * 4;
                let px = frame.pixels.get(at..at + 4).unwrap_or(&[128; 4]);
                [px[0], px[1], px[2], px[3]]
            })
            .collect();
        crate::card::read_frame(&cells)
    }

    /// The frame number a decoded test-card frame carries (its time at 25 fps).
    fn number(frame: &Frame) -> u16 {
        (frame.time * 25.0).round() as u16
    }

    /// A clock stepped back by a few milliseconds across a frame boundary holds the frame shown
    /// and does not read again; a step back of more than a frame, or one ahead of `SKIP_AHEAD`
    /// or more, reads again from there.
    #[test]
    fn a_small_step_back_holds_the_frame_and_a_jump_back_reads_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        let mut m = Movie::open(&file).unwrap();
        // The reviewer's sequence at 48 kHz: sample 1970 (41.0 ms, frame 1), then 1826 (38.0
        // ms, 3 ms back across the boundary).
        let f = m.frame_at(1970.0 / 48_000.0, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 1);
        let restarts = m.restarts;
        assert!(
            m.frame_at(1826.0 / 48_000.0, 0, &|| {}).unwrap().is_none(),
            "held"
        );
        assert_eq!(m.restarts, restarts, "the reader was not started again");
        // Forward again: the next frame, still without a restart.
        let f = m.frame_at(3890.0 / 48_000.0, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 2);
        assert_eq!(m.restarts, restarts);
        // Half a second or more ahead (a jump, or a decoder that fell behind) is not read frame
        // by frame: reading starts again there.
        let f = m.frame_at(0.6, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 15);
        assert_eq!(m.restarts, restarts + 1);
        let restarts = m.restarts;
        // A real jump back (load to time) reads again from there.
        let f = m.frame_at(0.0, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 0);
        assert_eq!(m.restarts, restarts + 1);
    }

    /// A reader opened inside a frame (a load to time, a pause on a new decoder, a seam at a
    /// loop start between frames) starts with the frame on show there, not the next one.
    #[test]
    fn a_reader_opened_inside_a_frame_starts_with_that_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        // A held end, just before the next frame, is still the frame before it.
        let held = 1.2 - openlab_core::HOLD_BEFORE_END;
        for (at, want) in [(1.19, 29), (0.41, 10), (0.0, 0), (1.96, 49), (held, 29)] {
            let mut m = Movie::open(&file).unwrap();
            let f = m.frame_at(at, 0, &|| {}).unwrap().unwrap();
            assert_eq!(number(&f), want, "opened at {at} s");
        }
    }

    /// A loop's seam (VID-07): with the loop's start primed ahead, the jump back takes the
    /// primed reader and shows the loop's first frame, with no new reader opened at the seam; a
    /// jump somewhere else still opens one, and the primed reader is let go.
    #[test]
    fn a_loop_seam_takes_the_reader_primed_at_the_loops_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        let mut m = Movie::open(&file).unwrap();
        // The loop is 0.4 to 1.2 s: near its end the decode thread primes 0.4.
        m.frame_at(0.8, 0, &|| {}).unwrap().unwrap();
        let f = m.frame_at(1.15, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 28);
        m.prime(0.4);
        assert!(m.primed(0.4));
        assert!(!m.primed(0.8));
        let f = m.frame_at(1.19, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 29, "the pass plays on to its end");
        let f = m.frame_at(0.4, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 10, "the next pass's first frame");
        assert_eq!(m.spares_taken, 1);
        assert!(!m.primed(0.4), "taken");
        // Frames follow on from the primed reader.
        let f = m.frame_at(0.45, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 11);
        // Primed for one place, a jump elsewhere opens its own reader.
        m.prime(0.4);
        let f = m.frame_at(1.6, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 40);
        assert_eq!(m.spares_taken, 1);
        assert!(!m.primed(0.4), "let go");
    }

    /// The reader primed at a loop's start opens a frame early but copies only the frame on
    /// show there: priming and the seam together copy the loop's first frame and the one after
    /// it, as a reader opened at the loop's start would. A loop start inside a frame primes that
    /// frame. A jump that is not primed passes over the early frame too.
    #[test]
    fn a_primed_seam_copies_only_the_frames_it_shows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        for (from, first) in [(0.4, 10), (0.41, 10)] {
            let mut m = Movie::open(&file).unwrap();
            m.frame_at(1.15, 0, &|| {}).unwrap().unwrap();
            m.frame_at(1.19, 0, &|| {}).unwrap();
            let before = m.copied.get();
            m.prime(from);
            assert_eq!(
                m.copied.get() - before,
                1,
                "primed at {from}: one frame copied"
            );
            let f = m.frame_at(from, 1, &|| {}).unwrap().unwrap();
            assert_eq!(number(&f), first, "the seam at {from}");
            assert_eq!(m.spares_taken, 1);
            assert_eq!(
                m.copied.get() - before,
                2,
                "and the one after it, at the seam"
            );
        }
        let mut m = Movie::open(&file).unwrap();
        m.frame_at(0.0, 0, &|| {}).unwrap().unwrap();
        let before = m.copied.get();
        let f = m.frame_at(1.6, 0, &|| {}).unwrap().unwrap();
        assert_eq!(number(&f), 40);
        assert_eq!(
            m.copied.get() - before,
            2,
            "the frame shown and the one after it"
        );
    }

    /// A loop of two frames: going round, the position steps back by a frame or less, which
    /// alone would be held as a clock correction; in a new pass of the plan it is a seam, and
    /// the loop's first frame is shown again. In the same pass the small step back still holds.
    #[test]
    fn a_step_back_into_a_new_pass_is_a_seam_however_small() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        let mut m = Movie::open(&file).unwrap();
        // A loop 0.40 to 0.48 s: frames 10 and 11.
        assert_eq!(number(&m.frame_at(0.40, 0, &|| {}).unwrap().unwrap()), 10);
        assert_eq!(number(&m.frame_at(0.46, 0, &|| {}).unwrap().unwrap()), 11);
        let f = m.frame_at(0.40, 1, &|| {}).unwrap();
        assert_eq!(f.map(|f| number(&f)), Some(10), "the next pass");
        assert_eq!(number(&m.frame_at(0.46, 1, &|| {}).unwrap().unwrap()), 11);
        assert!(
            m.frame_at(0.43, 1, &|| {}).unwrap().is_none(),
            "a small step back in one pass holds"
        );
        // Round again with the loop's start primed, as the decode thread does near a seam.
        for pass in 2..5 {
            m.prime(0.40);
            let f = m.frame_at(0.42, pass, &|| {}).unwrap();
            assert_eq!(f.map(|f| number(&f)), Some(10), "pass {pass}");
            // Primed again for the next seam while this pass plays.
            m.prime(0.40);
            let f = m.frame_at(0.445, pass, &|| {}).unwrap();
            assert_eq!(f.map(|f| number(&f)), Some(11), "pass {pass}");
        }
    }

    /// Priming that failed is not tried again for the same place (the decode thread would
    /// otherwise retry it in a busy loop until the seam); another place is. The platform gives
    /// no reader failure to provoke on a file already open (a deleted file's asset still reads),
    /// so the failure is set as `prime` records it.
    #[test]
    fn a_failed_prime_is_not_retried_for_the_same_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        let mut m = Movie::open(&file).unwrap();
        m.prime_failed = Some(0.4);
        assert!(m.primed(0.4), "the failure is remembered for that place");
        assert!(!m.primed(0.8), "another place is tried");
        m.prime(0.8);
        assert!(m.primed(0.8) && m.spare.is_some(), "primed there");
        assert_eq!(m.prime_failed, None, "a new place forgets the old failure");
    }

    /// A movie with an end trim, paused or loaded to within one refresh of the trim, asked for
    /// with the real display's look-ahead → the frame drawn is the range's last frame, never one
    /// past it. Driven as a display's window draws: the host's picture at each refresh, asked
    /// of the decoder a refresh ahead. A paused picture stands still, so the pause neither
    /// moves the frame nor starts reading again.
    #[test]
    fn a_movie_paused_or_loaded_within_a_refresh_of_its_end_trim_draws_the_ranges_last_frame() {
        use crate::host::Host;
        use crate::host::tests::{Fake, clock, drawn, host, load, send, stage, stages_msg};
        use openlab_core::stage_link::ToStage;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        // File 0.4 to 1.2 s twice (frames 10 to 29 each pass), on a 1 kHz clock; paused 10 ms
        // before the end trim in the last pass, on frame 29.
        let play = ToStage::Play {
            picture: 1,
            at: 0,
            place: (0, 0),
            offset: 0.4,
            action: 0.0,
            plan: vec![openlab_core::PlanPass {
                speed: 1.0,
                from: 0.4,
                length: 0.8,
                plays: 2,
            }],
            into: 0.0,
            fades: openlab_core::PictureFades::NONE,
            paced: false,
            glide: None,
        };
        let pause = ToStage::Pause {
            picture: 1,
            at: 1590,
            offset: 1.19,
            action: 1.59,
        };
        let shown = |m: &mut Movie, h: &mut Host<Fake>, sample: u64| {
            clock(h, sample);
            let c = *drawn(h, 1).first().expect("drawn");
            m.frame_at(
                c.position_after(FRAME_AHEAD),
                c.pass_after(FRAME_AHEAD),
                &|| {},
            )
            .unwrap()
            .map(|f| number(&f))
        };
        let refreshes =
            |from: u64, to: u64| (from * 60 / 1000..to * 60 / 1000).map(|r| r * 1000 / 60);
        let up = |h: &mut Host<Fake>| {
            send(h, stages_msg(vec![stage(1, Some("D"), false)]));
            load(h, 1, 1);
            send(h, play.clone());
        };

        // Paused while it plays.
        let mut h = host(&["D"]);
        up(&mut h);
        let mut m = Movie::open(&file).unwrap();
        let mut on = None;
        for sample in refreshes(0, 1590) {
            on = shown(&mut m, &mut h, sample).or(on);
        }
        assert_eq!(on, Some(29), "the range's last frame as it pauses");
        send(&mut h, pause.clone());
        let restarts = m.restarts;
        for sample in refreshes(1590, 3000) {
            on = shown(&mut m, &mut h, sample).or(on);
        }
        assert_eq!(on, Some(29), "held on the range's last frame while paused");
        assert_eq!(
            m.restarts, restarts,
            "the pause did not start reading again"
        );

        // Loaded there: a stage host started again is sent the load, the first play and the
        // pause, and a fresh decoder draws its first frame.
        let mut h = host(&["D"]);
        up(&mut h);
        send(&mut h, pause);
        let mut m = Movie::open(&file).unwrap();
        let mut seen = Vec::new();
        for sample in refreshes(1600, 3000) {
            seen.extend(shown(&mut m, &mut h, sample));
        }
        assert_eq!(seen, vec![29], "the range's last frame, and only it");

        // Paused in the loop's second pass 5 ms before a frame's start, just after a refresh
        // that asked a refresh ahead and so showed that frame: the pause holds it. In the pass
        // it paused in, the decoder sees no seam, so it neither steps back a frame nor reads
        // again.
        let mut h = host(&["D"]);
        up(&mut h);
        let mut m = Movie::open(&file).unwrap();
        let mut on = None;
        for sample in refreshes(0, 1390).chain([1390]) {
            on = shown(&mut m, &mut h, sample).or(on);
        }
        assert_eq!(on, Some(25), "a refresh ahead of 0.99 s into the file");
        send(
            &mut h,
            ToStage::Pause {
                picture: 1,
                at: 1395,
                offset: 0.995,
                action: 1.395,
            },
        );
        let restarts = m.restarts;
        for sample in refreshes(1400, 2000) {
            on = shown(&mut m, &mut h, sample).or(on);
        }
        assert_eq!(on, Some(25), "the frame shown is held");
        assert_eq!(
            m.restarts, restarts,
            "the pause did not start reading again"
        );
    }

    /// On a real display the frame asked for is the one due a refresh on. In the last pass that
    /// never reaches past the end trim: the frame after the range is not shown for the last
    /// refresh, and with hold at end the range's last frame is the one held.
    #[test]
    fn a_frame_asked_a_refresh_ahead_at_the_plans_end_is_never_past_the_end_trim() {
        use crate::host::CuePicture;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap().to_owned();
        testmedia::make(&[MOVIE_KIND.into(), file.clone(), "50".into(), "25".into()]).unwrap();
        let mut m = Movie::open(&file).unwrap();
        // File 0.4 to 1.2 s once: frames 10 to 29.
        let plan = [openlab_core::PlanPass {
            speed: 1.0,
            from: 0.4,
            length: 0.8,
            plays: 1,
        }];
        let at = |elapsed: f64| {
            let p = openlab_core::plan_point(&plan, elapsed).unwrap();
            CuePicture {
                picture: 1,
                position: p.position,
                left: p.left,
                speed: p.speed,
                next: p.next,
                held: p.ended,
                last: p.last,
                pass: p.pass,
                opacity: 1.0,
                at_refresh: false,
                look: Default::default(),
                geometry: Default::default(),
                guest: false,
            }
        };
        // A redraw each refresh, as a display's window draws: through the plan's end (where a
        // cue without hold at end leaves) and on into the hold.
        let mut seen = Vec::new();
        for refresh in 18..90 {
            let c = at(f64::from(refresh) / 60.0);
            let frame = m
                .frame_at(
                    c.position_after(FRAME_AHEAD),
                    c.pass_after(FRAME_AHEAD),
                    &|| {},
                )
                .unwrap();
            seen.extend(frame.map(|f| number(&f)));
        }
        assert_eq!(seen.iter().max(), Some(&29), "nothing past the range");
        assert_eq!(seen.last(), Some(&29), "held on the range's last frame");
    }
}
