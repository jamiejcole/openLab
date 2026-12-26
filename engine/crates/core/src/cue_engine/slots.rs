// SPDX-License-Identifier: GPL-3.0-or-later

//! The cues' runtimes, with an index of them ([`SlotIndex`]) that follows every change. Reading is
//! as of a map; a runtime is changed only through the methods here, which note which one it was,
//! so that no change can pass the index by. The same notes, in order, are what an act on many cues
//! goes by when it is done again (`repeats.rs`), and their number what a call has cost (`queue.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;

use crate::model::CueId;

use super::run::{Run, Slot};
use super::slot_index::{SlotFacts, SlotIndex};
use super::time::SampleTime;
use super::types::RunId;

#[derive(Clone, Debug, Default)]
pub(super) struct Slots {
    all: BTreeMap<CueId, Slot>,
    /// As of before the change of `touched`.
    index: SlotIndex,
    /// The one runtime that may have changed since, and what the index knows of it.
    touched: Option<(CueId, SlotFacts)>,
    /// The groups that may be running with no busy child ([`Self::unsettled`]).
    unsettled: BTreeSet<CueId>,
    /// The cues that may have changed since [`Self::take_news`], which each moment ends with, and had or have a voice, or had
    /// failed or have ([`SlotFacts::is_news`]).
    news: BTreeSet<CueId>,
    /// The runs whose action ended on its planned end with their voice not reported over yet, by
    /// cue: a stream that ran dry goes on past it, and may fail only then. Forgotten with the
    /// cue's next runtime, whose failure it would not be. At most one a cue.
    outlasted: BTreeMap<CueId, RunId>,
    log: Log,
}

/// What this call has changed.
#[derive(Clone, Debug, Default)]
struct Log {
    /// Every cue whose runtime may have changed, in order (`repeats.rs`).
    changes: Vec<CueId>,
    /// How many of them somebody has seen ([`Slots::mark`]).
    marked: usize,
    /// Where each cue of the first `placed` changes was last changed ([`Slots::has_changed`]).
    last: HashMap<CueId, usize>,
    placed: usize,
    /// How many times a runtime has been changed, what was only looked at counting less.
    work: usize,
}

impl Log {
    fn note(&mut self, id: CueId) {
        self.work = self.work.saturating_add(1);
        // One entry for changes in a row, but for those after a mark.
        if self.changes.len() == self.marked || self.changes.last() != Some(&id) {
            self.changes.push(id);
        }
    }
}

impl Deref for Slots {
    type Target = BTreeMap<CueId, Slot>;

    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

impl Slots {
    pub fn get_mut(&mut self, id: &CueId) -> Option<&mut Slot> {
        if !self.is_touched(id) {
            self.settle();
        }
        // One look for all that follows: an act on thousands of cues comes here for each.
        let slot = self.all.get_mut(id)?;
        if self.touched.is_none() {
            self.touched = Some((*id, SlotFacts::of(Some(slot))));
        }
        self.log.note(*id);
        Some(slot)
    }

    /// The run of `id`, broken or not.
    pub fn run(&self, id: &CueId) -> Option<&Run> {
        match self.all.get(id)? {
            Slot::Active(run) => Some(run),
            Slot::Loaded(_) | Slot::Broken(_) | Slot::Lost(_) => None,
        }
    }

    pub fn run_mut(&mut self, id: &CueId) -> Option<&mut Run> {
        match self.get_mut(id)? {
            Slot::Active(run) => Some(run),
            Slot::Loaded(_) | Slot::Broken(_) | Slot::Lost(_) => None,
        }
    }

    pub fn insert(&mut self, id: CueId, slot: Slot) -> Option<Slot> {
        self.touch(id);
        self.outlasted.remove(&id);
        self.all.insert(id, slot)
    }

    /// The action of `run` ended on its planned end; its voice may still be out.
    pub fn outlast(&mut self, id: CueId, run: RunId) {
        self.outlasted.insert(id, run);
    }

