// SPDX-License-Identifier: GPL-3.0-or-later

//! The rate of a playing cue moved by a Fade cue (AUD-13). A voice's table and its stream are
//! made for one rate, so the voice is replaced in step, as an edit to its cue's slices replaces
//! it (`Input::PlanEdited`, then `Action::RelocateVoice`): by one that *glides*, its stream
//! going along the same table at the rate the fade has from moment to moment
//! (`DiskStreamer::prepare_gliding`), and once the fade is over by a plain one at the rate it
//! ended on. The fade begins as the gliding voice takes over ([`MOVE_LEAD`] after its cue), so
//! the speed never steps.
//!
//! **Units.** A gliding voice's table is in frames of the file at its device's rate (its speed
//! is 1) and its line says which of them plays when. The mixer's voice and its stream count
//! only the frames played: to the mixer it is one slice, played once, with no loops or fades.
//! What it would do with them is done here (a devamp, an edited end) or by the stream (the
//! built-in fades).

use openlab_core::RateLine;

use super::*;

/// The rate a Fade cue moves a run to, on the master clock: it holds for whatever voice plays
/// the run, and for a Video cue's picture.
#[derive(Clone, Debug)]
pub(in crate::control) struct Wish {
    pub from: f64,
    pub to: f64,
    pub start: SampleTime,
    pub frames: u64,
    pub curve: RampCurve,
}

/// Rates this close are one: the f32 of a ramp against the f64 of a cue.
const SAME: f64 = 1e-5;

impl Wish {
    pub fn rate(&self, at: SampleTime) -> f64 {
        let pos = at.saturating_sub(self.start);
        self.curve.value(self.from, self.to, pos, self.frames)
    }

    fn over(&self, at: SampleTime) -> bool {
        at >= self.start.saturating_add(self.frames)
    }

    /// What is left of it on sample `at`, for a run held since at rate `held`: the rate it has
    /// then and the frames it still moves. `None` if the run is there already.
    pub fn left(&self, at: SampleTime, held: f64) -> Option<(f64, u64)> {
        let rate = self.rate(at);
        let frames = self.start.saturating_add(self.frames).saturating_sub(at);
        let close = if frames == 0 { SAME } else { 0.001 };
        ((held - rate).abs() > close * rate).then_some((rate, frames))
    }

    /// The rate of a voice that starts on `at`, along its own clock.
    fn line(&self, at: SampleTime, master: NonZeroU32) -> RateLine {
        let left = self.start.saturating_add(self.frames).saturating_sub(at);
        RateLine::ramp(left as f64 / f64::from(master.get()), |share| {
            self.rate(at.saturating_add((left as f64 * share).round() as u64))
        })
    }
}

/// `table` of a file played at rate `from` as it is at rate `to`, the file being `total` frames
/// long there.
pub(in crate::control) fn respeed(table: &[Slice], from: f64, to: f64, total: u64) -> Vec<Slice> {
    let at = |frame: u64| ((frame as f64 * (from / to)).round() as u64).min(total);
    let entry = |s: &Slice| {
        let end = at(s.start.saturating_add(s.frames)).max(1);
        let start = at(s.start).min(end - 1);
        let frames = end - start;
        Slice {
            start,
            frames,
            ..*s
        }
    };
    table.iter().map(entry).collect()
}

/// The frames a voice has played when it has reached frame `table` of its table: the same, or
/// the first past it along its `line`. Both at its device's rate `local`.
pub(super) fn clock(line: Option<&RateLine>, table: u64, local: u32) -> u64 {
    match line {
        None => table,
        Some(l) => {
            let rate = f64::from(local.max(1));
            (l.clock_at(table as f64 / rate) * rate - 1e-6).ceil() as u64
        }
    }
}

/// The frame of its table a voice has reached after `played` frames.
pub(super) fn reached(line: Option<&RateLine>, played: u64, local: u32) -> u64 {
    match line {
        None => played,
        Some(l) => {
            let rate = f64::from(local.max(1));
            (l.plan_at(played as f64 / rate) * rate).round() as u64
        }
    }
}

