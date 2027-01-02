// SPDX-License-Identifier: GPL-3.0-or-later

//! A voice moved to another time of its action, or of the pass of the loop it is in
//! (`Action::SeekVoice` of a [`SeekOf`]): a seek by time, where a click names a frame of the file.

use openlab_audio::frames_at_rate;
use openlab_core::SeekOf;

use super::super::plan;
use super::replan::here;
use super::*;

/// What a voice plays from the point, and the elapsed time it shows there.
struct Moved {
    table: Vec<Slice>,
    planned: Planned,
    speed: Speed,
    shown: u64,
}

impl Voices {
    /// Moves the voice of run `from` to `position` (master frames) of what `of` counts, as run
    /// `run`, whose action the cue engine counts from there. It goes on in the plan it plays, at
    /// its rate of now. A run whose voice is over ends: there is nothing to move.
    pub(super) fn scrub(
        &mut self,
        cue: CueId,
        (run, from): (RunId, RunId),
        (at, position, of): (SampleTime, u64, SeekOf),
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        let Some(&old) = self.by_run.get(&from) else {
            let ended = Input::ActionEnded { cue, run, at };
            fx.deferred.push((at, ended));
            return;
        };
        let moved = (self.recs.get(&old)).and_then(|r| r.moved_to(at, position, of, env));
        let Some(moved) = moved else {
            // Nothing is made for it yet (its file is still being read): it starts there instead.
            if let Some(r) = self.recs.get_mut(&old) {
                (r.run, r.offset, r.shown, r.file) = (run, position, position, None);
            }
            self.by_run.remove(&from);
            self.by_run.insert(run, old);
            return;
        };
        let to = SeekTo::Plan {
            table: moved.table,
            rate: env.rate.get(),
            offset: position,
            paused: false,
            planned: Some(moved.planned),
            speed: moved.speed,
            line: None,
            hand_over: None,
        };
        self.seek(cue, run, from, at, to, None, env, fx);
        if let Some(r) = (self.by_run.get(&run)).and_then(|id| self.recs.get_mut(id)) {
            r.shown = moved.shown;
        }
    }
}

impl VoiceRec {
    /// What it still plays on sample `at` (frames of its device at a speed; nothing past its end),
    /// and the elapsed time it shows then. `None`: nothing is made for it yet.
    fn rest_now(&self, at: SampleTime, env: &Env<'_>) -> Option<(Option<MovePlan>, u64)> {
        match &self.phase {
            Phase::Playing => {
                let at = at.max(self.start_at);
                let pos = self.position(at).unwrap_or(self.offset);
                let shown = self.shown.saturating_add(pos.saturating_sub(self.offset));
                Some((replan::plan_move(self, at, env), shown))
            }
            Phase::Waiting { prepared, .. } => {
                let plan = match (&self.rest, prepared) {
                    (Some(_), _) => self.rest_at_its_rate(at, env.rate),
                    (None, Some(p)) => Some(MovePlan {
                        table: p.table.clone(),
                        rate: p.scale.local_rate(),
                        offset: self.offset,
                        shown: self.shown,
                        carried_drift: 0,
                        carried_slip: 0,
                        planned: p.planned.clone().or_else(|| self.planned.clone()),
                        edited: false,
                        seam: false,
                        speed: Some(p.speed),
                        line: None,
                        leaves: None,
                    }),
                    (None, None) => return None,
                };
                Some((plan, self.shown))
            }
            Phase::Ended => Some((None, self.shown.saturating_add(self.total.unwrap_or(0)))),
        }
    }

    /// See [`Voices::scrub`].
    fn moved_to(&self, at: SampleTime, to: u64, of: SeekOf, env: &Env<'_>) -> Option<Moved> {
        let (rest, elapsed) = self.rest_now(at, env)?;
        let mut planned = match rest.as_ref().and_then(|p| p.planned.as_deref()) {
            Some(planned) => planned.clone(),
            None => self.planned_now()?.clone(),
        };
        let speed = (self.speed_at(at))
            .or_else(|| rest.as_ref().and_then(|p| p.speed))
            .unwrap_or(Speed::ONE);
        planned.set_speed(speed);
        let top = planned.top(env.rate).filter(|t| !t.is_empty())?;
        // Frames of the rest, as the clock counts them at that speed.
        let heard = |p: &MovePlan, frames: u64| {
            let frames = frames_at_rate(frames, p.rate, env.rate.get());
            match p.speed.map_or(1.0, |s| s.rate()) {
                was if was == speed.rate() => frames,
                was => (frames as f64 * (was / speed.rate())).round() as u64,
            }
        };
        let in_pass = match (&rest, of) {
            (Some(p), SeekOf::Pass) => here(&p.table, &[], false, 0).and_then(|at| {
                let k = top.iter().position(|s| s.index == at.index())?;
                let begins = top.get(k)?.start;
                let into = heard(p, at.file()).saturating_sub(begins);
                let table = plan::in_pass(&top, k, to, at.left());
                let to = to.min(top.get(k)?.frames);
                Some((table, elapsed.saturating_sub(into).saturating_add(to)))
            }),
            _ => None,
        };
        let (table, shown) = in_pass.unwrap_or_else(|| {
            let left = match &rest {
                Some(p) => total_frames(&p.table).map(|left| heard(p, left)),
                None => Some(0),
            };
            (plan::moved(&top, left, elapsed, to), to)
        });
        Some(Moved {
            table,
            planned,
            speed,
            shown,
        })
    }
}
