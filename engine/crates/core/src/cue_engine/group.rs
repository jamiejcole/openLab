// SPDX-License-Identifier: GPL-3.0-or-later

//! Group cues (CT-22): how a group's action runs its children, when it completes, and how
//! operations on a group reach its descendants.

use std::collections::{BTreeSet, HashSet};

use crate::cue::{ContinueMode, Cue, CueKind, GroupMode, SecondTrigger};
use crate::cue_index::CueContainer;
use crate::model::{CueId, Workspace};
use crate::tree;

use super::audition::Route;
use super::crossfade::{Turn, overlaps};
use super::operations::{StartPath, StopHow};
use super::repeats::Act;
use super::run::{Aim, Aimed, Exit, GroupRun, Halt, Lost, Phase, PlaylistRun, Run, Slot};
use super::time::SampleTime;
use super::types::{Action, EngineWarning};
use super::{Ctx, CueEngine};

/// A cue's sequence (see [`CueEngine::sequence`]).
pub(super) struct Sequence {
    /// The cues in start order, each with the sample from the first cue's start it starts on.
    pub cues: Vec<(CueId, SampleTime)>,
    /// The sample from the first cue's start the last of them ends on; `None` if unknown.
    pub end: Option<SampleTime>,
}

/// One pass of a playlist, in samples from its first child's start.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pass {
    /// Where the child after the last would start.
    pub(super) next: SampleTime,
    /// Where the last of them is over.
    pub(super) end: SampleTime,
}

impl Pass {
    /// With one more child after it, `span` long from its start and `step` long to the start of
    /// the one behind it.
    pub(super) fn then(self, (span, step): (SampleTime, SampleTime)) -> Self {
        Self {
            next: self.next.saturating_add(step),
            end: self.end.max(self.next.saturating_add(span)),
        }
    }
}

/// From a playlist child's start to the next one's: all of its `span`, less the crossfade where
/// the two overlap, which takes no more than its `action`.
pub(super) fn step_of(
    span: SampleTime,
    action: SampleTime,
    kind: &CueKind,
    overlap: Option<SampleTime>,
) -> SampleTime {
    let join = if overlaps(kind) { overlap } else { None };
    span.saturating_sub(join.unwrap_or(0).min(action))
}

/// What has a playlist go on to its next child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// The operator, or its own start.
    ByHand,
    /// It is told to play this child: that one or none.
    Told(CueId),
    /// The child before is over.
    Over,
    /// This child begins to fall, before its end.
    Join(CueId),
}

/// What a playlist told which child to play does ([`CueEngine::child_to_play`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    /// It is on that child already.
    There,
    /// It does not run: it starts there.
    Starts,
    /// It goes there from this child, if that still plays.
    Goes(Option<CueId>),
}

/// What came of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Came {
    /// A child plays now.
    Child,
    /// It is the turn of one that still falls: it can start on this sample.
    Falls(SampleTime),
    Nothing,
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

pub(super) fn group_mode(cue: &Cue) -> Option<GroupMode> {
    match &cue.kind {
        CueKind::Group { mode, .. } => Some(*mode),
        _ => None,
    }
}

