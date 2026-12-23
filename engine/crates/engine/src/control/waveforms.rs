// SPDX-License-Identifier: GPL-3.0-or-later

//! `waveform` requests (AUD-14): an Audio cue's file waveform for the inspector. The peaks are
//! read once per file by the engine's one waveform reader ([`super::waveform_reader`]: never on
//! the control thread nor a probe worker), kept per doc within [`CACHE_BYTES`], and every
//! later request, at any zoom, is cut from the kept pyramid at once. A read stuck on a disk that
//! stops answering is given up on by the reader's watchdog: its requests fail with
//! `io`. Everything here is bounded: requests waiting, reads queued (one runs at a time for the
//! engine), the size of a waveform read and of an answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use openlab_audio::{MediaError, Waveform, WaveformError, WaveformPartial};
use openlab_core::protocol::{
    ErrorCode, OkBody, Outcome, RequestId, ResultData, ServerMessage, WaveformChannel, WaveformData,
};
use openlab_core::{CueId, CueKind};

use super::inbox::{ReplyTx, reply};
use super::media::Ready;
use super::waveform_reader::Refused;
use super::{DocCx, fail};

/// Peak memory a doc keeps for waveforms already read; the least recently used go first.
pub const CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Largest waveform read at all, refused before reading: a three-hour stereo file at 48 kHz fits,
/// a long file of many channels does not. With one read at a time this bounds its memory.
pub const MAX_WAVEFORM_BYTES: u64 = 32 * 1024 * 1024;
/// Requests waiting for reads, per doc.
pub const MAX_WAITERS: usize = 64;
/// Most peaks (buckets × channels) in one answer: the bucket count is cut to fit.
pub const MAX_ANSWER_PEAKS: usize = 1 << 20;

/// A request waiting for its file's waveform.
struct Waiter {
    id: RequestId,
    to: ReplyTx,
    cue: CueId,
    start: f64,
    end: f64,
    buckets: u32,
    /// Columns the last partial sent it held: the next must hold more.
    sent: u64,
}

/// A read under way.
struct Reading {
    key: String,
    ticket: u64,
    /// The probe it reads: a re-probe since (the file changed) makes its answer stale.
    ready: Arc<Ready>,
    cancel: Arc<AtomicBool>,
    waiters: Vec<Waiter>,
}

struct Kept {
    key: String,
    ready: Arc<Ready>,
    wave: Arc<Waveform>,
}

/// One doc's waveforms: kept ones (most recently used last) and reads under way.
#[derive(Default)]
pub(super) struct Waveforms {
    kept: Vec<Kept>,
    kept_bytes: usize,
    reading: Vec<Reading>,
}

impl Waveforms {
    /// Requests waiting whose answers go to one of those `to` holds for.
    pub(super) fn waiting_for(&self, to: impl Fn(&ReplyTx) -> bool) -> usize {
        self.reading
            .iter()
            .flat_map(|r| &r.waiters)
            .filter(|w| to(&w.to))
            .count()
    }

    /// Nobody reads `to` any more: its requests go, and a read only it waited for is called off.
    pub(super) fn let_go(&mut self, to: &ReplyTx) {
        self.reading.retain_mut(|r| {
            r.waiters.retain(|w| !w.to.same_channel(to));
            if r.waiters.is_empty() {
                r.cancel.store(true, Ordering::Relaxed);
            }
            !r.waiters.is_empty()
        });
    }

    fn waiting(&self) -> usize {
        self.reading.iter().map(|r| r.waiters.len()).sum()
    }

    /// The kept waveform of `key`, if it is of the probe `ready` (else it is dropped: stale).
    fn kept(&mut self, key: &str, ready: &Arc<Ready>) -> Option<Arc<Waveform>> {
        let i = self.kept.iter().position(|k| k.key == key)?;
        let k = self.kept.remove(i);
        if !Arc::ptr_eq(&k.ready, ready) {
            self.kept_bytes = self.kept_bytes.saturating_sub(k.wave.bytes());
            return None;
        }
        let wave = Arc::clone(&k.wave);
        self.kept.push(k);
        Some(wave)
    }

