// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace-wide transport: Panic (PB-03), Stop All, Reset All, Pause All and Resume All
//! (PB-04). They reach every cue of every list at every depth through the per-cue operations,
//! so every rule of those holds.

use std::collections::HashSet;

use crate::cue::{Cue, FadeCurve};
use crate::model::{CueId, Workspace};

use super::list_target::Ask;
use super::operations::StopHow;
use super::repeats::Act;
use super::run::{Phase, Run, Slot, Voice};
use super::tails::Tail;
use super::time::{SampleTime, seconds_to_samples};
use super::types::{Action, StopFade};
use super::{Ctx, CueEngine};

/// The panic fade's curve (the workspace setting has only a duration).
pub const PANIC_CURVE: FadeCurve = FadeCurve::Linear;

impl CueEngine {
    /// Everything is stopped: the lists that auditioned cues of this call were to start or load,
    /// and which wait for its end, are not. (The show's start at once.)
    fn drop_waiting_starts(&mut self) {
        if let Some(side) = &mut self.side {
            side.asks.retain(|ask| matches!(ask, Ask::GoTo { .. }));
        }
    }

    /// Everything is paused (or resumed): so is what those lists start, once they do.
    fn hold_waiting_starts(&mut self, on: bool) {
        for ask in self.side.iter_mut().flat_map(|side| &mut side.asks) {
            if let Ask::Go { paused, .. } = ask {
                *paused = on;
            }
        }
    }

    /// The cues that have a runtime, top-level cue by top-level cue in workspace order: each one's
    /// tree depth-first (a group before its children), or, `children_first`, that backwards. Each
    /// id once. Walks the model itself, so even a group whose id is duplicated (an invalid
    /// workspace) has its children reached; the cues at rest cost it a look each and no more, as a
    /// show has thousands of them.
    pub(super) fn under_way(&self, children_first: bool, cx: &Ctx) -> Vec<CueId> {
        let mut left: HashSet<CueId> = self.slots.keys().copied().collect();
        let mut out = Vec::with_capacity(left.len());
        for top in cx.ws.cue_lists.iter().flat_map(|list| &list.cues) {
            if left.is_empty() {
                break;
            }
            let from = out.len();
            if left.remove(&top.id) {
                out.push(top.id);
            }
            if !top.children().is_empty() {
                let inside = crate::tree::descendants(top.children()).map(|c| c.id);
                out.extend(inside.filter(|id| left.remove(id)));
            }
            if children_first && let Some(tree) = out.get_mut(from..) {
                tree.reverse();
            }
        }
        out
    }

    /// The workspace's panic time in samples (0: a panic stops at once).
    pub fn panic_frames(&self, ws: &Workspace) -> SampleTime {
        self.panic_frames_over(ws, None)
    }

    /// The same of a panic over `over` seconds, if it has its own.
    pub fn panic_frames_over(&self, ws: &Workspace, over: Option<f64>) -> SampleTime {
        let seconds = over.unwrap_or(ws.settings.panic_duration);
        seconds_to_samples(seconds, self.config.sample_rate())
    }

    /// Panic: every playing voice fades out to silence by the same end sample, then stops there;
    /// everything else stops at once, so nothing pending fires. A second Panic before that end,
    /// or a duration of 0, stops everything at once, whatever `over` says (`None`: over the
    /// workspace's `panic_duration`). Children go before their groups
    /// (as in Stop), so a group sees which of its children are still fading out.
    pub(super) fn panic(&mut self, over: Option<f64>, cx: &mut Ctx) {
        self.drop_waiting_starts();
        self.ended_ahead.clear();
        let frames = self.panic_frames_over(cx.ws, over);
        let second = self.panic.is_some_and(|(_, end)| cx.now < end);
        let hard = frames == 0 || second;
        let end = cx.now.saturating_add(frames);
        self.panic = (!hard).then_some((cx.now, end));
        // Previews are the operator's own listening, not the show, but Panic means everything
        // stops: they fade out with the show (QLab checks V4, V6).
        self.panic_previews((!hard).then_some(end), cx);
        // Panic leaves nothing ringing.
        self.silence_tails(|_, _| true, (!hard).then_some(end), cx);
        // Only cues with a runtime are touched: with none, the walk of every cue is skipped
        // (closing an idle 2,000-cue doc panics it twice, within one audio block).
        if self.slots.is_empty() {
            return;
        }
        self.with_ducks_held(cx, |e, cx| {
            for cue in e.under_way(true, cx) {
                if !e.slots.contains_key(&cue) {
                    continue;
                }
                if hard {
                    e.stop_one(cue, StopHow::Cut, cx);
                } else {
                    e.panic_one(cue, end, cx);
                }
            }
        });
    }

