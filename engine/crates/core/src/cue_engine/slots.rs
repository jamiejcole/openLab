// SPDX-License-Identifier: GPL-3.0-or-later

//! Every cue's runtime, with what each step of a call asks of all of them kept ready: whose
//! deadline comes first, and whether a run that started in a group is busy. Looking at every run
//! for each made a cycle of cues beside thousands that run cost seconds.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use crate::model::CueId;

use super::run::Slot;
use super::time::SampleTime;

/// The runtimes by cue, read as the map they are in. A runtime lent out for writing, put in or
/// taken out is noted (`stale`) and looked at again before the next answer.
#[derive(Clone, Debug, Default)]
pub(super) struct Slots {
    map: BTreeMap<CueId, Slot>,
    stale: BTreeSet<CueId>,
    /// What `due` and `children` hold of each cue that is not stale.
    known: BTreeMap<CueId, Known>,
    /// The deadlines, earliest first; of equal ones the older run's first.
    due: BTreeSet<(SampleTime, u64, CueId)>,
    /// Each group with the busy cues whose runs started in it.
    children: BTreeSet<(CueId, CueId)>,
    /// Every cue whose runtime may have changed in this call, in order (`repeats.rs`).
    changes: Vec<CueId>,
    /// How many of them somebody has seen ([`Self::mark`]).
    marked: usize,
    /// How many times a runtime has been touched in this call, what was only looked at counting less.
    touched: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Known {
    due: Option<(SampleTime, u64)>,
    started_in: Option<CueId>,
}

impl Known {
    fn of(slot: Option<&Slot>) -> Self {
        let Some(Slot::Active(run)) = slot else {
            return Self::default();
        };
        Self {
            due: run.next_deadline().map(|at| (at, run.seq)),
            started_in: run.started_in,
        }
    }
}

impl Deref for Slots {
    type Target = BTreeMap<CueId, Slot>;

    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl Slots {
    pub fn get_mut(&mut self, cue: &CueId) -> Option<&mut Slot> {
        if self.map.contains_key(cue) {
            self.note(*cue);
        }
        self.map.get_mut(cue)
    }

    pub fn insert(&mut self, cue: CueId, slot: Slot) -> Option<Slot> {
        self.note(cue);
        self.map.insert(cue, slot)
    }

    pub fn remove(&mut self, cue: &CueId) -> Option<Slot> {
        let slot = self.map.remove(cue)?;
        self.note(*cue);
        Some(slot)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&CueId, &mut Slot)> {
        self.stale.extend(self.map.keys());
        self.changes.extend(self.map.keys());
        self.look(self.map.len());
        self.map.iter_mut()
    }

    /// Notes that something kept of `cue` beside its runtime has changed, or that may.
    pub fn note(&mut self, cue: CueId) {
        self.touched = self.touched.saturating_add(1);
        self.stale.insert(cue);
        // One entry for changes in a row, but for those after a mark.
        if self.changes.len() == self.marked || self.changes.last() != Some(&cue) {
            self.changes.push(cue);
        }
    }

    /// The place in the changes from which the next ones come.
    pub fn mark(&mut self) -> usize {
        self.marked = self.changes.len();
        self.marked
    }

    /// The changes from the `from`th on.
    pub fn changes(&self, from: usize) -> &[CueId] {
        self.changes.get(from..).unwrap_or_default()
    }

    pub fn touched(&self) -> usize {
        self.touched
    }

    /// `cues` have been looked at: an eighth of the work of touching them.
    pub fn look(&mut self, cues: usize) {
        self.touched = self.touched.saturating_add(cues / 8);
    }

    /// A new call begins.
    pub fn new_call(&mut self) {
        self.touched = 0;
        self.forget_changes();
    }

    pub fn forget_changes(&mut self) {
        self.changes.clear();
        self.marked = 0;
    }

    /// Looks again at the runtimes that may have changed.
    pub fn settle(&mut self) {
        for cue in std::mem::take(&mut self.stale) {
            let new = Known::of(self.map.get(&cue));
            let old = self.known.get(&cue).copied().unwrap_or_default();
            if new == old {
                continue;
            }
            if let Some((at, seq)) = old.due {
                self.due.remove(&(at, seq, cue));
            }
            if let Some(group) = old.started_in {
                self.children.remove(&(group, cue));
            }
            if let Some((at, seq)) = new.due {
                self.due.insert((at, seq, cue));
            }
            if let Some(group) = new.started_in {
                self.children.insert((group, cue));
            }
            if new == Known::default() {
                self.known.remove(&cue);
            } else {
                self.known.insert(cue, new);
            }
        }
    }

    /// The earliest deadline and whose it is; of equal ones the older run's.
    pub fn first_due(&self) -> Option<(SampleTime, CueId)> {
        let settled = (self.due.iter()).find(|(_, _, cue)| !self.stale.contains(cue));
        let changed = self.stale.iter().filter_map(|cue| {
            let (at, seq) = Known::of(self.map.get(cue)).due?;
            Some((at, seq, *cue))
        });
        (changed.chain(settled.copied()).min()).map(|(at, _, cue)| (at, cue))
    }

    /// Whether a cue other than `group` is busy with a run that started in it.
    pub fn any_started_in(&self, group: CueId) -> bool {
        self.of_group(group).any(|cue| cue != group)
    }

    /// The busy cues whose runs started in `group`.
    pub fn started_in(&mut self, group: CueId) -> Vec<CueId> {
        self.settle();
        self.of_group(group).collect()
    }

    fn of_group(&self, group: CueId) -> impl Iterator<Item = CueId> + '_ {
        let first = CueId(uuid::Uuid::nil());
        let settled = (self.children.range((group, first)..))
            .take_while(move |(of, _)| *of == group)
            .map(|(_, cue)| *cue)
            .filter(|cue| !self.stale.contains(cue));
        let changed = (self.stale.iter().copied())
            .filter(move |cue| Known::of(self.map.get(cue)).started_in == Some(group));
        settled.chain(changed)
    }
}
