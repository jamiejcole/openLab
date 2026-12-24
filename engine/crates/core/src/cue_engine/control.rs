// SPDX-License-Identifier: GPL-3.0-or-later

//! Control cues (CT-11..CT-19): Start, Stop, Pause, Load, Reset, Devamp, GoTo, Arm and Disarm
//! act on their target as the operator would, at their action start; a Target cue gives its
//! target a temporary target.

use crate::cue::{Cue, CueKind, DevampMode, GroupMode, PlayCount, TargetType};
use crate::model::{CueId, CueListId, Target, Workspace};

use super::audition::Route;
use super::list_target::Ask;
use super::operations::StopHow;
use super::playhead;
use super::run::{DevampWait, Phase, Run, Slot, Voice};
use super::time::{SampleTime, seconds_to_samples};
use super::types::{Action, EngineWarning, GoIgnoredReason, RunId};
use super::{Ctx, CueEngine, PlayheadMove};

/// What a devamp is asked to do: a Devamp cue's settings, or the second trigger `devamp`
/// (no next cue, no stop, the current slice).
#[derive(Clone, Copy, Debug)]
pub(super) struct DevampOrder {
    /// Start the cue after the Devamp cue when the loop is left.
    pub start_next: bool,
    /// Stop the target when the slice ends, instead of playing on.
    pub stop: bool,
    pub mode: DevampMode,
}

impl CueEngine {
    /// The action of control cue `cue` starts on `at`: it acts on its target. A missing target
    /// only warns.
    pub(super) fn control(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(model) = self.cue_in(ws, cue) else {
            return;
        };
        // A Reset aimed at an output patch puts its saved levels back.
        if let CueKind::Reset {
            target_type: TargetType::Patch,
            ..
        } = model.kind
        {
            return match model.kind.target_patch() {
                Some(_) if !self.route_of(cue).moves_patches() => {}
                Some(patch) => self.reset_patch(patch, at, cx),
                None => cx.warn(EngineWarning::NoTarget { cue }),
            };
        }
        // A cue with target problems never reaches its action (see `broken.rs`), so these only
        // act when the static problems are out of date: a model change the binary did not
        // signal (`model_changed`) inside a cue or group. They are also how the types say "no
        // target". Tested in `tests.rs`.
        let Some(target) = self.acts_on(model) else {
            return cx.warn(EngineWarning::NoTarget { cue });
        };
        match self.target_in(ws, target) {
            Some(Target::Cue(_)) => {}
            Some(Target::List(list)) => return self.control_list(model, list, at, cx),
            None => return cx.warn(EngineWarning::TargetMissing { cue, target }),
        }
        let inside = match &model.kind {
            CueKind::Stop { .. } | CueKind::Pause { .. } | CueKind::Reset { .. } => {
                self.inside(target, cx).len()
            }
            _ => 0,
        };
        // A Load goes on through the sequence of its target, whatever that is.
        let many = inside > 0 || matches!(model.kind, CueKind::Load { .. });
        if many && cx.overworked(cue) {
            return;
        }
        // An audition acts on no cue playing in the show.
        if self.leaves_show_alone(model, target, cx) {
            return;
        }
        let route = self.route_of(cue);
        match &model.kind {
            // Dated on the action start, like any trigger, so a late tick keeps later timing.
            CueKind::Start { .. } => self.start(target, at, route, cx),
            CueKind::Stop { .. } => {
                self.counted(inside, cx, |e, cx| {
                    e.as_of(at, cx, |e, cx| e.stop_tree(target, StopHow::Ring, cx));
                });
            }
            CueKind::Pause { .. } => self.counted(inside, cx, |e, cx| {
                e.as_of(at, cx, |e, cx| e.pause_tree(target, cx));
            }),
            CueKind::Load { load_to_time, .. } => {
                self.counted(0, cx, |e, cx| {
                    let time = e.load_time(target, *load_to_time, cx);
                    e.as_of(at, cx, |e, cx| e.load_tree(target, time, true, route, cx));
                });
            }
            CueKind::Reset { .. } => self.counted(inside, cx, |e, cx| {
                e.as_of(at, cx, |e, cx| e.reset_tree(target, cx));
            }),
            CueKind::Devamp {
                start_next_cue,
                stop_target_when_slice_ends,
                devamp_mode,
                ..
            } => self.devamp(
                Some(cue),
                target,
                DevampOrder {
                    start_next: *start_next_cue,
                    stop: *stop_target_when_slice_ends,
                    mode: *devamp_mode,
                },
                at,
                cx,
            ),
            CueKind::GoTo { .. } => self.go_to(cue, target, cx),
            CueKind::Arm { .. } => self.set_armed(target, true, cx),
            CueKind::Disarm { .. } => self.set_armed(target, false, cx),
            CueKind::Target { new_target, .. } => self.retarget(cue, target, *new_target, cx),
            CueKind::Audio { .. }
            | CueKind::Mic { .. }
            | CueKind::Fade { .. }
            | CueKind::Group { .. }
            | CueKind::Wait { .. }
            | CueKind::Memo
            | CueKind::Network { .. }
            | CueKind::Midi { .. }
            | CueKind::Video { .. }
            | CueKind::Text { .. }
            | CueKind::Timecode { .. } => {}
        }
    }

