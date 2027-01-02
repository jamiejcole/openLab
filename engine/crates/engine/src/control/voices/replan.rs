// SPDX-License-Identifier: GPL-3.0-or-later

//! Slice markers or play counts edited while their Audio cue plays (AUD-11, AUD-12): the cue's
//! sound follows the new plan from where it is, as QLab 5 does. The disk stream has written
//! the old plan's loops ahead into the voice's ring, so the voice cannot change its table in
//! place: it is replaced in step, as a move to another device replaces it
//! (`Input::PlanEdited`, then `Action::RelocateVoice`). The old voice plays on until the swap,
//! a voice playing the new plan from the point its sound has reached then starts on that
//! sample, and the two crossfade over the same frames, so nothing is heard but the new plan
//! taking over. The pass under way of the slice it is in counts as a pass of the new count.

use super::*;

/// Where a playing voice's sound is, to plan it again from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Here {
    /// The file frame it plays next (device frames).
    file: u64,
    /// The slice it is in: its number and its first file frame.
    index: u32,
    slice_start: u64,
    /// Passes of that slice its table played before the one under way.
    done: u64,
    /// Passes its table still plays after the one under way (`None`: until devamped).
    left: Option<u64>,
    /// A devamp cut ahead ends that slice's plays with the pass under way; `stop`: and the
    /// voice with them.
    leaving: bool,
    stop: bool,
}

impl Here {
    pub(super) fn file(&self) -> u64 {
        self.file
    }

    pub(super) fn index(&self) -> u32 {
        self.index
    }

    /// Passes of its slice after the one under way; `None`: for ever.
    pub(super) fn left(&self) -> Option<u64> {
        self.left
    }
}

/// Where a voice was paused: the point, and the plan it played then (device frames at `rate`).
/// Its cue's end moved behind the point leaves nothing of the table, and a count lowered below
/// the passes played forgets them, so an edit undone while paused could not be followed from
/// the table: every edit until the resume is planned from here.
#[derive(Clone, Debug)]
pub(super) struct Frozen {
    at: Here,
    planned: Planned,
    rate: u32,
    speed: Option<Speed>,
}

impl Frozen {
    pub(super) fn plays_at(&self, speed: Option<Speed>) -> bool {
        self.speed == speed
    }
}

impl VoiceRec {
    /// Keeps where it is paused, before the first edit since the pause is carried out.
    pub(super) fn freeze(&mut self, now: SampleTime) {
        if self.frozen.is_some() || self.wish.is_some() || self.line.is_some() {
            return;
        }
        let (at, rate) = match (&self.phase, &self.rest) {
            (Phase::Playing, _) if self.paused_at.is_some() && !self.retired => {
                let pos = self.position(now.max(self.start_at)).unwrap_or(self.offset);
                let point = self.table_point(pos.saturating_sub(self.offset));
                let at = here(&self.table, &self.cuts, self.devamp_stop, point);
                (at, self.scale.local_rate())
            }
            (Phase::Waiting { paused: true, .. }, Some((rest, rate))) if self.relocated => {
                (here(rest, &[], false, 0), *rate)
            }
            _ => return,
        };
        if let (Some(at), Some(planned)) = (at, self.planned.as_deref()) {
            self.frozen = Some(Box::new(Frozen {
                at,
                planned: planned.clone(),
                rate,
                speed: self.speed,
            }));
        }
    }

    /// Where it was paused, if that still holds at its rate `local` and its speed.
    fn frozen_at(&self, local: u32) -> Option<&Frozen> {
        let f = self.frozen.as_deref()?;
        (f.rate == local && f.speed == self.speed && self.wish.is_none()).then_some(f)
    }
}

fn plays_of(s: &Slice) -> Option<u64> {
    match s.plays {
        Plays::Times(n) => Some(u64::from(n)),
        Plays::Infinite => None,
    }
}

