// SPDX-License-Identifier: GPL-3.0-or-later

//! Following a model edit: cues gone from the workspace are stopped and forgotten, their groups
//! react, and each list's playhead keeps its place.

use std::collections::{BTreeSet, HashSet};

use crate::cue::CueKind;
use crate::cue_index::CueContainer;
use crate::model::{CueId, Workspace};

use super::playhead::{self, Gone, Playhead};
use super::run::{Exit, Phase, Run, Slot};
use super::{Ctx, CueEngine, collect_ids, release};

impl CueEngine {
    // ----- model edits -----

    /// Stops and forgets cues that are no longer in the workspace, then lets their groups react
    /// (and ends groups an edit left with no busy child).
    pub(super) fn sync_model(&mut self, cx: &mut Ctx) {
        self.sync_previews(cx);
        if self.slots.is_empty() && self.tails.is_empty() {
            return;
        }
        // The cue index is in step with the workspace here (the problems followed the edits);
        // with duplicate ids it is not the reference, and the workspace is walked.
        let ws = cx.ws;
        let tree = self.problems.tree();
        let walked: Option<HashSet<CueId>> = tree.has_duplicates().then(|| {
            let mut present = HashSet::new();
            for list in &ws.cue_lists {
                collect_ids(&list.cues, &mut present);
            }
            present
        });
        if walked.is_some() {
            self.whole_show_passes = self.whole_show_passes.saturating_add(1);
        }
        let tree = self.problems.tree();
        let present = |id: &CueId| match &walked {
            Some(present) => present.contains(id),
            None => tree.contains(*id),
        };
        let is_group = |id: CueId| {
            let cue = match &walked {
                Some(_) => ws.find_cue(id),
                None => tree.locate(ws, id),
            };
            cue.is_some_and(|c| matches!(c.kind, CueKind::Group { .. }))
        };
        self.random_cycles.retain(|group, _| present(group));
        self.reverts.retain(|fade, _| present(fade));
        self.continued.retain(|group| present(group));
        // Gone, or now a cue of the other sort (group or not) than the one running: a runtime
        // only fits the kind it was started as.
        let gone: Vec<CueId> = self
            .slots
            .iter()
            .filter(|(id, slot)| {
                !present(id)
                    || matches!(slot, Slot::Active(run) if run.group.is_some() != is_group(**id))
            })
            .map(|(id, _)| *id)
            .collect();
        let rung: BTreeSet<CueId> = (self.tails.values().map(|t| t.cue))
            .filter(|cue| !present(cue))
            .collect();
        self.silence_tails(|_, t| rung.contains(&t.cue), None, cx);
        for cue in gone {
            let before = self.state(cue);
            if let Some(slot) = self.remove_slot(cue, cx.now, Exit::Stopped, cx) {
                release(cue, &slot, false, cx);
            }
            self.report(cue, before, cx.now, cx);
        }
        self.drain(cx);
        // Each round removes at least one group's run and starts nothing; the guard is a second
        // line of defence.
        let mut guard = self.slots.len().saturating_add(1);
        while guard > 0 && self.sweep_groups(cx) {
            guard -= 1;
            self.drain(cx);
        }
    }

    /// A running (or paused) Wait or Fade whose duration was edited takes the new duration, as
    /// QLab 5 does: its action ends at the new length from its start, or at once if it is past
    /// that already (on the resume, if paused). A Fade keeps its rate: its ramps go on as
    /// planned and it lets go of its levels at the new end, where its curve has got to
    /// (`fade_finish`). A Wait cue's pending auto-continue moves to the new end, its post-wait
    /// being its duration. One look per running Wait or Fade.
    pub(super) fn follow_duration_edits(&mut self, cx: &mut Ctx) {
        let ws = cx.ws;
        let tree = self.problems.tree();
        let duplicates = tree.has_duplicates();
        // The new duration, and whether the cue is a Wait.
        let edited = |id: CueId, run: &Run| {
            let (Some(old), Phase::Action { end: Some(_), .. }) = (run.duration, run.phase) else {
                return None;
            };
            if run.is_broken() || run.stop_end.is_some() {
                return None;
            }
            let cue = if duplicates {
                ws.find_cue(id)
            } else {
                tree.locate(ws, id)
            };
            let (duration, wait) = match cue.map(|c| &c.kind) {
                Some(CueKind::Wait { duration }) => (cx.secs(*duration, &self.config), true),
                Some(CueKind::Fade { duration, .. }) => (cx.secs(*duration, &self.config), false),
                _ => return None,
            };
            (duration != old).then_some((duration, wait))
        };
        let mut walk = self.slots.walk(|id, run| edited(id, run).is_some());
        while let Some((id, slot)) = walk.next() {
            let Slot::Active(run) = slot else { continue };
            let (Some((duration, wait)), Phase::Action { start, .. }) =
                (edited(id, run), run.phase)
            else {
                continue;
            };
            run.duration = Some(duration);
            // Not before now: a paused cue is frozen on its pause sample, and the resume moves
            // its end on by the pause.
            let floor = run.paused_at.unwrap_or(cx.now);
            let end = start
                .saturating_add(duration.saturating_sub(run.action_offset))
                .max(floor);
            run.phase = Phase::Action {
                start,
                end: Some(end),
            };
            // A Wait cue's post-wait is its duration, so a pending auto-continue moves with it.
            if wait {
                run.post_wait = run.post_wait.map(|_| end);
                run.post_wait_total = duration;
            }
            if let Some(fade) = run.fade.as_mut() {
                fade.retimed = true;
            }
        }
    }