impl Fades {
    /// These fades of a run at `from` for one at `to`: they lie on the file.
    fn respeed(&self, from: Speed, to: Speed) -> Self {
        let f = |frames: u64| to.played_frame(from.file_frame(frames));
        let fade = |x: Fade| Fade::new(f(x.frames), x.curve);
        Fades {
            fade_in: fade(self.fade_in),
            fade_out: fade(self.fade_out),
            envelope: FadeEnvelope {
                in_before: f(self.envelope.in_before),
                out_after: f(self.envelope.out_after),
                ..self.envelope
            },
            in_from: f(self.in_from),
        }
    }
}

/// `fades` of a run at `from`, if known, for one at `to`.
pub(super) fn fades_at(
    fades: Option<Box<Fades>>,
    from: Option<Speed>,
    to: Option<Speed>,
) -> Option<Box<Fades>> {
    match (fades, from, to) {
        (Some(f), Some(from), Some(to)) if from != to => Some(Box::new(f.respeed(from, to))),
        (fades, ..) => fades,
    }
}

impl MovePlan {
    /// This plan, of what voice `o` still has to play from sample `swap`, as the voice that
    /// takes over there plays it: at the rate a Fade cue has the run at by then, gliding while
    /// that still moves. `scale`: of the device it plays on.
    pub(super) fn at_its_rate(mut self, o: &VoiceRec, swap: SampleTime, scale: Scale) -> Self {
        let local = scale.local_rate();
        let before = o.speed.unwrap_or(Speed::ONE);
        let (speed, line) = match (&o.wish, NonZeroU32::new(scale.master_rate())) {
            (Some(w), Some(master)) => {
                let keep = before.preserve_pitch();
                if w.over(swap) {
                    (Speed::new(w.to, keep), None)
                } else {
                    (Speed::new(1.0, keep), Some(w.line(swap, master)))
                }
            }
            // A Video cue's sound, gliding as its picture does: on from where it is.
            _ => {
                let at = o.played_by(swap) as f64 / f64::from(local.max(1));
                (before, o.line.as_ref().map(|l| l.from(at)))
            }
        };
        if o.wish.is_some() && (speed != before || line.is_some() || o.line.is_some()) {
            self.edited = true;
            let info = (o.source.as_ref()).map(|s| s.probe.probed.info);
            let total = info.map_or(u64::MAX, |i| i.frames_at_speed(local, speed));
            let (from, to) = (before.rate(), speed.rate());
            self.table = respeed(&self.table, from, to, total);
            if let Some(p) = self.planned.as_mut() {
                p.set_speed(speed);
            }
            let scaled = |left: u64| (left as f64 * (from / to)).round() as u64;
            let leaves = match o.phase {
                Phase::Waiting { .. } => o.leaves,
                _ => o.leaves_after(swap),
            };
            self.leaves = leaves.map(scaled);
        }
        self.speed = Some(speed);
        self.line = line.map(Arc::new);
        self
    }
}

impl VoiceRec {
    /// The frames of its device its sound has played once its position is `played` master
    /// frames past its start: its device's drift and its slips on, its underruns back.
    pub(super) fn heard(&self, played: u64) -> u64 {
        let heard = i128::from(played) + i128::from(self.drift) - i128::from(self.late)
            + i128::from(self.slipped);
        self.scale
            .local(u64::try_from(heard.max(0)).unwrap_or(u64::MAX))
    }

    /// [`Self::heard`] on sample `at`.
    fn played_by(&self, at: SampleTime) -> u64 {
        let pos = self.position(at.max(self.start_at)).unwrap_or(self.offset);
        self.heard(pos.saturating_sub(self.offset))
    }

    /// Master frames from its playing frame `a` of its table to its playing frame `b`.
    pub(super) fn between(&self, a: u64, b: u64) -> u64 {
        let local = self.scale.local_rate();
        let master = |t| (self.scale).master(clock(self.line.as_deref(), t, local));
        master(b).saturating_sub(master(a))
    }

