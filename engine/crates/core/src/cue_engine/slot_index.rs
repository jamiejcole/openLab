// SPDX-License-Identifier: GPL-3.0-or-later

//! What every call asks of all the runtimes together (the next deadline, whether a group still has
//! a busy child), kept in order as single runtimes change: a call then costs what it touches, not a
//! look at each cue that runs. [`SlotIndex::of`] is the reference: the kept index equals the one
//! made from every runtime anew.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::CueId;

use super::run::{Phase, Run, Slot, Voice};
use super::time::SampleTime;

/// All the index knows of one runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SlotFacts {
    /// Its next deadline and its run's creation order, which breaks ties.
    deadline: Option<(SampleTime, u64)>,
    /// The group its run started in.
    parent: Option<CueId>,
    /// The run is a group's.
    group: bool,
    /// The run is a group's whose action lasts while its children are busy, and is not paused.
    waits: bool,
    loaded: bool,
    /// The run has a voice that was started.
    voice: bool,
    /// Broken at run time or by its problems, or left paused by a lost device.
    pub failed: bool,
    /// The latest sample its voice starts on or has a command for (0: a group, or failed).
    pub ahead: SampleTime,
}

impl SlotFacts {
    pub fn of(slot: Option<&Slot>) -> Self {
        let none = Self::default();
        match slot {
            None => none,
            Some(Slot::Loaded(_)) => Self {
                loaded: true,
                ..none
            },
            Some(Slot::Broken(_) | Slot::Lost(_)) => Self {
                failed: true,
                ..none
            },
            Some(Slot::Active(run)) => Self::of_run(run),
        }
    }

    pub fn deadline(&self) -> Option<(SampleTime, u64)> {
        self.deadline
    }

    pub fn parent(&self) -> Option<CueId> {
        self.parent
    }

    /// Whether the voices' gains or the playlists' marks can go by it.
    pub fn is_news(&self) -> bool {
        self.voice || self.failed || self.ahead > 0
    }

    pub fn waits(&self) -> bool {
        self.waits
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    fn of_run(run: &Run) -> Self {
        let group = run.group.is_some();
        // A group whose child failed goes on; one that started broken starts none.
        let failed = if group {
            run.static_broken
        } else {
            run.is_broken()
        };
        let (voice, starts) = match run.voice {
            Voice::Started { at, .. } => (true, at),
            Voice::None | Voice::Loaded => (false, 0),
        };
        Self {
            deadline: run.next_deadline().map(|at| (at, run.seq)),
            parent: run.started_in,
            group,
            // A halted playlist has an end of its own.
            waits: group
                && run.paused_at.is_none()
                && matches!(run.phase, Phase::Action { end: None, .. }),
            loaded: false,
            voice,
            failed,
            ahead: if group || failed {
                0
            } else {
                run.committed.max(starts)
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SlotIndex {
    /// Of every run that has one, the earliest first, ties in creation order.
    deadlines: BTreeSet<(SampleTime, u64, CueId)>,
    /// Each run by the group it started in, wherever its cue is now.
    children: BTreeSet<(CueId, CueId)>,
    groups: BTreeSet<CueId>,
    loaded: usize,
}

impl SlotIndex {
    /// The reference: the index of `slots`, from every one of them.
    pub fn of(slots: &BTreeMap<CueId, Slot>) -> Self {
        let mut index = Self::default();
        for (id, slot) in slots {
            index.change(*id, &SlotFacts::default(), &SlotFacts::of(Some(slot)));
        }
        index
    }

    /// The runtime of `id`, which was `old`, is `new`. Returns the groups that may have been left
    /// with no busy child by it.
    pub fn change(&mut self, id: CueId, old: &SlotFacts, new: &SlotFacts) -> [Option<CueId>; 2] {
        if old == new {
            return [None; 2];
        }
        if old.deadline != new.deadline {
            if let Some((at, seq)) = old.deadline {
                self.deadlines.remove(&(at, seq, id));
            }
            if let Some((at, seq)) = new.deadline {
                self.deadlines.insert((at, seq, id));
            }
        }
        let mut left = None;
        if old.parent != new.parent {
            if let Some(group) = old.parent {
                self.children.remove(&(group, id));
                left = self.busy_child(group).is_none().then_some(group);
            }
            if let Some(group) = new.parent {
                self.children.insert((group, id));
            }
        }
        match (old.group, new.group) {
            (false, true) => drop(self.groups.insert(id)),
            (true, false) => drop(self.groups.remove(&id)),
            _ => {}
        }
        self.loaded = self
            .loaded
            .saturating_add(usize::from(new.loaded))
            .saturating_sub(usize::from(old.loaded));
        [left, new.waits.then_some(id)]
    }

    /// The first deadline of a cue other than `but`, with its run's creation order.
    pub fn first_deadline(&self, but: Option<CueId>) -> Option<(SampleTime, u64, CueId)> {
        let mut deadlines = self.deadlines.iter();
        deadlines.find(|(.., id)| Some(*id) != but).copied()
    }

    /// The runs that started in `group`, by cue.
    pub fn children(&self, group: CueId) -> impl Iterator<Item = CueId> + '_ {
        let first = (group, CueId(uuid::Uuid::nil()));
        self.children
            .range(first..)
            .take_while(move |(g, _)| *g == group)
            .map(|(_, id)| *id)
    }

    /// One of them that is not the group itself.
    pub fn busy_child(&self, group: CueId) -> Option<CueId> {
        self.children(group).find(|id| *id != group)
    }

    pub fn groups(&self) -> impl Iterator<Item = CueId> + '_ {
        self.groups.iter().copied()
    }

    pub fn loaded(&self) -> usize {
        self.loaded
    }
}
