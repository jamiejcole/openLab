// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop is heard before its turn: what sounds is hushed in the mixers
//! ([`CommandKind::HushVoice`]), and nothing else changes.

use std::collections::HashSet;

use openlab_core::protocol::RequestId;

use super::*;

/// The cues a stop of some reaches, with what is in them: their previews, or all but those.
#[derive(Debug, Default)]
pub struct Cover {
    pub cues: HashSet<CueId>,
    pub every: bool,
    pub previews: bool,
}

impl Cover {
    pub fn holds(&self, cue: CueId, run: RunId) -> bool {
        // A preview is no part of the show's cue.
        (run.0 >= openlab_core::PREVIEW_RUN_BASE) == self.previews
            && (self.every || self.cues.contains(&cue))
    }
}

/// How long the starts of a [`Cover`]'s cues are not heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// The cue engine has handed out this stop of its own ([`Voices::covers_over`]).
    Stop(u64),
    /// This message in the control loop's line has had its turn.
    Message(u64),
    /// The OSC listener has sent on, or dropped, what waited there.
    Osc(RequestId),
}

/// How a stop sounds.
#[derive(Clone, Copy, Debug)]
pub enum Hush {
    /// At once, effects ringing on (Stop All).
    Ring,
    /// Over a panic's fade.
    Fade(Fade),
    Cut,
}

/// What was hushed of a voice in its mixer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Hushed {
    #[default]
    No,
    /// All but its effects.
    Rings,
    /// It is fading out.
    Falls,
    Gone,
}

impl Voices {
    /// Hushes every voice in a mixer that `covers` names as `how` says. A run of them that has started,
    /// one of `pictures` (runs whose picture has) among them, is not heard through a voice it gets later
    /// either (its start was held, or it is moved): until [`Self::hush_over`].
    pub fn hush(
        &mut self,
        how: Hush,
        pictures: &[RunId],
        covers: impl Fn(CueId, RunId) -> bool,
        (now, floor): (SampleTime, Option<SampleTime>),
        is_timecode: impl Fn(CueId) -> bool,
    ) -> Vec<(SampleTime, CommandKind)> {
        self.hushed.extend(pictures);
        let started = (self.recs.values()).filter(|r| {
            covers(r.cue, r.run)
                && match r.phase {
                    Phase::Waiting { start, .. } => start.is_some(),
                    Phase::Playing | Phase::Ended => true,
                }
        });
        self.hushed.extend(started.map(|r| r.run));
        let playing = (self.recs.iter_mut())
            .filter(|(_, r)| matches!(r.phase, Phase::Playing) && covers(r.cue, r.run))
            .map(|(id, r)| (*id, r.cue, false, &mut r.hushed));
        let ringing = (self.rings.iter_mut())
            .filter(|(_, r)| covers(r.cue, r.run))
            .map(|(id, r)| (*id, r.cue, true, &mut r.hushed));
        let mut sent = Vec::new();
        for (voice, cue, rings, hushed) in playing.chain(ringing) {
            let to = match (how, *hushed) {
                (Hush::Ring, Hushed::No) if rings => continue,
                (Hush::Ring, Hushed::No) => Hushed::Rings,
                // What a panic is fading out does not ring.
                (Hush::Ring, Hushed::Falls) => Hushed::Gone,
                (Hush::Fade(_), Hushed::No | Hushed::Rings) => Hushed::Falls,
                (Hush::Cut, Hushed::No | Hushed::Rings | Hushed::Falls) => Hushed::Gone,
                _ => continue,
            };
            *hushed = to;
            let fade = match how {
                // A fade would send damaged timecode.
                Hush::Fade(fade) if !is_timecode(cue) => fade,
                _ => Fade::NONE,
            };
            let ring = to == Hushed::Rings;
            sent.push((voice, CommandKind::HushVoice { voice, fade, ring }));
        }
        sent.sort_by_key(|(voice, _)| voice.0);
        (sent.into_iter())
            .map(|(voice, command)| (self.stop_date(voice, now, floor), command))
            .collect()
    }

    /// The stop has had its turn: what starts from now on is heard.
    pub fn hush_over(&mut self) {
        self.hushed.clear();
    }

    /// Whether all that starts from now on is not heard: a stop of the whole show waits in the cue engine,
    /// and what it still tells of was asked for before.
    pub fn hush_starts(&mut self, hushed: bool) {
        self.starts_hushed = hushed;
    }

    /// What starts of the cues of `cover` is not heard `until` then.
    pub fn hush_starts_of(&mut self, until: Until, cover: Arc<Cover>) {
        self.starts_covered.push_back((until, cover));
    }

    /// The covers `until` then end.
    pub fn cover_ends(&mut self, until: Until) {
        self.starts_covered.retain(|(u, _)| *u != until);
    }

    /// The cue engine has handed out its stops up to `done`. Whether any cover is left.
    pub fn covers_over(&mut self, done: u64) -> bool {
        let over = |until: &Until| matches!(until, Until::Stop(n) if *n <= done);
        self.starts_covered.retain(|(until, _)| !over(until));
        !self.starts_covered.is_empty()
    }

    pub fn is_hushed(&self, cue: CueId, run: RunId) -> bool {
        let covered = || self.starts_covered.iter().any(|(_, c)| c.holds(cue, run));
        self.starts_hushed || self.hushed.contains(&run) || covered()
    }

    #[cfg(feature = "test-support")]
    pub fn hushes_starts(&self) -> bool {
        self.starts_hushed || !self.starts_covered.is_empty() || !self.hushed.is_empty()
    }

    /// The cues and runs whose voice was hushed and is not over.
    pub fn hushed(&self) -> Vec<(CueId, RunId)> {
        let hushed = |r: &&VoiceRec| r.hushed != Hushed::No && matches!(r.phase, Phase::Playing);
        (self.recs.values().filter(hushed))
            .map(|r| (r.cue, r.run))
            .collect()
    }

    /// A run that goes on under another id is as hushed as it was.
    pub fn follow_hush(&mut self, action: &Action) {
        if self.hushed.is_empty() {
            return;
        }
        if let Action::SeekVoice { run, from, .. }
        | Action::RelocateVoice { run, from, .. }
        | Action::ResumeVoice {
            run, paused: from, ..
        } = action
            && self.hushed.contains(from)
        {
            self.hushed.insert(*run);
        }
    }
}