/// Where a voice playing `table` from its start is after `played` frames (`cuts` and `stop` as
/// for [`file_frame`]). `None` once nothing is left of it.
pub(super) fn here(table: &[Slice], cuts: &[u64], stop: bool, played: u64) -> Option<Here> {
    let Located { k, within, .. } = locate(table, cuts, stop, played)?;
    let s = table.get(k)?;
    let pass = within.checked_div(s.frames)?;
    let at = within.checked_rem(s.frames)?;
    // The entries of its slice around `k`, next to each other in the table (a slice split by a
    // start offset is two).
    let first = (0..k)
        .rev()
        .take_while(|&j| table.get(j).is_some_and(|e| e.index == s.index))
        .last()
        .unwrap_or(k);
    let run = table.get(first..)?;
    let run = run.get(..run.iter().take_while(|e| e.index == s.index).count())?;
    let before = table.get(first..k).unwrap_or_default();
    let done = before
        .iter()
        .fold(0u64, |acc, e| acc.saturating_add(plays_of(e).unwrap_or(0)))
        .saturating_add(pass);
    let after = table.get(k + 1..first + run.len()).unwrap_or_default();
    let left = plays_of(s).and_then(|n| {
        after
            .iter()
            .try_fold(n.saturating_sub(pass).saturating_sub(1), |acc, e| {
                plays_of(e).map(|n| acc.saturating_add(n))
            })
    });
    // A cut is on the end of a pass of the loop under way, so one not reached yet is ahead.
    let leaving = cuts.iter().any(|&c| c > played);
    Some(Here {
        file: s.start.saturating_add(at),
        index: s.index,
        slice_start: run.iter().map(|e| e.start).min().unwrap_or(s.start),
        done,
        left,
        leaving,
        stop,
    })
}

/// The table a voice standing at `here` plays once its cue's plan from the top is `top` (the
/// slices that play, in file order, device frames). The rest of the pass under way, then:
/// - the slice it is in: until devamped if it now loops so; played `n` times, the passes left
///   of `n`, the pass under way being one more than its table had played (`old`, the slice as
///   the old plan from the top had it, counts passes its table started past, as a load to a
///   time does). A slice the edit cut anew (it starts elsewhere now) is in its first pass;
/// - the slices after it as the new plan plays them.
///
/// A devamp leaving the slice at the end of the pass under way leaves it there still (and a
/// devamp stop ends the voice there). A point in a slice now skipped goes on from the next
/// slice that plays. `None` when the new plan cannot take over: nothing of it is left past the
/// point, or the table would be longer than a voice takes.
pub(super) fn replan(here: &Here, old: Option<Slice>, top: &[Slice]) -> Option<Vec<Slice>> {
    let done = match (old.map(|o| o.plays), here.left) {
        (Some(Plays::Times(n)), Some(left)) => u64::from(n).saturating_sub(1).saturating_sub(left),
        _ => here.done,
    };
    let slice_start = old.map_or(here.slice_start, |o| o.start);
    let at = top
        .iter()
        .position(|e| (e.start..e.start.saturating_add(e.frames)).contains(&here.file));
    // A marker put just where the sound is, inside its old slice: the point is also the end of
    // a pass of the slice the marker ends, and that slice plays on if it plays again (a loop
    // set at the playhead is looped, not missed by a frame).
    if let Some(i) = at.filter(|&i| i > 0 && !here.leaving && here.file != slice_start)
        && let Some(prev) = top.get(i - 1)
        && prev.start.saturating_add(prev.frames) == here.file
    {
        let carried = if prev.start == slice_start {
            done.saturating_add(1)
        } else {
            1
        };
        let again = match prev.plays {
            Plays::Infinite => Some(Plays::Infinite),
            Plays::Times(n) => u32::try_from(u64::from(n).saturating_sub(carried))
                .ok()
                .filter(|&l| l > 0)
                .map(Plays::Times),
        };
        if let Some(plays) = again {
            let mut out = vec![Slice { plays, ..*prev }];
            out.extend(top.get(i..)?.iter().copied());
            return (out.len() <= MAX_SLICES).then_some(out);
        }
    }
    let mut out = Vec::new();
    let next = match at {
        Some(i) => {
            let e = top.get(i)?;
            out.push(Slice {
                start: here.file,
                frames: e.start.saturating_add(e.frames) - here.file,
                plays: Plays::Times(1),
                ..*e
            });
            let more = match e.plays {
                _ if here.leaving => None,
                Plays::Infinite => Some(Plays::Infinite),
                Plays::Times(n) => {
                    let carried = if e.start == slice_start { done } else { 0 };
                    let left = u64::from(n).saturating_sub(1).saturating_sub(carried);
                    u32::try_from(left)
                        .ok()
                        .filter(|&l| l > 0)
                        .map(Plays::Times)
                }
            };
            if let Some(plays) = more {
                out.push(Slice { plays, ..*e });
            }
            if here.leaving && here.stop {
                return Some(out);
            }
            i + 1
        }
        None if here.leaving && here.stop => return None,
        None => top.iter().position(|e| e.start > here.file)?,
    };
    out.extend(top.get(next..)?.iter().copied());
    (out.len() <= MAX_SLICES).then_some(out)
}