    /// Frames of its table from sample `at` to where a devamp already answered leaves its loop,
    /// if that is still ahead.
    fn leaves_after(&self, at: SampleTime) -> Option<u64> {
        let point = reached(
            self.line.as_deref(),
            self.played_by(at),
            self.scale.local_rate(),
        );
        let cut = self.cuts.iter().find(|&&c| c > point)?;
        Some(cut - point)
    }

    /// The speed its file plays at on sample `at`, a moving rate held as it is then.
    pub(super) fn speed_at(&self, at: SampleTime) -> Option<Speed> {
        let speed = self.speed_now();
        match &self.wish {
            Some(w) => {
                let keep = speed.is_some_and(|s| s.preserve_pitch());
                Some(Speed::new(w.rate(at), keep))
            }
            None => speed,
        }
    }

    /// Paused (frozen, or waiting for its resume to start).
    fn is_held(&self) -> bool {
        match self.phase {
            Phase::Playing => self.paused_at.is_some(),
            Phase::Waiting { paused, .. } => paused,
            Phase::Ended => false,
        }
    }

    /// Whether, paused, its rate has been moved to its end by a Fade cue and it would go on at
    /// another: it can be made ready for the resume.
    fn held_off_its_rate(&self, at: SampleTime) -> bool {
        self.wish.as_ref().is_some_and(|w| {
            let speed = self.speed.map_or(1.0, |s| s.rate());
            w.over(at) && (self.line.is_some() || (speed - w.to).abs() > SAME * w.to)
        })
    }

    /// Whether, resumed on sample `at`, it has to be planned again to play as a Fade cue has its
    /// rate from there on: the fade is over and it plays another rate, or the fade still moves
    /// it (or is about to, sooner than a playing voice could follow, `lead`) and it does not
    /// glide as the fade does then.
    pub(super) fn resumes_off_its_rate(&self, at: SampleTime, lead: u64) -> bool {
        let Some(w) = &self.wish else { return false };
        if w.over(at) {
            return self.held_off_its_rate(at);
        }
        let Some(line) = self
            .line
            .as_ref()
            .filter(|_| !matches!(self.phase, Phase::Waiting { .. }))
        else {
            return at.saturating_add(lead) >= w.start;
        };
        let t = self.played_by(at) as f64 / f64::from(self.scale.local_rate().max(1));
        (line.rate_at(t) - w.rate(at)).abs() > 0.001 * w.rate(at)
    }

    /// The plan of this move, paused with no voice left to take over from, as a Fade cue has its
    /// rate from sample `at` on: what it waits to play, at that rate.
    fn rest_at_its_rate(&self, at: SampleTime, master: NonZeroU32) -> Option<MovePlan> {
        let (table, rate) = self.rest.clone()?;
        let plan = MovePlan {
            table,
            rate,
            offset: self.offset,
            shown: self.shown,
            carried_drift: self.carried_drift,
            carried_slip: self.carried_slip,
            planned: self.planned.clone(),
            edited: true,
            seam: self.hard_swap,
            speed: self.speed,
            line: self.line.clone(),
            leaves: self.leaves,
        };
        Some(plan.at_its_rate(self, at, Scale::new(master.get(), rate)))
    }

    /// Whether what it plays is not what a Fade cue has its rate do from sample `at` on.
    fn off_its_rate(&self, at: SampleTime) -> bool {
        let Some(w) = &self.wish else { return false };
        let close = |a: f64, b: f64, by: f64| (a - b).abs() <= by * b;
        let speed = self.speed.map_or(1.0, |s| s.rate());
        match &self.line {
            _ if self.redo => true,
            // Over: a plain voice plays on, so that its loops are the mixer's again.
            line if w.over(at) => line.is_some() || !close(speed, w.to, SAME),
            // Not begun.
            None if at < w.start => !close(speed, w.from, SAME),
            None => true,
            // On its way, unless a pause held it back meanwhile.
            Some(l) => {
                let t = self.played_by(at) as f64 / f64::from(self.scale.local_rate().max(1));
                !close(l.rate_at(t), w.rate(at), 0.02) || !close(l.ends_at(), w.to, SAME)
            }
        }
    }
}

