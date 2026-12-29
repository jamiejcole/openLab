// SPDX-License-Identifier: GPL-3.0-or-later

//! A rate set live on a cue that waits: loaded, or in its pre-wait (`CueEngine::live_rate`). A
//! stream is made for one rate, so the cue's is made again at the live one, beside the one it has,
//! which stays until the new one is filled: a start that comes meanwhile has something to go on.
//!
//! **A start waits for neither.** From the top it goes on the stream that is filled, at the rate of
//! that one, and the voice is taken to the live rate as one that plays is (`Voices::set_speed`), a
//! little over [`MOVE_LEAD`] later. Loaded some way in, the two streams begin at different places
//! of the file, so it goes on the new one, silent until that has filled.

use super::*;

/// How many streams fill beside the ones their cues have at once: however many cues are set by one
/// pattern, a start that has no stream yet finds the workers and the streams there may be free.
const BESIDE: usize = 8;

impl Env<'_> {
    /// The speed run `run` of `cue` was set to live, with its cue's pitch switch.
    pub(super) fn live_speed(&self, cue: CueId, run: RunId) -> Option<Speed> {
        let rate = self.engine.live_rate(cue, run)?;
        let own = cue_of(self, cue)?.kind.playback()?;
        Some(Speed::new(rate, own.keep_pitch))
    }
}

impl VoiceRec {
    /// Whether its stream made again is still being read.
    fn fills_again(&self) -> bool {
        self.again.as_ref().is_some_and(|a| {
            let stream = &a.ready.stream.handle;
            !stream.is_primed() && stream.error().is_none()
        })
    }

    /// The stream made for its start, if nothing of it was heard yet.
    fn unheard(&self) -> Option<&Ready> {
        match &self.phase {
            Phase::Waiting {
                prepared: Some(p), ..
            } if self.speed.is_none() && !self.moved && !self.preview => Some(p),
            _ => None,
        }
    }
}

impl Voices {
    /// Each tick: the stream of each cue that waits is made again at the live rate it was set to,
    /// and takes the place of the one the cue has once it is filled. One at a time, no faster than
    /// a cue's seeks: of many rates in a row the last is taken up. One that cannot be made, or
    /// fails, leaves the cue the one it has.
    pub(super) fn follow_live_rates(&mut self, env: &mut Env<'_>) {
        for r in self.recs.values_mut().filter(|r| r.again.is_some()) {
            // An edit of the saved rate has taken over.
            if env.live_speed(r.cue, r.run).is_none() {
                r.again = None;
            }
        }
        let mut off: Vec<(VoiceId, Speed)> = (self.recs.iter())
            .filter(|(_, r)| matches!(r.phase, Phase::Waiting { start: None, .. }))
            .filter_map(|(id, r)| {
                let has = r.unheard()?;
                let live = env.live_speed(r.cue, r.run)?;
                (has.speed != live || r.again.is_some()).then_some((*id, live))
            })
            .collect();
        off.sort_unstable_by_key(|(id, _)| id.0);
        let mut filling = self.recs.values().filter(|r| r.fills_again()).count();
        for (id, live) in off {
            let Some(r) = self.recs.get_mut(&id) else {
                continue;
            };
            if let Some(again) = &r.again {
                let stream = &again.ready.stream.handle;
                if stream.error().is_some() {
                    // Tried again for another rate only.
                    if again.ready.speed == live {
                        continue;
                    }
                    r.again = None;
                } else if stream.is_primed() {
                    r.take_again();
                } else {
                    continue;
                }
            }
            let (cue, from, reads) = (r.cue, r.plan_of(), r.reads());
            if r.unheard().is_none_or(|p| p.speed == live)
                || filling >= BESIDE
                || !self.seek_gate_open(cue, env.now)
            {
                continue;
            }
            self.close_seek_gate(cue, env);
            let quiet = &mut Effects::default();
            let made = self.prepare(cue, from, &reads, env, quiet).ok();
            filling += usize::from(made.is_some());
            if let Some(r) = self.recs.get_mut(&id) {
                r.again = made.map(Box::new);
            }
        }
    }

    /// The start of waiting record `id` is due: which of its streams it goes on, for good.
    pub(super) fn settle_live_rate(&mut self, id: VoiceId, env: &mut Env<'_>) {
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let again = r.again.take();
        let (Some(live), Some(has)) = (env.live_speed(r.cue, r.run), r.unheard()) else {
            return;
        };
        if has.speed == live {
            return;
        }
        let again = again.filter(|a| {
            a.ready.speed == live
                && a.ready.scale.local_rate() == has.scale.local_rate()
                && a.ready.stream.handle.error().is_none()
        });
        let filled = (again.as_ref()).is_some_and(|a| a.ready.stream.handle.is_primed());
        let from_the_top = r.offset == 0 || r.file.is_some();
        if from_the_top && !filled {
            return;
        }
        if again.is_some() {
            r.again = again;
            r.take_again();
        } else {
            self.prepare_again(id, env);
        }
    }

    /// The speed the sound of run `run`, about to start, starts at: its picture's.
    pub(in crate::control) fn start_speed(
        &mut self,
        run: RunId,
        env: &mut Env<'_>,
    ) -> Option<Speed> {
        let id = *self.by_run.get(&run)?;
        self.settle_live_rate(id, env);
        self.recs.get(&id)?.unheard().map(|p| p.speed)
    }
}

impl VoiceRec {
    /// The stream made again takes the place of the one it has.
    fn take_again(&mut self) {
        if let Some(again) = self.again.take()
            && let Phase::Waiting { prepared, .. } = &mut self.phase
        {
            *prepared = Some(again.ready);
            self.shown = again.shown;
        }
    }
}
