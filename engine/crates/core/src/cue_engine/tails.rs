// SPDX-License-Identifier: GPL-3.0-or-later

//! Tails: what a cue's effects still sound after its own sound is over (a reverb dying away, a
//! delay's echoes). The cue is not running then: its run has ended on its file's end or its
//! stop, and with it its time, its continue and its part in its group. A tail is kept apart from
//! the runs, by the id of the run it is left of, so that a start plays the cue afresh beside it.
//!
//! A tail is noted when the run ends, because a panic a moment later must silence it whether or
//! not the mixer has spoken yet; the cue shows one only once the mixer says it sounds
//! (`Input::TailBegan`). Nothing waits for the mixer: a tail it never ends is cut after
//! [`TAIL_LIMIT_SECONDS`].

use crate::model::CueId;

use super::level::LevelParam;
use super::run::{Run, Voice};
use super::time::{SampleTime, seconds_to_samples};
use super::transport::PANIC_CURVE;
use super::types::{Action, RunId, StopFade};
use super::{Ctx, CueEngine};

/// The longest a tail lasts: one the mixer has not ended by then is cut. A little over the
/// mixer's own limit (60 s), so that its word comes first unless it was lost.
pub const TAIL_LIMIT_SECONDS: f64 = 65.0;

#[derive(Clone, Copy, Debug)]
pub(super) struct Tail {
    pub cue: CueId,
    /// Left of a preview: silenced as any other, but the cue does not show it.
    pub preview: bool,
    /// The mixer has said that it sounds.
    pub heard: bool,
    /// Fading out, silent on `ends`.
    pub fading: bool,
    /// It is over then, whatever the mixer says.
    pub ends: SampleTime,
    /// The latest sample a command for its voice was sent for.
    pub committed: SampleTime,
}

impl Run {
    /// Whether its effects may still sound once its own sound ends.
    pub fn may_ring(&self) -> bool {
        matches!(self.voice, Voice::Started { .. })
            && self.given.as_ref().is_some_and(|g| g.may_ring)
    }

    /// Whether its main level is at silence on `at`, and stays there. The levels come after the
    /// effects, so nothing of them would be heard.
    pub fn is_silent(&self, at: SampleTime) -> bool {
        match self.levels.get(&LevelParam::Master) {
            Some(level) => level.end() <= at && level.value(at) == 0.0,
            None => (self.given.as_ref())
                .and_then(|g| g.played.get(&LevelParam::Master))
                .is_some_and(|p| p.0 == 0.0),
        }
    }
}

impl CueEngine {
    /// Whether the cue's effects still sound after it ended. The cue may be running again
    /// meanwhile: the tail is that of an earlier run.
    pub fn is_tailing(&self, cue: CueId) -> bool {
        self.own_tailing(cue) || self.awake().is_some_and(|a| a.own_tailing(cue))
    }

    /// [`Self::is_tailing`] of the runs this engine holds itself (the show's, or the auditions').
    pub(super) fn own_tailing(&self, cue: CueId) -> bool {
        (self.tails.values()).any(|t| t.cue == cue && t.heard && !t.preview)
    }