    /// Stop All: everything stops at once, children before their groups (as in Stop), and so do
    /// the previews. No fade, no panic window (an earlier panic's is over). `how` (`Ring` or
    /// `Cut`): whether effects ring on; what a panic is fading out is cut either way.
    pub(super) fn stop_all(&mut self, how: StopHow, cx: &mut Ctx) {
        self.drop_waiting_starts();
        self.ended_ahead.clear();
        // Also the voices of previews still fading out in a panic.
        self.panic_previews(None, cx);
        self.panic = None;
        self.silence_tails(|_, t| t.fading || how == StopHow::Cut, None, cx);
        if self.slots.is_empty() {
            return;
        }
        self.with_ducks_held(cx, |e, cx| {
            for cue in e.under_way(true, cx) {
                if e.slots.contains_key(&cue) {
                    e.stop_one(cue, how, cx);
                }
            }
        });
    }

    /// Reset All (QLab's sidebar reset, manual pp. 97-98): a hard stop of everything (as Stop
    /// All), then a Reset of every cue that still has a runtime (broken at run time, loaded),
    /// children before their groups; random groups start a fresh cycle and every list's
    /// playhead goes back to its first cue, as when the workspace was opened. Priming the cue
    /// now standing by is the binary's job, as after any playhead move.
    pub(super) fn reset_all(&mut self, cx: &mut Ctx) {
        self.stop_all(StopHow::Cut, cx);
        // Every playhead goes back to its first cue, a GoTo's of this call too.
        if let Some(side) = &mut self.side {
            side.asks.clear();
        }
        if !self.slots.is_empty() {
            for cue in self.under_way(true, cx) {
                if self.slots.contains_key(&cue) {
                    self.reset_one(cue, cx);
                }
            }
        }
        self.slots.forget_outlasted(None);
        // Every output patch's saved levels again (QLab 5 manual pp. 97-98).
        self.reset_patches(cx);
        self.continued.clear();
        self.random_cycles.clear();
        self.reverts.clear();
        // Every Target cue's change is undone (QLab 5 manual pp. 97-98, 686).
        if !self.temp_targets.is_empty() {
            self.temp_targets.clear();
            self.temp_target_changes = self.temp_target_changes.wrapping_add(1);
        }
        // Every row shows its first colour again (QLab 5, manual p. 127).
        for cue in std::mem::take(&mut self.played) {
            cx.out.push(Action::PlayedChanged { cue, played: false });
        }
        let ws = cx.ws;
        for list in &ws.cue_lists {
            let first = super::playhead::positions(&list.cues).first().copied();
            self.move_playhead(list.id, first, cx);
        }
    }

    /// A lost device: every active run stops at once, children before their groups, so
    /// nothing scheduled before the loss starts by itself after the device returns. Loaded cues
    /// and settled broken cues stay as they are.
    pub(super) fn device_lost(&mut self, cx: &mut Ctx) {
        self.drop_waiting_starts();
        self.silence_tails(|_, _| true, None, cx);
        // The previews a panic was fading out are silent now.
        self.cut_panicked_previews(|_| true, 0, cx);
        self.ended_ahead.clear();
        self.with_ducks_held(cx, |e, cx| {
            for cue in e.under_way(true, cx) {
                // Children come first: a group whose child the loss left paused shows
                // paused with it rather than stopped.
                if matches!(e.slots.get(&cue), Some(Slot::Active(_)))
                    && !e.end_group_as_lost(cue, cx.now, cx)
                {
                    e.stop_one(cue, StopHow::Cut, cx);
                }
            }
        });
    }

