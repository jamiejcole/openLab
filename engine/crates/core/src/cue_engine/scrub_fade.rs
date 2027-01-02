// SPDX-License-Identifier: GPL-3.0-or-later

//! What a scrub of a group does with the Fades that are under way in it. One whose end the new
//! time is past finishes as it would have by then: its levels are at their ends at once, and its
//! end, with the stop of its target, comes by itself: now, or on the resume of a paused group. So
//! until then a scrub back undoes it. One that starts after the new time gives its levels back.

use std::collections::{BTreeMap, BTreeSet};

use crate::cue::{Cue, GroupMode};
use crate::model::CueId;

use super::group::group_mode;
use super::operations::StopHow;
use super::run::{Exit, Phase, Run};
use super::time::SampleTime;
use super::{Ctx, CueEngine};

/// For each Fade that is to stop its target, what it stops if the scrub goes past its end.
pub(super) type Stops = BTreeMap<CueId, Option<CueId>>;

impl CueEngine {
    /// Whether a time in the action of `cue` says what of it plays: not in a group that starts one
    /// child, whose others follow by their continues.
    pub(super) fn has_times(&self, cue: &Cue) -> bool {
        matches!(
            group_mode(cue),
            None | Some(GroupMode::Timeline | GroupMode::Playlist { .. })
        )
    }

    /// The Fades under way in the tree of `cue`.
    fn fades_in(&self, cue: CueId, cx: &Ctx) -> Vec<CueId> {
        let mut tree = self.inside(cue, cx);
        tree.push(cue);
        tree.retain(|id| {
            (self.slots.run(id))
                .is_some_and(|run| run.fade.is_some() && matches!(run.phase, Phase::Action { .. }))
        });
        tree
    }

    /// What the Fades under way in `group` will stop at their ends, as it stands before a scrub.
    pub(super) fn stops_ahead(&self, group: CueId, cx: &Ctx) -> Stops {
        (self.fades_in(group, cx).into_iter())
            .map(|fade| (fade, self.stop_ahead(group, fade, cx)))
            .collect()
    }

    /// What of its target `fade` stops at its end, by the times of the cues in `root`. A target in
    /// `root` that does not play on that sample is left: it starts later, or is over. A playlist
    /// whose child is stopped ends with it.
    fn stop_ahead(&self, root: CueId, fade: CueId, cx: &Ctx) -> Option<CueId> {
        let run = self.slots.run(&fade)?;
        let target = run.fade.as_ref()?.stop_target?;
        let Phase::Action { end: Some(end), .. } = run.phase else {
            return Some(target);
        };
        let over = self.groups_around(cx.ws, target);
        if target != root && !over.contains(&root) {
            return Some(target);
        }
        let around = self.groups_around(cx.ws, fade);
        if around.contains(&target) {
            return Some(self.ends_with(root, target, cx));
        }
        let split = over.iter().position(|g| around.contains(g))?;
        let (inner, common) = (over.get(..split)?, *over.get(split)?);
        let mode = |id: CueId| self.cue_in(cx.ws, id).and_then(group_mode);
        // A playlist has one child at a time, and the Fade is in that.
        if matches!(mode(common), Some(GroupMode::Playlist { .. })) {
            return None;
        }
        let shared = self.slots.run(&common)?;
        let Phase::Action { start, .. } = shared.phase else {
            return Some(target);
        };
        // The last sample before the end, in the time of the group around both.
        let mut time = (shared.stands_on(cx.now).saturating_sub(start))
            .saturating_add(shared.action_offset)
            .saturating_add(end.saturating_sub(run.stands_on(cx.now)))
            .saturating_sub(1);
        let mut parent = common;
        for id in inner.iter().rev().copied().chain([target]) {
            match mode(parent) {
                Some(GroupMode::Timeline) => {}
                Some(GroupMode::Playlist { .. }) => {
                    let order = match self.slots.run(&parent) {
                        Some(Run { group: Some(g), .. }) => g.playlist.as_ref(),
                        _ => None,
                    };
                    let order = order.map(|p| p.order.clone()).unwrap_or_default();
                    let aim = self.aim_in_pass(parent, order, time, cx);
                    time = aim.child.filter(|a| a.cue == id)?.from;
                }
                // It has no time that says what plays.
                _ => return Some(target),
            }
            let model = self.cue_in(cx.ws, id)?;
            if (self.nominal_span(model, 1, cx)).is_some_and(|span| time >= span) {
                return None;
            }
            if id != target {
                time = time.checked_sub(cx.secs(model.pre_wait, &self.config))?;
            }
            parent = id;
        }
        Some(self.ends_with(root, target, cx))
    }