impl Voices {
    /// A Fade cue moves the rate of run `run` to `to` from sample `at`, over `frames`.
    pub(super) fn fade_rate(
        &mut self,
        run: RunId,
        (at, to, frames, curve): (SampleTime, f64, u64, &RampCurve),
        env: &Env<'_>,
        fx: &mut Effects,
    ) {
        let Some(&id) = self.by_run.get(&run) else {
            return;
        };
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let cue_rate = || cue_of(env, r.cue).and_then(|c| c.kind.playback_rate());
        // Paused, it takes the rate over from what nobody hears: the fade begins on its sample.
        let sounds = (matches!(r.phase, Phase::Playing) || r.relocated) && !r.is_held();
        let start = if sounds {
            let lead = seconds_to_samples(MOVE_LEAD, env.rate).saturating_add(env.window);
            at.max(env.now.saturating_add(lead))
        } else {
            at
        };
        let Some(from) = (r.speed_at(start).map(|s| s.rate())).or_else(cue_rate) else {
            return;
        };
        let wish = Wish {
            from,
            to: Speed::new(to, false).rate(),
            start,
            frames,
            curve: curve.clone(),
        };
        r.wish = Some(wish.clone());
        r.rate_given_up = false;
        // A move under way was planned from the voice it takes over from, and is again.
        if r.relocated
            && matches!(r.phase, Phase::Waiting { .. })
            && let Some(old) = r.replaces
        {
            r.swap_limit = r.swap_limit.max(move_limit(env));
            if let Some(o) = self.recs.get_mut(&old) {
                o.wish = Some(wish);
            }
            self.replan_move(id, env, fx);
        }
    }

    /// Each playing voice that does not play as a Fade cue has its rate is replaced by one that
    /// does (each tick), and each paused one by one at the rate the fade ended on, ready for the
    /// resume. A resume while the fade still moves the rate plans the voice there itself
    /// ([`Self::resume_at_its_rate`]). `runs`: as for [`Self::follow_plan`].
    pub fn follow_rates(&mut self, runs: Held<'_>, env: &Env<'_>, fx: &mut Effects) {
        let swap = (env.now).saturating_add(seconds_to_samples(MOVE_LEAD, env.rate));
        let mut off: Vec<(CueId, RunId)> = (self.recs.values())
            .filter(|r| {
                matches!(r.phase, Phase::Playing)
                    && !r.retired
                    && r.retry_at.is_none()
                    && !r.rate_given_up
                    && match r.is_held() {
                        true => r.held_off_its_rate(env.now),
                        false => r.off_its_rate(swap.max(r.start_at)),
                    }
                    && runs(r.cue, r.run)
            })
            .map(|r| (r.cue, r.run))
            .collect();
        off.sort_unstable();
        (fx.feedback).extend(
            off.into_iter()
                .map(|(cue, run)| Input::PlanEdited { cue, run }),
        );
        self.follow_held_rates(runs, env, fx);
    }

    /// The paused voices already replaced once (waiting for the resume with nothing in the
    /// mixer): planned again from the same point at the rate of now, their streams read again,
    /// no faster than a cue's seeks.
    fn follow_held_rates(&mut self, runs: Held<'_>, env: &Env<'_>, fx: &mut Effects) {
        let mut off: Vec<VoiceId> = (self.recs.iter())
            .filter(|(_, r)| {
                matches!(
                    r.phase,
                    Phase::Waiting {
                        start: Some(_),
                        paused: true,
                        ..
                    }
                ) && r.relocated
                    && r.replaces.is_none()
                    && r.held_off_its_rate(env.now)
                    && self.seek_gate_open(r.cue, env.now)
                    && runs(r.cue, r.run)
            })
            .map(|(id, _)| *id)
            .collect();
        off.sort_by_key(|id| id.0);
        for id in off {
            self.plan_held(id, env.now, env, fx);
        }
    }

