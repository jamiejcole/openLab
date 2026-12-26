// SPDX-License-Identifier: GPL-3.0-or-later

//! Cues that act on many cues at once: a control cue or Fade aimed at a list, a cart or a group, a
//! Load, "stop others" and "duck others". A second act of a kind on one target in a call looks only at
//! what has changed since the last one, so thousands of cues that stop one list cost little more than
//! the first. And how often each cue has started, by which `queue.rs` tells a cycle.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::cue::{Cue, CueKind, OthersScope, SecondTrigger};
use crate::model::{CueId, CueList, Target, Workspace};

use super::audition::Route;
use super::operations::StartPath;
use super::run::Slot;
use super::time::SampleTime;
use super::{Ctx, CueEngine};

/// An act that does nothing where it has been done already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Act {
    Stop,
    HardStop,
    Pause,
    Reset,
    Panic,
    /// Fade and stop others: in every list, in one list, or among the cues of a group or list.
    Others,
    ListOthers,
    Peers,
}

#[derive(Clone, Copy, Debug)]
struct Done {
    /// How much of `Slots::changes` it had seen.
    seen: usize,
    /// Who did it, and so was left out.
    by: Option<CueId>,
}

#[derive(Clone, Debug)]
struct Loaded {
    time: f64,
    route: Route,
    seen: usize,
    /// The cues it went through.
    cues: HashSet<CueId>,
}

#[derive(Clone, Debug, Default)]
struct Members {
    seen: usize,
    cues: BTreeSet<CueId>,
    /// The same in the order a Fade takes them.
    order: Vec<CueId>,
}

/// What has been done at the sample under way.
#[derive(Clone, Debug, Default)]
pub(super) struct Repeats {
    /// How often each cue has started since the engine was last up to date.
    turns: BTreeMap<CueId, usize>,
    /// The cues told to be cut since.
    told: BTreeSet<CueId>,
    /// The rest is of one call.
    acts: BTreeMap<(Act, CueId), Done>,
    loads: BTreeMap<CueId, Loaded>,
    /// How long the sequence from a cue lasts.
    spans: BTreeMap<CueId, Option<SampleTime>>,
    /// The cues with a runtime in what Fades are aimed at.
    members: BTreeMap<CueId, Members>,
    /// The cue playing in the show that an audition's act on a target leaves alone.
    in_show: BTreeMap<CueId, Option<CueId>>,
}

impl Repeats {
    pub(super) fn new_call(&mut self) {
        *self = Self {
            turns: std::mem::take(&mut self.turns),
            told: std::mem::take(&mut self.told),
            ..Self::default()
        };
    }

    /// The next call of a moment: what it has loaded and not touched since still stands, so it is not
    /// loaded again. The acts are looked at afresh, as the changes are counted anew.
    pub(super) fn next_part(&mut self, changes: &[CueId]) {
        let mut loads = std::mem::take(&mut self.loads);
        if !loads.is_empty() {
            let last: HashMap<CueId, usize> = (changes.iter().copied())
                .enumerate()
                .map(|(at, cue)| (cue, at))
                .collect();
            loads.retain(|_, load| {
                let changed = |cue: &CueId| last.get(cue).is_some_and(|at| *at >= load.seen);
                let stands = !load.cues.iter().any(changed);
                load.seen = 0;
                stands
            });
        }
        self.new_call();
        self.loads = loads;
    }

    /// The engine is up to date and its clock has moved on.
    pub(super) fn new_chain(&mut self) {
        self.turns.clear();
        self.told.clear();
    }

    pub(super) fn count_turn(&mut self, cue: CueId) {
        let turns = self.turns.entry(cue).or_default();
        *turns = turns.saturating_add(1);
    }

    pub(super) fn turns_of(&self, cue: CueId) -> usize {
        self.turns.get(&cue).copied().unwrap_or(0)
    }

    /// What a cue's box, a length or a problem has changed.
    pub(super) fn forget_loads(&mut self) {
        self.loads.clear();
        self.spans.clear();
    }

    /// Whether the cut of `cue` is still to be told; it counts as told from here on.
    pub(super) fn tell(&mut self, cue: CueId) -> bool {
        self.told.insert(cue)
    }
}

impl CueEngine {
    // ----- what must not be cut -----