/// Plans voice `o` again on sample `swap` from its cue's slices and counts, if they are not
/// what its table was planned with (an Audio cue's): the new plan from where its sound is
/// then ([`replan`]). `None` when there is nothing to follow, or the new plan cannot take
/// over (it does not play, or not from there): the voice keeps its plan.
pub(super) fn replan_plan(o: &VoiceRec, swap: SampleTime, env: &Env<'_>) -> Option<MovePlan> {
    replan_to(o, edited_plan(o, env)?, env.rate, swap)
}

/// [`replan_plan`] to the cue's plan `edited` (master clock at `master`), already known to be
/// edited and to play.
pub(super) fn replan_to(
    o: &VoiceRec,
    edited: Planned,
    master: NonZeroU32,
    swap: SampleTime,
) -> Option<MovePlan> {
    let local = o.scale.local_rate();
    let top = edited.top(master).filter(|t| !t.is_empty())?;
    let top = openlab_audio::rescale(&top, master.get(), local, edited.frames_at(local));
    let pos = o.position(swap.max(o.start_at)).unwrap_or(o.offset);
    let played = pos.saturating_sub(o.offset);
    let (at, planned) = match o.frozen_at(local) {
        Some(f) => (f.at, Some(&f.planned)),
        None => {
            let at = here(&o.table, &o.cuts, o.devamp_stop, o.table_point(played))?;
            (at, o.planned.as_deref())
        }
    };
    let (table, seam) = replan_at(&at, planned, &top, master, local)?;
    Some(MovePlan {
        table,
        rate: local,
        offset: pos,
        shown: o.shown.saturating_add(played),
        carried_drift: o.carried_drift.saturating_add(o.drift),
        carried_slip: o.carried_slip.saturating_add(o.slipped),
        planned: Some(Box::new(edited)),
        edited: true,
        seam,
        speed: o.speed,
        line: None,
        leaves: None,
    })
}

/// [`replan`] from `at`, the slice under way as plan `planned` had it (at the voice's rate
/// `local`, as its table is), and whether the table starts on a seam: a whole pass that ends
/// where the sound is.
fn replan_at(
    at: &Here,
    planned: Option<&Planned>,
    top: &[Slice],
    master: NonZeroU32,
    local: u32,
) -> Option<(Vec<Slice>, bool)> {
    let old = planned.and_then(|p| {
        let top = p.top(master)?;
        let total = p.frames_at(local);
        let top = openlab_audio::rescale(&top, master.get(), local, total);
        top.into_iter().find(|e| e.index == at.index)
    });
    let table = replan(at, old, top)?;
    let seam = table
        .first()
        .is_some_and(|s| s.start.saturating_add(s.frames) == at.file);
    Some((table, seam))
}

/// What a run playing `table` (frames at the master rate `rate`, devamp `cuts` and `stop` as
/// for [`here`]) plays after `played` frames of it once its cue's plan from the top is `top`,
/// as an Audio cue's voice would ([`replan`]): a Video cue's picture follows its cue's edited
/// slices and counts by it. `planned`: what `table` was planned from.
pub fn replanned(
    (table, cuts, stop): (&[Slice], &[u64], bool),
    played: u64,
    planned: Option<&Planned>,
    top: &[Slice],
    rate: NonZeroU32,
) -> Option<Vec<Slice>> {
    let at = here(table, cuts, stop, played)?;
    replan_at(&at, planned, top, rate, rate.get()).map(|(table, _)| table)
}