    /// Plans record `id`, paused with nothing in the mixer, again from its point at the rate a
    /// Fade cue has it at from sample `at`; its stream is read again.
    fn plan_held(&mut self, id: VoiceId, at: SampleTime, env: &Env<'_>, fx: &mut Effects) {
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let Some(plan) = r.rest_at_its_rate(at, env.rate) else {
            return;
        };
        let counted = r.offset.saturating_add_signed(r.delay);
        if let Phase::Waiting { prepared, .. } = &mut r.phase {
            *prepared = None;
        }
        r.take_move_plan(plan, counted, fx);
    }

    /// Before paused run `run` resumes on sample `at`, `position` frames into its action: a voice
    /// whose rate a Fade cue moves meanwhile gives way to one that plays on from its point as
    /// the fade has the rate then, so nothing is heard at the rate it was paused at. Its stream
    /// is read from here: like any start with nothing loaded, it sounds once its first frames
    /// are in.
    pub(super) fn resume_at_its_rate(
        &mut self,
        (cue, run): (CueId, RunId),
        at: SampleTime,
        position: u64,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        let lead = seconds_to_samples(MOVE_LEAD, env.rate).saturating_add(env.window);
        let off = |r: &VoiceRec| r.is_held() && !r.retired && r.resumes_off_its_rate(at, lead);
        let Some(&old) = self.by_run.get(&run) else {
            return;
        };
        let Some(r) = self.recs.get(&old).filter(|r| off(r)) else {
            return;
        };
        if matches!(r.phase, Phase::Playing) {
            // No stream is read for the plan it is given there: it is planned again just below.
            self.seek_gate.insert(cue, SampleTime::MAX);
            self.relocate(cue, run, run, at, position, env, fx);
        }
        self.seek_gate.remove(&cue);
        let moved = self.by_run.get(&run).copied();
        if let Some(id) = moved
            && (self.recs.get(&id)).is_some_and(|r| r.relocated && r.replaces.is_none())
        {
            self.plan_held(id, at, env, fx);
        }
    }

    /// Carries out a devamp of run `run` if the voice that sounds for it glides (the mixer
    /// does not know its loops): it leaves at the end of the pass under way, or of the next if
    /// that ends before a voice playing on past the loop can take over. Whether it was one.
    pub(super) fn devamp_gliding(
        &mut self,
        run: RunId,
        at: SampleTime,
        stop: bool,
        env: &Env<'_>,
        fx: &mut Effects,
    ) -> bool {
        let Some(&id) = self.by_run.get(&run) else {
            return false;
        };
        let moving = self.recs.get(&id).and_then(|r| match r.phase {
            Phase::Waiting { .. } if r.relocated => r.replaces,
            _ => None,
        });
        let sounding = moving.unwrap_or(id);
        let Some(o) = self.recs.get_mut(&sounding) else {
            return false;
        };
        if o.line.is_none() || !matches!(o.phase, Phase::Playing) {
            return false;
        }
        let cue = o.cue;
        // Held by a pause: the cue engine sends it again for the resumed run.
        if o.paused_at.is_some() {
            return true;
        }
        let lead = seconds_to_samples(MOVE_LEAD + 2.0 * SEEK_CROSSFADE, env.rate)
            .saturating_add(2 * env.window);
        // A voice that only stops needs no other to take over.
        let ready = if stop {
            at
        } else {
            at.max(env.now.saturating_add(lead))
        };
        let Some((cut, rest)) = o.next_leave(at, ready) else {
            fx.feedback.push(Input::DevampIgnored { cue, run });
            return true;
        };
        o.cuts.push(cut);
        o.devamp_stop = stop;
        let local = o.scale.local_rate();
        let frames = clock(o.line.as_deref(), cut, local);
        // Where its position is then: `heard` the other way round.
        let played = i128::from(o.scale.master(frames)) - i128::from(o.drift) + i128::from(o.late)
            - i128::from(o.slipped);
        let played = u64::try_from(played.max(0)).unwrap_or(u64::MAX);
        let leave = (o.start_at)
            .saturating_add(o.paused_frames)
            .saturating_add(played);
        fx.feedback.push(Input::DevampScheduled {
            cue,
            run,
            at: leave,
        });
        let rest = if stop { Some(0) } else { rest };
        if let Some(rest) = rest {
            let frames = (o.offset)
                .saturating_add(played)
                .saturating_add(o.between(cut, cut.saturating_add(rest)))
                .saturating_add_signed(o.delay);
            fx.feedback.push(Input::ActionLength { cue, run, frames });
        }
        if stop {
            let voice = sounding;
            fx.commands.push((
                at.max(o.start_at).max(o.resumed_at.unwrap_or(0)),
                CommandKind::EndAt {
                    voice,
                    entry: 0,
                    frames,
                },
            ));
            if let Some(h) = &o.stream {
                h.set_end(0, frames);
            }
        }
        o.redo = !stop;
        if moving.is_some() {
            if let Some(r) = self.recs.get_mut(&id) {
                r.swap_limit = r.swap_limit.max(move_limit(env));
            }
            self.replan_move(id, env, fx);
        }
        true
    }
}