    fn keep(&mut self, key: String, ready: Arc<Ready>, wave: Arc<Waveform>) {
        let bytes = wave.bytes();
        if bytes > CACHE_BYTES {
            return;
        }
        if let Some(i) = self.kept.iter().position(|k| k.key == key) {
            let old = self.kept.remove(i);
            self.kept_bytes = self.kept_bytes.saturating_sub(old.wave.bytes());
        }
        while self.kept_bytes + bytes > CACHE_BYTES && !self.kept.is_empty() {
            let old = self.kept.remove(0);
            self.kept_bytes = self.kept_bytes.saturating_sub(old.wave.bytes());
        }
        self.kept_bytes += bytes;
        self.kept.push(Kept { key, ready, wave });
    }

    /// An overview of the start of the file read `ticket` is still reading: each request waiting
    /// for it gets the columns of its answer that the read-so-far covers, as a `waveform_partial`,
    /// when that is more than it was last sent. One for a read no longer waited on is dropped,
    /// as is one that does not agree with the probe (the file changed under the read).
    pub(super) fn partial(&mut self, ticket: u64, p: &WaveformPartial) {
        let Some(r) = self.reading.iter_mut().find(|r| r.ticket == ticket) else {
            return;
        };
        let info = &r.ready.probed.info;
        if p.total_frames != info.frames
            || p.wave.sample_rate != info.sample_rate
            || p.wave.channels != info.channels
        {
            return;
        }
        for w in &mut r.waiters {
            answer_partial(w, p);
        }
    }

    /// The reader gave up on read `ticket` (stuck, or no more reads are started): its requests
    /// fail with `io`.
    pub(super) fn give_up(&mut self, ticket: u64) {
        if let Some(i) = self.reading.iter().position(|r| r.ticket == ticket) {
            let r = self.reading.remove(i);
            r.cancel.store(true, Ordering::Relaxed);
            for w in r.waiters {
                fail(
                    &w.to,
                    w.id,
                    ErrorCode::Io,
                    "the file could not be read in time (the disk does not answer)",
                );
            }
        }
    }

    /// The doc's files are probed afresh (the show moved folder): what the reads under way
    /// read may be stale, so their requests fail now (`io`, ask again) and the reader drops
    /// them ([`super::waveform_reader::WaveformReader::forget`]).
    pub(super) fn reset(&mut self) {
        for r in std::mem::take(&mut self.reading) {
            r.cancel.store(true, Ordering::Relaxed);
            for w in r.waiters {
                fail(
                    &w.to,
                    w.id,
                    ErrorCode::Io,
                    "the workspace's media were read afresh; ask again",
                );
            }
        }
    }

    /// The reader's waveform: answers its requests and keeps it. A stale ticket is dropped.
    pub(super) fn answer(&mut self, ticket: u64, result: Result<Arc<Waveform>, WaveformError>) {
        let Some(i) = self.reading.iter().position(|r| r.ticket == ticket) else {
            return;
        };
        let r = self.reading.remove(i);
        match result {
            Ok(wave) => {
                for w in &r.waiters {
                    answer(w, &wave);
                }
                self.keep(r.key, r.ready, wave);
            }
            Err(e) => {
                let code = match &e {
                    WaveformError::Media(MediaError::Io(_) | MediaError::Worker) => ErrorCode::Io,
                    _ => ErrorCode::Unsupported,
                };
                for w in r.waiters {
                    fail(&w.to, w.id, code, format!("no waveform: {e}"));
                }
            }
        }
    }
}

