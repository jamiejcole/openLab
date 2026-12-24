// SPDX-License-Identifier: GPL-3.0-or-later

//! Cues that act on many cues at once: a control cue or Fade aimed at a list, a cart or a group, a
//! Load, "stop others" and "duck others". The chain limit bounds how many cues start at one sample,
//! not what each does: a Pause of a list of 10,000 cues in a cycle would take half a minute.
//!
//! How much one GO does is never the limit, or a big show would lose a stop. What tells a cycle with
//! no waits is that its cues come round again on the same sample. So each cue has a number of turns on
//! a sample ([`turns_for`]), by what its own dearest turn there touched and nothing other cues did. A
//! cue that acts on many and has had them shows that there is a cycle; from then on the starts of cues
//! that have had theirs are cut at that sample. Neither this nor the chain limit cuts one that would
//! still stop or pause something: what it silences was started by one that is cut.
//!
//! A second act of a kind on one target in a call looks only at what has changed since the last one,
//! so thousands of cues that stop one list cost little more than the first.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::cue::{Cue, CueKind, OthersScope, SecondTrigger};
use crate::model::{CueId, CueList, Target, Workspace};

use super::audition::Route;
use super::operations::StartPath;
use super::run::Slot;
use super::time::SampleTime;
use super::{Ctx, CueEngine};

/// The turns on one sample of a cue that touches `cues` cues: many where a turn costs little, as a
/// chain may well start one shared cue over and over, and four of one that touches thousands.
fn turns_for(cues: usize) -> usize {
    (12_000 / cues.max(1)).clamp(4, 250)
}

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

#[derive(Clone, Copy, Debug)]
struct Turns {
    at: SampleTime,
    had: usize,
    /// The most cues one of them touched.
    dearest: usize,
}

/// What has been done at the sample under way.
#[derive(Clone, Debug, Default)]
pub(super) struct Repeats {
    /// The turns of each cue, on the last sample it had one.
    turns: BTreeMap<CueId, Turns>,
    /// The sample on which a cue that acts on many has had its turns.
    cycle: Option<SampleTime>,
    /// The cues let past the chain limit at the sample of the last call.
    past: BTreeSet<CueId>,
    /// The sample at which a cut was told.
    told: Option<SampleTime>,
    /// The rest is of one call.
    acts: BTreeMap<(Act, CueId), Done>,
    loads: BTreeMap<CueId, Loaded>,
    /// How long the sequence from a cue lasts.
    spans: BTreeMap<CueId, Option<SampleTime>>,
    /// The cues with a runtime in what Fades are aimed at.
    members: BTreeMap<CueId, Members>,
    /// How many cues groups and lists hold.
    sizes: BTreeMap<CueId, usize>,
    /// The cue playing in the show that an audition's act on a target leaves alone.
    in_show: BTreeMap<CueId, Option<CueId>>,
}

impl Repeats {
    /// A new call begins; `same`: at the sample of the last one.
    pub(super) fn new_call(&mut self, same: bool) {
        let turns = std::mem::take(&mut self.turns);
        *self = Self {
            turns: if same { turns } else { BTreeMap::new() },
            cycle: self.cycle.filter(|_| same),
            told: self.told.filter(|_| same),
            past: if same {
                std::mem::take(&mut self.past)
            } else {
                BTreeSet::new()
            },
            ..Self::default()
        };
    }

    /// What a cue's box, a length or a problem has changed.
    pub(super) fn forget_loads(&mut self) {
        self.loads.clear();
        self.spans.clear();
    }

    /// Whether a cut is still to be told at `now`; it counts as told from here on.
    pub(super) fn tell(&mut self, now: SampleTime) -> bool {
        self.told.replace(now) != Some(now)
    }
}

impl CueEngine {
    // ----- cycles -----

    /// Counts a start of `cue` on `at`.
    pub(super) fn count_turn(&mut self, cue: &Cue, at: SampleTime, ws: &Workspace) {
        let touched = self.touches(cue, ws);
        let turns = self.repeats.turns.entry(cue.id).or_insert(Turns {
            at,
            had: 0,
            dearest: 0,
        });
        if turns.at != at {
            (turns.at, turns.had, turns.dearest) = (at, 0, 0);
        }
        turns.had = turns.had.saturating_add(1);
        turns.dearest = turns.dearest.max(touched);
    }

    /// Whether `cue`, a Start or Load of `list` that has started, has had its turns: also once it has
    /// had one for each cue of the list, as no GO of a chain is left to make then.
    pub(super) fn had_its_turns(&mut self, cue: CueId, list: &CueList) -> bool {
        let cues = self.size_of(Target::List(list)).max(4);
        (self.repeats.turns.get(&cue)).is_some_and(|t| t.had > turns_for(t.dearest).min(cues))
    }

    /// Whether the start of `cue` on `at` is one more lap of a cycle that acts on many cues, and is
    /// cut; told once a sample.
    pub(super) fn comes_round(&mut self, cue: &Cue, at: SampleTime, cx: &mut Ctx) -> bool {
        let had = match self.repeats.turns.get(&cue.id) {
            Some(t) if t.at == at && t.had >= turns_for(t.dearest) => t.had,
            _ => return false,
        };
        if self.acts_on_many(cue, cx.ws) {
            self.repeats.cycle = Some(at);
        }
        if self.repeats.cycle != Some(at) || self.would_silence(cue, cx.ws) {
            return false;
        }
        if self.repeats.tell(self.last_now) {
            cx.warn_cut(cue.id, had);
        }
        true
    }