/// The plan of move `r` waiting with no voice to take over from (paused, its old voice let
/// go, or resumed and waiting for its stream) once its cue's slices or counts are edited
/// again: its own table planned again from its start, the slice under way counted as the
/// plan it follows (`r.planned`) had it. `None`: nothing to follow, or the new plan cannot
/// take over from there (it keeps its table).
fn replan_rest(r: &VoiceRec, env: &Env<'_>) -> Option<MovePlan> {
    let edited = edited_plan(r, env)?;
    let (rest, local) = r.rest.as_ref()?;
    let local = *local;
    let master = env.rate;
    let top = edited.top(master).filter(|t| !t.is_empty())?;
    let top = openlab_audio::rescale(&top, master.get(), local, edited.frames_at(local));
    let (at, planned) = match r.frozen_at(local) {
        Some(f) => (f.at, Some(&f.planned)),
        None => (here(rest, &[], false, 0)?, r.planned.as_deref()),
    };
    let (table, seam) = replan_at(&at, planned, &top, master, local)?;
    Some(MovePlan {
        table,
        rate: local,
        offset: r.offset,
        shown: r.shown,
        carried_drift: r.carried_drift,
        carried_slip: r.carried_slip,
        planned: Some(Box::new(edited)),
        edited: true,
        seam,
        speed: r.speed,
        line: r.line.clone(),
        leaves: None,
    })
}

/// What `o`'s table would be planned from now, when its Audio cue's slices or counts are no
/// longer what it was planned with and the new ones play. A voice whose cue was pointed at
/// another file since it started plays its own file on to its end with the plan it has: the
/// cue's slices and counts now are the new file's, for its next start.
fn edited_plan(o: &VoiceRec, env: &Env<'_>) -> Option<Planned> {
    let planned = o.planned_now()?;
    let cue = cue_of(env, o.cue)?;
    let CueKind::Audio { media, .. } = &cue.kind else {
        return None;
    };
    if media.as_ref().map(|m| m.as_str()) != o.media.as_deref() {
        return None;
    }
    let spec = plan_spec(&cue.kind)?;
    // Paused, a table an end moved earlier cut slices from is planned again too: the end may
    // have moved back.
    let cut = o.frozen.is_some() && planned.is_cut();
    if planned.same_slices(&spec) && !cut {
        return None;
    }
    let edited = planned.edited(&spec);
    edited.top(env.rate).filter(|t| !t.is_empty())?;
    Some(edited)
}

/// Whether `r` is loaded, not started, and its stream made at another speed than its cue now
/// has (of the file its cue still names). At a live rate it is made again beside the one it has
/// ([`Voices::follow_live_rates`]).
fn loaded_at_old_speed(r: &VoiceRec, env: &Env<'_>) -> bool {
    let Phase::Waiting {
        prepared: Some(p),
        start: None,
        ..
    } = &r.phase
    else {
        return false;
    };
    let now = cue_of(env, r.cue).and_then(|c| plan_spec(&c.kind));
    r.speed.is_none()
        && env.live_speed(r.cue, r.run).is_none()
        && now.is_some_and(|s| s.speed != p.speed)
        && cue_media(env, r.cue).as_deref() == r.media.as_deref()
}

/// The sample a move of playing voice `o` following its cue's edited plan swaps on, planned for
/// `swap`: there, unless the pass under way ends within the `crossfade` (master frames) after
/// it. The old voice would then jump (loop back, or go on to another slice) while it fades
/// out under the new one, and the two would not play the same frames; on the pass's end they
/// do, so the swap is moved there. A move to another device (both voices play one plan) swaps
/// where planned.
pub(super) fn clear_of_seams(
    o: &VoiceRec,
    swap: SampleTime,
    crossfade: u64,
    env: &Env<'_>,
) -> SampleTime {
    if edited_plan(o, env).is_none() {
        return swap;
    }
    let Some(pos) = o.position(swap.max(o.start_at)) else {
        return swap;
    };
    let point = o.table_point(pos.saturating_sub(o.offset));
    let Some(Located { k, within, .. }) = locate(&o.table, &o.cuts, o.devamp_stop, point) else {
        return swap;
    };
    let Some(left) =
        (o.table.get(k)).and_then(|s| within.checked_rem(s.frames).map(|at| s.frames - at))
    else {
        return swap;
    };
    let to_end = o.between(point, point.saturating_add(left));
    if to_end <= crossfade {
        swap.saturating_add(to_end)
    } else {
        swap
    }
}