/// Bytes a waveform of `info` takes (all levels: about twice level 0).
fn waveform_bytes(info: &openlab_audio::MediaInfo) -> u64 {
    info.frames
        .div_ceil(openlab_audio::BASE_FRAMES)
        .saturating_mul(u64::from(info.channels))
        .saturating_mul(std::mem::size_of::<openlab_audio::Peak>() as u64)
        .saturating_mul(2)
}

/// Cuts `w`'s answer from `wave`.
fn answer(w: &Waiter, wave: &Waveform) {
    let rate = f64::from(wave.sample_rate.max(1));
    let duration = wave.frames as f64 / rate;
    let start = w.start.min(duration);
    let end = w.end.min(duration);
    // Seconds to frames: both are finite and within the file here, so the casts cannot wrap.
    let a = (start * rate).floor() as u64;
    let b = (end * rate).ceil() as u64;
    let channels = usize::from(wave.channels).max(1);
    let buckets = (w.buckets as usize).min(MAX_ANSWER_PEAKS / channels).max(1);
    let channels = (0..usize::from(wave.channels))
        .map(|c| {
            let peaks = wave.range(c, a, b, buckets);
            WaveformChannel {
                min: peaks.iter().map(|p| p.min).collect(),
                max: peaks.iter().map(|p| p.max).collect(),
            }
        })
        .collect();
    reply(
        &w.to,
        ServerMessage::Result {
            id: w.id,
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Waveform(Box::new(WaveformData {
                    cue: w.cue,
                    duration,
                    start,
                    end,
                    channels,
                }))),
            }),
        },
    );
}

/// Sends `w` the columns of its answer that `p` covers, if that is more than it has had.
fn answer_partial(w: &mut Waiter, p: &WaveformPartial) {
    let wave = &p.wave;
    let rate = f64::from(wave.sample_rate.max(1));
    let total = p.total_frames;
    let duration = total as f64 / rate;
    let start = w.start.min(duration);
    let end = w.end.min(duration);
    // Seconds to frames: both are finite and within the file here, so the casts cannot wrap.
    let a = (start * rate).floor() as u64;
    let b = ((end * rate).ceil() as u64).min(total);
    if b <= a || wave.frames <= a {
        return;
    }
    let span = b - a;
    let channels = usize::from(wave.channels).max(1);
    let wanted = (w.buckets as usize).min(MAX_ANSWER_PEAKS / channels).max(1);
    // The columns the final answer will have: no more than the frames in the range.
    let columns = u64::try_from(wanted).unwrap_or(u64::MAX).min(span);
    // Whole columns the read-so-far covers.
    let covered = wave.frames.min(b) - a;
    let have = u64::try_from(u128::from(columns) * u128::from(covered) / u128::from(span))
        .unwrap_or(0)
        .min(columns);
    if have == 0 || have <= w.sent {
        return;
    }
    let upto =
        a + u64::try_from(u128::from(span) * u128::from(have) / u128::from(columns)).unwrap_or(0);
    let cols = usize::try_from(have).unwrap_or(0);
    let peaks: Vec<WaveformChannel> = (0..usize::from(wave.channels))
        .map(|c| {
            let peaks = wave.range(c, a, upto, cols);
            WaveformChannel {
                min: peaks.iter().map(|p| p.min).collect(),
                max: peaks.iter().map(|p| p.max).collect(),
            }
        })
        .collect();
    // A read that did not give every column asked (a bug, not a file) sends nothing.
    if peaks.iter().any(|c| c.min.len() != cols) {
        return;
    }
    w.sent = have;
    reply(
        &w.to,
        ServerMessage::WaveformPartial {
            id: w.id,
            cue: w.cue,
            duration,
            start,
            end,
            buckets: u32::try_from(columns).unwrap_or(u32::MAX),
            channels: peaks,
        },
    );
}

