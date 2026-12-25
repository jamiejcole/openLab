// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a cue stands, told by the cue index: what a start or an end asks of each cue must not
//! search the whole show. With duplicate ids, or a cue the index cannot place, the workspace is
//! walked, as `Workspace::find_cue` does; the answer is the same.

use crate::cue::{ContinueMode, Cue};
use crate::cue_index::CueIndex;
use crate::model::{CueId, Workspace};
use crate::tree;

use super::CueEngine;
use super::group::{ancestors, continues_siblings};

impl CueEngine {
    /// The index, if it can place `cue`.
    fn placing(&self, ws: &Workspace, cue: CueId) -> Option<&CueIndex> {
        let index = self.problems.tree();
        (!index.has_duplicates() && index.locate(ws, cue).is_some()).then_some(index)
    }

    /// The group `cue` is directly in.
    pub(super) fn parent_of(&self, ws: &Workspace, cue: CueId) -> Option<CueId> {
        match self.placing(ws, cue) {
            Some(index) => index.parent(cue),
            None => ancestors(ws, cue).first().copied(),
        }
    }

    /// The groups around `cue`, nearest first.
    pub(super) fn groups_around(&self, ws: &Workspace, cue: CueId) -> Vec<CueId> {
        match self.placing(ws, cue) {
            Some(index) => index.ancestors(cue).collect(),
            None => ancestors(ws, cue),
        }
    }

    /// The position in the workspace of the list `cue` is in.
    pub(super) fn list_at(&self, ws: &Workspace, cue: CueId) -> Option<usize> {
        match self.placing(ws, cue) {
            Some(index) => {
                let list = index.list_of(cue)?;
                ws.cue_lists.iter().position(|l| l.id == list)
            }
            None => tree::find_path(ws, cue).map(|path| path.list),
        }
    }

    /// The cues after `cue` in its list or group.
    pub(super) fn after<'w>(&self, ws: &'w Workspace, cue: CueId) -> Option<&'w [Cue]> {
        let (level, at) = match self.placing(ws, cue) {
            Some(index) => {
                let level = match index.parent(cue) {
                    Some(group) => index.locate(ws, group)?.children(),
                    None => &ws.cue_lists.get(self.list_at(ws, cue)?)?.cues,
                };
                (level, self.position_in(level, cue)?)
            }
            None => {
                let path = tree::find_path(ws, cue)?;
                let (parents, at) = path.split()?;
                (tree::container(ws, path.list, parents)?.as_slice(), at)
            }
        };
        level.get(at.checked_add(1)?..)
    }

    /// Where `cue` is among `level`, the cues of one list or group.
    pub(super) fn position_in(&self, level: &[Cue], cue: CueId) -> Option<usize> {
        let index = self.problems.tree();
        (index.position(cue))
            .filter(|at| !index.has_duplicates() && level.get(*at).is_some_and(|c| c.id == cue))
            .or_else(|| level.iter().position(|c| c.id == cue))
    }

    /// Whether a cue's continue mode triggers its next sibling where it stands
    /// ([`continues_siblings`]).
    pub(super) fn chains_siblings(&self, ws: &Workspace, cue: CueId) -> bool {
        let index = self.problems.tree();
        let parent = match index.locate_in(ws, cue) {
            Some((parent, _)) if !index.has_duplicates() => parent,
            _ => (ancestors(ws, cue).first()).and_then(|group| ws.find_cue(*group)),
        };
        continues_siblings(parent)
    }

    /// The continue mode that applies to `model` where it stands.
    pub(super) fn effective_continue(&self, ws: &Workspace, model: &Cue) -> ContinueMode {
        if self.chains_siblings(ws, model.id) {
            model.continue_mode
        } else {
            ContinueMode::DoNotContinue
        }
    }
}