/// Whether playing voice `o`, with an edited plan of its cue to follow, plays the same frames by
/// that plan as by its own for `frames` (master clock) after `at`: followed so much later, the
/// edit is heard as if followed at `at`. Never while a Fade cue has its rate.
pub(super) fn is_clear(o: &VoiceRec, at: SampleTime, frames: u64, env: &Env<'_>) -> bool {
    if o.line.is_some() || o.wish.is_some() {
        return false;
    }
    let frames = o.scale.local(frames);
    match (replan_plan(o, at, env), move_plan(o, at)) {
        (Some(new), Some(own)) => stretches(&new.table, frames) == stretches(&own.table, frames),
        _ => false,
    }
}

/// The stretches of the file (start and length) the first `frames` of `table` play.
fn stretches(table: &[Slice], frames: u64) -> Vec<(u64, u64)> {
    let mut left = frames;
    let mut out: Vec<(u64, u64)> = Vec::new();
    for s in table.iter().filter(|s| s.frames > 0) {
        let mut plays = plays_of(s);
        while left > 0 && plays != Some(0) {
            let len = s.frames.min(left);
            match out.last_mut() {
                Some((start, n)) if *start + *n == s.start => *n += len,
                _ => out.push((s.start, len)),
            }
            left -= len;
            plays = plays.map(|n| n - 1);
        }
    }
    out
}

/// The plan of a move of voice `o` on sample `swap`: its cue's edited plan when there is one
/// to follow ([`replan_plan`]), else what `o` still has to play ([`move_plan`]); at the rate a
/// Fade cue has its run at by then.
pub(super) fn plan_move(o: &VoiceRec, swap: SampleTime, env: &Env<'_>) -> Option<MovePlan> {
    let plan = replan_plan(o, swap, env).or_else(|| move_plan(o, swap))?;
    Some(plan.at_its_rate(o, swap, o.scale))
}

impl Voices {
    /// Prepares the stream of waiting record `id` again from its cue's plan now, in place of
    /// the one it has. One that cannot be made (the open-stream limit, nothing to play from its
    /// point) leaves the one it has: a cue is never broken by an edit it cannot follow.
    pub(super) fn prepare_again(&mut self, id: VoiceId, env: &mut Env<'_>) {
        let Some(r) = self.recs.get(&id) else {
            return;
        };
        let (cue, from) = (r.cue, r.plan_of());
        let reads = r.reads();
        // Its notices would name a failure the cue does not have.
        let quiet = &mut Effects::default();
        let Ok(made) = self.prepare(cue, from, &reads, env, quiet) else {
            return;
        };
        if let Some(r) = self.recs.get_mut(&id)
            && let Phase::Waiting { prepared, .. } = &mut r.phase
        {
            *prepared = Some(made.ready);
            r.shown = made.shown;
            r.again = None;
        }
    }

    /// Whether waiting record `id` is a move to another device (or to follow its cue's edited
    /// plan, a Video cue's hand-over too) of a voice that still plays: given up, that voice
    /// plays on.
    pub(super) fn replaces_playing(&self, id: VoiceId) -> bool {
        self.recs
            .get(&id)
            .filter(|r| r.relocated || r.hands_over)
            .and_then(|r| r.replaces)
            .is_some_and(|o| self.recs.contains_key(&o))
    }