impl DocCx<'_> {
    /// A `waveform` request: answered at once from a kept waveform, else when a worker has
    /// read the file. The cue must be an Audio cue whose file is playable, or a Video cue whose
    /// movie has sound (the waveform is then of the audio track it plays, over the movie's
    /// length).
    pub(super) fn waveform(
        &mut self,
        id: RequestId,
        cue: CueId,
        (start, end, buckets): (f64, f64, u32),
        to: &ReplyTx,
    ) {
        // (the file, and for a Video cue the audio track of its movie it plays)
        let (key, track) = match self.doc.model.ws().find_cue(cue).map(|c| &c.kind) {
            None => return fail(to, id, ErrorCode::NotFound, "no such cue"),
            Some(CueKind::Audio { media: Some(m), .. }) => (m.as_str().to_owned(), None),
            Some(CueKind::Video {
                media: Some(m),
                sound,
                ..
            }) => (m.as_str().to_owned(), Some(sound.audio_track)),
            Some(CueKind::Audio { media: None, .. } | CueKind::Video { media: None, .. }) => {
                return fail(to, id, ErrorCode::NotFound, "the cue has no file");
            }
            Some(_) => return fail(to, id, ErrorCode::BadRequest, "not an Audio cue"),
        };
        let source = |media: &super::media::MediaCatalog| match track {
            // Its preload when it has one: no disk read at all.
            None => media.media(&key),
            Some(track) => media.sound(&key, track),
        };
        let Some(ready) = source(&self.doc.media).map(|(ready, _)| ready) else {
            return fail(
                to,
                id,
                ErrorCode::Unsupported,
                "the file is not playable, or not read yet",
            );
        };
        let waiter = Waiter {
            id,
            to: to.clone(),
            cue,
            start,
            end,
            buckets,
            sent: 0,
        };
        let waves = &mut self.doc.waveforms;
        if let Some(wave) = waves.kept(&key, &ready) {
            return answer(&waiter, &wave);
        }
        if waves.waiting() >= MAX_WAITERS {
            return fail(
                to,
                id,
                ErrorCode::CommandRefused,
                "too many waveform requests are waiting",
            );
        }
        if let Some(r) = waves
            .reading
            .iter_mut()
            .find(|r| r.key == key && Arc::ptr_eq(&r.ready, &ready))
        {
            r.waiters.push(waiter);
            return;
        }
        if waveform_bytes(&ready.probed.info) > MAX_WAVEFORM_BYTES {
            return fail(
                to,
                id,
                ErrorCode::Unsupported,
                "the file is too long to draw",
            );
        }
        let Some((ready, media)) = source(&self.doc.media) else {
            return fail(to, id, ErrorCode::Unsupported, "the file is not playable");
        };
        let submitted = self.eng.waveform_reader.submit(
            self.doc.id,
            ready.path.clone(),
            media,
            ready.probed.info,
        );
        let (ticket, cancel) = match submitted {
            Ok(t) => t,
            Err(Refused::Busy) => {
                return fail(
                    to,
                    id,
                    ErrorCode::CommandRefused,
                    "too many waveforms are waiting to be read",
                );
            }
            Err(Refused::Stuck) => {
                return fail(
                    to,
                    id,
                    ErrorCode::Io,
                    "waveform reads have stopped: a disk did not answer. Restart openLab to read them again",
                );
            }
        };
        self.doc.waveforms.reading.push(Reading {
            key,
            ticket,
            ready,
            cancel,
            waiters: vec![waiter],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlab_audio::{Level, Peak};

    /// A one-level waveform of `buckets` level-0 buckets (4 bytes each).
    fn wave(buckets: usize) -> Arc<Waveform> {
        Arc::new(Waveform {
            sample_rate: 48_000,
            frames: buckets as u64 * openlab_audio::BASE_FRAMES,
            channels: 1,
            levels: vec![Level {
                frames_per_bucket: openlab_audio::BASE_FRAMES,
                channels: vec![vec![Peak::default(); buckets]],
            }],
        })
    }

    fn ready() -> Arc<Ready> {
        ready_of(0)
    }

    fn ready_of(frames: u64) -> Arc<Ready> {
        Arc::new(Ready {
            path: "/a.wav".into(),
            probed: openlab_audio::Probed {
                codec: None,
                info: openlab_audio::MediaInfo {
                    channels: 1,
                    sample_rate: 48_000,
                    frames,
                    duration: std::time::Duration::ZERO,
                },
                warnings: Vec::new(),
                seeking: openlab_audio::Seeking::Direct,
            },
        })
    }

    /// A partial reaches a waiting request only when it holds more columns than the last one it
    /// had and agrees with the probe; one for a read that is gone (reset, answered) is dropped.
    #[test]
    fn partials_only_grow_and_never_outlive_their_read() {
        let total = 100 * openlab_audio::BASE_FRAMES;
        let r = ready_of(total);
        let mut w = Waveforms::default();
        let (to, mut rx) = super::super::inbox::reply_channel();
        w.reading.push(Reading {
            key: "k".into(),
            ticket: 7,
            ready: Arc::clone(&r),
            cancel: Arc::new(AtomicBool::new(false)),
            waiters: vec![Waiter {
                id: RequestId(1),
                to,
                cue: CueId(uuid::Uuid::from_u128(1)),
                start: 0.0,
                end: 1e9,
                buckets: 10,
                sent: 0,
            }],
        });
        let partial = |buckets: usize| {
            let mut p = WaveformPartial {
                wave: (*wave(buckets)).clone(),
                total_frames: total,
            };
            p.wave.frames = buckets as u64 * openlab_audio::BASE_FRAMES;
            p
        };
        let columns = |m: ServerMessage| match m {
            ServerMessage::WaveformPartial {
                buckets, channels, ..
            } => (buckets, channels[0].max.len()),
            other => panic!("{other:?}"),
        };
        // 30 of 100 buckets read: 3 of the 10 columns.
        w.partial(7, &partial(30));
        assert_eq!(columns(rx.try_recv().unwrap()), (10, 3));
        // Not more columns, a read nobody waits for, a file that is not the one probed: nothing.
        w.partial(7, &partial(30));
        w.partial(7, &partial(39));
        w.partial(8, &partial(90));
        let mut other = partial(90);
        other.total_frames = total + 1;
        w.partial(7, &other);
        assert!(rx.try_recv().is_err());
        w.partial(7, &partial(90));
        assert_eq!(columns(rx.try_recv().unwrap()), (10, 9));
        // The doc's files probed afresh: the read is gone, and so are its overviews.
        w.reset();
        let _ = rx.try_recv();
        w.partial(7, &partial(95));
        assert!(rx.try_recv().is_err());
    }

    /// The kept waveforms stay within [`CACHE_BYTES`], the least recently used going first,
    /// and one of an earlier probe of the file is never served.
    #[test]
    fn kept_waveforms_are_bounded_and_follow_the_probe() {
        let mut w = Waveforms::default();
        let r = ready();
        // 16 MiB each; one allocation shared by every key.
        let big = wave(4 * 1024 * 1024);
        let per = big.bytes();
        let fit = CACHE_BYTES / per;
        for n in 0..=fit {
            w.keep(format!("k{n}"), Arc::clone(&r), Arc::clone(&big));
        }
        assert!(w.kept_bytes <= CACHE_BYTES);
        assert_eq!(w.kept.len(), fit);
        assert!(w.kept("k0", &r).is_none(), "the oldest went first");
        assert!(w.kept(&format!("k{fit}"), &r).is_some());
        // A new probe of the file: the old waveform is stale and dropped.
        assert!(w.kept("k1", &ready()).is_none());
        assert!(w.kept("k1", &r).is_none());
        assert_eq!(
            w.kept_bytes,
            w.kept.iter().map(|k| k.wave.bytes()).sum::<usize>()
        );
    }
}