    /// Whether [`Self::outlast`] was told of `run` and nothing has begun, reset or reported it
    /// over since; it is forgotten.
    pub fn take_outlasted(&mut self, id: CueId, run: RunId) -> bool {
        let is = self.outlasted.get(&id) == Some(&run);
        if is {
            self.outlasted.remove(&id);
        }
        is
    }

    /// `id` was reset (`None`: every cue): no failure of what ended before concerns it any more.
    pub fn forget_outlasted(&mut self, id: Option<CueId>) {
        match id {
            Some(id) => {
                self.outlasted.remove(&id);
            }
            None => self.outlasted.clear(),
        }
    }

    pub fn remove(&mut self, id: &CueId) -> Option<Slot> {
        if !self.is_touched(id) {
            self.settle();
        }
        let slot = self.all.remove(id)?;
        if self.touched.is_none() {
            self.touched = Some((*id, SlotFacts::of(Some(&slot))));
        }
        self.log.note(*id);
        Some(slot)
    }

    /// The runs for which `those` holds as it is called, in id order, to change one after another
    /// ([`Walk::next`]). The others cost a look, which a change of each would not be.
    pub fn walk(&mut self, those: impl Fn(CueId, &Run) -> bool) -> Walk<'_> {
        let ids = (self.all.iter())
            .filter(|(id, slot)| matches!(slot, Slot::Active(run) if those(**id, run)))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        self.look(self.all.len());
        Walk {
            slots: self,
            ids: ids.into_iter(),
        }
    }

    fn is_touched(&self, id: &CueId) -> bool {
        self.touched.is_some_and(|(touched, _)| touched == *id)
    }

    /// The runtime of `id` may be about to change.
    fn touch(&mut self, id: CueId) {
        self.log.note(id);
        if self.is_touched(&id) {
            return;
        }
        self.settle();
        self.touched = Some((id, SlotFacts::of(self.all.get(&id))));
    }

    /// Notes that something kept of `id` beside its runtime has changed, or that may.
    pub fn note(&mut self, id: CueId) {
        self.log.note(id);
    }

    /// The place in the changes from which the next ones come.
    pub fn mark(&mut self) -> usize {
        self.log.marked = self.log.changes.len();
        self.log.marked
    }

    /// The changes of this call from the `from`th on.
    pub fn changes(&self, from: usize) -> &[CueId] {
        self.log.changes.get(from..).unwrap_or_default()
    }

    /// Whether `id` is among the changes from the `from`th on. Each change is put in its place once,
    /// so asking of a few cues does not cost all that has changed.
    pub fn has_changed(&mut self, id: &CueId, from: usize) -> bool {
        let new = self.log.changes.get(self.log.placed..).unwrap_or_default();
        for (cue, at) in new.iter().zip(self.log.placed..) {
            self.log.last.insert(*cue, at);
        }
        self.log.placed = self.log.changes.len();
        self.log.last.get(id).is_some_and(|at| *at >= from)
    }

    pub fn forget_changes(&mut self) {
        self.log.changes.clear();
        self.log.last.clear();
        self.log.placed = 0;
        self.log.marked = 0;
    }

    /// What this call has cost so far.
    pub fn work(&self) -> usize {
        self.log.work
    }

    /// `cues` have been looked at: an eighth of the work of changing them.
    pub fn look(&mut self, cues: usize) {
        self.log.work = self.log.work.saturating_add(cues / 8);
    }

    /// A new call begins.
    pub fn new_call(&mut self) {
        self.log.work = 0;
        self.forget_changes();
    }

    /// Brings the index up to date.
    fn settle(&mut self) {
        let Some((id, old)) = self.touched.take() else {
            return;
        };
        let new = SlotFacts::of(self.all.get(&id));
        let unsettled = self.index.change(id, &old, &new);
        self.unsettled.extend(unsettled.into_iter().flatten());
        if old.is_news() || new.is_news() {
            self.news.insert(id);
        }
    }

    /// The touched runtime, which the index does not know as it is now.
    fn now(&self) -> (Option<CueId>, SlotFacts) {
        let id = self.touched.map(|(id, _)| id);
        (id, SlotFacts::of(id.and_then(|id| self.all.get(&id))))
    }

