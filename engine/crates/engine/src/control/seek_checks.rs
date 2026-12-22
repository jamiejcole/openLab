// SPDX-License-Identifier: GPL-3.0-or-later

//! Seeks of Video cues whose sound has started. A movie can be written over in its place while
//! it plays, and a stream opened there then would play what its picture does not. A seek opens
//! one, so it first has the file looked at on the opener pool (at once, unless somebody wrote
//! to it) and nothing moves until the answer: the cue plays on, or stays paused or held at its
//! end, and picture and sound then move together. One whose file no longer holds its movie, or
//! that does not answer in time, is refused with a notice and has moved nothing.

use openlab_audio::FileCheck;
use openlab_core::protocol::TransportAction;
use openlab_core::{CueId, SampleTime, seconds_to_samples};

use super::DocCx;
use super::voices::{Effects, seek_refused};

/// How long a seek waits for the look at its file before it is refused, in seconds: later than
/// that a jump would come as a surprise.
pub const SEEK_CHECK_LIMIT: f64 = 1.0;

/// Seeks asked for together, which move on one sample.
pub(super) struct HeldSeeks {
    seeks: Vec<HeldSeek>,
    since: SampleTime,
}

struct HeldSeek {
    cue: CueId,
    /// Seconds into its file.
    position: f64,
    /// The picture it is to move and the look at its file; none for a cue that needs none.
    check: Option<(u64, FileCheck)>,
}

impl DocCx<'_> {
    /// Whether a seek of `cue` waits for a look at its file.
    pub(super) fn checks_seek(&self, cue: CueId) -> bool {
        self.held_track(cue).is_some()
    }

    /// Carries out `seeks` (cue, seconds into its file) together once the files are found to
    /// hold what their cues play. A seek of a cue that still waits takes the earlier one's
    /// place, and its answer.
    pub(super) fn hold_seeks(&mut self, seeks: Vec<(CueId, f64)>, now: SampleTime) {
        let mut held = Vec::new();
        for (cue, position) in seeks {
            let mut before = None;
            for earlier in &mut self.doc.held_seeks {
                if let Some(at) = earlier.seeks.iter().position(|s| s.cue == cue) {
                    before = earlier.seeks.remove(at).check;
                }
            }
            let check = self.held_track(cue).and_then(|(picture, track)| {
                let begun = before.filter(|(id, _)| *id == picture);
                // Without an opener the stream itself fails, and is told.
                begun.or_else(|| Some((picture, self.eng.streamer.check(track).ok()?)))
            });
            held.retain(|s: &HeldSeek| s.cue != cue);
            held.push(HeldSeek {
                cue,
                position,
                check,
            });
        }
        self.doc.held_seeks.push(HeldSeeks {
            seeks: held,
            since: now,
        });
        self.doc.held_seeks.retain(|h| !h.seeks.is_empty());
    }

    /// Carries out, or refuses, the held seeks whose files have been looked at (each tick).
    pub(super) fn follow_held_seeks(&mut self, now: SampleTime) {
        if self.doc.held_seeks.is_empty() {
            return;
        }
        let limit = seconds_to_samples(SEEK_CHECK_LIMIT, self.eng.rate);
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.doc.held_seeks)
            .into_iter()
            .partition(|h| {
                now >= h.since.saturating_add(limit)
                    || (h.seeks.iter())
                        .all(|s| s.check.as_ref().is_none_or(|(_, c)| c.answer().is_some()))
            });
        self.doc.held_seeks = wait;
        for seek in due.into_iter().flat_map(|h| h.seeks) {
            let (cue, position) = (seek.cue, seek.position);
            if let Some((picture, check)) = seek.check {
                // Stopped, or started afresh, meanwhile: the seek was of the run before.
                if (self.held_track(cue)).is_none_or(|(id, _)| id != picture) {
                    continue;
                }
                let why = match check.answer() {
                    Some(Ok(())) => None,
                    Some(Err(_)) => Some("its file was changed or can no longer be read"),
                    None => Some("its file could not be read in time"),
                };
                if let Some(why) = why {
                    self.refuse_seek(cue, picture, why, now);
                    continue;
                }
            }
            self.transport_one(TransportAction::Seek { cue, position }, now, false);
        }
    }

    /// Tells the operator that `cue` was not moved, once for its picture.
    fn refuse_seek(&mut self, cue: CueId, picture: u64, why: &str, now: SampleTime) {
        if !self.first_refused_seek(picture) {
            return;
        }
        let message = seek_refused(self.doc.model.ws(), cue, why);
        let mut fx = Effects::default();
        fx.warnings.push(message.clone());
        fx.notices.push(("seek_refused", message, Some(cue)));
        self.follow(fx, now);
    }
}
