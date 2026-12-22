// SPDX-License-Identifier: GPL-3.0-or-later

//! The rows a cue list shows: its cues in order, groups opened or closed. Built once per change of
//! structure or of what is open; drawing looks cues up by id.

use std::collections::{HashMap, HashSet};

use openlab_core::{CueContainer, CueId, CueKind, CueListId};

use crate::store::Store;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub cue: CueId,
    pub depth: u16,
    pub is_group: bool,
    pub open: bool,
}

/// The rows of one list and the state they were made from.
#[derive(Debug, Default)]
pub struct Rows {
    rows: Vec<Row>,
    at: HashMap<CueId, usize>,
    made_for: Option<(CueListId, u64, u64)>,
    /// Groups shown closed; a group starts open.
    closed: HashSet<CueId>,
    changes: u64,
}

impl Rows {
    /// Brings the rows up to date; true when they changed.
    pub fn update(&mut self, store: &Store, list: CueListId) -> bool {
        let key = (list, store.structure(), self.changes);
        if self.made_for == Some(key) {
            return false;
        }
        self.made_for = Some(key);
        self.rows.clear();
        self.add(store, CueContainer::List(list), 0);
        self.at = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.cue, i))
            .collect();
        true
    }

    fn add(&mut self, store: &Store, container: CueContainer, depth: u16) {
        for id in store.index().kids(container) {
            let is_group = store
                .cue(*id)
                .is_some_and(|c| matches!(c.kind, CueKind::Group { .. }));
            let open = is_group && !self.closed.contains(id);
            self.rows.push(Row {
                cue: *id,
                depth,
                is_group,
                open,
            });
            if open {
                self.add(store, CueContainer::Group(*id), depth.saturating_add(1));
            }
        }
    }

    pub fn all(&self) -> &[Row] {
        &self.rows
    }

    pub fn index(&self, cue: CueId) -> Option<usize> {
        self.at.get(&cue).copied()
    }

    /// The row that stands for a cue: its own, or the closed group it is in.
    pub fn shown(&self, store: &Store, cue: CueId) -> Option<CueId> {
        if self.at.contains_key(&cue) {
            return Some(cue);
        }
        store
            .index()
            .ancestors(cue)
            .find(|a| self.at.contains_key(a))
    }

    pub fn set_open(&mut self, group: CueId, open: bool) {
        let changed = if open {
            self.closed.remove(&group)
        } else {
            self.closed.insert(group)
        };
        if changed {
            self.changes += 1;
        }
    }

    /// Opens every group around `cue`, so that it has a row.
    pub fn reveal(&mut self, store: &Store, cue: CueId) {
        let around: Vec<CueId> = store.index().ancestors(cue).collect();
        for group in around {
            self.set_open(group, true);
        }
    }
}

/// The selected cues of a window, as a click, an arrow or the engine leaves them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    chosen: HashSet<CueId>,
    /// The cue a Shift-click counts from.
    anchor: Option<CueId>,
    /// The end an arrow with Shift moves.
    lead: Option<CueId>,
}

impl Selection {
    pub fn contains(&self, cue: CueId) -> bool {
        self.chosen.contains(&cue)
    }

    pub fn is_empty(&self) -> bool {
        self.chosen.is_empty()
    }

    pub fn len(&self) -> usize {
        self.chosen.len()
    }

    /// The only selected cue.
    pub fn one(&self) -> Option<CueId> {
        match self.chosen.len() {
            1 => self.chosen.iter().next().copied(),
            _ => None,
        }
    }

    /// The last cue chosen on its own.
    pub fn lead(&self) -> Option<CueId> {
        self.lead
    }

    /// The selected cues in the list's order.
    pub fn in_order(&self, store: &Store) -> Vec<CueId> {
        let mut paths: Vec<_> = self
            .chosen
            .iter()
            .filter_map(|id| Some((store.index().path(*id)?, *id)))
            .collect();
        paths.sort();
        paths.into_iter().map(|(_, id)| id).collect()
    }

    pub fn set(&mut self, cue: CueId) {
        self.set_all(&[cue]);
    }

    pub fn set_all(&mut self, cues: &[CueId]) {
        self.chosen = cues.iter().copied().collect();
        self.anchor = cues.first().copied();
        self.lead = cues.last().copied();
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Ctrl-click: one more, or one less. With one less, the last row still chosen leads.
    pub fn toggle(&mut self, rows: &Rows, cue: CueId) {
        self.lead = if self.chosen.remove(&cue) {
            let mut left = rows.all().iter().rev().map(|r| r.cue);
            left.find(|c| self.chosen.contains(c))
        } else {
            self.chosen.insert(cue);
            Some(cue)
        };
        self.anchor = self.lead;
    }

    /// Shift-click: every row from the anchor to this one.
    pub fn extend_to(&mut self, rows: &Rows, cue: CueId) {
        let from = self.anchor.and_then(|a| rows.index(a));
        let (Some(from), Some(to)) = (from, rows.index(cue)) else {
            return self.set(cue);
        };
        let range = from.min(to)..=from.max(to);
        self.chosen = rows
            .all()
            .get(range)
            .unwrap_or_default()
            .iter()
            .map(|r| r.cue)
            .collect();
        self.lead = Some(cue);
    }

    /// Forgets cues with no row, hidden in a closed group; true when the selection changed.
    pub fn keep_shown(&mut self, rows: &Rows) -> bool {
        let before = self.chosen.len();
        self.chosen.retain(|id| rows.index(*id).is_some());
        for end in [&mut self.anchor, &mut self.lead] {
            *end = end.filter(|id| self.chosen.contains(id));
        }
        if self.lead.is_none() {
            let mut left = rows.all().iter().rev().map(|r| r.cue);
            self.lead = left.find(|c| self.chosen.contains(c));
            self.anchor = self.lead;
        }
        self.chosen.len() != before
    }

    /// Forgets cues that are gone; true when the selection changed.
    pub fn keep_existing(&mut self, store: &Store) -> bool {
        let before = self.chosen.len();
        self.chosen.retain(|id| store.index().contains(*id));
        self.chosen.len() != before
    }
}