/// Whether a cue in `parent` (none: at the top level) has its continue mode trigger its next
/// sibling: always at the top level, in the
/// "start first" modes and in random groups (QLab 5: the chosen child's own continue fires);
/// timeline and playlist groups run their children themselves and ignore the children's
/// continue modes.
pub(super) fn continues_siblings(parent: Option<&Cue>) -> bool {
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

impl CueEngine {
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
        !self.runs_no_children(group) && self.slots.has_child(group, &[])
    }

    /// The run of `cue` is no group's, so no run started in it. Told without looking at the other
    /// runs, as a stop of very many cues asks for each.
    pub(super) fn runs_no_children(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(run)) if run.group.is_none())
    }

    /// The list `cue` is in, by its place, and the groups around it, nearest first; by the index
    /// ([`Self::cue_in`]), as it is asked of each cue that runs.
    pub(super) fn place_of(&self, ws: &Workspace, cue: CueId) -> Option<(usize, Vec<CueId>)> {
        let tree = self.problems.tree();
        if !tree.has_duplicates()
            && let Some(place) = tree.place_in(ws, cue)
        {
            return Some(place);
        }
        Some((tree::find_path(ws, cue)?.list, ancestors(ws, cue)))
    }

    /// [`Self::place_of`] of a cue with a runtime. Edits are followed before anything is done, so
    /// it is where the index has it: one that is in no group is not looked for in the workspace.
    pub(super) fn place_of_run(&self, ws: &Workspace, cue: CueId) -> Option<(usize, Vec<CueId>)> {
        let tree = self.problems.tree();
        match tree.container(cue) {
            Some(CueContainer::List(list)) if !tree.has_duplicates() => {
                let at = ws.cue_lists.iter().position(|l| l.id == list)?;
                Some((at, Vec::new()))
            }
            _ => self.place_of(ws, cue),
        }
    }

    /// Lets go of the runs that started in `group` but whose cues have been moved out of it: the
    /// group stops waiting on them and their ends no longer reach it. Called when the group is
    /// stopped (a stop or panic reaches only its own tree, so it must not wait on cues outside
    /// it), and when its run starts or ends (so a run of the group never waits on cues moved out
    /// before it).
    pub(super) fn release_moved_runs(&mut self, group: CueId, ws: &Workspace) {
        if self.runs_no_children(group) {
            return;
        }
        let children = self.slots.children(group);
        if children.is_empty() {
            return;
        }
        let inside: HashSet<CueId> = self
            .cue_in(ws, group)
            .map(descendants)
            .unwrap_or_default()
            .into_iter()
            .collect();
        for id in children {
            if !inside.contains(&id)
                && let Some(Slot::Active(run)) = self.slots.get_mut(&id)
            {
                run.started_in = None;
            }
        }
    }

    /// The group's action has started on `at`: start its children per its mode. If none ends up
    /// busy (no children, all broken, cut), the action completes at once. A child that is
    /// broken when the group gets to it is skipped and does not keep the group from
    /// auto-following (QLab 5); only a child that breaks while it runs does (`child_left`).
    pub(super) fn start_children(&mut self, group: CueId, at: SampleTime, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(CueKind::Group { mode, children, .. }) = self.cue_in(ws, group).map(|g| &g.kind)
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
                let overlap = self.crossfade_of(ws, group).map(|s| s.frames);
                if !self.playlist_spent(children, (*loop_, overlap), offset, cx) {
                    self.start_at_aim(group, offset, cx);
                    let step = self.begin_there(group, cx);
                    self.playlist_next(group, at, step, cx);
                    self.cut_broken_wait(group, at, cx);
                }
            }
            GroupMode::StartRandom => {
                self.start_at_aim(group, offset, cx);
                let aimed = match self.slots.run(&group) {
                    Some(Run { group: Some(g), .. }) => {
                        g.aim.as_ref().and_then(|a| a.child).map(|a| a.cue)
                    }
                    _ => None,
                };
                if let Some(child) = aimed.or_else(|| self.pick_random(group, children)) {
                    self.count_pick(group, child);
                    if !self.random_spent(children, child, offset, cx) {
                        self.start(child, at, route, cx);
                    }
                }
            }
        }
        if !self.any_busy_child(group) {
            self.resolve_group(group, Exit::Completed, at, cx);
        }
    }

    /// Puts a starting playlist before the child it was asked to begin with, if any.
    fn begin_there(&mut self, group: CueId, cx: &Ctx) -> Step {
        let begin = match self.slots.run_mut(&group) {
            Some(Run { group: Some(g), .. }) => g.begin.take(),
            _ => None,
        };
        let Some(child) = begin else {
            return Step::ByHand;
        };
        if let Some(state) = self.place_at(group, child, None, cx)
            && let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group)
        {
            g.playlist = Some(state);
        }
        Step::Told(child)
    }

    /// The pass of the playlist `group` with `child` to come next: in the order `order` has (the
    /// running pass's), else, shuffled, in a new one that opens with it.
    fn place_at(
        &mut self,
        group: CueId,
        child: CueId,
        order: Option<Vec<CueId>>,
        cx: &Ctx,
    ) -> Option<PlaylistRun> {
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { shuffle, .. },
            children,
            ..
        }) = self.cue_in(cx.ws, group).map(|g| &g.kind)
        else {
            return None;
        };
        let index = self.position_in(children, child)?;
        let mut order = order.unwrap_or_default();
        let mut pos = order.iter().position(|id| *id == child);
        if pos.is_none() && (*shuffle || !order.is_empty()) {
            order = self.shuffled(children);
            let place = order.iter().position(|id| *id == child)?;
            order.swap(0, place);
            pos = Some(0);
        }
        Some(PlaylistRun {
            current: None,
            index,
            order,
            pos: pos.unwrap_or(index),
        })
    }

    /// What the playlist `group`, told `child` now, would do; `Err`: nothing, for the state this cue
    /// is in. A child that would not start is never gone past to the next one, so all that keeps one
    /// from it is asked before anything is done.
    pub(super) fn child_to_play(
        &self,
        ws: &Workspace,
        group: CueId,
        child: CueId,
    ) -> Result<Told, CueId> {
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { .. },
            children,
            ..
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return Err(child);
        };
        let model = (self.position_in(children, child))
            .and_then(|at| children.get(at))
            .ok_or(child)?;
        let told = match self.slots.get(&group) {
            None | Some(Slot::Loaded(_)) => Told::Starts,
            Some(Slot::Active(run))
                if matches!(run.phase, Phase::Action { .. })
                    && !run.is_broken()
                    && !run.panicked =>
            {
                let g = (run.group.as_ref())
                    .filter(|g| !g.stopping && g.devamp.is_none())
                    .ok_or(group)?;
                let current = (g.playlist.as_ref().and_then(|p| p.current)).filter(
                    |(c, seq)| matches!(self.slots.get(c), Some(Slot::Active(r)) if r.seq == *seq),
                );
                if current.is_some_and(|(c, _)| c == child) {
                    return Ok(Told::There);
                }
                Told::Goes(current.map(|(c, _)| c))
            }
            _ => return Err(group),
        };
        let plays = self.is_armed(model)
            && !self.has_problems(child)
            && !self.plays_in_show(child)
            && match self.slots.get(&child) {
                Some(Slot::Active(_)) => told != Told::Starts && self.is_leaving(child),
                _ => self.start_path(model) == StartPath::Fresh,
            };
        let group_plays = (self.cue_in(ws, group)).is_some_and(|g| self.is_armed(g))
            && (told != Told::Starts || !self.has_problems(group) && !self.plays_in_show(group));
        if plays && group_plays {
            Ok(told)
        } else {
            Err(child)
        }
    }

    /// `Input::PlaylistGo`: `child` becomes the cue the playlist `group` is on, as QLab 5 does
    /// when a remote sets it. A playlist that does not run starts there at once, without its
    /// pre-wait. A playing one starts it now: with its crossfade the cue it was on falls, without
    /// one that cue plays on to its end; a paused one resumes on the new cue, the paused one
    /// stopped, as "play next" does. What [`Self::child_to_play`] refuses leaves all as it is.
    pub(super) fn playlist_go(&mut self, group: CueId, child: CueId, cx: &mut Ctx) {
        let (ws, at) = (cx.ws, cx.now);
        let ignored = |cue, e: &Self, cx: &mut Ctx| {
            let state = e.state(cue);
            cx.warn(EngineWarning::TriggerIgnored { cue, state });
        };
        let current = match self.child_to_play(ws, group, child) {
            Err(cue) => return ignored(cue, self, cx),
            Ok(Told::There) => return,
            Ok(Told::Goes(current)) => current,
            Ok(Told::Starts) => {
                self.unload_tree(group, cx);
                self.start(group, at, self.new_route(), cx);
                if let Some(Run {
                    group: Some(g),
                    phase,
                    pre_wait_total,
                    ..
                }) = self.slots.run_mut(&group)
                {
                    *phase = Phase::PreWait { until: at };
                    *pre_wait_total = 0;
                    g.begin = Some(child);
                }
                return;
            }
        };
        let Some(Run {
            group: Some(g),
            phase,
            paused_at,
            ..
        }) = self.slots.run_mut(&group)
        else {
            return;
        };
        if g.skipped == Some(at) {
            return ignored(group, self, cx);
        }
        g.skipped = Some(at);
        if g.halt.take().is_some()
            && let Phase::Action { start, .. } = *phase
        {
            *phase = Phase::Action { start, end: None };
        }
        let order = g.playlist.as_ref().map(|p| p.order.clone());
        let paused = paused_at.is_some();
        let blend = self.crossfade_of(ws, group).filter(|_| !paused);
        self.as_of(at, cx, |e, cx| {
            if let Some(current) = current {
                if paused {
                    e.stop_tree(current, StopHow::Ring, cx);
                } else if let Some(blend) = blend {
                    e.leave(group, current, blend, at, cx);
                }
            }
            if paused {
                e.resume_moved(group, at, cx);
            }
            // It falls, also in a playlist whose crossfade was switched off since.
            e.cut_leaving(child, at, cx);
            let placed = e.place_at(group, child, order, cx);
            if let Some(Run { group: Some(g), .. }) = e.slots.run_mut(&group) {
                g.playlist = placed;
            }
            e.playlist_next(group, at, Step::Told(child), cx);
            if !e.any_busy_child(group) {
                let now = cx.now;
                e.resolve_group(group, Exit::Completed, now, cx);
            }
        });
    }

    /// Resumes a paused playlist that is moved to another child: what it owed on its resume (to go on,
    /// or to end, as its child was over or stopped meanwhile) is replaced by that.
    fn resume_moved(&mut self, group: CueId, at: SampleTime, cx: &mut Ctx) {
        if let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group) {
            g.advance = false;
            g.pending = None;
        }
        self.resume_tree(group, at, cx);
    }

    /// Whether a playlist loaded to `offset` samples into its action is at or past its nominal
    /// span, so its start plays no child. A span that is unknown (unprobed audio) or endless
    /// (a looping playlist) is never spent.
    pub(super) fn playlist_spent(
        &self,
        children: &[Cue],
        (loop_, overlap): (bool, Option<SampleTime>),
        offset: SampleTime,
        cx: &Ctx,
    ) -> bool {
        if offset == 0 || loop_ {
            return false;
        }
        self.pass_of(children, overlap, (1, false), cx)
            .is_some_and(|pass| offset >= pass.end)
    }

    /// The child `c` of a playlist whose crossfade is `overlap` long (none: off): from its start to
    /// its end, its pre-wait counted, and to the start of the child after it. `None` if that is
    /// unknown or endless. With a crossfade a child that would not play is passed over at once.
    fn turn_of(
        &self,
        c: &Cue,
        overlap: Option<SampleTime>,
        (depth, as_set): (usize, bool),
        cx: &Ctx,
    ) -> Option<(SampleTime, SampleTime)> {
        // A playlist passes over a disarmed child, pre-wait and all.
        if !as_set && !self.is_armed(c) {
            return Some((0, 0));
        }
        let span = self.span_of(c, depth, as_set, cx)?;
        let Some(overlap) = overlap else {
            return Some((span, span));
        };
        let action = span.saturating_sub(cx.secs(c.pre_wait, &self.config));
        // One too short as it is set has a problem. One of cues that do not play now has none: it
        // starts, and is over sooner.
        let plays = match as_set {
            true => action >= overlap,
            false => !self.has_problems(c.id),
        };
        if !plays {
            return Some((0, 0));
        }
        Some((span, step_of(span, action, &c.kind, Some(overlap))))
    }

    /// One pass of a playlist over `children`, from the first one's start.
    fn pass_of<'c>(
        &self,
        children: impl IntoIterator<Item = &'c Cue>,
        overlap: Option<SampleTime>,
        how: (usize, bool),
        cx: &Ctx,
    ) -> Option<Pass> {
        (children.into_iter()).try_fold(Pass::default(), |pass, c| {
            Some(pass.then(self.turn_of(c, overlap, how, cx)?))
        })
    }

    /// One child, round-robin as in QLab 5: every playable child (armed, without static
    /// problems, not already busy) plays once before any plays again. Candidates are the
    /// playable children not yet picked in the current cycle, as the group stands now (a child
    /// added mid-cycle joins it, a removed or disarmed one drops out); when none is left a new
    /// cycle starts, which never opens with the child picked last when there is another. With
    /// no playable child at all the same rule runs over every child that is not skipped (a
    /// disarmed child with "skip if disarmed"), so one child is picked whenever there is one
    /// (its start then reports it disarmed or broken). [`Self::count_pick`] makes it a turn.
    fn pick_random(&mut self, group: CueId, children: &[Cue]) -> Option<CueId> {
        let playable: Vec<CueId> = children
            .iter()
            .filter(|c| self.can_be_picked(c))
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
            candidates = pool
                .iter()
                .copied()
                .filter(|id| pool.len() < 2 || Some(*id) != cycle.last)
                .collect();
        }
        candidates.get(self.rng.below(candidates.len())).copied()
    }

    /// Armed, without static problems and not already busy.
    fn can_be_picked(&self, c: &Cue) -> bool {
        self.is_armed(c)
            && !self.has_problems(c.id)
            && !self.busy(c.id)
            && !self.plays_in_show(c.id)
    }

    /// The random group `group` plays `pick`: it is not picked again in this cycle. One that has
    /// been opens a new cycle.
    fn count_pick(&mut self, group: CueId, pick: CueId) {
        let cycle = self.random_cycles.entry(group).or_default();
        if !cycle.played.insert(pick) {
            cycle.played = BTreeSet::from([pick]);
        }
        cycle.last = Some(pick);
    }

    /// Whether a random group loaded to `offset` samples into its action is past all that its child
    /// `pick` plays. One with a continue of its own is not: what it starts takes the time on.
    fn random_spent(&self, children: &[Cue], pick: CueId, offset: SampleTime, cx: &Ctx) -> bool {
        let child = self
            .position_in(children, pick)
            .and_then(|i| children.get(i));
        offset > 0
            && child.is_some_and(|c| {
                self.effective_continue(cx.ws, c) == ContinueMode::DoNotContinue
                    && self.nominal_span(c, 1, cx).is_some_and(|s| offset >= s)
            })
    }

    /// The child of a playlist that `offset` samples into its action fall in: each child in turn
    /// (`order`; empty: as they stand) takes its nominal span, a looping playlist going round. One
    /// that is disarmed or broken is passed over, and one whose span is unknown or
    /// endless takes all that is left. Where a crossfade has two playing, the one that ends first.
    /// None at or past the end, or if no child has a length.
    pub(super) fn child_at(
        &self,
        children: &[Cue],
        (loop_, overlap): (bool, Option<SampleTime>),
        order: &[CueId],
        offset: SampleTime,
        cx: &Ctx,
    ) -> Option<Aimed> {
        if self.playlist_spent(children, (loop_, overlap), offset, cx) {
            return None;
        }
        let pass: Vec<(usize, &Cue)> = if order.is_empty() {
            children.iter().enumerate().collect()
        } else {
            let known = |id: &CueId| children.get(self.position_in(children, *id)?);
            (order.iter().enumerate())
                .filter_map(|(place, id)| Some((place, known(id)?)))
                .collect()
        };
        let walk = |offset: SampleTime| {
            let mut left = offset;
            for (place, c) in &pass {
                // A disarmed one is passed over even where the time falls on its start.
                if !self.is_armed(c) || matches!(self.slots.get(&c.id), Some(Slot::Broken(_))) {
                    continue;
                }
                match self.turn_of(c, overlap, (1, false), cx) {
                    // So is a broken one that has no time to wait out.
                    Some((span, step))
                        if left >= span && (left > 0 || span == 0 && self.has_problems(c.id)) =>
                    {
                        left -= step;
                    }
                    _ => {
                        let (cue, place) = (c.id, *place);
                        return Ok(Aimed {
                            cue,
                            place,
                            from: left,
                        });
                    }
                }
            }
            Err(offset - left)
        };
        walk(offset)
            .or_else(|round| {
                if loop_ && round > 0 {
                    walk(offset % round)
                } else {
                    Err(round)
                }
            })
            .ok()
    }

    /// What `group` starts with when its action starts `offset` samples in, as it stands now; what
    /// `old` has drawn by chance is kept while it holds.
    fn aim_at(&mut self, group: CueId, old: Aim, offset: SampleTime, cx: &Ctx) -> Aim {
        let Some(CueKind::Group { mode, children, .. }) =
            self.cue_in(cx.ws, group).map(|g| &g.kind)
        else {
            return Aim::default();
        };
        if offset == 0 {
            return Aim::default();
        }
        match mode {
            GroupMode::Playlist { shuffle, .. } => {
                let order = match (*shuffle, old.order.is_empty()) {
                    (false, _) => Vec::new(),
                    (true, false) => old.order,
                    (true, true) => self.shuffled(children),
                };
                self.aim_in_pass(group, order, offset, cx)
            }
            GroupMode::StartRandom => {
                let kept = (old.child.map(|a| a.cue))
                    .and_then(|id| children.get(self.position_in(children, id)?))
                    .filter(|c| self.can_be_picked(c))
                    .map(|c| c.id);
                let child = kept.or_else(|| self.pick_random(group, children));
                Aim {
                    order: Vec::new(),
                    child: child.map(|cue| Aimed {
                        cue,
                        place: 0,
                        from: offset,
                    }),
                    ..Aim::default()
                }
            }
            GroupMode::Timeline
            | GroupMode::StartFirstAndEnter
            | GroupMode::StartFirstAndGoToNext => Aim::default(),
        }
    }

    /// Where a playlist whose pass has the order `order` (empty: as its children stand) is `offset`
    /// samples into its action.
    pub(super) fn aim_in_pass(
        &self,
        group: CueId,
        order: Vec<CueId>,
        offset: SampleTime,
        cx: &Ctx,
    ) -> Aim {
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
            ..
        }) = self.cue_in(cx.ws, group).map(|g| &g.kind)
        else {
            return Aim::default();
        };
        let overlap = self.crossfade_of(cx.ws, group).map(|s| s.frames);
        let child = self.child_at(children, (*loop_, overlap), &order, offset, cx);
        Aim {
            order,
            child,
            ..Aim::default()
        }
    }

    /// The child to load for `aim`, with its time, or none if it would play nothing. The other
    /// children an earlier load left part way in are unloaded, or they would start there when their
    /// turn comes.
    pub(super) fn clear_for_aim(
        &mut self,
        group: CueId,
        aim: &Aim,
        offset: SampleTime,
        cx: &mut Ctx,
    ) -> Option<(CueId, f64)> {
        let Some(CueKind::Group { mode, children, .. }) =
            self.cue_in(cx.ws, group).map(|g| &g.kind)
        else {
            return None;
        };
        if !matches!(mode, GroupMode::Playlist { .. } | GroupMode::StartRandom) {
            return None;
        }
        let aimed = aim.child;
        for c in children {
            if aimed.is_none_or(|a| a.cue != c.id)
                && matches!(self.slots.get(&c.id), Some(Slot::Loaded(_)))
                && !self.stands_at_top(c.id)
            {
                self.unload_tree(c.id, cx);
            }
        }
        let random = *mode == GroupMode::StartRandom;
        aimed
            .filter(|a| !random || !self.random_spent(children, a.cue, offset, cx))
            .filter(|a| !self.has_problems(a.cue))
            .map(|a| (a.cue, self.seconds(a.from)))
    }

    /// The action of `group` starts `offset` samples in: a playlist takes its place in the pass
    /// there, and the child it starts with is loaded to its time unless the group's load has done
    /// that already (an edit, a length told or a stop since may have changed it).
    fn start_at_aim(&mut self, group: CueId, offset: SampleTime, cx: &mut Ctx) {
        let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group) else {
            return;
        };
        if offset == 0 {
            return;
        }
        let old = g.aim.take().map_or_else(Aim::default, |a| *a);
        let was = old.child;
        let aim = self.aim_at(group, old, offset, cx);
        // One that runs already takes the start as a second trigger, and cannot be loaded.
        let ready = aim.child.is_none_or(|a| match self.slots.get(&a.cue) {
            Some(Slot::Loaded(_)) => aim.child == was,
            Some(_) => true,
            None => false,
        });
        if !ready && let Some((child, time)) = self.clear_for_aim(group, &aim, offset, cx) {
            self.load_aimed(child, time, self.route_of(group), cx);
        }
        let playlist = matches!(
            self.cue_in(cx.ws, group).and_then(group_mode),
            Some(GroupMode::Playlist { .. })
        );
        if let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group) {
            if playlist && let Some(Aimed { place, .. }) = aim.child {
                g.playlist = Some(PlaylistRun {
                    current: None,
                    index: place,
                    order: aim.order.clone(),
                    pos: place,
                });
            }
            g.aim = Some(Box::new(aim));
        }
    }

    /// A child with static problems is not loaded, only timed: started at a time inside its pre-wait,
    /// it waits what is left of that.
    fn cut_broken_wait(&mut self, group: CueId, at: SampleTime, cx: &Ctx) {
        let aimed = match self.slots.run(&group) {
            Some(Run { group: Some(g), .. }) => g.aim.as_ref().and_then(|a| a.child),
            _ => None,
        };
        let Some(Aimed { cue, from, .. }) = aimed else {
            return;
        };
        let pre_wait = self.cue_in(cx.ws, cue).map_or(0.0, |c| c.pre_wait);
        let left = cx.secs(pre_wait, &self.config).saturating_sub(from);
        if let Some(Run {
            static_broken: true,
            phase: Phase::PreWait { until },
            started,
            ..
        }) = self.slots.run_mut(&cue)
            && *started == at
        {
            *until = at.saturating_add(left);
        }
    }

    /// The lengths of `cues` have changed: a playlist around one of them that is loaded to a time
    /// may stand in another child now, or elsewhere in the same one, which is loaded there.
    pub(super) fn aim_again(&mut self, cues: &[CueId], cx: &mut Ctx) {
        let tree = self.problems.tree();
        let loaded =
            |g: &CueId| matches!(self.slots.get(g), Some(Slot::Loaded(l)) if l.action_offset > 0);
        let mut seen = HashSet::new();
        let mut groups = Vec::new();
        for cue in cues {
            let mut around: Vec<CueId> = tree.ancestors(*cue).filter(loaded).collect();
            // The outer ones first, as they load the inner ones afresh.
            around.reverse();
            groups.extend(around.into_iter().filter(|g| seen.insert(*g)));
        }
        for group in groups {
            let Some(Slot::Loaded(l)) = self.slots.get(&group) else {
                continue;
            };
            let offset = l.action_offset;
            let old = l.aim.as_deref().cloned().unwrap_or_default();
            let was = old.child;
            let aim = self.aim_at(group, old, offset, cx);
            if aim.child == was {
                continue;
            }
            let route = self.route_of(group);
            let child = self.clear_for_aim(group, &aim, offset, cx);
            self.set_aim(group, aim);
            if let Some((child, time)) = child {
                self.load_aimed(child, time, route, cx);
            }
        }
    }

    /// Loads what a group stands at now. Nobody asked for this load, so it says nothing of a child
    /// it leaves alone (one that plays already, or is broken).
    pub(super) fn load_aimed(&mut self, child: CueId, time: f64, route: Route, cx: &mut Ctx) {
        let said = cx.out.len();
        self.load_tree(child, time, true, route, cx);
        let loaded = cx.out.split_off(said);
        let quiet = |a: &Action| !matches!(a, Action::Warning(_));
        cx.out.extend(loaded.into_iter().filter(quiet));
    }

    /// Unloads the cue and every descendant that is loaded. What has a run is left alone: a cue
    /// inside a loaded group may have been started on its own.
    fn unload_tree(&mut self, cue: CueId, cx: &mut Ctx) {
        let inside = self.inside(cue, cx);
        self.slots.look(inside.len());
        for id in inside.into_iter().rev().chain([cue]) {
            if matches!(self.slots.get(&id), Some(Slot::Loaded(_))) {
                self.stop_one(id, StopHow::Ring, cx);
            }
        }
    }

    fn set_aim(&mut self, group: CueId, aim: Aim) {
        if let Some(Slot::Loaded(l)) = self.slots.get_mut(&group) {
            l.aim = Some(Box::new(aim));
        }
    }

    /// The children in an order drawn by chance.
    fn shuffled(&mut self, children: &[Cue]) -> Vec<CueId> {
        let mut order: Vec<CueId> = children.iter().map(|c| c.id).collect();
        self.rng.shuffle(&mut order);
        order
    }

    /// Starts the playlist's next child on `at` (its first when nothing has played yet); a
    /// devamped playlist starts none, so it completes with its current child. Broken
    /// children are skipped; after the last child a looping playlist starts a new pass (shuffled
    /// afresh). Stops trying after a pass in which nothing could start, or when it is cut
    /// as a cycle is, so a playlist of broken or zero-length children cannot spin.
    ///
    /// With a crossfade, one that would not play is passed over at once, whatever its pre-wait. One
    /// that still falls is cut to start again by hand only: else it is waited for
    /// ([`Self::still_falls`]). At a join with nothing to start there ([`Self::joins`]) the playlist
    /// stays with the child that plays.
    pub(super) fn playlist_next(
        &mut self,
        group: CueId,
        at: SampleTime,
        step: Step,
        cx: &mut Ctx,
    ) -> Came {
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, shuffle },
            children,
            ..
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return Came::Nothing;
        };
        let crossfades = self.crossfade_of(ws, group).is_some();
        let route = self.route_of(group);
        let mut state = match self.slots.run_mut(&group) {
            Some(Run {
                group: Some(g),
                paused_at: None,
                phase: Phase::Action { .. },
                ..
            }) if !g.stopping && g.devamp.is_none() && g.halt.is_none() => g.playlist.take(),
            _ => return Came::Nothing,
        };
        // Only at a join, so only with a crossfade: a shuffled one's order is copied with it.
        let stays = match step {
            Step::Join(_) => state.clone(),
            Step::ByHand | Step::Told(_) | Step::Over => None,
        };
        // A pass began in this call: ending it again means a whole pass in which nothing started.
        let mut wrapped = false;
        let mut attempts = children.len().saturating_mul(2).saturating_add(2);
        let mut playing = None;
        let mut falls = None;
        while attempts > 0 {
            attempts -= 1;
            let next = match state.as_mut() {
                None => None,
                Some(p) if p.order.is_empty() => {
                    // After the current child as the group stands now; if it has left the group,
                    // the child that took its place.
                    let index = p
                        .current
                        .and_then(|(c, _)| self.position_in(children, c))
                        .map_or(p.index, |i| i.saturating_add(1));
                    children.get(index).map(|c| (c.id, index))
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
                        .find(|(_, id)| self.position_in(children, **id).is_some())
                        .map(|(pos, id)| (*id, pos))
                }
            };
            let (child, index) = match next {
                Some(n) => n,
                None => {
                    // Start of the run, or the end of a pass.
                    let first_pass = state.is_none();
                    if children.is_empty() || (!first_pass && (!loop_ || wrapped)) {
                        break;
                    }
                    wrapped = true;
                    let mut order = Vec::new();
                    if *shuffle {
                        order = self.shuffled(children);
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
            if matches!(step, Step::Told(told) if told != child) {
                break;
            }
            let Some(p) = state.as_mut() else {
                break;
            };
            if p.order.is_empty() {
                p.index = index;
            } else {
                p.pos = index;
            }
            p.current = None;
            if crossfades
                && let Some(c) = (self.position_in(children, child)).and_then(|i| children.get(i))
            {
                if !self.arrives(c, route, cx) {
                    p.current = Some((child, u64::MAX));
                    continue;
                }
                if matches!(step, Step::Join(ahead) if !self.joins(c, ahead, cx)) {
                    break;
                }
                falls = self.still_falls(c, step, at, cx);
                if falls.is_some() {
                    break;
                }
                self.cut_leaving(child, at, cx);
            } else if (self.position_in(children, child))
                .and_then(|i| children.get(i))
                .is_some_and(|c| self.passed_over(c))
            {
                p.current = Some((child, u64::MAX));
                continue;
            }
            self.start(child, at, route, cx);
            if let Some(Slot::Active(run)) = self.slots.get(&child) {
                playing = Some((child, run.seq));
                break;
            }
            // Mark it passed, so the next attempt moves on from it.
            p.current = Some((child, u64::MAX));
        }
        let plays = playing.is_some();
        if !plays && stays.is_some() {
            state = stays;
        } else if let Some(p) = state.as_mut() {
            // Past its last child, while others still fall: there it stays.
            let past = p.current.filter(|_| crossfades).map(|(c, _)| (c, u64::MAX));
            p.current = playing.or(past);
        }
        if let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group) {
            g.playlist = state;
            g.cut_short &= !plays;
        }
        match falls {
            _ if plays => Came::Child,
            Some(until) => Came::Falls(until),
            None => Came::Nothing,
        }
    }

    /// Whether a playlist reaching its child `c` goes past it at once: disarmed, and with no run
    /// for this to be a second trigger of.
    fn passed_over(&self, c: &Cue) -> bool {
        !self.is_armed(c) && !self.busy(c.id)
    }

    /// Whether the child `c` of a playlist that crossfades plays if it is started now. One that has a
    /// run of its own is asked by its start, unless that would begin a new one.
    fn arrives(&mut self, c: &Cue, route: Route, cx: &mut Ctx) -> bool {
        let anew = matches!(
            self.start_path(c),
            StartPath::Fresh | StartPath::Trigger(SecondTrigger::HardStopAndRestart)
        );
        if !anew && self.busy(c.id) && !self.is_leaving(c.id) {
            return true;
        }
        if !self.is_armed(c) {
            return false;
        }
        let refused = self.refuses(c.id, route, cx);
        if refused {
            self.warn_refused(c.id, route, cx);
        }
        !refused
    }

    /// Whether run `seq` of `cue` is the child the playlist `group` waits for to go on.
    pub(super) fn is_current(&self, group: CueId, cue: CueId, seq: u64) -> bool {
        matches!(self.slots.run(&group), Some(Run { group: Some(g), .. })
            if g.playlist.as_ref().and_then(|p| p.current) == Some((cue, seq)))
    }

    /// Second trigger "play next" / "play previous" (`back`) on a playlist group playing a child
    /// (in its action, not stopping or devamped; a paused one too): the child playing
    /// is hard-stopped and the one after (before) it starts on `at`, wrapping when the playlist
    /// loops. Without loop, "next" after the last child completes the group (as if that child
    /// had ended) and "previous" on the first child stops the group (QLab check S4). Shuffled, the
    /// pass's order is followed (a new pass after its end, as usual; "previous" from its first
    /// child wraps to its last with loop, and stops the group without). A paused playlist
    /// resumes on the new child. The new child's
    /// start counts as any does.
    pub(super) fn playlist_skip(&mut self, group: CueId, back: bool, at: SampleTime, cx: &mut Ctx) {
        let state = self.state(group);
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
            ..
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return cx.warn(EngineWarning::TriggerIgnored { cue: group, state });
        };
        let ids: Vec<CueId> = children.iter().map(|c| c.id).collect();
        let (current, paused) = match self.slots.run(&group) {
            Some(Run {
                group: Some(g),
                phase: Phase::Action { .. },
                paused_at,
                ..
            }) if !g.stopping && g.devamp.is_none() && g.skipped != Some(at) => match &g.playlist {
                Some(p) => (p.current, paused_at.is_some()),
                None => return cx.warn(EngineWarning::TriggerIgnored { cue: group, state }),
            },
            _ => return cx.warn(EngineWarning::TriggerIgnored { cue: group, state }),
        };
        let loop_ = *loop_;
        // A paused playlist sounds nothing that could fall.
        let blend = self.crossfade_of(ws, group).filter(|_| !paused);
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
        if let Some(Run {
            group: Some(g),
            phase,
            ..
        }) = self.slots.run_mut(&group)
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
            let goes_on = !back || e.playlist_rewind(group, &ids, &playable, loop_);
            if !goes_on && blend.is_none() {
                return e.stop_tree(group, StopHow::Ring, cx);
            }
            if let Some((child, _)) = current
                && matches!(e.slots.get(&child), Some(Slot::Active(_)))
            {
                match blend {
                    Some(blend) => e.leave(group, child, blend, at, cx),
                    None => e.stop_tree(child, StopHow::Ring, cx),
                }
            }
            if !goes_on {
                if let Some(Run { group: Some(g), .. }) = e.slots.run_mut(&group) {
                    g.cut_short = true;
                }
                if !e.any_busy_child(group) {
                    e.stop_tree(group, StopHow::Ring, cx);
                }
                return;
            }
            if paused {
                e.resume_moved(group, at, cx);
            }
            e.playlist_next(group, at, Step::ByHand, cx);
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
        let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group) else {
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
        if let Some(parent) = self.parent_of(cx.ws, cue)
            && let Some(Run {
                group: Some(GroupRun {
                    playlist: Some(p), ..
                }),
                ..
            }) = self.slots.run_mut(&parent)
            && p.current == Some((cue, seq))
        {
            p.current = Some((cue, fresh));
        }
    }

    /// The action of `cue` (run `seq`, started as a child of `started_in`) completed, or it
    /// broke, on `at`: the playlist the run started in moves on to its next child (also if the
    /// cue was dragged out of it meanwhile); a playlist that is not running starts the child
    /// after it (`follow_through`, only while the cue is still its child). A cue moved into a
    /// playlist while it ran starts nothing there. `turn`: what its end is to the playlist, by its
    /// crossfade.
    pub(super) fn child_action_done(
        &mut self,
        cue: CueId,
        seq: u64,
        started_in: Option<CueId>,
        turn: Turn,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        let Some(parent) = started_in.filter(|_| turn != Turn::Nothing) else {
            return;
        };
        if !matches!(self.slots.get(&parent), Some(Slot::Active(_))) {
            // A child auditioned on its own while its playlist plays in the show ends alone, as
            // one started on its own in the show does.
            if self.plays_in_show(parent) {
                return;
            }
            if turn == Turn::Next || !self.starts_again(parent, cue, at, cx) {
                self.follow_through(parent, cue, at, Step::Over, cx);
            }
            return;
        }
        let Some(Run {
            group:
                Some(
                    g @ GroupRun {
                        playlist: Some(_), ..
                    },
                ),
            paused_at,
            ..
        }) = self.slots.run_mut(&parent)
        else {
            return;
        };
        let current = g.playlist.as_ref().and_then(|p| p.current);
        let waits = match turn {
            // Unless the operator has moved it on since.
            Turn::Again => current.is_none() && !g.cut_short,
            _ => current == Some((cue, seq)),
        };
        if !waits {
            return;
        }
        if paused_at.is_some() {
            // The end report was in flight when the playlist was paused: move on at resume.
            g.advance = true;
            return;
        }
        self.playlist_next(parent, at, Step::Over, cx);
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
            ..
        }) = self.cue_in(ws, parent).map(|g| &g.kind)
        else {
            return;
        };
        let Some(Run {
            group: Some(g),
            phase: Phase::Action { .. },
            ..
        }) = self.slots.run(&parent)
        else {
            return;
        };
        let Some(p) = g.playlist.as_ref() else {
            return;
        };
        if g.stopping || g.devamp.is_some() || g.halt.is_some() || p.current != Some((cue, seq)) {
            return;
        }
        let remaining = self.still_to_come(children, p);
        let overlap = self.crossfade_of(ws, parent).map(|s| s.frames);
        let rest = if *loop_ || end.is_none() {
            None
        } else {
            // The first of them would have started before the end of the broken one.
            self.pass_of(remaining, overlap, (1, false), cx)
                .map(|pass| pass.end.saturating_sub(overlap.unwrap_or(0)))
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

    /// The children `p` has still to play in its pass: after its current one as the group stands now
    /// (where it stood, if it has left), or from where it is to start.
    fn still_to_come<'c>(&self, children: &'c [Cue], p: &PlaylistRun) -> Vec<&'c Cue> {
        let past = usize::from(p.current.is_some());
        if !p.order.is_empty() {
            let rest = p.order.iter().skip(p.pos.saturating_add(past));
            return (rest.filter_map(|id| children.get(self.position_in(children, *id)?)))
                .collect();
        }
        let current = (p.current).and_then(|(c, _)| self.position_in(children, c));
        let from = current.map_or(p.index, |i| i.saturating_add(1));
        children.iter().skip(from).collect()
    }

    /// The sample the action of `cue`, which has a run, is over on, by what runs in it now and what
    /// that goes on to start. `None` if nobody knows: something in it is paused, being stopped or of
    /// no known end, or goes on by chance or for ever.
    pub(super) fn action_over(&mut self, cue: &Cue, depth: usize, cx: &Ctx) -> Option<SampleTime> {
        let run = self.slots.run(&cue.id)?;
        if depth > crate::validate::MAX_GROUP_DEPTH
            || run.paused_at.is_some()
            || run.stop_end.is_some()
            || run.is_group_stopping()
        {
            return None;
        }
        let end = match run.phase {
            Phase::PreWait { until } if run.is_broken() => return Some(until),
            Phase::PreWait { .. } if run.seek.is_some() => return None,
            Phase::PreWait { until } => {
                let action = (self.span_of(cue, depth, false, cx)?)
                    .saturating_sub(cx.secs(cue.pre_wait, &self.config))
                    .saturating_sub(run.action_offset);
                return Some(until.saturating_add(action));
            }
            Phase::Action { end, .. } => end,
            Phase::Done => return Some(0),
        };
        let Some(g) = &run.group else {
            return end;
        };
        let CueKind::Group { mode, children, .. } = &cue.kind else {
            return None;
        };
        if g.halt.is_some() {
            return None;
        }
        let goes_on = g.devamp.is_none() && !g.cut_short;
        let playlist = g.playlist.clone().filter(|_| goes_on);
        let below = depth.saturating_add(1);
        // Each asked once, or a deep nest would take for ever.
        let mut busy = Vec::new();
        let mut over = 0;
        for id in self.slots.children(cue.id) {
            if id != cue.id {
                let c = self.cue_in(cx.ws, id)?;
                let ends = self.action_over(c, below, cx)?;
                over = over.max(ends).max(self.continues_on(c, cx).unwrap_or(0));
                busy.push((c, ends));
            }
        }
        match mode {
            GroupMode::Timeline => Some(over),
            GroupMode::StartRandom => None,
            GroupMode::StartFirstAndEnter | GroupMode::StartFirstAndGoToNext => {
                for (c, ends) in busy {
                    let run = self.slots.run(&c.id)?;
                    let follows = match run.phase {
                        Phase::PreWait { .. } => c.continue_mode == ContinueMode::AutoFollow,
                        _ => run.follow,
                    };
                    let next = self.continues_on(c, cx).or(follows.then_some(ends));
                    let after = (self.position_in(children, c.id))
                        .and_then(|i| children.get(i.saturating_add(1)..));
                    if let Some((next, after)) = next.zip(after) {
                        let rest = self.chain_span(after, below, false, cx)?;
                        over = over.max(next.saturating_add(rest));
                    }
                }
                Some(over)
            }
            GroupMode::Playlist { loop_, .. } => {
                let Some(p) = playlist else {
                    return Some(over);
                };
                let Some(mut next) = self.goes_on_at(cue, &p, &busy) else {
                    return Some(over);
                };
                if *loop_ {
                    return None;
                }
                let overlap = self.crossfade_in(cue).map(|s| s.frames);
                for c in self.still_to_come(children, &p) {
                    let (span, step) = self.turn_of(c, overlap, (below, false), cx)?;
                    // One that still falls is waited for.
                    if overlap.is_some()
                        && span > 0
                        && self.is_leaving(c.id)
                        && let Some((_, ends)) = busy.iter().find(|(b, _)| b.id == c.id)
                    {
                        next = next.max(*ends);
                    }
                    over = over.max(next.saturating_add(span));
                    next = next.saturating_add(step);
                }
                Some(over)
            }
        }
    }

    /// The sample the auto-continue of the running `cue` fires on.
    fn continues_on(&self, cue: &Cue, cx: &Ctx) -> Option<SampleTime> {
        let run = self.slots.run(&cue.id)?;
        match run.phase {
            Phase::PreWait { until } => (self.effective_continue(cx.ws, cue)
                == ContinueMode::AutoContinue)
                .then(|| until.saturating_add(cx.secs(cue.effective_post_wait(), &self.config))),
            Phase::Action { .. } | Phase::Done => run.post_wait,
        }
    }

    /// Where the running playlist `group`, at `p`, starts its next child, `busy` being those that run,
    /// each with its end. `None` if it starts none any more.
    fn goes_on_at(
        &self,
        group: &Cue,
        p: &PlaylistRun,
        busy: &[(&Cue, SampleTime)],
    ) -> Option<SampleTime> {
        let overlap = self.crossfade_in(group).map_or(0, |s| s.frames);
        busy.iter().find_map(|(c, ends)| {
            let run = self.slots.run(&c.id)?;
            let waited_for = match p.current {
                Some(current) => current == (c.id, run.seq) && run.turn() == Turn::Next,
                None => run.turn() == Turn::Again,
            };
            waited_for.then(|| run.joins_on(*ends, &c.kind, overlap))
        })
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
        self.span_of(cue, depth, false, cx)
    }

    /// How long `cue`'s action lasts as the show file and the lengths told have it, whatever its
    /// state now: disarmed, broken or not. `None` if that is unknown or endless. What a
    /// playlist's crossfade is held against.
    pub(super) fn set_length(&self, cue: &Cue, cx: &Ctx) -> Option<SampleTime> {
        self.action_span(cue, 0, true, cx)
    }

    /// [`Self::nominal_span`], or with `as_set` [`Self::set_length`] with the pre-wait.
    fn span_of(&self, cue: &Cue, depth: usize, as_set: bool, cx: &Ctx) -> Option<SampleTime> {
        if !as_set
            && (matches!(self.slots.get(&cue.id), Some(Slot::Broken(_))) || self.is_skipped(cue))
        {
            return Some(0);
        }
        let pre = cx.secs(cue.pre_wait, &self.config);
        let action = if !as_set && (!self.is_armed(cue) || self.has_problems(cue.id)) {
            0
        } else {
            self.action_span(cue, depth, as_set, cx)?
        };
        Some(pre.saturating_add(action))
    }

    /// How long the action of `cue` would last from its start if it were started now.
    pub(super) fn action_length_of(&self, cue: &Cue, cx: &Ctx) -> Option<SampleTime> {
        self.action_span(cue, 0, false, cx)
    }

    pub(super) fn action_span(
        &self,
        cue: &Cue,
        depth: usize,
        as_set: bool,
        cx: &Ctx,
    ) -> Option<SampleTime> {
        Some(match &cue.kind {
            // A movie that holds its last picture ends only when it is stopped.
            CueKind::Video {
                duration: None,
                timing,
                ..
            } if as_set && timing.hold_at_end => return None,
            CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. } => {
                self.lengths.get(&cue.id).copied()?
            }
            CueKind::Wait { duration } | CueKind::Fade { duration, .. } => {
                cx.secs(*duration, &self.config)
            }
            // Round a looping path until it is stopped.
            CueKind::Network {
                send, destination, ..
            } => {
                let on = cx.ws.network_message_type(*destination);
                if send.loops(on) {
                    return None;
                }
                cx.secs(send.length(on), &self.config)
            }
            // No duration: it runs until it is stopped, with no length.
            CueKind::Mic { duration, .. } if *duration > 0.0 => cx.secs(*duration, &self.config),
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
            CueKind::Group { mode, children, .. } => {
                if depth > crate::validate::MAX_GROUP_DEPTH {
                    return None;
                }
                let span = |c: &Cue| self.span_of(c, depth.saturating_add(1), as_set, cx);
                match mode {
                    GroupMode::Timeline => children
                        .iter()
                        .try_fold(0, |acc: SampleTime, c| Some(acc.max(span(c)?)))?,
                    GroupMode::Playlist { loop_, .. } => {
                        let overlap = self.crossfade_in(cue).map(|s| s.frames);
                        let how = (depth.saturating_add(1), as_set);
                        let pass = self.pass_of(children, overlap, how, cx)?;
                        // One that takes no time to go round is ended (`playlist_next`).
                        if *loop_ && pass.end > 0 {
                            return None;
                        }
                        pass.end
                    }
                    GroupMode::StartFirstAndEnter | GroupMode::StartFirstAndGoToNext => {
                        self.chain_span(children, depth.saturating_add(1), as_set, cx)?
                    }
                    // It depends on the child it picks.
                    GroupMode::StartRandom => return None,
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
        })
    }

    /// How long a start-first group of `children` runs: its first child and those their continues
    /// start in turn, until the last of them, a post-wait included, is over. `None` if that is
    /// unknown or endless.
    fn chain_span(
        &self,
        children: &[Cue],
        depth: usize,
        as_set: bool,
        cx: &Ctx,
    ) -> Option<SampleTime> {
        let mut at: SampleTime = 0;
        let mut end: SampleTime = 0;
        let mut rest = (children.iter())
            .filter(|c| as_set || !self.is_skipped(c))
            .peekable();
        while let Some(c) = rest.next() {
            // Its start is refused, so nothing follows it.
            if !as_set && matches!(self.slots.get(&c.id), Some(Slot::Broken(_))) {
                break;
            }
            let over = at.saturating_add(self.span_of(c, depth, as_set, cx)?);
            end = end.max(over);
            let armed = as_set || (self.is_armed(c) && !self.has_problems(c.id));
            if super::starts_next_on_devamp(c, armed) {
                // The next one waits on a loop being left.
                if rest.peek().is_some() {
                    return None;
                }
                break;
            }
            at = match c.continue_mode {
                ContinueMode::AutoContinue => at
                    .saturating_add(cx.secs(c.pre_wait, &self.config))
                    .saturating_add(cx.secs(c.effective_post_wait(), &self.config)),
                ContinueMode::AutoFollow => over,
                ContinueMode::DoNotContinue => break,
            };
            end = end.max(at);
        }
        Some(end)
    }

    /// `cue`, a child of `group`, completed (or broke) on `at` while its group has no run (it
    /// was started on its own): if the group is a playlist, the next child that can start starts
    /// on `at`, as QLab 5 plays on through the rest of a stopped playlist from a child GOed on its
    /// own. The children are taken in list order (shuffle aside, QLab check Q4); after the last
    /// one a looping playlist wraps to its first child and keeps going until stopped (Q4), a
    /// non-looping one ends. The group itself does not run, so it fires no continue of its own.
    /// Children a start refuses (broken at run time and not reset) are passed over, at most one
    /// round of them per call. `step` as in [`Self::playlist_next`].
    pub(super) fn follow_through(
        &mut self,
        group: CueId,
        cue: CueId,
        at: SampleTime,
        step: Step,
        cx: &mut Ctx,
    ) -> Came {
        let ws = cx.ws;
        let Some(CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
            ..
        }) = self.cue_in(ws, group).map(|g| &g.kind)
        else {
            return Came::Nothing;
        };
        let Some(index) = self.position_in(children, cue) else {
            return Came::Nothing;
        };
        let crossfades = self.crossfade_of(ws, group).is_some();
        let route = self.route_of(cue);
        let after = index.saturating_add(1);
        // With loop: round to the start and on up to the child that just ended (which plays
        // again if nothing else can).
        let wrapped = children.iter().take(if *loop_ { after } else { 0 });
        for next in children.iter().skip(after).chain(wrapped) {
            if next.id == group {
                continue;
            }
            if crossfades {
                if !self.arrives(next, route, cx) {
                    continue;
                }
                if matches!(step, Step::Join(ahead) if !self.joins(next, ahead, cx)) {
                    return Came::Nothing;
                }
                if let Some(until) = self.still_falls(next, step, at, cx) {
                    return Came::Falls(until);
                }
                self.cut_leaving(next.id, at, cx);
            } else if self.passed_over(next) {
                continue;
            }
            self.start(next.id, at, route, cx);
            if self.busy(next.id) {
                return Came::Child;
            }
        }
        Came::Nothing
    }

    /// `cue`, whose fall in the playlist `group`, which has no run, was waited for, is over: it
    /// starts again. False if it does not.
    fn starts_again(&mut self, group: CueId, cue: CueId, at: SampleTime, cx: &mut Ctx) -> bool {
        let route = self.route_of(cue);
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return false;
        };
        if self.parent_of(cx.ws, cue) != Some(group) || !self.arrives(model, route, cx) {
            return false;
        }
        self.cut_leaving(cue, at, cx);
        self.start(cue, at, route, cx);
        self.busy(cue)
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
        let any_busy = self.any_busy_child(group);
        // The child a crossfade had arrived at was stopped while the one before it still falls.
        let cut_short = any_busy
            && matches!(exit, Exit::Stopped | Exit::Lost)
            && self.has_lost_its_child(group)
            && self.has_leaving_child(group);
        let Some(Slot::Active(run)) = self.slots.get_mut(&group) else {
            return;
        };
        let Some(g) = run.group.as_mut() else {
            return;
        };
        g.cut_short |= cut_short;
        let exit = match exit {
            Exit::Completed | Exit::Broken if g.cut_short => Exit::Stopped,
            exit => exit,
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

    /// Whether the child the running playlist `group` waits for is no more.
    fn has_lost_its_child(&mut self, group: CueId) -> bool {
        let Some(Run { group: Some(g), .. }) = self.slots.run(&group) else {
            return false;
        };
        match g.playlist.as_ref().and_then(|p| p.current) {
            Some((cue, seq)) => {
                seq != u64::MAX && self.slots.run(&cue).is_none_or(|run| run.seq != seq)
            }
            // It waits for one that falls, to start it again.
            None => {
                let children = self.slots.children(group);
                let again = |id: &CueId| self.slots.run(id).map(Run::turn) == Some(Turn::Again);
                !children.iter().any(again)
            }
        }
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
        if let Some(Run {
            group: Some(g),
            paused_at: None,
            ..
        }) = parent.and_then(|p| self.slots.run_mut(&p))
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
        let turn = run.turn();
        self.settle(group, at, cx);
        self.report(group, before, at, cx);
        if follow {
            self.continue_after(group, at, cx);
        }
        if let Some(by) = devamp_next {
            self.continue_after(by, at, cx);
        }
        self.child_action_done(group, seq, started_in, turn, at, cx);
    }

    /// Ends groups whose action has no busy child left although no child told them (duplicate
    /// ids, a runtime dropped without a report): they stop at `now`. Returns whether any did.
    pub(super) fn sweep_groups(&mut self, cx: &mut Ctx) -> bool {
        let mut stranded = self.slots.unsettled();
        stranded.retain(|id| {
            // A halted playlist waiting for its broken child's nominal end has an end of its
            // own and no busy child: it is not stranded.
            let stranded = matches!(
                self.slots.run(id),
                Some(Run {
                    group: Some(_),
                    phase: Phase::Action { end: None, .. },
                    paused_at: None,
                    ..
                })
            ) && !self.any_busy_child(*id);
            if !stranded {
                self.slots.settled(*id);
            }
            stranded
        });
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
        for group in self.groups_around(cx.ws, cue) {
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
                .filter(|c| *c == cue || self.groups_around(cx.ws, *c).contains(&cue))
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
            let advance = match self.slots.run_mut(id) {
                Some(Run {
                    group: Some(g),
                    paused_at: None,
                    ..
                }) if g.advance => {
                    g.advance = false;
                    true
                }
                _ => false,
            };
            if advance {
                self.playlist_next(*id, at, Step::Over, cx);
                // A child started: the result recorded during the pause no longer applies.
                // None started (that was the last child): the group ends with it below.
                if self.any_busy_child(*id)
                    && let Some(Run { group: Some(g), .. }) = self.slots.run_mut(id)
                {
                    g.pending = None;
                }
            }
            let pending = match self.slots.run(id) {
                Some(Run {
                    group: Some(g),
                    phase: Phase::Action { .. },
                    paused_at: None,
                    ..
                }) => g.pending,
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
    /// `sequence` is set or there is time to carry on, at the time left after the group's pre-wait.
    /// A playlist or random group loaded into its action loads the child that time falls in, there
    /// (`Loaded::aim`). Iterative over nested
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
            let cues = if sequence || (first != cue && time > 0.0) {
                self.sequence(first, cx).cues
            } else {
                vec![(first, 0)]
            };
            self.slots.look(cues.len());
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
                let offset = match self.slots.get(&id) {
                    Some(Slot::Loaded(l)) => l.action_offset,
                    // A broken child is not loaded, but its group carries the time on past it.
                    _ if id != cue && self.has_problems(id) => continue,
                    _ => break,
                };
                let Some(CueKind::Group { mode, children, .. }) =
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
                if offset > 0 {
                    self.slots.look(children.len());
                }
                let aim = self.aim_at(id, Aim::default(), offset, cx);
                // An auto-load is a head start only: it moves no child loaded by hand.
                let aimed = if sequence || offset > 0 {
                    self.clear_for_aim(id, &aim, offset, cx)
                } else {
                    None
                };
                if offset > 0 {
                    self.set_aim(id, aim);
                }
                if offset > 0 && matches!(mode, GroupMode::Playlist { .. } | GroupMode::StartRandom)
                {
                    later.extend(aimed);
                    continue;
                }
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
        let rest = self.after(ws, cue).unwrap_or_default();
        let mut rest = rest.iter().filter(|c| !self.is_skipped(c));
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
