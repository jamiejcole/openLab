// SPDX-License-Identifier: GPL-3.0-or-later

//! Group cues (CT-22): how a group's action runs its children, when it completes, and how
//! operations on a group reach its descendants.

use std::collections::{BTreeSet, HashSet};

use crate::cue::{ContinueMode, Cue, CueKind, GroupMode};
use crate::cue_index::CueContainer;
use crate::model::{CueId, Workspace};
use crate::tree;

use super::audition::Route;
use super::operations::StopHow;
use super::repeats::Act;
use super::run::{Exit, GroupRun, Halt, Lost, Phase, PlaylistRun, Run, Slot};
use super::time::SampleTime;
use super::types::EngineWarning;
use super::{Ctx, CueEngine};

/// A cue's sequence (see [`CueEngine::sequence`]).
pub(super) struct Sequence {
    /// The cues in start order, each with the sample from the first cue's start it starts on.
    pub cues: Vec<(CueId, SampleTime)>,
    /// The sample from the first cue's start the last of them ends on; `None` if unknown.
    pub end: Option<SampleTime>,
}

/// A random group's round-robin memory (engine only: not saved, gone with the engine).
#[derive(Clone, Debug, Default)]
pub(super) struct RandomCycle {
    /// Children picked in the current cycle.
    played: BTreeSet<CueId>,
    /// The child picked last, so a new cycle does not open with it.
    last: Option<CueId>,
}

/// The ids of the groups around `cue`, nearest first (the first place it occurs).
pub(super) fn ancestors(ws: &Workspace, cue: CueId) -> Vec<CueId> {
    let mut out = Vec::new();
    let Some(path) = tree::find_path(ws, cue) else {
        return out;
    };
    let Some((parents, _)) = path.split() else {
        return out;
    };
    let Some(mut level) = ws.cue_lists.get(path.list).map(|l| l.cues.as_slice()) else {
        return out;
    };
    for &i in parents {
        let Some(group) = level.get(i) else {
            break;
        };
        out.push(group.id);
        level = group.children();
    }
    out.reverse();
    out
}

/// Every cue inside `cue`, depth-first, parents before children. Iterative.
pub(super) fn descendants(cue: &Cue) -> Vec<CueId> {
    let mut out = Vec::new();
    let mut stack: Vec<std::slice::Iter<'_, Cue>> = vec![cue.children().iter()];
    while let Some(level) = stack.last_mut() {
        match level.next() {
            Some(child) => {
                out.push(child.id);
                stack.push(child.children().iter());
            }
            None => {
                stack.pop();
            }
        }
    }
    out
}

fn group_mode(cue: &Cue) -> Option<GroupMode> {
    match &cue.kind {
        CueKind::Group { mode, .. } => Some(*mode),
        _ => None,
    }
}

impl CueEngine {
    /// The groups around `cue`, innermost first: [`ancestors`], by the cue index.
    pub(super) fn groups_of(&self, ws: &Workspace, cue: CueId) -> Vec<CueId> {
        self.place_of(ws, cue).map_or_else(Vec::new, |p| p.1)
    }

    /// Whether a cue's continue mode triggers its next sibling: always at the top level, in the
    /// "start first" modes and in random groups (QLab 5: the chosen child's own continue fires);
    /// timeline and playlist groups run their children themselves and ignore the children's
    /// continue modes.
    pub(super) fn chains_siblings(&self, ws: &Workspace, cue: CueId) -> bool {
        let parent = (self.groups_of(ws, cue).first()).and_then(|g| self.cue_in(ws, *g));
        match parent.and_then(group_mode) {
            None
            | Some(
                GroupMode::StartFirstAndEnter
                | GroupMode::StartFirstAndGoToNext
                | GroupMode::StartRandom,
            ) => true,
            Some(GroupMode::Timeline | GroupMode::Playlist { .. }) => false,
        }
    }

    /// The continue mode that applies to `model` where it stands.
    pub(super) fn effective_continue(&self, ws: &Workspace, model: &Cue) -> ContinueMode {
        if self.chains_siblings(ws, model.id) {
            model.continue_mode
        } else {
            ContinueMode::DoNotContinue
        }
    }