    /// The earliest deadline of all runs and its cue; of several on one sample the one whose run
    /// was made first, so causes come before effects.
    pub fn next_deadline(&self) -> Option<(SampleTime, CueId)> {
        let (touched, now) = self.now();
        let live = touched
            .zip(now.deadline())
            .map(|(id, (at, seq))| (at, seq, id));
        let next = self.index.first_deadline(touched).into_iter().chain(live);
        next.min().map(|(at, _, id)| (at, id))
    }

    /// [`Self::next_deadline`], for the deadline loop.
    pub fn due(&mut self) -> Option<(SampleTime, CueId)> {
        self.settle();
        let first = self.index.first_deadline(None);
        first.map(|(at, _, id)| (at, id))
    }

    /// Whether a run that started in `group`, other than its own and those of `but`, is active.
    pub fn has_child(&self, group: CueId, but: &[CueId]) -> bool {
        let (touched, now) = self.now();
        let other = |id: &CueId| *id != group && !but.contains(id);
        let mut known = self.index.children(group).filter(|id| Some(*id) != touched);
        (now.parent() == Some(group) && touched.as_ref().is_some_and(other))
            || known.any(|id| other(&id))
    }

    /// The runs that started in `group`, by cue.
    pub fn children(&mut self, group: CueId) -> Vec<CueId> {
        self.settle();
        self.index.children(group).collect()
    }

    /// The groups to look at for one left running with no busy child: those whose run changed, or
    /// whose last child left, since they were last found settled ([`Self::settled`]). In id order.
    pub fn unsettled(&mut self) -> Vec<CueId> {
        self.settle();
        self.unsettled.iter().copied().collect()
    }

    /// `group` is not left running with no busy child.
    pub fn settled(&mut self, group: CueId) {
        self.unsettled.remove(&group);
    }

    /// The groups with a run.
    pub fn groups(&mut self) -> impl Iterator<Item = CueId> + '_ {
        self.settle();
        self.index.groups()
    }

    /// The cues that may have changed since they were last taken and had or have a voice, or had
    /// failed or have.
    pub fn news(&mut self) -> &BTreeSet<CueId> {
        self.settle();
        &self.news
    }

    pub fn take_news(&mut self) -> BTreeSet<CueId> {
        self.settle();
        std::mem::take(&mut self.news)
    }

    pub fn loaded_count(&self) -> usize {
        match self.touched {
            Some((id, old)) => (self.index.loaded())
                .saturating_add(usize::from(matches!(
                    self.all.get(&id),
                    Some(Slot::Loaded(_))
                )))
                .saturating_sub(usize::from(old.is_loaded())),
            None => self.index.loaded(),
        }
    }

    /// Whether the index is what a look at every runtime gives (the reference).
    pub fn index_matches(&self) -> bool {
        let mut kept = self.clone();
        kept.settle();
        let plain = (self.all.iter())
            .filter_map(|(id, slot)| match slot {
                Slot::Active(run) => run.next_deadline().map(|at| (at, run.seq, *id)),
                Slot::Loaded(_) | Slot::Broken(_) | Slot::Lost(_) => None,
            })
            .min();
        let settled = (self.all.iter()).all(|(id, slot)| {
            !SlotFacts::of(Some(slot)).waits()
                || kept.unsettled.contains(id)
                || kept.index.busy_child(*id).is_some()
        });
        settled
            && kept.index == SlotIndex::of(&self.all)
            && self.next_deadline() == plain.map(|(at, _, id)| (at, id))
    }
}

/// See [`Slots::walk`].
pub(super) struct Walk<'a> {
    slots: &'a mut Slots,
    ids: std::vec::IntoIter<CueId>,
}

impl Walk<'_> {
    pub fn next(&mut self) -> Option<(CueId, &mut Slot)> {
        let id = self.ids.next()?;
        self.slots.get_mut(&id).map(|slot| (id, slot))
    }
}