    /// Not a Start of a list: how many of those a sample may have is limited (`list_target.rs`).
    fn acts_on_many(&self, cue: &Cue, ws: &Workspace) -> bool {
        if cue.fade_and_stop_others.enabled || cue.duck_others.enabled {
            return true;
        }
        let target = self.target_of(cue, ws);
        match &cue.kind {
            CueKind::Load { .. } => true,
            CueKind::Start { .. } => {
                matches!(target, Some(Target::Cue(c)) if !c.children().is_empty())
            }
            CueKind::Stop { .. }
            | CueKind::Pause { .. }
            | CueKind::Reset { .. }
            | CueKind::Fade { .. } => target.is_some_and(|t| t.holds_cues()),
            _ => false,
        }
    }

    /// Whether `cue` starts though the chain limit is spent, as it would silence something: once a
    /// sample, which is enough, since nothing starts any more that it would have to silence again.
    pub(super) fn may_pass_the_limit(&mut self, cue: &Cue, ws: &Workspace) -> bool {
        self.would_silence(cue, ws) && self.repeats.past.insert(cue.id)
    }

    fn target_of<'w>(&self, cue: &Cue, ws: &'w Workspace) -> Option<Target<'w>> {
        self.acts_on(cue).and_then(|t| self.target_in(ws, t))
    }

    /// The most cues a turn of `cue` can touch now: no more than its target holds, nor than run.
    fn touches(&mut self, cue: &Cue, ws: &Workspace) -> usize {
        let others = match cue.fade_and_stop_others.enabled || cue.duck_others.enabled {
            true => self.slots.len(),
            false => 0,
        };
        let target = self.target_of(cue, ws);
        let own = match (&cue.kind, target) {
            // Goes through the sequence of its target, and what is in it.
            (CueKind::Load { .. }, Some(target)) => {
                let loaded = self.repeats.loads.get(&target.id());
                let loaded = loaded.map_or(0, |l| l.cues.len());
                loaded.max(self.size_of(target))
            }
            // A GO reads its list.
            (CueKind::Start { .. }, Some(target @ Target::List(_))) => self.size_of(target),
            (
                CueKind::Start { .. }
                | CueKind::Stop { .. }
                | CueKind::Pause { .. }
                | CueKind::Reset { .. }
                | CueKind::Fade { .. },
                Some(target),
            ) if target.holds_cues() => self.size_of(target).min(self.slots.len()),
            _ => 1,
        };
        others.max(own)
    }

    fn size_of(&mut self, target: Target) -> usize {
        if let Some(size) = self.repeats.sizes.get(&target.id()) {
            return *size;
        }
        let size = match target {
            Target::Cue(cue) => crate::tree::descendants(cue.children()).count(),
            Target::List(list) => crate::tree::descendants(&list.cues).count(),
        };
        self.repeats.sizes.insert(target.id(), size);
        size
    }

    /// Whether the act of `cue` would stop, fade out or pause something now.
    fn would_silence(&self, cue: &Cue, ws: &Workspace) -> bool {
        // Else its act is skipped.
        if !self.is_armed(cue) || self.has_problems(cue.id) {
            return false;
        }
        if cue.fade_and_stop_others.enabled && !self.others_of(cue, ws).is_empty() {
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
    pub(super) fn list_start_silences(&self, by: CueId, list: &CueList, ws: &Workspace) -> bool {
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
                            .any(|c| is(c) && self.groups_of(ws, *c).contains(&cue.id)),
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
        let done = self.repeats.acts.get(&(act, target))?;
        let mut cues: BTreeSet<CueId> = self.slots.changes(done.seen).iter().copied().collect();
        if let Some(by) = done.by {
            cues.insert(by);
            if matches!(act, Act::Others | Act::ListOthers | Act::Peers) {
                cues.extend(self.groups_of(ws, by));
                let inside = self.cue_in(ws, by).map(super::group::descendants);
                cues.extend(inside.unwrap_or_default());
            }
        }
        Some(cues)
    }

    /// Notes that `by` does `act` to `target` now, and gives what [`Self::changed_since`] did before.
    pub(super) fn act_again(
        &mut self,
        act: Act,
        target: CueId,
        by: Option<CueId>,
        ws: &Workspace,
    ) -> Option<BTreeSet<CueId>> {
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
        let before = self.changed_since(act, target, ws);
        let seen = self.slots.mark();
        self.repeats.acts.insert((act, target), Done { seen, by });
        before
    }

    /// The `act` on `target` is done: what it changed itself needs no second look.
    pub(super) fn act_done(&mut self, act: Act, target: CueId) {
        if let Some(done) = self.repeats.acts.get_mut(&(act, target)) {
            done.seen = self.slots.mark();
        }
    }

    /// What is inside `cue` for an `act` on it to look at, parents before children.
    pub(super) fn inside_for(&mut self, act: Act, cue: CueId, cx: &Ctx) -> Vec<CueId> {
        match self.act_again(act, cue, None, cx.ws) {
            None => self.inside(cue, cx),
            Some(changed) => self.in_group(cue, changed),
        }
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