    /// Follows edits to the cue lists.
    ///
    /// Called once the problems follow the edits, so the engine's cue index is in step with the
    /// workspace. A playhead that keeps its list's positions (after a full rebuild, or while the
    /// index has duplicate ids) compares them with the list's positions now, as it always did.
    /// One that leaves them to the index follows an edit from its footprint: the
    /// index, before it followed the edit, said what the edit touched around the playhead
    /// ([`playhead::Followed`]); with nothing added, removed or moved nothing is read at all.
    /// Both ways place the playhead alike (property-tested against `model_changed`).
    pub(super) fn sync_playheads(&mut self, cx: &mut Ctx) {
        // A cart has no playhead (QLab 5 manual p. 136): its cues are started directly.
        self.playheads
            .retain(|id, _| cx.ws.cue_lists.iter().any(|l| l.id == *id && !l.is_cart()));
        for list in cx.ws.cue_lists.iter().filter(|l| !l.is_cart()) {
            let tree = self.problems.tree();
            let (moved, around) = match self.playheads.get_mut(&list.id) {
                Some(playhead) => {
                    let followed = playhead.followed.take();
                    if let Some(old) = playhead.take_order() {
                        self.whole_show_passes = self.whole_show_passes.saturating_add(1);
                        let (_, moved) = playhead.follow(&old, playhead::positions(&list.cues));
                        // An edit can put the playhead into a group without moving it (the cue
                        // dragged into the group, which can leave the positions' order as it
                        // was) or move it within one (its cue deleted): look whenever edits
                        // are followed.
                        let around = playhead
                            .cue
                            .map(|id| playhead::groups_around(&list.cues, id))
                            .unwrap_or_default();
                        (moved, Some(around))
                    } else if let Some(followed) = followed {
                        let in_list = |id: &CueId| tree.list_of(*id) == Some(list.id);
                        let cue = match playhead.cue {
                            Some(id) if in_list(&id) => Some(id),
                            Some(_) => followed
                                .maybe
                                .iter()
                                .copied()
                                .find(in_list)
                                .or(followed.sure.filter(in_list)),
                            None if followed.was_empty => {
                                tree.kids(CueContainer::List(list.id)).first().copied()
                            }
                            None => None,
                        };
                        let moved = playhead.set(cue);
                        let mut around: Vec<CueId> = cue
                            .map(|id| tree.ancestors(id).collect())
                            .unwrap_or_default();
                        around.reverse();
                        (moved, Some(around))
                    } else {
                        // Nothing added, removed or moved since the playhead last looked: its
                        // list's positions and the groups around it are as they were.
                        (false, None)
                    }
                }
                None => {
                    self.whole_show_passes = self.whole_show_passes.saturating_add(1);
                    let mut playhead = Playhead::new(&list.cues);
                    playhead.gone = Gone::since(self.head_rev.saturating_add(1));
                    self.playheads.insert(list.id, playhead);
                    (true, None)
                }
            };
            if moved {
                self.playhead_changed(list.id, cx);
            }
            if let Some(around) = around {
                self.enter_groups(list.id, around, None);
            }
        }
        // The index holds every list's positions from here, unless it cannot be trusted with
        // them (duplicate ids: it counts each id once, the positions do not).
        let trusted = !self.problems.tree().has_duplicates();
        for list in &cx.ws.cue_lists {
            if let Some(playhead) = self.playheads.get_mut(&list.id) {
                if trusted {
                    playhead.take_order();
                } else if !playhead.keeps_order() {
                    playhead.keep_order(playhead::positions(&list.cues));
                }
            }
        }
    }

    /// Before the cue index follows an edit that added, removed or moved `structural`: each
    /// playhead that leaves its positions to the index notes what the edit touched around it
    /// (`sync_playheads` places it once the index has followed).
    pub(super) fn playheads_before_edit(&mut self, ws: &Workspace, structural: &BTreeSet<CueId>) {
        let tree = self.problems.tree();
        for (list, playhead) in &mut self.playheads {
            // Only one edit is followed between two passes; one already noted stays.
            if !playhead.keeps_order() && playhead.followed.is_none() {
                // A playhead cue the edit did not touch but the workspace no longer has was
                // deleted by an edit nobody signalled (the caller's breach). The footprint
                // knows nothing of it, so keep the old list order and let the pass compare it
                // with the list as it stands, as a full rebuild would.
                let breached = playhead.cue.is_some_and(|c| {
                    !structural.contains(&c)
                        && !tree.ancestors(c).any(|g| structural.contains(&g))
                        && tree.locate(ws, c).is_none()
                });
                if breached {
                    playhead.keep_order(tree.list_order(*list));
                } else {
                    playhead.followed =
                        Some(playhead::followed(tree, *list, playhead.cue, structural));
                }
            }
        }
    }

    /// Before the cue index is rebuilt: each playhead that leaves its positions to the index and
    /// noted nothing about an edit keeps them itself, so `sync_playheads` can compare.
    pub(super) fn keep_playhead_orders(&mut self) {
        let tree = self.problems.tree();
        let mut kept = 0u64;
        for (list, playhead) in &mut self.playheads {
            if !playhead.keeps_order() && playhead.followed.is_none() {
                playhead.keep_order(tree.list_order(*list));
                kept += 1;
            }
        }
        self.whole_show_passes = self.whole_show_passes.saturating_add(kept);
    }
}