    /// [`Workspace::target`], by the cue index.
    pub(super) fn target_in<'w>(&self, ws: &'w Workspace, id: CueId) -> Option<Target<'w>> {
        // By the index first, as asking for a list would look through the show for a cue.
        let indexed = Target::named(id, |id| self.problems.tree().locate(ws, id), &ws.cue_lists);
        indexed.or_else(|| self.cue_in(ws, id).map(Target::Cue))
    }

    /// The cue or list a control cue acts on now: the temporary target a Target cue gave it, else its
    /// own. A Fade is never given one (`can_target`), so its own is read where it starts. The one
    /// rule for every reader (the binary's priming looks ahead with it too).
    pub fn acts_on(&self, cue: &Cue) -> Option<CueId> {
        self.temp_targets
            .get(&cue.id)
            .copied()
            .or_else(|| cue.kind.target())
    }

    /// The temporary target of `cue` set by a Target cue, if it has one (QLab's OSC
    /// `tempCueTargetID`).
    pub fn temp_target(&self, cue: CueId) -> Option<CueId> {
        self.temp_targets.get(&cue).copied()
    }

    /// How many times the temporary targets have changed (set, dropped by a reset, cleared by
    /// Reset All): a change means what the binary loads ahead for a cue's target may be stale.
    pub fn temp_target_changes(&self) -> u64 {
        self.temp_target_changes
    }

    /// Drops `cue`'s temporary target, counting the change.
    pub(super) fn drop_temp_target(&mut self, cue: CueId) {
        if self.temp_targets.remove(&cue).is_some() {
            self.temp_target_changes = self.temp_target_changes.wrapping_add(1);
        }
    }

    /// A Target cue `by`: `target` acts on `new` from now on, until it is reset (QLab 5 manual
    /// p. 686). The model is not changed, so the show is not edited. A cue already running
    /// read its target when its action started and keeps acting on that one. As for the other
    /// control cues, these checks act only on out-of-date static problems or on a temporary
    /// target of the Target cue itself.
    fn retarget(&mut self, by: CueId, target: CueId, new: Option<CueId>, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(new) = new else {
            return cx.warn(EngineWarning::NoTarget { cue: by });
        };
        let (Some(by_model), Some(target_model)) = (self.cue_in(ws, by), self.cue_in(ws, target))
        else {
            return;
        };
        let Some(new_model) = ws.target(new) else {
            return cx.warn(EngineWarning::TargetMissing {
                cue: by,
                target: new,
            });
        };
        if !crate::validate::can_target(&by_model.kind, Target::Cue(target_model))
            || crate::validate::retarget_problem(target_model, new_model).is_some()
        {
            return cx.warn(EngineWarning::TargetWrongKind { cue: by, target });
        }
        if target_model.kind.target() == Some(new) {
            self.drop_temp_target(target);
        } else if self.temp_targets.insert(target, new) != Some(new) {
            self.temp_target_changes = self.temp_target_changes.wrapping_add(1);
        }
    }

    /// The time a Load cue (or the `load` transport action) loads `target` to. A negative time
    /// counts back from the end of the target's whole sequence (its auto-continue and
    /// auto-follow chain, pre-waits and actions as a run would time them) as in QLab 5 (manual
    /// pp. 149, 680-681; measured in 5.6.5): further back than the start, or with no known end
    /// (audio not probed yet, an endless group), it loads to the start. An Audio cue that loops
    /// forever ends, for this, after one pass (QLab 5.6.5 measured).
    pub(super) fn load_time(&self, target: CueId, time: f64, cx: &Ctx) -> f64 {
        if time >= 0.0 {
            return time;
        }
        let Some(span) = self.sequence(target, cx).end else {
            return 0.0;
        };
        (self.seconds(span) + time).max(0.0)
    }

    /// Carries out an operation as if it came on sample `at` (never earlier than `now`): a
    /// control cue whose action starts inside the lookahead window acts on its own sample.
    pub(super) fn as_of(
        &mut self,
        at: SampleTime,
        cx: &mut Ctx,
        f: impl FnOnce(&mut Self, &mut Ctx),
    ) {
        let now = cx.now;
        cx.now = now.max(at);
        f(self, cx);
        cx.now = now;
    }

    /// Whether a cue counts as armed: an Arm/Disarm cue's change wins for the rest of the call
    /// that made it (the binary applies it to the model before the next call).
    pub(super) fn is_armed(&self, cue: &Cue) -> bool {
        self.armed.get(&cue.id).copied().unwrap_or(cue.armed)
    }

    /// Whether a cue is passed over as if absent: disarmed (as [`Self::is_armed`] says) with
    /// "skip if disarmed" set.
    pub(super) fn is_skipped(&self, cue: &Cue) -> bool {
        cue.skipped(self.is_armed(cue))
    }

    fn set_armed(&mut self, target: CueId, armed: bool, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, target) else {
            return;
        };
        if self.is_armed(model) == armed {
            return;
        }
        if model.armed == armed {
            self.armed.remove(&target);
        } else {
            self.armed.insert(target, armed);
        }
        cx.out.push(Action::SetArmed { cue: target, armed });
    }

    /// A new call: the binary has applied the last call's `SetArmed` changes to the model,
    /// so the model rules again, including any edit made since.
    pub(super) fn sync_armed(&mut self) {
        self.armed.clear();
        self.armed_lists.clear();
    }

    /// GoTo cue `by`, in the show or auditioned, moves `list`'s playhead.
    pub(super) fn note_go_to(&mut self, by: CueId, list: CueListId, ws: &Workspace) {
        let from = self.place_of(ws, by).and_then(|p| ws.cue_lists.get(p.0));
        self.moved_by
            .entry(list)
            .or_insert(PlayheadMove::GoTo(from.map(|l| l.id)));
    }

    /// GoTo: the playhead of the target's list moves to the target; nothing starts.
    fn go_to(&mut self, by: CueId, target: CueId, cx: &mut Ctx) {
        let ws = cx.ws;
        let list = (self.place_of(ws, target)).and_then(|p| ws.cue_lists.get(p.0));
        let Some(list) = list.map(|l| l.id) else {
            return;
        };
        if let Some(side) = &mut self.side {
            // The playheads are the show's.
            side.asks.push(Ask::GoTo {
                by,
                list,
                cue: Some(target),
            });
            return;
        }
        self.carry_out_go_to(by, list, Some(target), cx);
    }

    /// Starts the list's playhead cue on `at` and moves the playhead past its continue chain.
    /// Does nothing and says why if the playhead stands on no cue, or if the call's chain budget
    /// is spent (a trigger cycle earlier in the call): the start would be dropped, and the
    /// playhead must not move past a cue that never started.
    ///
    /// `route`: an audition's GO moves this playhead as any GO does, and its cue starts among the
    /// auditions.
    pub(super) fn go_on(
        &mut self,
        list: CueListId,
        at: SampleTime,
        route: Route,
        cx: &mut Ctx,
    ) -> Result<(), GoIgnoredReason> {
        let ws = cx.ws;
        let Some(cues) = ws.cue_lists.iter().find(|l| l.id == list).map(|l| &l.cues) else {
            return Err(GoIgnoredReason::UnknownList);
        };
        let mut path = self
            .playhead(list)
            .and_then(|id| playhead::locate(cues, id));
        // A playhead cue that is not in the list was deleted by an edit nobody signalled
        // (edits are not followed on unsignalled calls unless the outline changed): follow it now
        // rather than ignore the GO.
        if path.is_none() && self.playhead(list).is_some() && self.resync_playhead(list, cues, cx) {
            path = self
                .playhead(list)
                .and_then(|id| playhead::locate(cues, id));
        }
        let Some(path) = path else {
            return Err(GoIgnoredReason::NoCue);
        };
        let Some(cue) = path.last().and_then(|&(level, index)| level.get(index)) else {
            return Err(GoIgnoredReason::NoCue);
        };
        // A GO standing on a skipped cue starts nothing: the playhead moves on to the next cue
        // that is there, which this GO does not start (QLab 5.6.5, measured). With none left the
        // GO is ignored as past the end of the list. So in every state of the cue: one still
        // playing (or paused) from before it was disarmed takes no second trigger (or resume)
        // from this GO, which is a move of the playhead only; a trigger aimed at the cue itself
        // (`start_path`) still is its second trigger.
        if self.is_skipped(cue) {
            let Some(next) = playhead::first_present(path, |c| self.is_armed(c)) else {
                return Err(GoIgnoredReason::NoCue);
            };
            let next = next
                .last()
                .and_then(|&(level, index)| level.get(index))
                .map(|c| c.id);
            self.move_playhead_after(list, next, None, cx);
            if route == Route::Show {
                self.auto_load_at_playhead(list, cx);
            }
            return Ok(());
        }
        let room = match route {
            Route::Show => self.budget_left(cx),
            Route::Audition(_) => self.auditions_have_room(cx.now),
        };
        if !room {
            return Err(GoIgnoredReason::ChainLimit);
        }
        match route {
            Route::Show => self.start(cue.id, at, route, cx),
            // Started among the auditions once this engine is done with the call.
            Route::Audition(_) => self.begun = Some(cue.id),
        }
        // The playhead skips the rest of the cue's continue chain, as the model stands now, or
        // enters a "start first and enter" group.
        let next = playhead::after_go(
            &path,
            |c| self.is_armed(c),
            |c| self.has_problems(c.id),
            |c| {
                self.busy(c.id)
                    || self.continued.contains(&c.id)
                    // An audition's GO leaves a group that is auditioning as the show's GO
                    // leaves one that plays in the show.
                    || (route != Route::Show && self.audition_continues(c.id))
            },
        );
        // (Not by the show's own GO on the group: what an earlier run of it fired is forgotten.)
        let gone = (route == Route::Show).then_some(cue.id);
        self.move_playhead_after(list, next, gone, cx);
        // A cue loaded ahead is loaded for the show: an audition's GO leaves it be.
        if route == Route::Show {
            self.auto_load_at_playhead(list, cx);
        }
        Ok(())
    }

    /// Brings the list's playhead up to date with `cues`; returns whether it moved. Only after
    /// an edit nobody signalled, so the cue index still holds what the playhead last saw, if
    /// it holds its positions at all; the playhead keeps the new positions itself (the index
    /// does not know them).
    fn resync_playhead(&mut self, list: CueListId, cues: &[Cue], cx: &mut Ctx) -> bool {
        let tree = self.problems.tree();
        let Some(playhead) = self.playheads.get_mut(&list) else {
            return false;
        };
        let old = playhead
            .take_order()
            .unwrap_or_else(|| tree.list_order(list));
        let (edited, moved) = playhead.follow(&old, playhead::positions(cues));
        if moved {
            cx.out.push(Action::PlayheadChanged {
                list,
                cue: playhead.cue,
            });
        }
        // (Also when the order is the same: a cue moved into the group just before it.)
        self.forget_continues(cx.ws, list, None);
        if edited {
            self.note_unsignalled();
        }
        moved
    }

    /// Where the loop that `cue` was in on sample `go` ends, the cue ending on `end`: known from
    /// the model, for a devamp the audio side has not answered. Counted back from the end through
    /// its slices, as the audio side plans them, at the rate `rate` it plays at. `None` if the
    /// slice under way on `go` did not loop.
    pub(super) fn loop_left(
        &self,
        ws: &Workspace,
        cue: CueId,
        (go, end): (SampleTime, SampleTime),
        rate: Option<f64>,
    ) -> Option<SampleTime> {
        let kind = &self.cue_in(ws, cue)?.kind;
        let (from, to, slices, last) = match kind {
            CueKind::Audio {
                start_time,
                end_time,
                slices,
                last_slice_play_count,
                ..
            } => (*start_time, *end_time, slices, *last_slice_play_count),
            CueKind::Video { timing: t, .. } => {
                (t.start_time, t.end_time, &t.slices, t.last_slice_play_count)
            }
            _ => return None,
        };
        let own = kind.playback_rate().filter(|r| *r > 0.0).unwrap_or(1.0);
        let sample = |t: f64| seconds_to_samples(t / own, self.config.sample_rate());
        let to = to.map(sample);
        let mut marks: Vec<_> = (slices.iter())
            .map(|m| (sample(m.time), m.play_count))
            .filter(|(at, _)| *at > sample(from))
            .collect();
        marks.sort_by_key(|(at, _)| *at);
        marks.dedup_by_key(|(at, _)| *at);
        let inside = marks.partition_point(|(at, _)| to.is_none_or(|to| *at < to));
        let last = marks.get(inside).map_or(last, |(_, count)| *count);
        marks.truncate(inside);
        // Each slice's length and count; the last one's from the whole pass, which counts the
        // slices that play once each.
        let mut start = sample(from);
        let mut parts = Vec::new();
        for (at, count) in marks {
            parts.push((Some(at.saturating_sub(start)), count));
            start = at;
        }
        parts.retain(|(_, count)| *count != PlayCount::Skip);
        if last != PlayCount::Skip {
            let before = parts.iter().filter_map(|(frames, _)| *frames).sum();
            let pass = self.pass_lengths.get(&cue);
            let frames = pass
                .map(|pass| pass.saturating_sub(before))
                .or_else(|| to.map(|to| to.saturating_sub(start)));
            parts.push((frames, last));
        }
        // Samples of the cue's own rate against those it is played in.
        let scale = rate.filter(|r| *r > 0.0).map_or(1.0, |r| r / own);
        let left = ((end.saturating_sub(go)) as f64 * scale).round() as SampleTime;
        let mut after: SampleTime = 0;
        for (frames, count) in parts.into_iter().rev() {
            let whole = match (frames, count) {
                (Some(f), PlayCount::Times(n)) => f.saturating_mul(u64::from(n.get())),
                _ => SampleTime::MAX,
            };
            if left <= after.saturating_add(whole) {
                let after = (after as f64 / scale).round() as SampleTime;
                return (count != PlayCount::ONCE).then_some(end.saturating_sub(after));
            }
            after = after.saturating_add(whole);
        }
        None
    }

    /// Devamp: an audio target's voice leaves its loop (the audio side answers); a looping
    /// playlist finishes its current child and then completes. `by` is the Devamp cue, or `None`
    /// for the target's own second trigger, which warns only `DevampIgnored` when there is
    /// nothing to devamp (QLab: it then does nothing). In the mode "devamp looping cue" an audio
    /// target with slice markers has no loop of its own to leave (all its loops are slices'):
    /// the devamp does nothing but warn `DevampIgnored` (QLab check D7).
    pub(super) fn devamp(
        &mut self,
        by: Option<CueId>,
        target: CueId,
        order: DevampOrder,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        let DevampOrder {
            start_next,
            stop,
            mode,
        } = order;
        let Some(model) = self.cue_in(cx.ws, target) else {
            return;
        };
        let ignored = EngineWarning::DevampIgnored { cue: target };
        let not_running = by.map_or(ignored.clone(), |cue| EngineWarning::TargetNotRunning {
            cue,
            target,
        });
        let wrong_kind = by.map_or(ignored, |cue| EngineWarning::TargetWrongKind {
            cue,
            target,
        });
        let by = by.unwrap_or(target);
        let slices = match &model.kind {
            CueKind::Audio { slices, .. } => Some(slices),
            // A Video cue's loops are planned as an Audio cue's (QLab 5 manual p. 214), so it
            // devamps the same way; the binary works out where the picture leaves its loop.
            CueKind::Video { timing, .. } => Some(&timing.slices),
            _ => None,
        };
        match &model.kind {
            CueKind::Audio { .. } | CueKind::Video { .. } => {
                let slices = slices.map_or(&[][..], Vec::as_slice);
                let now = cx.now;
                // Its end is carried out already but still ahead (the lookahead): the loop is
                // heard and ends there, so the next cue starts there too.
                let playing = matches!(self.slots.get(&target), Some(Slot::Active(r))
                    if matches!(r.voice, Voice::Started { .. }));
                if !playing
                    && let Some(&(end, rate)) = self.ended_ahead.get(&target)
                    && at < end
                {
                    let sliced = mode == DevampMode::LoopingCue && !slices.is_empty();
                    let left = self.loop_left(cx.ws, target, (at, end), rate);
                    let Some(left) = left.filter(|_| !sliced) else {
                        return cx.warn(EngineWarning::DevampIgnored { cue: target });
                    };
                    self.ended_ahead.remove(&target);
                    if start_next {
                        self.continue_after(by, left, cx);
                    }
                    return;
                }
                let Some(Slot::Active(run)) = self.slots.get_mut(&target) else {
                    return cx.warn(not_running);
                };
                // Paused in its action counts: the devamp is kept for the resume (below).
                let in_action = run.broken.is_none()
                    && run.stop_end.is_none()
                    && matches!(run.phase, Phase::Action { .. });
                let Voice::Started { at: started, .. } = run.voice else {
                    return cx.warn(not_running);
                };
                if !in_action {
                    return cx.warn(not_running);
                }
                // "Devamp looping cue" leaves only the cue's own loop; with slice markers every
                // loop is a slice's (QLab check D7). Checked after "not running", as for the
                // other mode. The markers are the model's: the run keeps no copy of the slice
                // table its voice was planned with, so markers edited during playback count
                // here (the voice itself keeps playing its planned slices).
                if mode == DevampMode::LoopingCue && !slices.is_empty() {
                    return cx.warn(EngineWarning::DevampIgnored { cue: target });
                }
                // One devamp at a time: the audio side would ignore a second, and its answer
                // could not be told from the first one's.
                if run.devamp.is_some() {
                    return cx.warn(EngineWarning::DevampIgnored { cue: target });
                }
                // A paused target keeps the devamp and leaves its loop after the resume (user
                // decision 2026-10-25): it is pending like one that was sent before the pause,
                // so the resume sends it for the resumed segment, dated on the resume (see
                // `resume_one`). Holding it rather than sending it to the paused segment as well
                // gives the mixer one devamp, after the resume, instead of two.
                let mut sent = at.max(now);
                if run.paused_at.is_none() {
                    let at = run.commit(at.max(now).max(started));
                    sent = at;
                    cx.out.push(Action::DevampVoice {
                        cue: target,
                        run: run.run,
                        at,
                        stop,
                    });
                }
                run.devamp = Some(DevampWait {
                    by,
                    start_next,
                    stop,
                    sent,
                    at: None,
                });
            }
            CueKind::Group { mode, .. } => {
                let looping = matches!(mode, GroupMode::Playlist { loop_: true, .. });
                match self.slots.get_mut(&target) {
                    Some(Slot::Active(Run {
                        group: Some(g),
                        phase: Phase::Action { .. },
                        broken: None,
                        ..
                    })) if !g.stopping => {
                        if looping && g.playlist.is_some() && g.devamp.is_none() {
                            g.devamp = Some((by, start_next));
                        } else {
                            cx.warn(EngineWarning::DevampIgnored { cue: target });
                        }
                    }
                    _ => cx.warn(not_running),
                }
            }
            _ => cx.warn(wrong_kind),
        }
    }

    /// Feedback: the devamp of this run's voice leaves the loop on `at`.
    pub(super) fn devamp_scheduled(
        &mut self,
        cue: CueId,
        run_id: RunId,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        if let Some(Slot::Active(run)) = self.slots.get_mut(&cue)
            && run.run == run_id
            && let Some(d) = run.devamp.as_mut()
        {
            // Told again when the cue's rate has changed since: the same place in the file is
            // another sample then.
            if d.at.replace(at).is_none() {
                self.move_held(cue, cx);
            }
        }
    }

    /// Feedback: the devamp of this run's voice was not carried out.
    pub(super) fn devamp_ignored(&mut self, cue: CueId, run_id: RunId, cx: &mut Ctx) {
        // Not for a run whose voice ended while it is paused (its end and the devamp's next cue
        // held for the resume, `action_ended`): the voice left its loop, so the answer is late.
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        if run.run != run_id || (run.paused_at.is_some() && run.voice == Voice::None) {
            return;
        }
        let Some(d) = run.devamp.take() else { return };
        // It came too late for the audio side: the loop under way at the GO has ended since.
        let rate = run.rate(d.sent);
        let end = match run.phase {
            Phase::Action { end, .. } if run.paused_at.is_none() => end,
            _ => None,
        };
        let left = end
            .and_then(|end| self.loop_left(cx.ws, cue, (d.sent, end), rate))
            .filter(|left| *left <= cx.now);
        match left {
            Some(left) if d.start_next => self.continue_after(d.by, left, cx),
            Some(_) => {}
            None => cx.warn(EngineWarning::DevampIgnored { cue }),
        }
        self.move_held(cue, cx);
    }
}