    fn target_of<'w>(&self, cue: &Cue, ws: &'w Workspace) -> Option<Target<'w>> {
        self.acts_on(cue).and_then(|t| self.target_in(ws, t))
    }

    /// Whether the act of `cue` would stop, fade out or pause something now.
    pub(super) fn would_silence(&self, cue: &Cue, ws: &Workspace) -> bool {
        // Else its act is skipped.
        if !self.is_armed(cue) || self.has_problems(cue.id) {
            return false;
        }
        // One that starts something itself, over the others it stops, is a part of the cycle like any:
        // two such would go on silencing each other.
        let starts = matches!(
            cue.kind,
            CueKind::Audio { .. }
                | CueKind::Mic { .. }
                | CueKind::Video { .. }
                | CueKind::Text { .. }
                | CueKind::Timecode { .. }
                | CueKind::Group { .. }
                | CueKind::Start { .. }
                | CueKind::Load { .. }
                | CueKind::Devamp { .. }
        );
        if !starts && cue.fade_and_stop_others.enabled && !self.others_of(cue, ws).is_empty() {
            return true;
        }
        let Some(target) = self.target_of(cue, ws) else {
            return false;
        };
        let runs = |slot: &Slot| !matches!(slot, Slot::Broken(_));
        match &cue.kind {
            CueKind::Stop { .. } => self.has_in(cue.id, target, Act::Stop, runs, ws),
            CueKind::Fade {
                stop_target_when_done: true,
                ..
            } => self.has_in(cue.id, target, Act::Stop, runs, ws),
            CueKind::Reset { .. } => self.has_in(cue.id, target, Act::Reset, runs, ws),
            CueKind::Pause { .. } => {
                self.has_in(cue.id, target, Act::Pause, Slot::can_be_paused, ws)
            }
            // Its target's second trigger.
            CueKind::Start { .. } => match target {
                Target::Cue(target) => matches!(
                    self.start_path(target),
                    StartPath::Trigger(
                        SecondTrigger::Stop | SecondTrigger::HardStop | SecondTrigger::Panic
                    )
                ),
                Target::List(list) => self.list_start_silences(cue.id, list, ws),
            },
            _ => false,
        }
    }

    /// Whether a start of `list` by `by` stops what plays there in place of a GO.
    fn list_start_silences(&self, by: CueId, list: &CueList, ws: &Workspace) -> bool {
        let option = list.settings.second_trigger.effective(&CueKind::Memo);
        matches!(
            option,
            SecondTrigger::Stop | SecondTrigger::HardStop | SecondTrigger::Panic
        ) && self.list_active(list, false, Some(by), ws)
    }

    /// Whether `target` has a runtime in it, as `wanted` says, for an `act` of `by`.
    fn has_in(
        &self,
        by: CueId,
        target: Target,
        act: Act,
        wanted: impl Fn(&Slot) -> bool,
        ws: &Workspace,
    ) -> bool {
        let is = |cue: &CueId| self.slots.get(cue).is_some_and(&wanted);
        match target {
            Target::List(list) => {
                let spared = self.spared(by, ws);
                let changed = self.changed_since(act, list.id.as_target(), ws);
                let some = changed.unwrap_or_else(|| self.runs_near(list));
                let some = some.into_iter().filter(|c| Some(*c) != spared && is(c));
                !self.cues_of(list.id, some.collect(), ws).is_empty()
            }
            Target::Cue(cue) => {
                is(&cue.id)
                    || match self.changed_since(act, cue.id, ws) {
                        Some(some) => some
                            .iter()
                            .any(|c| is(c) && self.groups_around(ws, *c).contains(&cue.id)),
                        None => crate::tree::descendants(cue.children()).any(|c| is(&c.id)),
                    }
            }
        }
    }

    // ----- acts done again -----

    /// The cues an `act` on `target` has to look at when it has been done in this call: those whose
    /// runtime has changed since, and the one that did it. `None`: it has not been, or the show has
    /// two cues with one id, which the index cannot tell apart.
    pub(super) fn changed_since(
        &self,
        act: Act,
        target: CueId,
        ws: &Workspace,
    ) -> Option<BTreeSet<CueId>> {
        let done = *self.repeats.acts.get(&(act, target))?;
        Some(self.changed_after(act, done, ws))
    }

    fn changed_after(&self, act: Act, done: Done, ws: &Workspace) -> BTreeSet<CueId> {
        let mut cues: BTreeSet<CueId> = self.slots.changes(done.seen).iter().copied().collect();
        if let Some(by) = done.by {
            cues.insert(by);
            if matches!(act, Act::Others | Act::ListOthers | Act::Peers) {
                cues.extend(self.groups_around(ws, by));
                let inside = self.cue_in(ws, by).map(super::group::descendants);
                cues.extend(inside.unwrap_or_default());
            }
        }
        cues
    }

    /// Notes that `by` does `act` to `target` now, and gives what [`Self::changed_since`] did before.
    pub(super) fn act_again(
        &mut self,
        act: Act,
        target: CueId,
        by: Option<CueId>,
        ws: &Workspace,
    ) -> Option<BTreeSet<CueId>> {
        let before = self.done_before(act, target, by)?;
        Some(self.changed_after(act, before, ws))
    }

    /// Notes that `by` does `act` to `target` now, and gives how it was last done in this call.
    fn done_before(&mut self, act: Act, target: CueId, by: Option<CueId>) -> Option<Done> {
        if self.problems.tree().has_duplicates() {
            return None;
        }
        // So what is kept stays in proportion to the show. Looked at afresh, each target costs once
        // more, after at least as many changes.
        let most = (self.problems.tree().len()).saturating_mul(8).max(4096);
        if self.slots.changes(0).len() > most {
            self.repeats.acts.clear();
            self.repeats.loads.clear();
            self.repeats.members.clear();
            self.slots.forget_changes();
        }
        let seen = self.slots.mark();
        self.repeats.acts.insert((act, target), Done { seen, by })
    }

    /// The `act` on `target` is done: what it changed itself needs no second look.
    pub(super) fn act_done(&mut self, act: Act, target: CueId) {
        if let Some(done) = self.repeats.acts.get_mut(&(act, target)) {
            done.seen = self.slots.mark();
        }
    }

    /// What is inside `cue` for an `act` on it to look at, parents before children.
    pub(super) fn inside_for(&mut self, act: Act, cue: CueId, cx: &Ctx) -> Vec<CueId> {
        // Nothing is inside, so nothing need be kept of the act: most of the cues of a list that
        // is stopped are such.
        if self.runs_no_children(cue) {
            return Vec::new();
        }
        let children = self.cue_in(cx.ws, cue).map_or(&[][..], Cue::children);
        let Some(before) = self.done_before(act, cue, None) else {
            let inside = self.inside(cue, cx);
            self.slots.look(inside.len());
            return inside;
        };
        // By the cues inside where more has changed than those, as in a cycle over many groups:
        // else each act on one group costs what has happened in all the others.
        let most = self.slots.changes(before.seen).len();
        let inside = crate::tree::descendants(children).map(|c| c.id);
        let mut inside: Vec<CueId> = inside.take(most.saturating_add(1)).collect();
        if before.by.is_some() || inside.len() > most {
            return self.in_group(cue, self.changed_after(act, before, cx.ws));
        }
        inside.retain(|c| self.slots.has_changed(c, before.seen));
        inside
    }

    /// Those of `cues` inside `group`, in the show's order.
    fn in_group(&self, group: CueId, cues: BTreeSet<CueId>) -> Vec<CueId> {
        let tree = self.problems.tree();
        let inside = cues
            .into_iter()
            .filter(|c| tree.ancestors(*c).any(|g| g == group));
        let mut inside: Vec<_> = inside.map(|c| (tree.path(c), c)).collect();
        inside.sort_unstable();
        inside.into_iter().map(|(_, cue)| cue).collect()
    }

    /// Cues with a runtime among which all those of `list` are: by the list where that is shorter.
    pub(super) fn runs_near(&self, list: &CueList) -> BTreeSet<CueId> {
        let tree = self.problems.tree();
        if tree.has_duplicates() || self.slots.len() <= list.cues.len() {
            return self.slots.keys().copied().collect();
        }
        // The same cues either way: a look at each run costs less than one at each cue of the list.
        if self.slots.len() / 2 <= list.cues.len() {
            let mine = |cue: &&CueId| tree.list_of(**cue) == Some(list.id);
            return self.slots.keys().filter(mine).copied().collect();
        }
        let cues = tree.list_order(list.id).into_iter();
        cues.filter(|c| self.slots.contains_key(c)).collect()
    }

    /// The cues with a runtime inside `target` or, of a list, in it, in the order a Fade takes them.
    /// Kept from one Fade to the next, as each acts on all of them.
    pub(super) fn members(&mut self, target: Target, ws: &Workspace) -> Vec<CueId> {
        let id = target.id();
        let twins = self.problems.tree().has_duplicates();
        let kept = self.repeats.members.remove(&id).filter(|_| !twins);
        let look: BTreeSet<CueId> = match (&kept, target) {
            (Some(kept), _) => self.slots.changes(kept.seen).iter().copied().collect(),
            (None, Target::List(list)) => self.runs_near(list),
            (None, Target::Cue(cue)) => (crate::tree::descendants(cue.children()))
                .map(|c| c.id)
                .collect(),
        };
        let mut members = kept.unwrap_or_default();
        let (here, gone): (Vec<CueId>, Vec<CueId>) =
            (look.into_iter()).partition(|c| self.slots.contains_key(c));
        let mut changed = false;
        for cue in gone {
            changed |= members.cues.remove(&cue);
        }
        let new = here.into_iter().filter(|c| !members.cues.contains(c));
        let new = self.those_in(target, new.collect(), ws);
        changed |= !new.is_empty();
        members.cues.extend(new);
        if changed {
            members.order = self.those_in(target, members.cues.clone(), ws);
        }
        members.seen = self.slots.mark();
        let order = members.order.clone();
        self.repeats.members.insert(id, members);
        order
    }

    /// Those of `cues` in `target`, in the order a Fade takes them.
    fn those_in(&self, target: Target, cues: BTreeSet<CueId>, ws: &Workspace) -> Vec<CueId> {
        match target {
            Target::List(list) => self.cues_of(list.id, cues, ws),
            Target::Cue(cue) if self.problems.tree().has_duplicates() => {
                let inside = crate::tree::descendants(cue.children()).map(|c| c.id);
                inside.filter(|c| cues.contains(c)).collect()
            }
            Target::Cue(cue) => self.in_group(cue.id, cues),
        }
    }

    /// The cues "fade and stop others" of `cue` stops now, each with how deep in groups it is.
    pub(super) fn others_of(&self, cue: &Cue, ws: &Workspace) -> Vec<(usize, CueId)> {
        let scope = cue.fade_and_stop_others.scope;
        let Some((list, around)) = self.place_of(ws, cue.id) else {
            return Vec::new();
        };
        let Some((act, whom)) = Self::others_act(ws, scope, list, &around) else {
            return Vec::new();
        };
        let look = self
            .changed_since(act, whom, ws)
            .unwrap_or_else(|| self.slots.keys().copied().collect());
        let mut mine: HashSet<CueId> = super::group::descendants(cue).into_iter().collect();
        mine.insert(cue.id);
        mine.extend(around.iter().copied());
        let parent = around.first().copied();
        // Only what has a runtime can be stopped, so this costs those, not the show.
        let mut targets = Vec::new();
        for id in look {
            let stoppable = self
                .slots
                .get(&id)
                .is_some_and(super::others::can_be_stopped);
            if !stoppable || mine.contains(&id) {
                continue;
            }
            let Some((of, groups)) = self.place_of(ws, id) else {
                continue;
            };
            if super::others::in_scope(scope, of == list, parent, &groups) {
                targets.push((groups.len(), id));
            }
        }
        targets
    }

    /// As what act, and on what, "stop others" counts.
    pub(super) fn others_act(
        ws: &Workspace,
        scope: OthersScope,
        list: usize,
        around: &[CueId],
    ) -> Option<(Act, CueId)> {
        let list = ws.cue_lists.get(list)?.id.as_target();
        Some(match (scope, around.first()) {
            (OthersScope::All, _) => (Act::Others, CueId(uuid::Uuid::nil())),
            (OthersScope::Peers, Some(group)) => (Act::Peers, *group),
            (OthersScope::List | OthersScope::Peers, _) => (Act::ListOthers, list),
        })
    }

    /// Whether loading `cue` with its sequence to `time` has been done in this call and none of the
    /// cues it went through has changed since.
    pub(super) fn stands_loaded(&mut self, cue: CueId, time: f64, route: Route) -> bool {
        let seen = self.slots.mark();
        let Some(load) = self.repeats.loads.get_mut(&cue) else {
            return false;
        };
        let changed = self.slots.changes(load.seen).iter();
        let stands = load.time == time
            && load.route == route
            && !changed.into_iter().any(|c| load.cues.contains(c));
        if stands {
            load.seen = seen;
        }
        stands
    }

    pub(super) fn note_load(&mut self, cue: CueId, time: f64, route: Route, cues: HashSet<CueId>) {
        let seen = self.slots.mark();
        let load = Loaded {
            time,
            route,
            seen,
            cues,
        };
        self.repeats.loads.insert(cue, load);
    }

    /// The nominal end of the sequence from `cue`.
    pub(super) fn sequence_end(&mut self, cue: CueId, cx: &Ctx) -> Option<SampleTime> {
        if let Some(end) = self.repeats.spans.get(&cue) {
            return *end;
        }
        let end = self.sequence(cue, cx).end;
        self.repeats.spans.insert(cue, end);
        end
    }

    /// The cue inside `target` (or it) that plays in the show, for an audition's act on it: looked for
    /// once a call, in which the show stays as it is.
    pub(super) fn first_in_show(
        &mut self,
        target: CueId,
        look: impl FnOnce(&Self) -> Option<CueId>,
    ) -> Option<CueId> {
        if let Some(found) = self.repeats.in_show.get(&target) {
            return *found;
        }
        let found = look(self);
        self.repeats.in_show.insert(target, found);
        found
    }
}
