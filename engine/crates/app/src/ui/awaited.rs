// SPDX-License-Identifier: GPL-3.0-or-later

//! Cues a window asked the engine to make (an add, a paste, a redo), waited for so that they can
//! be selected in it. The workspace window and each list window have their own: the answer is the
//! window's that asked, and only while it still shows the list it asked about. Cues of another
//! list are no choice in this one: they would be compared with, and move, its playhead.

use std::collections::HashSet;

use openlab_core::{CueContainer, CueId, CueListId, Position};

use crate::client::Call;
use crate::rows::Selection;
use crate::store::Store;

#[derive(Debug, Default)]
pub struct Awaited {
    /// Cues being made, by the ids they were given.
    pub made: Vec<CueId>,
    /// Cues made of a drop once it was read, and what was selected at the drop.
    pub dropped: Option<(Vec<CueId>, Selection)>,
    /// Where cues were pasted and how many.
    pasted: Option<(Call, Position, usize)>,
    /// A redo of a list, and the cues that list had before it.
    redone: Option<(Call, CueListId, HashSet<CueId>)>,
}

impl Awaited {
    pub fn paste(&mut self, call: Call, at: Position, count: usize) {
        self.pasted = Some((call, at, count));
    }

    /// A redo asked for while `list` is shown: the cues it brings back there are waited for.
    pub fn redo(&mut self, call: Call, store: &Store, list: CueListId) {
        let before = store.index().list_order(list).into_iter().collect();
        self.redone = Some((call, list, before));
    }

    /// The cues now there in `list`, the one the window shows, to be selected; empty when none
    /// came. What came in another list is let go, and so are a drop's cues, which come by
    /// themselves, while the operator is `busy` (types, has a menu open) or once a GO or the
    /// operator has moved on from what was `selected` at the drop: the playhead goes with a choice,
    /// and the next Space would start the last of them.
    pub fn arrived(
        &mut self,
        store: &Store,
        list: CueListId,
        selected: &Selection,
        busy: bool,
    ) -> Vec<CueId> {
        let mut came = Vec::new();
        let there = |(cues, _): &mut (Vec<CueId>, Selection)| {
            cues.iter().all(|id| store.cue(*id).is_some())
        };
        if let Some((cues, then)) = self.dropped.take_if(there)
            && !busy
            && then == *selected
        {
            came = cues;
            came.retain(|id| store.index().list_of(*id) == Some(list));
        }
        if !self.made.is_empty() && self.made.iter().all(|id| store.cue(*id).is_some()) {
            came = std::mem::take(&mut self.made);
            came.retain(|id| store.index().list_of(*id) == Some(list));
        }
        if let Some((call, at, count)) = self.pasted.take() {
            match call.take() {
                None => self.pasted = Some((call, at, count)),
                Some(Ok(_)) if at.list == list => {
                    let container = at
                        .parent
                        .map_or(CueContainer::List(at.list), CueContainer::Group);
                    let kids = store.index().kids(container);
                    came = kids.iter().skip(at.index).take(count).copied().collect();
                }
                Some(_) => {}
            }
        }
        if let Some((call, of, before)) = self.redone.take() {
            match call.take() {
                None => self.redone = Some((call, of, before)),
                Some(Ok(_)) if of == list => {
                    let now = store.index().list_order(list).into_iter();
                    let back: Vec<CueId> = now.filter(|id| !before.contains(id)).collect();
                    if !back.is_empty() {
                        came = back;
                    }
                }
                Some(_) => {}
            }
        }
        came
    }
}
