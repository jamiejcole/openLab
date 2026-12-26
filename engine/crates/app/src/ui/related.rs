// SPDX-License-Identifier: GPL-3.0-or-later

//! Tools > Highlight Related Cues: which rows are drawn grey, those a selected cue targets and
//! those that target one, as the macOS app's list has them (CueListViewController+Groups.swift).

use std::collections::{HashMap, HashSet};

use openlab_core::{CueId, CueListId};

use super::window::Window;
use crate::store::Store;

#[derive(Default)]
pub struct State {
    pub on: bool,
    lists: HashMap<CueListId, Kept>,
}

/// A list's related cues, and the edits and selection they were worked out at.
struct Kept {
    edits: u64,
    selected: Vec<CueId>,
    cues: HashSet<CueId>,
}

impl State {
    pub fn holds(&self, list: CueListId, cue: CueId) -> bool {
        self.on && (self.lists.get(&list)).is_some_and(|kept| kept.cues.contains(&cue))
    }
}

/// Works out the shown list's related cues, only when the show or the selection has changed: it
/// asks every cue of the list for its target.
pub fn follow(store: &Store, win: &mut Window) {
    if !win.related.on {
        win.related.lists.clear();
        return;
    }
    let (list, edits, selected) = (win.list, store.edits(), win.selection.in_order(store));
    let same = |kept: &Kept| kept.edits == edits && kept.selected == selected;
    if win.related.lists.get(&list).is_some_and(same) {
        return;
    }
    let cues = of(store, list, &selected);
    let kept = Kept {
        edits,
        selected,
        cues,
    };
    win.related.lists.insert(list, kept);
}

fn of(store: &Store, list: CueListId, selected: &[CueId]) -> HashSet<CueId> {
    let chosen: HashSet<CueId> = selected.iter().copied().collect();
    let mut related = HashSet::new();
    if chosen.is_empty() {
        return related;
    }
    for id in store.index().list_order(list) {
        let Some(target) = store.cue(id).and_then(|c| c.kind.cue_target()) else {
            continue;
        };
        if chosen.contains(&target) {
            related.insert(id);
        }
        if chosen.contains(&id) {
            related.insert(target);
        }
    }
    related.retain(|id| !chosen.contains(id));
    related
}