impl VoiceRec {
    /// Where its table next ends a pass that was under way on `at` or a later one of the same
    /// slice, at `ready` or after it if there is such a pass (else the last), and the frames it
    /// plays from there once it leaves that slice (`None`: it loops for ever). `None` in a slice
    /// that does not loop, or with nothing left to play.
    fn next_leave(&self, at: SampleTime, ready: SampleTime) -> Option<(u64, Option<u64>)> {
        let local = self.scale.local_rate();
        let point = |t| reached(self.line.as_deref(), self.played_by(t), local);
        let here = point(at);
        let Located { k, within, .. } = locate(&self.table, &self.cuts, self.devamp_stop, here)?;
        let s = self.table.get(k)?;
        let master = NonZeroU32::new(self.scale.master_rate())?;
        let planned = self.planned.as_ref();
        if !openlab_audio::slice_loops(&self.table, k)
            && !planned.is_some_and(|p| p.loops(s.index, master))
        {
            return None;
        }
        let pass = within.checked_div(s.frames)?;
        let end = here.saturating_add(s.frames - within.checked_rem(s.frames)?);
        let late = point(ready).saturating_add(1).saturating_sub(end);
        let more = match s.plays {
            Plays::Infinite => u64::MAX,
            Plays::Times(n) => u64::from(n).saturating_sub(pass).saturating_sub(1),
        };
        let cut = end.saturating_add(late.div_ceil(s.frames).min(more).saturating_mul(s.frames));
        // What follows the slice: past its other entry too, if a start part way in split it.
        let after = (self.table.get(k + 1..)?.iter()).skip_while(|e| e.index == s.index);
        let after: Vec<Slice> = after.copied().collect();
        Some((cut, total_frames(&after)))
    }
}

/// How long a move asked for now may go on being planned again.
fn move_limit(env: &Env<'_>) -> SampleTime {
    (env.now).saturating_add(seconds_to_samples(MOVE_LEAD + SEEK_PRIME_WAIT, env.rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run held through part of a rate fade takes it up where it is by the resume, over what
    /// is left of it, or at its end once it is over; one held where the fade is has nothing to
    /// take up.
    #[test]
    fn a_held_run_takes_a_rate_fade_up_where_it_is() {
        let w = Wish {
            from: 1.0,
            to: 2.0,
            start: 1_000,
            frames: 4_000,
            curve: RampCurve::LINEAR,
        };
        assert_eq!(w.left(2_000, 1.0), Some((1.25, 3_000)));
        assert_eq!(w.left(2_000, 1.25), None);
        assert_eq!(w.left(9_000, 1.25), Some((2.0, 0)));
        assert_eq!(w.left(9_000, 2.0), None);
        // Before it begins.
        assert_eq!(w.left(500, 1.0), None);
    }
}