    /// One cue's part of a panic ending on `end`: a playing voice fades out to `end` (one already
    /// fading out that ends sooner keeps its fade); a group in its action whose children are
    /// fading out waits for them; anything else stops at once.
    fn panic_one(&mut self, cue: CueId, end: SampleTime, cx: &mut Ctx) {
        // Fading out in this panic already: looked at first, so it does not count as changed
        // (`repeats.rs`).
        if matches!(self.slots.get(&cue), Some(Slot::Active(r))
            if r.panicked && r.group.is_none() && r.stop_end.is_some_and(|e| e <= end))
        {
            return;
        }
        let before = self.state(cue);
        let now = cx.now;
        let rate = self.config.sample_rate().get();
        self.release_moved_runs(cue, cx.ws);
        let busy_children = self.any_busy_child(cue);
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return self.stop_one(cue, StopHow::Cut, cx);
        };
        if !panic_keeps(run, busy_children, now, end) {
            return self.stop_one(cue, StopHow::Cut, cx);
        }
        match (run.voice, run.group.as_mut()) {
            (_, Some(g)) => {
                g.stopping = true;
                g.devamp = None;
                run.post_wait = None;
                run.follow = false;
                run.panicked = true;
                self.report(cue, before, now, cx);
            }
            (Voice::Started { at: started, .. }, None) => {
                // Part of the panic either way (see `Run::panicked`).
                run.panicked = true;
                if run.stop_end.is_some_and(|e| e <= end) {
                    return;
                }
                let at = run.commit(now.max(started));
                cx.out.push(Action::StopVoice {
                    cue,
                    run: run.run,
                    at,
                    fade: Some(StopFade {
                        frames: end - at,
                        curve: PANIC_CURVE,
                    }),
                    ring: false,
                });
                run.stop_end = Some(end);
                super::others::hold_duck(cue, run, at, rate, cx);
                run.post_wait = None;
                run.follow = false;
                // Its Devamp cue's next cue must not start during the panic.
                run.devamp = None;
                self.report(cue, before, now, cx);
            }
            _ => self.stop_one(cue, StopHow::Cut, cx),
        }
    }

    /// Whether the panic of `cue` that a trigger at `now` would set off (its own panic, ending
    /// `end`) leaves its run going rather than stopping it at once: [`panic_keeps`] for it and,
    /// for a group, for the children that would be left fading out, worked out children before
    /// their groups as [`Self::panic_tree`] goes. Changes nothing.
    pub(super) fn panic_tree_keeps(&self, cue: &Cue, now: SampleTime, end: SampleTime) -> bool {
        let tree = self.problems.tree();
        // The runs left fading out so far, with the group each started in.
        let mut kept: Vec<(CueId, Option<CueId>)> = Vec::new();
        let keeps = |id: CueId, kept: &[(CueId, Option<CueId>)]| {
            let Some(Slot::Active(run)) = self.slots.get(&id) else {
                return None;
            };
            // As `release_moved_runs`: a run that started in `id` but was moved out of it is
            // not waited on.
            let busy = kept.iter().any(|(k, started_in)| {
                *started_in == Some(id) && tree.ancestors(*k).any(|a| a == id)
            });
            panic_keeps(run, busy, now, end).then_some(run.started_in)
        };
        for id in super::group::descendants(cue).into_iter().rev() {
            if let Some(started_in) = keeps(id, &kept) {
                kept.push((id, started_in));
            }
        }
        keeps(cue.id, &kept).is_some()
    }

    /// One press of a cue's panic: a second press on a cue already fading out in a panic stops
    /// it at once (QLab check Q7), else it fades. The cues it sets fading are noted for the rest
    /// of the batch, whose later items count them as not yet panicked: a batch of a group and
    /// its child is one press of each, so the child fades with its group instead of being cut.
    pub(super) fn press_panic(&mut self, cue: CueId, cx: &mut Ctx) {
        if self.fading_in_panic(cue, cx) {
            return self.stop_tree(cue, StopHow::Cut, cx);
        }
        let mut tree = self.inside(cue, cx);
        tree.push(cue);
        let calm: Vec<CueId> = (tree.into_iter())
            .filter(|id| match self.slots.get(id) {
                Some(Slot::Active(r)) => !r.panicked,
                _ => (self.panic_tails(|cue| cue == *id).iter()).any(|t| !t.fading),
            })
            .collect();
        self.panic_tree(cue, cx);
        for id in calm {
            let fades = match self.slots.get(&id) {
                Some(Slot::Active(r)) => r.panicked,
                _ => (self.panic_tails(|cue| cue == id).iter()).any(|t| t.fading),
            };
            if fades {
                self.batch_panicked.insert(id);
            }
        }
    }

    /// A press of `PanicCue` is a second one when the cue itself is fading out in a panic (a
    /// workspace Panic or its own), or it has active descendants and every one of them is. A group
    /// with only some children already fading is on its first press: the rest fade. A cue an
    /// earlier item of the same batch set fading does not count as fading (`press_panic`).
    pub(super) fn fading_in_panic(&self, cue: CueId, cx: &Ctx) -> bool {
        let panicked = |id: &CueId| match self.slots.get(id) {
            Some(Slot::Active(run)) => Some(run.panicked && !self.batch_panicked.contains(id)),
            _ => None,
        };
        if panicked(&cue) == Some(true) {
            return true;
        }
        let inside = self.inside(cue, cx);
        let below: Vec<bool> = inside.iter().filter_map(panicked).collect();
        if !below.is_empty() || panicked(&cue).is_some() {
            return !below.is_empty() && below.iter().all(|p| *p);
        }
        // Nothing of it runs: what it still sounds of ended runs, all fading out.
        let tails = self.panic_tails(|c| c == cue || inside.contains(&c));
        let fades = |t: &&Tail| t.fading && !self.batch_panicked.contains(&t.cue);
        !tails.is_empty() && tails.iter().all(fades)
    }

    /// What the cues `of` still sound of runs that have ended, as a press of a cue's panic is judged
    /// by it: the show's, and only with none of it a preview's, which must not change what the press
    /// does to the show.
    fn panic_tails(&self, of: impl Fn(CueId) -> bool) -> Vec<&Tail> {
        let (previews, show): (Vec<_>, Vec<_>) = (self.tails.values())
            .filter(|t| of(t.cue))
            .partition(|t| t.preview);
        if show.is_empty() { previews } else { show }
    }

    /// One cue's own panic (its second-trigger option): the cue and everything in it as in a
    /// Panic, ending `panic_duration` from now (0: at once). Not a workspace panic: other cues and
    /// `panic_end` are untouched. Its cues count as fading out in a panic, so a further trigger
    /// restarts them.
    pub(super) fn panic_tree(&mut self, cue: CueId, cx: &mut Ctx) {
        let frames = self.panic_frames(cx.ws);
        if frames == 0 {
            return self.stop_tree(cue, StopHow::Cut, cx);
        }
        let end = cx.now.saturating_add(frames);
        let inside = self.inside_for(Act::Panic, cue, cx);
        self.with_ducks_held(cx, |e, cx| {
            for id in inside.into_iter().rev() {
                if e.slots.contains_key(&id) {
                    e.panic_one(id, end, cx);
                }
            }
            e.panic_one(cue, end, cx);
        });
        self.act_done(Act::Panic, cue);
        self.silence_tree(cue, Some(end), cx);
    }

    /// Pause All: pauses every active cue, groups before their children (as Pause does), and
    /// every preview (QLab check V4).
    pub(super) fn pause_all(&mut self, cx: &mut Ctx) {
        self.hold_waiting_starts(true);
        // With nothing left to pause (asked for again) the walk of every cue is skipped.
        let plays = |slot: &Slot| matches!(slot, Slot::Active(run) if run.paused_at.is_none());
        if self.slots.values().any(plays) {
            for cue in self.under_way(false, cx) {
                self.pause_one(cue, cx);
            }
        }
        self.pause_previews(cx);
    }

    /// Resume All: resumes every paused cue, however it was paused (QLab), outermost first so a
    /// group resumes with its children.
    pub(super) fn resume_all(&mut self, cx: &mut Ctx) {
        self.hold_waiting_starts(false);
        for cue in self.under_way(false, cx) {
            // A group resumed earlier in this loop has already resumed this one.
            let paused = self
                .slots
                .run(&cue)
                .is_some_and(|run| run.paused_at.is_some());
            if paused || self.is_lost(cue) {
                self.resume_tree(cue, cx.now, cx);
            }
        }
        self.resume_previews(cx);
    }

    /// The sample the panic fade under way ends on: a Panic before it stops everything at once.
    pub fn panic_end(&self) -> Option<SampleTime> {
        self.panic.map(|(_, end)| end)
    }
}

/// What a panic ending on `end`, as of `now`, does with one run (the single test for both a
/// panic and the playlist mark): true when the run goes on, a group in its action waiting for
/// `busy_children` still fading out, or a voice in its action fading out to `end` (or keeping a
/// stop fade that ends sooner). Anything else stops at once: a pre-wait, a paused
/// or broken run, a cue with no voice playing (a Wait, a Fade, a Memo), a group with no child
/// fading out, a voice that would only start on or after `end`.
pub(super) fn panic_keeps(
    run: &Run,
    busy_children: bool,
    now: SampleTime,
    end: SampleTime,
) -> bool {
    if run.is_broken() || run.paused_at.is_some() || !matches!(run.phase, Phase::Action { .. }) {
        return false;
    }
    match (run.voice, &run.group) {
        (_, Some(_)) => busy_children,
        (Voice::Started { at: started, .. }, None) => {
            run.stop_end.is_some_and(|e| e <= end) || now.max(started).max(run.committed) < end
        }
        _ => false,
    }
}