    /// Every cue whose effects still sound after it ended, in id order.
    pub fn tailing(&self) -> impl Iterator<Item = CueId> + '_ {
        let auditions = self.awake().into_iter().flat_map(|a| a.tails.values());
        let cues: std::collections::BTreeSet<CueId> = (self.tails.values().chain(auditions))
            .filter(|t| t.heard && !t.preview)
            .map(|t| t.cue)
            .collect();
        cues.into_iter()
    }

    /// Whether the voice of `run`, which has ended, is let ring: what it still sounds is not to
    /// be silenced as a voice nobody owns.
    pub fn lets_ring(&self, run: RunId) -> bool {
        self.holder(run).tails.contains_key(&run)
    }

    /// When a tail that starts on `at` is over at the latest.
    pub(super) fn tail_limit(&self, at: SampleTime) -> SampleTime {
        at.saturating_add(seconds_to_samples(
            TAIL_LIMIT_SECONDS,
            self.config.sample_rate(),
        ))
    }

    /// Notes the tail of `cue`'s run `run`, whose own sound ends on `at` and whose voice was
    /// last sent a command for `committed`.
    pub(super) fn leave_tail(
        &mut self,
        cue: CueId,
        run: RunId,
        at: SampleTime,
        committed: SampleTime,
    ) -> &mut Tail {
        let tail = Tail {
            cue,
            preview: false,
            heard: false,
            fading: false,
            ends: self.tail_limit(at),
            committed,
        };
        self.tails.entry(run).insert_entry(tail).into_mut()
    }

    /// The mixer: the voice of `run` has played all its own sound and its effects still sound.
    pub(super) fn tail_began(&mut self, cue: CueId, run: RunId, at: SampleTime, cx: &mut Ctx) {
        // The end itself, should its report have been lost; stale otherwise.
        self.action_ended(cue, run, at, cx);
        let before = self.own_tailing(cue);
        if let Some(tail) = self.tails.get_mut(&run)
            && tail.cue == cue
        {
            tail.heard = true;
        }
        self.report_tail(cue, before, at, cx);
    }

    /// The mixer: the tail of `run` is over, or its voice is gone.
    pub(super) fn tail_ended(&mut self, cue: CueId, run: RunId, at: SampleTime, cx: &mut Ctx) {
        self.action_ended(cue, run, at, cx);
        if self.tails.get(&run).is_some_and(|t| t.cue == cue) {
            self.end_tail(run, at, cx);
        }
    }

    /// Silences the tails `of` picks: with a fade to silence on `end` (one that is silent sooner
    /// keeps its own), or at once.
    pub(super) fn silence_tails(
        &mut self,
        of: impl Fn(RunId, &Tail) -> bool,
        end: Option<SampleTime>,
        cx: &mut Ctx,
    ) {
        let picked: Vec<RunId> = (self.tails.iter())
            .filter(|(run, t)| of(**run, t))
            .map(|(run, _)| *run)
            .collect();
        for run in picked {
            let Some(tail) = self.tails.get_mut(&run) else {
                continue;
            };
            if end.is_some_and(|e| tail.fading && tail.ends <= e) {
                continue;
            }
            let at = cx.now.max(tail.committed);
            tail.committed = at;
            if let Some(end) = end.filter(|e| at < *e) {
                let fade = StopFade {
                    frames: end - at,
                    curve: PANIC_CURVE,
                };
                cx.out.push(stop(tail, run, at, Some(fade)));
                tail.ends = end;
                tail.fading = true;
            } else {
                cx.out.push(stop(tail, run, at, None));
                self.end_tail(run, at, cx);
            }
        }
    }

    /// The tails that are over by now: those faded out, and any the mixer should have ended long
    /// ago, which are cut.
    pub(super) fn end_tails(&mut self, cx: &mut Ctx) {
        let due: Vec<(RunId, Tail)> = (self.tails.iter())
            .filter(|(_, t)| t.ends <= cx.horizon)
            .map(|(run, t)| (*run, *t))
            .collect();
        for (run, tail) in due {
            let at = tail.ends.max(cx.now).max(tail.committed);
            if !tail.fading {
                cx.out.push(stop(&tail, run, at, None));
            }
            self.end_tail(run, at, cx);
        }
    }

    pub(super) fn next_tail_end(&self) -> Option<SampleTime> {
        self.tails.values().map(|t| t.ends).min()
    }

    /// Forgets a tail that is over.
    fn end_tail(&mut self, run: RunId, at: SampleTime, cx: &mut Ctx) {
        let Some(cue) = self.tails.get(&run).map(|t| t.cue) else {
            return;
        };
        let before = self.own_tailing(cue);
        self.tails.remove(&run);
        self.report_tail(cue, before, at, cx);
    }

    fn report_tail(&self, cue: CueId, before: bool, at: SampleTime, cx: &mut Ctx) {
        let tailing = self.own_tailing(cue);
        if tailing != before {
            cx.out.push(Action::TailChanged { cue, tailing, at });
        }
    }
}

/// The stop of a tail's voice.
fn stop(tail: &Tail, run: RunId, at: SampleTime, fade: Option<StopFade>) -> Action {
    let cue = tail.cue;
    if tail.preview {
        Action::PreviewStop { cue, run, at, fade }
    } else {
        Action::StopVoice {
            cue,
            run,
            at,
            fade,
            ring: false,
        }
    }
}