    /// `cue`'s slices or counts may have been edited: each of its show voices that plays an
    /// older plan of them follows the new one, if it plays (`Input::PlanEdited`, the cue
    /// engine then moves the voice). A move already waiting to swap in is planned again by a
    /// lead from where the sound is then, and a paused one from where it froze; either makes
    /// the cue engine forget a length told for the old plan. A start not in the mixer yet (a
    /// seek waiting for its stream to fill, a cue loaded) gets its stream prepared again. A
    /// voice whose run the cue engine no longer runs (`runs`), a preview, one in a Video cue
    /// (its picture hands it the plan it follows), or one whose cue now names another file
    /// keeps its plan.
    pub fn follow_plan(&mut self, cue: CueId, runs: Held<'_>, env: &mut Env<'_>, fx: &mut Effects) {
        let mut ids: Vec<VoiceId> = (self.recs.iter())
            .filter(|(_, r)| r.cue == cue && !r.preview)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_by_key(|id| id.0);
        for id in ids {
            let Some(r) = self.recs.get_mut(&id) else {
                continue;
            };
            r.freeze(env.now);
            let r = &*r;
            if !runs(r.cue, r.run) {
                continue;
            }
            if edited_plan(r, env).is_none() {
                // A cue loaded and not started yet plays at its new rate.
                if loaded_at_old_speed(r, env) {
                    self.prepare_again(id, env);
                }
                continue;
            }
            match &r.phase {
                // Only when the new plan can take over from where the sound will be: a voice
                // left on its plan is not moved again on every later edit of the cue.
                Phase::Playing if !r.retired => {
                    let swap = (env.now).saturating_add(seconds_to_samples(MOVE_LEAD, env.rate));
                    if replan_plan(r, swap, env).is_some() {
                        fx.feedback.push(Input::PlanEdited { cue, run: r.run });
                    }
                }
                Phase::Waiting { start: Some(_), .. } if r.relocated && r.replaces.is_some() => {
                    let limit = (env.now)
                        .saturating_add(seconds_to_samples(MOVE_LEAD + SEEK_PRIME_WAIT, env.rate));
                    if let Some(r) = self.recs.get_mut(&id) {
                        r.swap_limit = r.swap_limit.max(limit);
                    }
                    self.replan_move(id, env, fx);
                }
                // A move with no voice playing to take over from (paused, the voice it moved
                // from let go): its own table is planned again; its stream is read again.
                Phase::Waiting { start: Some(_), .. } if r.relocated && r.rest.is_some() => {
                    let Some(plan) = replan_rest(r, env) else {
                        continue;
                    };
                    let counted = r.offset.saturating_add_signed(r.delay);
                    if let Some(r) = self.recs.get_mut(&id) {
                        if let Phase::Waiting { prepared, .. } = &mut r.phase {
                            *prepared = None;
                        }
                        r.take_move_plan(plan, counted, fx);
                    }
                }
                // One with no stream yet prepares it from the new plan when it does.
                Phase::Waiting {
                    prepared: Some(_), ..
                } if r.rest.is_none() => self.prepare_again(id, env),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(index: u32, start: u64, frames: u64, plays: Plays) -> Slice {
        Slice {
            index,
            start,
            frames,
            plays,
        }
    }

    const ONCE: Plays = Plays::Times(1);

    /// Slice 0 (0..100) once, slice 1 (100..200) four times, slice 2 (200..300) once.
    fn table() -> Vec<Slice> {
        vec![
            s(0, 0, 100, ONCE),
            s(1, 100, 100, Plays::Times(4)),
            s(2, 200, 100, ONCE),
        ]
    }

    #[test]
    fn here_counts_the_passes_of_the_slice_under_way() {
        let t = table();
        // In slice 0.
        let h = here(&t, &[], false, 30).unwrap();
        assert_eq!((h.file, h.index, h.slice_start), (30, 0, 0));
        assert_eq!((h.done, h.left, h.leaving), (0, Some(0), false));
        // In the second pass of slice 1, 10 frames in.
        let h = here(&t, &[], false, 210).unwrap();
        assert_eq!((h.file, h.index, h.slice_start), (110, 1, 100));
        assert_eq!((h.done, h.left), (1, Some(2)));
        // A table that started in slice 1's third pass (a load to time): split in two.
        let late = [
            s(1, 150, 50, ONCE),
            s(1, 100, 100, Plays::Times(1)),
            s(2, 200, 100, ONCE),
        ];
        let h = here(&late, &[], false, 60).unwrap();
        assert_eq!(
            (h.file, h.slice_start, h.done, h.left),
            (110, 100, 1, Some(0))
        );
        // Past the end: nothing.
        assert_eq!(here(&t, &[], false, 600), None);
    }

    #[test]
    fn here_sees_a_devamp_cut_ahead_and_the_slice_after_one_behind() {
        let t = vec![s(0, 0, 100, Plays::Infinite), s(1, 100, 100, ONCE)];
        // A devamp leaves the loop at the end of its third pass (voice frame 300).
        let h = here(&t, &[300], false, 250).unwrap();
        assert_eq!((h.file, h.done, h.left, h.leaving), (50, 2, None, true));
        // Past the cut: in slice 1, nothing ahead.
        let h = here(&t, &[300], false, 320).unwrap();
        assert_eq!((h.file, h.index, h.leaving), (120, 1, false));
        // A devamp stop: nothing after the cut.
        assert_eq!(here(&t, &[300], true, 320), None);
    }

    /// Flow 1: a new marker ahead of the point, the slice it ends looping: the rest of the
    /// pass, then the loop.
    #[test]
    fn a_new_loop_ahead_of_the_point_is_looped() {
        let h = here(&[s(0, 0, 300, ONCE)], &[], false, 50).unwrap();
        let top = [s(0, 0, 150, Plays::Infinite), s(1, 150, 150, ONCE)];
        assert_eq!(
            replan(&h, Some(s(0, 0, 300, ONCE)), &top),
            Some(vec![
                s(0, 50, 100, ONCE),
                s(0, 0, 150, Plays::Infinite),
                s(1, 150, 150, ONCE),
            ])
        );
    }

    /// A marker put exactly where the sound is ends a pass of the slice before it there: a
    /// loop goes on (not missed by a frame), a slice with passes left plays them, one played
    /// once is done. A marker the old plan had there already starts the next slice.
    #[test]
    fn a_marker_exactly_at_the_point_ends_a_pass_there() {
        let old = Some(s(0, 0, 300, ONCE));
        let h = here(&[s(0, 0, 300, ONCE)], &[], false, 150).unwrap();
        let top = |p| [s(0, 0, 150, p), s(1, 150, 150, ONCE)];
        assert_eq!(
            replan(&h, old, &top(Plays::Infinite)),
            Some(vec![s(0, 0, 150, Plays::Infinite), s(1, 150, 150, ONCE)])
        );
        assert_eq!(
            replan(&h, old, &top(Plays::Times(3))),
            Some(vec![s(0, 0, 150, Plays::Times(2)), s(1, 150, 150, ONCE)])
        );
        assert_eq!(
            replan(&h, old, &top(ONCE)),
            Some(vec![s(1, 150, 150, ONCE)])
        );
        let t = [s(0, 0, 150, ONCE), s(1, 150, 150, ONCE)];
        let h = here(&t, &[], false, 150).unwrap();
        assert_eq!(
            replan(&h, Some(t[1]), &top(Plays::Times(3))),
            Some(vec![s(1, 150, 150, ONCE)])
        );
        // A devamp leaving the slice under way: it is left.
        let t = [s(0, 0, 300, Plays::Infinite), s(1, 300, 100, ONCE)];
        let h = here(&t, &[300], false, 150).unwrap();
        let top = [
            s(0, 0, 150, Plays::Infinite),
            s(1, 150, 150, ONCE),
            s(2, 300, 100, ONCE),
        ];
        assert_eq!(
            replan(&h, Some(t[0]), &top),
            Some(vec![s(1, 150, 150, ONCE), s(2, 300, 100, ONCE)])
        );
    }

    /// Flow 2: the count of the slice under way changed, counted from the pass under way.
    #[test]
    fn a_count_changed_counts_from_the_pass_under_way() {
        let t = table();
        // In pass 2 of 4.
        let h = here(&t, &[], false, 210).unwrap();
        let top = |n| [s(0, 0, 100, ONCE), s(1, 100, 100, n), s(2, 200, 100, ONCE)];
        let rest = |more: Option<Plays>| {
            let mut v = vec![s(1, 110, 90, ONCE)];
            v.extend(more.map(|p| s(1, 100, 100, p)));
            v.push(s(2, 200, 100, ONCE));
            Some(v)
        };
        let old = Some(s(1, 100, 100, Plays::Times(4)));
        // Three: one more after this one.
        assert_eq!(replan(&h, old, &top(Plays::Times(3))), rest(Some(ONCE)));
        // Two, or one: this is the last.
        assert_eq!(replan(&h, old, &top(Plays::Times(2))), rest(None));
        assert_eq!(replan(&h, old, &top(ONCE)), rest(None));
        // Ten: eight more.
        assert_eq!(
            replan(&h, old, &top(Plays::Times(10))),
            rest(Some(Plays::Times(8)))
        );
        // Until devamped.
        assert_eq!(
            replan(&h, old, &top(Plays::Infinite)),
            rest(Some(Plays::Infinite))
        );
        // From looping (its 6th pass) to three: this pass is the last.
        let looping = [s(0, 0, 100, ONCE), s(1, 100, 100, Plays::Infinite)];
        let h = here(&looping, &[], false, 100 + 5 * 100 + 10).unwrap();
        assert_eq!(h.done, 5);
        assert_eq!(
            replan(
                &h,
                Some(s(1, 100, 100, Plays::Infinite)),
                &top(Plays::Times(3))
            ),
            rest(None)
        );
        // A table started in the third pass of four: two passes were done before it.
        let late = [
            s(1, 150, 50, ONCE),
            s(1, 100, 100, ONCE),
            s(2, 200, 100, ONCE),
        ];
        let h = here(&late, &[], false, 10).unwrap();
        assert_eq!(
            replan(&h, old, &top(Plays::Times(5))),
            Some(vec![
                s(1, 160, 40, ONCE),
                s(1, 100, 100, Plays::Times(2)),
                s(2, 200, 100, ONCE),
            ])
        );
    }

    /// Flow 3: the marker ending the loop removed: the slice it merged into plays on forward;
    /// a slice now starting elsewhere is in its first pass.
    #[test]
    fn a_loop_removed_plays_on_forward() {
        let t = vec![s(0, 0, 100, ONCE), s(1, 100, 100, Plays::Infinite)];
        let h = here(&t, &[], false, 100 + 3 * 100 + 40).unwrap();
        let merged = [s(0, 0, 100, ONCE), s(1, 100, 200, ONCE)];
        assert_eq!(
            replan(&h, Some(s(1, 100, 100, Plays::Infinite)), &merged),
            Some(vec![s(1, 140, 160, ONCE)])
        );
        // The marker starting it removed instead, the merged slice played twice: it starts at
        // 0 now, so the pass under way is its first and one more follows.
        let merged = [s(0, 0, 300, Plays::Times(2))];
        assert_eq!(
            replan(&h, Some(s(1, 100, 100, Plays::Infinite)), &merged),
            Some(vec![s(0, 140, 160, ONCE), s(0, 0, 300, ONCE)])
        );
    }

    #[test]
    fn a_devamp_under_way_still_leaves_and_a_skipped_point_goes_on_from_the_next_slice() {
        let t = vec![s(0, 0, 100, Plays::Infinite), s(1, 100, 100, ONCE)];
        let top = [
            s(0, 0, 100, Plays::Infinite),
            s(1, 100, 50, ONCE),
            s(2, 150, 50, ONCE),
        ];
        let h = here(&t, &[300], false, 250).unwrap();
        assert_eq!(
            replan(&h, Some(s(0, 0, 100, Plays::Infinite)), &top),
            Some(vec![
                s(0, 50, 50, ONCE),
                s(1, 100, 50, ONCE),
                s(2, 150, 50, ONCE)
            ])
        );
        let h = here(&t, &[300], true, 250).unwrap();
        assert_eq!(
            replan(&h, Some(s(0, 0, 100, Plays::Infinite)), &top),
            Some(vec![s(0, 50, 50, ONCE)])
        );
        // The slice under way skipped now: on from the next one that plays.
        let h = here(&t, &[], false, 150).unwrap();
        let skipped = [s(1, 100, 100, ONCE)];
        assert_eq!(
            replan(&h, Some(s(0, 0, 100, Plays::Infinite)), &skipped),
            Some(vec![s(1, 100, 100, ONCE)])
        );
        // Past every slice that plays: the voice keeps its plan.
        assert_eq!(
            replan(
                &h,
                Some(s(0, 0, 100, Plays::Infinite)),
                &[s(0, 0, 10, ONCE)]
            ),
            None
        );
    }

    #[test]
    fn a_table_longer_than_a_voice_takes_is_not_followed() {
        let h = here(&[s(0, 0, 10_000, ONCE)], &[], false, 5).unwrap();
        let top: Vec<Slice> = (0..MAX_SLICES as u32)
            .map(|i| s(i, u64::from(i) * 10, 10, Plays::Times(2)))
            .collect();
        assert_eq!(replan(&h, Some(s(0, 0, 10_000, ONCE)), &top), None);
    }
}