    /// What in `root` ends when `cue` is stopped: `cue`, or the playlists it is the child of.
    fn ends_with(&self, root: CueId, mut cue: CueId, cx: &Ctx) -> CueId {
        while cue != root
            && let Some(parent) = self.parent_of(cx.ws, cue)
            && let Some(GroupMode::Playlist { .. }) =
                self.cue_in(cx.ws, parent).and_then(group_mode)
        {
            cue = parent;
        }
        cue
    }

    /// The Fade `cue`, under way, stands at its end, which is still to come. False for one that goes
    /// round a path and has none: it is left as it is.
    pub(super) fn fade_to_its_end(&mut self, cue: CueId, stops: &Stops, cx: &mut Ctx) -> bool {
        let Some(run) = self.slots.run_mut(&cue) else {
            return false;
        };
        let (Phase::Action { end: Some(_), .. }, Some(fade)) = (run.phase, run.fade.as_mut())
        else {
            return false;
        };
        // Passed already, it stands there, and what it stops was settled from before that.
        if fade.passed.is_none() {
            fade.passed = Some(stops.get(&cue).copied().unwrap_or(fade.stop_target));
            self.scrub_silent(cue, SampleTime::MAX, cx);
        }
        true
    }

    /// The child `child` of `group` does not play at the new time, which is `past` its end or
    /// before its start: the runs of it and of all in it end at once, with nothing after them. Past
    /// it, the Fades under way in it stay until their own ends, now or on the resume.
    pub(super) fn pass_over(
        &mut self,
        group: CueId,
        child: CueId,
        past: bool,
        stops: &Stops,
        cx: &mut Ctx,
    ) {
        let mut keep = BTreeSet::new();
        for fade in self.fades_in(child, cx) {
            if !past {
                // It has not begun: its levels are what they were before it.
                self.move_fade(fade, 0, false, cx);
            } else if self.fade_to_its_end(fade, stops, cx) {
                let around = self.groups_around(cx.ws, fade);
                keep.extend(around.into_iter().take_while(|g| *g != group));
                keep.insert(fade);
            }
        }
        let left = cx.vacated.len();
        if keep.is_empty() {
            self.stop_tree(child, StopHow::Cut, cx);
        } else {
            for id in self.inside(child, cx).into_iter().rev() {
                if !keep.contains(&id) && self.slots.run(&id).is_some() {
                    self.stop_tree(id, StopHow::Cut, cx);
                }
            }
            for id in &keep {
                self.stand_passed(*id, cx);
            }
        }
        // Passed over, not stopped: a group left with nothing to play is over.
        for (_, _, exit) in cx.vacated.iter_mut().skip(left) {
            *exit = Exit::Completed;
        }
        // One the operator had paused by itself would hold up a group that runs.
        if !keep.is_empty()
            && self
                .slots
                .run(&group)
                .is_some_and(|g| g.paused_at.is_none())
        {
            self.resume_tree(child, cx.now, cx);
        }
    }

    /// The run of `cue` is there only for a Fade passed, itself or in it: nothing comes after it.
    fn stand_passed(&mut self, cue: CueId, cx: &Ctx) {
        let length = (self.cue_in(cx.ws, cue)).and_then(|model| self.action_length_of(model, cx));
        let now = cx.now;
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        run.passed = true;
        (run.follow, run.post_wait, run.blend) = (false, None, None);
        let at = run.stands_on(now);
        let Some(g) = run.group.as_mut() else {
            return;
        };
        (g.pending, g.advance) = (None, false);
        if let Some(playlist) = g.playlist.as_mut() {
            playlist.current = None;
        }
        // Its row counts on from its end.
        if let Some(length) = length {
            run.action_offset = length;
            run.phase = Phase::Action {
                start: at,
                end: None,
            };
        }
    }
}