    /// Whether the cue has a runtime that keeps its group running: active, paused, stopping, or
    /// broken with a continue still pending.
    pub(super) fn busy(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(_)))
    }

    /// Whether a run that started as a child of the group is busy, wherever the cue has been
    /// moved since: the group waits on the runs that started in it (a cue dragged out keeps it
    /// waiting until it ends; one dragged in while it ran does not). A run under the group's own
    /// id (a duplicate id in an invalid workspace) does not count, or the group would keep
    /// itself running.
    pub(super) fn any_busy_child(&self, group: CueId) -> bool {
        if self.runs_no_children(group) {
            return false;
        }
        self.slots.any_started_in(group)
    }

    /// The run of `cue` is no group's, so no run started in it. Told without looking at the other
    /// runs, as a stop of very many cues asks for each.
    fn runs_no_children(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(run)) if run.group.is_none())
    }

    /// The list `cue` is in, by its place, and the groups around it, nearest first; by the index
    /// ([`Self::cue_in`]), as it is asked of each cue that runs.
    pub(super) fn place_of(&self, ws: &Workspace, cue: CueId) -> Option<(usize, Vec<CueId>)> {
        let tree = self.problems.tree();
        if !tree.has_duplicates() && tree.locate(ws, cue).is_some() {
            let list = tree.list_of(cue)?;
            let at = ws.cue_lists.iter().position(|l| l.id == list)?;
            return Some((at, tree.ancestors(cue).collect()));
        }
        Some((tree::find_path(ws, cue)?.list, ancestors(ws, cue)))
    }

    /// The cues after `cue` among its siblings; by the index, as every continue asks.
    pub(super) fn after<'w>(&self, ws: &'w Workspace, cue: CueId) -> &'w [Cue] {
        let tree = self.problems.tree();
        let by_index = || {
            let siblings = match tree.container(cue)? {
                CueContainer::List(id) => &ws.cue_lists.iter().find(|l| l.id == id)?.cues,
                CueContainer::Group(id) => tree.locate(ws, id)?.children(),
            };
            let at = tree.position(cue)?;
            // A record out of date names another cue there.
            let here = !tree.has_duplicates() && siblings.get(at)?.id == cue;
            siblings.get(at.checked_add(1)?..).filter(|_| here)
        };
        let by_search = || {
            let path = tree::find_path(ws, cue)?;
            let (parents, index) = path.split()?;
            tree::container(ws, path.list, parents)?.get(index.checked_add(1)?..)
        };
        by_index().or_else(by_search).unwrap_or_default()
    }

    /// Lets go of the runs that started in `group` but whose cues have been moved out of it: the
    /// group stops waiting on them and their ends no longer reach it. Called when the group is
    /// stopped (a stop or panic reaches only its own tree, so it must not wait on cues outside
    /// it), and when its run starts or ends (so a run of the group never waits on cues moved out
    /// before it).
    pub(super) fn release_moved_runs(&mut self, group: CueId, ws: &Workspace) {
        if self.runs_no_children(group) || !self.slots.any_started_in(group) {
            return;
        }
        let inside: HashSet<CueId> = self
            .cue_in(ws, group)
            .map(descendants)
            .unwrap_or_default()
            .into_iter()
            .collect();
        for id in self.slots.started_in(group) {
            if !inside.contains(&id)
                && let Some(Slot::Active(run)) = self.slots.get_mut(&id)
            {
                run.started_in = None;
            }
        }
    }

    /// The group's action has started on `at`: start its children per its mode. If none ends up
    /// busy (no children, all broken, chain limit), the action completes at once. A child that is
    /// broken when the group gets to it is skipped and does not keep the group from
    /// auto-following (QLab 5); only a child that breaks while it runs does (`child_left`).
    pub(super) fn start_children(&mut self, group: CueId, at: SampleTime, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(CueKind::Group { mode, children }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return;
        };
        // A stopping group never starts children (a stop before the action ends the run at
        // once; this only guards that rule).
        if matches!(self.slots.get(&group), Some(Slot::Active(run)) if run.is_group_stopping()) {
            return;
        }
        // Loaded to a time at or past its nominal span, a playlist or random group has nothing
        // left to play: its action ends at once and its post-wait counts from the load time.
        // A span that is unknown (unprobed audio) or endless (a looping playlist)
        // clamps nothing.
        let offset = match self.slots.get(&group) {
            Some(Slot::Active(run)) => run.action_offset,
            _ => 0,
        };
        let spent = |span: Option<SampleTime>| offset > 0 && span.is_some_and(|s| offset >= s);
        let route = self.route_of(group);
        match mode {
            GroupMode::Timeline => {
                for child in children {
                    self.start(child.id, at, route, cx);
                }
            }
            GroupMode::StartFirstAndEnter | GroupMode::StartFirstAndGoToNext => {
                // A skipped child is not there: the first is the first that is.
                if let Some(first) = children.iter().find(|c| !self.is_skipped(c)) {
                    self.start(first.id, at, route, cx);
                }
            }
            GroupMode::Playlist { loop_, .. } => {
                if !self.playlist_spent(children, *loop_, offset, cx) {
                    self.playlist_next(group, at, cx);
                }
            }
            GroupMode::StartRandom => {
                if let Some(child) = self.pick_random(group, children) {
                    let span = children
                        .iter()
                        .find(|c| c.id == child)
                        .and_then(|c| self.nominal_span(c, 1, cx));
                    if !spent(span) {
                        self.start(child, at, route, cx);
                    }
                }
            }
        }
        if !self.any_busy_child(group) {
            self.resolve_group(group, Exit::Completed, at, cx);
        }
    }

    /// Whether a playlist loaded to `offset` samples into its action is at or past its nominal
    /// span, so its start plays no child. A span that is unknown (unprobed audio) or endless
    /// (a looping playlist) is never spent.
    pub(super) fn playlist_spent(
        &self,
        children: &[Cue],
        loop_: bool,
        offset: SampleTime,
        cx: &Ctx,
    ) -> bool {
        if offset == 0 || loop_ {
            return false;
        }
        children
            .iter()
            .try_fold(0, |acc: SampleTime, c| {
                Some(acc.saturating_add(self.nominal_span(c, 1, cx)?))
            })
            .is_some_and(|span| offset >= span)
    }

    /// One child, round-robin as in QLab 5: every playable child (armed, without static
    /// problems, not already busy) plays once before any plays again. Candidates are the
    /// playable children not yet picked in the current cycle, as the group stands now (a child
    /// added mid-cycle joins it, a removed or disarmed one drops out); when none is left a new
    /// cycle starts, which never opens with the child picked last when there is another. With
    /// no playable child at all the same rule runs over every child that is not skipped (a
    /// disarmed child with "skip if disarmed"), so one child is picked whenever there is one
    /// (its start then reports it disarmed or broken).
    fn pick_random(&mut self, group: CueId, children: &[Cue]) -> Option<CueId> {
        let playable: Vec<CueId> = children
            .iter()
            .filter(|c| {
                self.is_armed(c)
                    && !self.has_problems(c.id)
                    && !self.busy(c.id)
                    && !self.plays_in_show(c.id)
            })
            .map(|c| c.id)
            .collect();
        let pool = if playable.is_empty() {
            // A skipped child is not there at all, so it is never the one picked.
            children
                .iter()
                .filter(|c| !self.is_skipped(c))
                .map(|c| c.id)
                .collect()
        } else {
            playable
        };
        let cycle = self.random_cycles.entry(group).or_default();
        // Children removed since are forgotten, so the memory stays as small as the group.
        cycle
            .played
            .retain(|id| children.iter().any(|c| c.id == *id));
        let mut candidates: Vec<CueId> = pool
            .iter()
            .copied()
            .filter(|id| !cycle.played.contains(id))
            .collect();
        if candidates.is_empty() {
            cycle.played.clear();
            candidates = pool
                .iter()
                .copied()
                .filter(|id| pool.len() < 2 || Some(*id) != cycle.last)
                .collect();
        }
        let pick = *candidates.get(self.rng.below(candidates.len()))?;
        cycle.played.insert(pick);
        cycle.last = Some(pick);
        Some(pick)
    }

    /// Starts the playlist's next child on `at` (its first when nothing has played yet); a
    /// devamped playlist starts none, so it completes with its current child. Broken
    /// children are skipped; after the last child a looping playlist starts a new pass (shuffled
    /// afresh). Stops trying after a pass in which nothing could start, or when the chain budget
    /// is spent, so a playlist of broken or zero-length children cannot spin.
    fn playlist_next(&mut self, group: CueId, at: SampleTime, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, shuffle },
            children,
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return;
        };
        let ids: Vec<CueId> = children.iter().map(|c| c.id).collect();
        let mut state = match self.slots.get_mut(&group) {
            Some(Slot::Active(Run {
                group: Some(g),
                paused_at: None,
                phase: Phase::Action { .. },
                ..
            })) if !g.stopping && g.devamp.is_none() && g.halt.is_none() => g.playlist.take(),
            _ => return,
        };
        // A pass began in this call: ending it again means a whole pass in which nothing started.
        let mut wrapped = false;
        let mut attempts = ids.len().saturating_mul(2).saturating_add(2);
        let mut playing = None;
        while attempts > 0 {
            attempts -= 1;
            // Leave a few starts for the group's own continue (see `PLAYLIST_RESERVE`).
            if cx.budget <= super::PLAYLIST_RESERVE {
                cx.warn_cut(group, cx.limit);
                break;
            }
            let next = match state.as_mut() {
                None => None,
                Some(p) if p.order.is_empty() => {
                    // After the current child as the group stands now; if it has left the group,
                    // the child that took its place.
                    let index = p
                        .current
                        .and_then(|(c, _)| ids.iter().position(|i| *i == c))
                        .map_or(p.index, |i| i.saturating_add(1));
                    ids.get(index).map(|id| (*id, index))
                }
                Some(p) => {
                    let start = if p.current.is_some() {
                        p.pos.saturating_add(1)
                    } else {
                        p.pos
                    };
                    p.order
                        .iter()
                        .enumerate()
                        .skip(start)
                        .find(|(_, id)| ids.contains(id))
                        .map(|(pos, id)| (*id, pos))
                }
            };
            let (child, index) = match next {
                Some(n) => n,
                None => {
                    // Start of the run, or the end of a pass.
                    let first_pass = state.is_none();
                    if ids.is_empty() || (!first_pass && (!loop_ || wrapped)) {
                        break;
                    }
                    wrapped = true;
                    let mut order = Vec::new();
                    if *shuffle {
                        order = ids.clone();
                        self.rng.shuffle(&mut order);
                        // A new pass never opens with the child that closed the last one.
                        let last = state.as_ref().and_then(|p| p.current).map(|(c, _)| c);
                        if order.len() > 1 && order.first().copied() == last {
                            let j = self.rng.below(order.len() - 1).saturating_add(1);
                            order.swap(0, j);
                        }
                    }
                    state = Some(PlaylistRun {
                        current: None,
                        index: 0,
                        order,
                        pos: 0,
                    });
                    continue;
                }
            };
            let Some(p) = state.as_mut() else {
                break;
            };
            if p.order.is_empty() {
                p.index = index;
            } else {
                p.pos = index;
            }
            p.current = None;
            self.start(child, at, self.route_of(group), cx);
            if let Some(Slot::Active(run)) = self.slots.get(&child) {
                playing = Some((child, run.seq));
                break;
            }
            // Mark it passed, so the next attempt moves on from it.
            p.current = Some((child, u64::MAX));
            if cx.budget == 0 {
                break;
            }
        }
        if let Some(p) = state.as_mut() {
            p.current = playing;
        }
        if let Some(Slot::Active(Run { group: Some(g), .. })) = self.slots.get_mut(&group) {
            g.playlist = state;
        }
    }

    /// Second trigger "play next" / "play previous" (`back`) on a playlist group playing a child
    /// (in its action, not stopping or devamped; a paused one too): the child playing
    /// is hard-stopped and the one after (before) it starts on `at`, wrapping when the playlist
    /// loops. Without loop, "next" after the last child completes the group (as if that child
    /// had ended) and "previous" on the first child stops the group (QLab check S4). Shuffled, the
    /// pass's order is followed (a new pass after its end, as usual; "previous" from its first
    /// child wraps to its last with loop, and stops the group without). A paused playlist
    /// resumes on the new child. The new child's
    /// start is charged to the chain budget like any playlist move.
    pub(super) fn playlist_skip(&mut self, group: CueId, back: bool, at: SampleTime, cx: &mut Ctx) {
        let state = self.state(group);
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return cx.warn(EngineWarning::TriggerIgnored { cue: group, state });
        };
        let ids: Vec<CueId> = children.iter().map(|c| c.id).collect();
        let (current, paused) = match self.slots.get(&group) {
            Some(Slot::Active(Run {
                group: Some(g),
                phase: Phase::Action { .. },
                paused_at,
                ..
            })) if !g.stopping && g.devamp.is_none() && g.skipped != Some(at) => {
                match &g.playlist {
                    Some(p) => (p.current, paused_at.is_some()),
                    None => return cx.warn(EngineWarning::TriggerIgnored { cue: group, state }),
                }
            }
            _ => return cx.warn(EngineWarning::TriggerIgnored { cue: group, state }),
        };
        // The child playing is stopped only if the next one can be started (see
        // `PLAYLIST_RESERVE`), so a cut chain leaves the playlist as it was.
        if !self.budget_left(cx) || cx.budget <= super::PLAYLIST_RESERVE {
            return cx.warn_cut(group, cx.limit);
        }
        let loop_ = *loop_;
        // Children a start would refuse at once (static problems, disarmed, broken): going back
        // passes over them, as going forward does.
        let playable: Vec<CueId> = children
            .iter()
            .filter(|c| {
                self.is_armed(c)
                    && !self.has_problems(c.id)
                    && !matches!(self.slots.get(&c.id), Some(Slot::Broken(_)))
            })
            .map(|c| c.id)
            .collect();
        if let Some(Slot::Active(Run {
            group: Some(g),
            phase,
            ..
        })) = self.slots.get_mut(&group)
        {
            g.skipped = Some(at);
            // The operator moves a halted playlist on: it plays on from here, and its action
            // lasts while its children do again.
            if g.halt.take().is_some()
                && let Phase::Action { start, .. } = *phase
            {
                *phase = Phase::Action { start, end: None };
            }
        }
        self.as_of(at, cx, |e, cx| {
            // "Previous" with no child before the current one (and no loop to wrap round) stops
            // the playlist (QLab check S4).
            if back && !e.playlist_rewind(group, &ids, &playable, loop_) {
                return e.stop_tree(group, StopHow::Ring, cx);
            }
            if let Some((child, _)) = current
                && matches!(e.slots.get(&child), Some(Slot::Active(_)))
            {
                e.stop_tree(child, StopHow::Ring, cx);
            }
            if paused {
                // Whatever the paused playlist owed is replaced by the move asked for here.
                if let Some(Slot::Active(Run { group: Some(g), .. })) = e.slots.get_mut(&group) {
                    g.advance = false;
                }
                e.resume_tree(group, at, cx);
            }
            e.playlist_next(group, at, cx);
            if !e.any_busy_child(group) {
                let now = cx.now;
                e.resolve_group(group, Exit::Completed, now, cx);
            }
        });
    }

    /// Sets a playlist's position so that its next move starts the child before the current one
    /// (see `playlist_skip`). Returns `false`, changing nothing, when there is none: no playable
    /// child before the current one and no loop to wrap round.
    fn playlist_rewind(
        &mut self,
        group: CueId,
        ids: &[CueId],
        playable: &[CueId],
        loop_: bool,
    ) -> bool {
        let Some(Slot::Active(Run { group: Some(g), .. })) = self.slots.get_mut(&group) else {
            return true;
        };
        let Some(p) = g.playlist.as_mut() else {
            return true;
        };
        if p.order.is_empty() {
            // A current child removed from the group: `index` is where it stood.
            let here = p
                .current
                .and_then(|(c, _)| ids.iter().position(|i| *i == c))
                .unwrap_or(p.index);
            let valid = |i: &usize| ids.get(*i).is_some_and(|id| playable.contains(id));
            let len = ids.len();
            // The playable child before; with loop, wrapping to the last; else none (the
            // playlist stops). With loop and none playable: where it was.
            let before = (0..here).rev().find(valid);
            if before.is_none() && !loop_ {
                return false;
            }
            p.index = before
                .or_else(|| (0..len).rev().find(valid))
                .unwrap_or(here.min(len.saturating_sub(1)));
        } else {
            let order = &p.order;
            let valid = |pos: &usize| order.get(*pos).is_some_and(|id| playable.contains(id));
            let len = order.len();
            let before = (0..p.pos).rev().find(valid);
            if before.is_none() && !loop_ {
                return false;
            }
            p.pos = before
                .or_else(|| (0..len).rev().find(valid))
                .unwrap_or(p.pos);
        }
        p.current = None;
        true
    }

    /// A restarted cue (run `seq` before) that was its playlist's current child stays the current
    /// child with its new run, so the playlist moves on when the new run ends.
    pub(super) fn keep_playlist_place(&mut self, cue: CueId, seq: u64, cx: &Ctx) {
        let Some(Slot::Active(run)) = self.slots.get(&cue) else {
            return;
        };
        let fresh = run.seq;
        if let Some(&parent) = ancestors(cx.ws, cue).first()
            && let Some(Slot::Active(Run {
                group: Some(GroupRun {
                    playlist: Some(p), ..
                }),
                ..
            })) = self.slots.get_mut(&parent)
            && p.current == Some((cue, seq))
        {
            p.current = Some((cue, fresh));
        }
    }

    /// The action of `cue` (run `seq`, started as a child of `started_in`) completed, or it
    /// broke, on `at`: the playlist the run started in moves on to its next child (also if the
    /// cue was dragged out of it meanwhile); a playlist that is not running starts the child
    /// after it (`follow_through`, only while the cue is still its child). A cue moved into a
    /// playlist while it ran starts nothing there.
    pub(super) fn child_action_done(
        &mut self,
        cue: CueId,
        seq: u64,
        started_in: Option<CueId>,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        let Some(parent) = started_in else {
            return;
        };
        if !matches!(self.slots.get(&parent), Some(Slot::Active(_))) {
            // A child auditioned on its own while its playlist plays in the show ends alone, as
            // one started on its own in the show does.
            if self.plays_in_show(parent) {
                return;
            }
            return self.follow_through(parent, cue, at, cx);
        }
        let Some(Slot::Active(Run {
            group:
                Some(
                    g @ GroupRun {
                        playlist: Some(_), ..
                    },
                ),
            paused_at,
            ..
        })) = self.slots.get_mut(&parent)
        else {
            return;
        };
        if g.playlist.as_ref().and_then(|p| p.current) != Some((cue, seq)) {
            return;
        }
        if paused_at.is_some() {
            // The end report was in flight when the playlist was paused: move on at resume.
            g.advance = true;
            return;
        }
        self.playlist_next(parent, at, cx);
    }

    /// `cue` (run `seq`), the current child of a running playlist, broke while playing (QLab
    /// check Q2): the playlist halts. It starts no further child, its action ends on `end` (the
    /// child's nominal end; `None`: unknown, so it ends now), and its auto-follow is kept, timed
    /// by the nominal pre-wait and length of every child it would still have played, in its
    /// order (a shuffled pass's order); none if one of them has no known end or the playlist
    /// loops. A devamped or stopping playlist is left alone (it was ending anyway).
    pub(super) fn halt_playlist(
        &mut self,
        cue: CueId,
        seq: u64,
        started_in: Option<CueId>,
        end: Option<SampleTime>,
        cx: &mut Ctx,
    ) {
        let Some(parent) = started_in else {
            return;
        };
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
        }) = self.cue_in(ws, parent).map(|g| &g.kind)
        else {
            return;
        };
        let Some(Slot::Active(Run {
            group: Some(g),
            phase: Phase::Action { .. },
            ..
        })) = self.slots.get(&parent)
        else {
            return;
        };
        let Some(p) = g.playlist.as_ref() else {
            return;
        };
        if g.stopping || g.devamp.is_some() || g.halt.is_some() || p.current != Some((cue, seq)) {
            return;
        }
        let remaining: Vec<&Cue> = if p.order.is_empty() {
            // After the broken child as the group stands now (where it stood, if it has left).
            let after = children
                .iter()
                .position(|c| c.id == cue)
                .map_or(p.index, |i| i.saturating_add(1));
            children.iter().skip(after).collect()
        } else {
            p.order
                .iter()
                .skip(p.pos.saturating_add(1))
                .filter_map(|id| children.iter().find(|c| c.id == *id))
                .collect()
        };
        let rest = if *loop_ || end.is_none() {
            None
        } else {
            remaining.iter().try_fold(0, |acc: SampleTime, c| {
                Some(acc.saturating_add(self.nominal_span(c, 1, cx)?))
            })
        };
        if let Some(Slot::Active(run)) = self.slots.get_mut(&parent)
            && let Some(g) = run.group.as_mut()
            && let Phase::Action { start, .. } = run.phase
        {
            g.halt = Some(Halt { rest });
            run.phase = Phase::Action {
                start,
                end: end.map(|e| e.max(start)),
            };
        }
    }

    /// The nominal end of `run`, the runtime of the Audio cue `cue`: its known end, else its
    /// nominal length (`Input::CueLengths`) from its action start; `None` if neither is known.
    pub(super) fn nominal_end(&self, cue: CueId, run: &Run) -> Option<SampleTime> {
        let length = || {
            self.lengths
                .get(&cue)
                .map(|l| l.saturating_sub(run.action_offset))
        };
        match run.phase {
            Phase::Action { end: Some(end), .. } => Some(end),
            Phase::Action { start, end: None } => length().map(|l| start.saturating_add(l)),
            Phase::PreWait { until } => length().map(|l| until.saturating_add(l)),
            Phase::Done => None,
        }
    }

    /// How long `cue` would take, pre-wait and action, if a playlist started it now with its
    /// nominal timing; `None` if that is unknown or endless. A cue a start would pass over at
    /// once (broken at run time) takes nothing; a disarmed one or one with static problems
    /// takes its pre-wait only. `depth` bounds the walk into nested groups.
    pub(super) fn nominal_span(&self, cue: &Cue, depth: usize, cx: &Ctx) -> Option<SampleTime> {
        if matches!(self.slots.get(&cue.id), Some(Slot::Broken(_))) || self.is_skipped(cue) {
            return Some(0);
        }
        let pre = cx.secs(cue.pre_wait, &self.config);
        let action = if !self.is_armed(cue) || self.has_problems(cue.id) {
            0
        } else {
            match &cue.kind {
                CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. } => {
                    self.lengths.get(&cue.id).copied()?
                }
                CueKind::Wait { duration } | CueKind::Fade { duration, .. } => {
                    cx.secs(*duration, &self.config)
                }
                // Round a looping path until it is stopped.
                CueKind::Network { send, .. } if send.loops() => return None,
                CueKind::Network { send, .. } => cx.secs(send.duration, &self.config),
                // No duration: it runs until it is stopped, with no length.
                CueKind::Mic { duration, .. } if *duration > 0.0 => {
                    cx.secs(*duration, &self.config)
                }
                CueKind::Mic { .. } => return None,
                CueKind::Midi { message, .. } if message.is_timed() => {
                    cx.secs(message.duration, &self.config)
                }
                CueKind::Midi { .. } => 0,
                CueKind::Timecode {
                    rate,
                    start_frame,
                    end_frame,
                    ..
                } => cx.secs(
                    rate.sounding_seconds(*start_frame, (*end_frame)?),
                    &self.config,
                ),
                CueKind::Group { mode, children } => {
                    if depth > crate::validate::MAX_GROUP_DEPTH {
                        return None;
                    }
                    let span = |c: &Cue| self.nominal_span(c, depth.saturating_add(1), cx);
                    match mode {
                        GroupMode::Timeline => children
                            .iter()
                            .try_fold(0, |acc: SampleTime, c| Some(acc.max(span(c)?)))?,
                        GroupMode::Playlist { loop_, .. } if !*loop_ || children.is_empty() => {
                            children.iter().try_fold(0, |acc: SampleTime, c| {
                                Some(acc.saturating_add(span(c)?))
                            })?
                        }
                        // Looping, or children chaining by their own continues: no known end.
                        GroupMode::Playlist { .. }
                        | GroupMode::StartFirstAndEnter
                        | GroupMode::StartFirstAndGoToNext
                        | GroupMode::StartRandom => return None,
                    }
                }
                CueKind::Memo
                | CueKind::Start { .. }
                | CueKind::Stop { .. }
                | CueKind::Pause { .. }
                | CueKind::Load { .. }
                | CueKind::Reset { .. }
                | CueKind::Devamp { .. }
                | CueKind::GoTo { .. }
                | CueKind::Arm { .. }
                | CueKind::Disarm { .. }
                | CueKind::Target { .. } => 0,
            }
        };
        Some(pre.saturating_add(action))
    }

    /// `cue`, a child of `group`, completed (or broke) on `at` while its group has no run (it
    /// was started on its own): if the group is a playlist, the next child that can start starts
    /// on `at`, as QLab 5 plays on through the rest of a stopped playlist from a child GOed on its
    /// own. The children are taken in list order (shuffle aside, QLab check Q4); after the last
    /// one a looping playlist wraps to its first child and keeps going until stopped (Q4), a
    /// non-looping one ends. The group itself does not run, so it fires no continue of its own.
    /// Children a start refuses (broken at run time and not reset) are passed over, at most one
    /// round of them per call; each start is charged to the chain budget like any continue.
    fn follow_through(&mut self, group: CueId, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return;
        };
        let Some(index) = children.iter().position(|c| c.id == cue) else {
            return;
        };
        let after = index.saturating_add(1);
        // With loop: round to the start and on up to the child that just ended (which plays
        // again if nothing else can).
        let wrapped = children.iter().take(if *loop_ { after } else { 0 });
        for next in children.iter().skip(after).chain(wrapped) {
            if next.id == group {
                continue;
            }
            self.start(next.id, at, self.route_of(cue), cx);
            if matches!(self.slots.get(&next.id), Some(Slot::Active(_))) || cx.budget == 0 {
                return;
            }
        }
    }

    /// Carries out what groups must do now that some of their children's runtimes have ended.
    pub(super) fn drain(&mut self, cx: &mut Ctx) {
        let mut i = 0;
        while let Some(&(started_in, at, exit)) = cx.vacated.get(i) {
            i += 1;
            // The group the run started in hears of it, wherever the cue has been moved since.
            if let Some(group) = started_in {
                self.child_left(group, exit, at, cx);
            }
        }
        cx.vacated.clear();
    }

    /// A child of `group` stopped being busy on `at`.
    fn child_left(&mut self, group: CueId, exit: Exit, at: SampleTime, cx: &mut Ctx) {
        self.slots.settle();
        let any_busy = self.any_busy_child(group);
        let Some(Slot::Active(run)) = self.slots.get_mut(&group) else {
            return;
        };
        let Some(g) = run.group.as_mut() else {
            return;
        };
        if exit == Exit::Broken {
            g.failed = true;
        }
        // Whichever child leaves last: a group paused by the operator is not marked (its
        // children were not playing), as a paused cue on the lost device shows broken.
        let paused = run.paused_at.is_some();
        if exit == Exit::Lost && !paused {
            g.lost = true;
        }
        if !matches!(run.phase, Phase::Action { .. }) || any_busy {
            return;
        }
        if paused {
            g.pending = Some(if exit == Exit::Lost {
                Exit::Stopped
            } else {
                exit
            });
            return;
        }
        self.resolve_group(group, exit, at, cx);
    }

    /// Ends `group`'s run as paused by the loss of a device (`Slot::Lost`, its time frozen on
    /// `at`) when it is in its action, not on its way out, and a child it started is still left
    /// paused by the loss; tells the group around it so. Returns whether it did. The same
    /// whichever child left last or what stopped the others (QLab row Q397).
    pub(super) fn end_group_as_lost(&mut self, group: CueId, at: SampleTime, cx: &mut Ctx) -> bool {
        let Some(Slot::Active(run)) = self.slots.get(&group) else {
            return false;
        };
        let marked = run.group.as_ref().is_some_and(|g| g.lost && !g.stopping);
        if !marked
            || !matches!(run.phase, Phase::Action { .. })
            || !self.inside(group, cx).iter().any(|c| self.is_lost(*c))
        {
            return false;
        }
        let Some(lost) = self.lost_at(group, run, at) else {
            return false;
        };
        let parent = run.started_in;
        let before = self.state(group);
        self.remove_slot(group, at, Exit::Lost, cx);
        self.slots.insert(
            group,
            Slot::Lost(Lost {
                clears_on_return: false,
                ..lost
            }),
        );
        // Its group may end before it hears of this (a last-device loss stops every run at once).
        if let Some(Slot::Active(Run {
            group: Some(g),
            paused_at: None,
            ..
        })) = parent.and_then(|p| self.slots.get_mut(&p))
        {
            g.lost = true;
        }
        self.report(group, before, at, cx);
        true
    }

    /// No child of the group is busy any more: a stopping group, or one whose last child was
    /// stopped, stops; otherwise its action completes.
    pub(super) fn resolve_group(&mut self, group: CueId, exit: Exit, at: SampleTime, cx: &mut Ctx) {
        let before = self.state(group);
        // A child it started was left paused by a lost device: it shows paused with it.
        if matches!(exit, Exit::Stopped | Exit::Lost) && self.end_group_as_lost(group, at, cx) {
            return;
        }
        let Some(Slot::Active(run)) = self.slots.get_mut(&group) else {
            return;
        };
        let Some(g) = run.group.as_mut() else {
            return;
        };
        if !matches!(run.phase, Phase::Action { .. }) {
            return;
        }
        g.pending = None;
        if g.stopping || matches!(exit, Exit::Stopped | Exit::Lost) {
            self.remove_slot(group, at, Exit::Stopped, cx);
            return self.report(group, before, at, cx);
        }
        // A halted playlist's action lasts until its broken child's nominal end.
        if g.halt.is_some()
            && let Phase::Action { end: Some(end), .. } = run.phase
            && at < end
        {
            return;
        }
        // Samples from now to the group's auto-follow. A halted playlist keeps its auto-follow,
        // timed as if its remaining children had played (QLab check Q2); any other group whose
        // child broke while playing does not follow (rule 2).
        let follow = match g.halt {
            Some(halt) => halt.rest.filter(|_| run.follow),
            None => (run.follow && !g.failed).then_some(0),
        };
        // A devamped playlist that asked for it starts the cue after the Devamp cue now.
        let devamp_next = g.devamp.take().filter(|(_, next)| *next).map(|(by, _)| by);
        run.phase = Phase::Done;
        run.follow = false;
        // A later follow waits as an auto-continue's post-wait does (the group shows
        // post-waiting), so Stop, Pause, Reset and Panic act on it as on any post-wait.
        if let Some(rest) = follow.filter(|r| *r > 0) {
            run.post_wait = Some(at.saturating_add(rest));
            run.post_wait_total = rest;
        }
        let follow = follow == Some(0);
        let seq = run.seq;
        let started_in = run.started_in;
        self.settle(group, at, cx);
        self.report(group, before, at, cx);
        if follow {
            self.continue_after(group, at, cx);
        }
        if let Some(by) = devamp_next {
            self.continue_after(by, at, cx);
        }
        self.child_action_done(group, seq, started_in, at, cx);
    }

    /// Ends groups whose action has no busy child left although no child told them (duplicate
    /// ids, a runtime dropped without a report): they stop at `now`. Returns whether any did.
    pub(super) fn sweep_groups(&mut self, cx: &mut Ctx) -> bool {
        let stranded: Vec<CueId> = self
            .slots
            .iter()
            .filter_map(|(id, slot)| match slot {
                // A halted playlist waiting for its broken child's nominal end has an end of its
                // own and no busy child: it is not stranded.
                Slot::Active(Run {
                    group: Some(_),
                    phase: Phase::Action { end: None, .. },
                    paused_at: None,
                    ..
                }) if !self.any_busy_child(*id) => Some(*id),
                _ => None,
            })
            .collect();
        let any = !stranded.is_empty();
        for group in stranded {
            self.resolve_group(group, Exit::Stopped, cx.now, cx);
        }
        any
    }

    /// A cue was started on its own (not by its group) on `at`. As in QLab 5 that does not make
    /// the groups around it run: an idle group stays idle (a playlist's other children follow it,
    /// see `follow_through`), and a group with a run of its own keeps it. The exception is a group
    /// fading out in a panic, which would otherwise keep reporting `stopping` until the new child
    /// ends: it stops waiting and ends now (its other children finish their own panic fades), and
    /// so do the groups around it fading out in the panic.
    pub(super) fn release_panicking_parents(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        for group in self.groups_of(cx.ws, cue) {
            let panicking = matches!(
                self.slots.get(&group),
                Some(Slot::Active(run)) if run.panicked && run.group.is_some()
            );
            if !panicking {
                return;
            }
            let before = self.state(group);
            self.remove_slot(group, at, Exit::Stopped, cx);
            self.report(group, before, at, cx);
        }
    }

    // ----- operations on a cue and everything inside it (CUE-05) -----

    /// The cue's descendants, if it is a group in the workspace.
    pub(super) fn inside(&self, cue: CueId, cx: &Ctx) -> Vec<CueId> {
        self.cue_in(cx.ws, cue).map(descendants).unwrap_or_default()
    }

    /// Stops the cue and every descendant, children before their groups.
    pub(super) fn stop_tree(&mut self, cue: CueId, how: StopHow, cx: &mut Ctx) {
        let inside = match how {
            StopHow::Ring => self.inside_for(Act::Stop, cue, cx),
            StopHow::Cut => self.inside_for(Act::HardStop, cue, cx),
            StopHow::Fade(_) => self.inside(cue, cx),
        };
        self.with_ducks_held(cx, |e, cx| {
            for id in inside.into_iter().rev() {
                if e.slots.contains_key(&id) {
                    e.stop_one(id, how, cx);
                }
            }
            e.stop_one(cue, how, cx);
        });
        match how {
            StopHow::Ring => self.act_done(Act::Stop, cue),
            StopHow::Cut => self.act_done(Act::HardStop, cue),
            StopHow::Fade(_) => {}
        }
        if how == StopHow::Cut {
            self.silence_tree(cue, None, cx);
        }
    }

    /// Silences what the cue and every descendant still sound of runs that have ended: with a
    /// fade ending on `end`, or at once.
    pub(super) fn silence_tree(&mut self, cue: CueId, end: Option<SampleTime>, cx: &mut Ctx) {
        if !self.tails.is_empty() {
            let ringing: BTreeSet<CueId> = (self.tails.values().map(|t| t.cue))
                .filter(|c| *c == cue || self.groups_of(cx.ws, *c).contains(&cue))
                .collect();
            self.silence_tails(|_, t| ringing.contains(&t.cue), end, cx);
        }
    }

    /// Resets the cue and every descendant, children before their groups; each shows its first
    /// colour again.
    pub(super) fn reset_tree(&mut self, cue: CueId, cx: &mut Ctx) {
        for id in self.inside_for(Act::Reset, cue, cx).into_iter().rev() {
            if self.slots.contains_key(&id) {
                self.reset_one(id, cx);
            }
            self.forget_start(id, cx);
        }
        self.reset_one(cue, cx);
        self.silence_tree(cue, None, cx);
        self.forget_start(cue, cx);
        self.act_done(Act::Reset, cue);
    }

    /// A reset cue shows its first colour again and loses the temporary target a Target cue set
    /// (QLab 5 manual p. 681). Both are the show's, so an auditioned Reset leaves them.
    pub(super) fn forget_start(&mut self, cue: CueId, cx: &mut Ctx) {
        if self.side.is_none() {
            self.forget_played(cue, cx);
            self.drop_temp_target(cue);
        }
    }

    pub(super) fn pause_tree(&mut self, cue: CueId, cx: &mut Ctx) {
        let inside = self.inside_for(Act::Pause, cue, cx);
        self.pause_one(cue, cx);
        for id in inside {
            self.pause_one(id, cx);
        }
        self.act_done(Act::Pause, cue);
    }

    /// Resumes the cue and every paused descendant as of `at`, then ends groups whose last
    /// child left while they were paused.
    pub(super) fn resume_tree(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let inside = self.inside(cue, cx);
        self.resume_one(cue, at, cx);
        for id in &inside {
            self.resume_one(*id, at, cx);
        }
        for id in inside.iter().rev().chain(std::iter::once(&cue)) {
            // A playlist owed a move-on while paused: its next child starts at the resume
            // sample (as if the playlist had moved on just as it was paused).
            let advance = match self.slots.get_mut(id) {
                Some(Slot::Active(Run {
                    group: Some(g),
                    paused_at: None,
                    ..
                })) if g.advance => {
                    g.advance = false;
                    true
                }
                _ => false,
            };
            if advance {
                self.playlist_next(*id, at, cx);
                // A child started: the result recorded during the pause no longer applies.
                // None started (that was the last child): the group ends with it below.
                if self.any_busy_child(*id)
                    && let Some(Slot::Active(Run { group: Some(g), .. })) = self.slots.get_mut(id)
                {
                    g.pending = None;
                }
            }
            let pending = match self.slots.get(id) {
                Some(Slot::Active(Run {
                    group: Some(g),
                    phase: Phase::Action { .. },
                    paused_at: None,
                    ..
                })) => g.pending,
                _ => None,
            };
            if let Some(exit) = pending
                && !self.any_busy_child(*id)
            {
                self.resolve_group(*id, exit, at, cx);
            }
        }
    }

    /// Loads the cue and, with `sequence`, the rest of its sequence (the cues its auto-continue
    /// or auto-follow chain would start) as QLab 5 carries a load time on through a sequence
    /// (manual pp. 149, 680-681): each later cue is loaded at the time left once it would have
    /// started, and one the time does not reach at its top (left as it is if it already stands
    /// there). A group also loads the children its action will start first (timeline: all;
    /// start-first modes and an unshuffled playlist: the first), with their own sequences when
    /// `sequence` is set, at the time left after the group's pre-wait. Iterative over nested
    /// groups; each cue is loaded at most once, so a duplicate id cannot make it loop.
    pub(super) fn load_tree(
        &mut self,
        cue: CueId,
        time: f64,
        sequence: bool,
        route: Route,
        cx: &mut Ctx,
    ) {
        // Many Loads of one cue at a moment are one.
        if sequence && self.stands_loaded(cue, time, route) {
            return;
        }
        let whole = time;
        let mut work = vec![(cue, time)];
        let mut done = HashSet::new();
        while let Some((first, time)) = work.pop() {
            let mut later = Vec::new();
            let cues = if sequence {
                self.sequence(first, cx).cues
            } else {
                vec![(first, 0)]
            };
            for (id, start) in cues {
                let time = time - self.seconds(start);
                if !done.insert(id) {
                    break;
                }
                if id != first {
                    // A later cue that would play nothing (disarmed, or static problems) is not
                    // loaded, but the time carries on past it; one already running or broken at
                    // run time ends what the load reaches. Quietly: only the cue asked for warns.
                    if self.has_problems(id)
                        || self.cue_in(cx.ws, id).is_some_and(|c| !self.is_armed(c))
                    {
                        continue;
                    }
                    if matches!(self.slots.get(&id), Some(s) if !matches!(s, Slot::Loaded(_))) {
                        break;
                    }
                    // One the time does not reach is loaded at its top; one already standing
                    // there (a preload) is left as it is.
                    if time <= 0.0 && self.stands_at_top(id) {
                        continue;
                    }
                }
                let time = time.max(0.0);
                self.load(id, time, route, cx);
                if !matches!(self.slots.get(&id), Some(Slot::Loaded(_))) {
                    break;
                }
                let Some(CueKind::Group { mode, children }) =
                    self.cue_in(cx.ws, id).map(|m| &m.kind)
                else {
                    continue;
                };
                let pre_wait = self.cue_in(cx.ws, id).map_or(0.0, |m| m.pre_wait);
                let inner = (time - pre_wait).max(0.0);
                let starts = match mode {
                    GroupMode::Timeline => children.len(),
                    GroupMode::StartFirstAndEnter
                    | GroupMode::StartFirstAndGoToNext
                    | GroupMode::Playlist { shuffle: false, .. } => 1,
                    GroupMode::Playlist { shuffle: true, .. } | GroupMode::StartRandom => 0,
                };
                let present = children.iter().filter(|c| !self.is_skipped(c));
                later.extend(present.take(starts).map(|c| (c.id, inner)));
            }
            // Children first, in list order: the stack pops the last pushed first.
            work.extend(later.into_iter().rev());
        }
        if sequence {
            self.note_load(cue, whole, route, done);
        }
    }

    /// Whether `cue` is loaded at its very top: its whole pre-wait and its action ahead of it.
    fn stands_at_top(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Loaded(l))
            if l.action_offset == 0 && l.pre_wait_left == l.pre_wait_total && l.seek.is_none())
    }

    /// The sequence that starts at `cue`: `cue` and the cues its auto-continue and auto-follow
    /// chain would start after it among its siblings, each with the sample (from `cue`'s start)
    /// it would start on, and the sequence's nominal end (`None` if unknown or endless). The
    /// chain is the one a run follows: a skipped cue is passed over, a disarmed one or one with
    /// static problems keeps its waits and has no action, a Devamp cue that starts the next cue
    /// ends it (that start waits on the loop being left), and an auto-follow after a cue of
    /// unknown length ends it. For the end, an Audio or Video cue that loops forever counts one pass
    /// (QLab 5.6.5 measured), though no auto-follow fires after it.
    pub(super) fn sequence(&self, cue: CueId, cx: &Ctx) -> Sequence {
        let ws = cx.ws;
        let mut out = Sequence {
            cues: Vec::new(),
            end: Some(0),
        };
        let Some(model) = self.cue_in(ws, cue) else {
            out.end = None;
            return out;
        };
        let mut rest = (self.after(ws, cue).iter()).filter(|c| !self.is_skipped(c));
        let mut current = model;
        let mut at: SampleTime = 0;
        loop {
            out.cues.push((current.id, at));
            let span = self.nominal_span(current, 0, cx);
            let end = span.or_else(|| self.pass_span(current, cx));
            out.end = out.end.zip(end).map(|(e, s)| e.max(at.saturating_add(s)));
            let armed = self.is_armed(current) && !self.has_problems(current.id);
            if super::starts_next_on_devamp(current, armed) {
                break;
            }
            let next_at = match self.effective_continue(ws, current) {
                ContinueMode::AutoContinue => at
                    .saturating_add(cx.secs(current.pre_wait, &self.config))
                    .saturating_add(cx.secs(current.effective_post_wait(), &self.config)),
                ContinueMode::AutoFollow => match span {
                    Some(span) => at.saturating_add(span),
                    None => {
                        out.end = None;
                        break;
                    }
                },
                ContinueMode::DoNotContinue => break,
            };
            let Some(next) = rest.next() else { break };
            at = next_at;
            current = next;
        }
        out
    }

    /// An Audio or Video cue that loops forever: pre-wait plus one pass of its trimmed range.
    fn pass_span(&self, cue: &Cue, cx: &Ctx) -> Option<SampleTime> {
        if !matches!(cue.kind, CueKind::Audio { .. } | CueKind::Video { .. }) {
            return None;
        }
        let pass = self.pass_lengths.get(&cue.id)?;
        Some(cx.secs(cue.pre_wait, &self.config).saturating_add(*pass))
    }

    /// Samples as seconds at the engine's rate.
    pub(super) fn seconds(&self, samples: SampleTime) -> f64 {
        #[expect(
            clippy::cast_precision_loss,
            reason = "a span is at most a day of samples, far below 2^52"
        )]
        let samples = samples as f64;
        samples / f64::from(self.config.sample_rate().get())
    }
}
