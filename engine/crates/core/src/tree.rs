// SPDX-License-Identifier: GPL-3.0-or-later

//! Navigation inside the cue tree by index path, so commands can find, take and insert cues
//! without indexing that could panic.

use std::collections::{HashMap, HashSet};

use crate::cue::{Cue, CueKind};
use crate::model::{CueId, Workspace};

/// Where a cue is: a cue list (by position) and the index at each level of nesting. Never empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CuePath {
    pub list: usize,
    pub indices: Vec<usize>,
}

impl CuePath {
    /// Path of the container holding this cue and the cue's index within it.
    pub fn split(&self) -> Option<(&[usize], usize)> {
        let (last, parents) = self.indices.split_last()?;
        Some((parents, *last))
    }
}

pub(crate) fn find_path(workspace: &Workspace, id: CueId) -> Option<CuePath> {
    workspace
        .cue_lists
        .iter()
        .enumerate()
        .find_map(|(list, l)| {
            let mut indices = Vec::new();
            search(&l.cues, id, &mut indices).then_some(CuePath { list, indices })
        })
}

#[cfg(test)]
thread_local! {
    /// Cues looked at in a search and moved along by one that was put in or taken out (a cost measure).
    pub(crate) static LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts cues a step looked at or moved.
#[cfg(test)]
pub(crate) fn looked_at(cues: usize) {
    LOOKED_AT.with(|n| n.set(n.get() + cues));
}

#[cfg(not(test))]
pub(crate) fn looked_at(_: usize) {}

fn search(cues: &[Cue], id: CueId, path: &mut Vec<usize>) -> bool {
    for (i, cue) in cues.iter().enumerate() {
        looked_at(1);
        path.push(i);
        if cue.id == id || search(cue.children(), id, path) {
            return true;
        }
        path.pop();
    }
    false
}

/// Where each of the cues `ids` is, found in one walk: an edit of many cues that looked for each of them
/// by itself would take the square of their number.
pub(crate) fn find_paths(
    workspace: &Workspace,
    ids: impl IntoIterator<Item = CueId>,
) -> HashMap<CueId, CuePath> {
    let mut wanted: HashSet<CueId> = ids.into_iter().collect();
    let mut found = HashMap::with_capacity(wanted.len());
    for (list, l) in workspace.cue_lists.iter().enumerate() {
        // The cues still to visit at each level, and the place of the one last taken from each.
        let mut levels = vec![l.cues.iter()];
        let mut indices: Vec<usize> = Vec::new();
        while let Some(level) = levels.last_mut() {
            if wanted.is_empty() {
                return found;
            }
            let Some(cue) = level.next() else {
                levels.pop();
                indices.truncate(levels.len());
                continue;
            };
            if indices.len() < levels.len() {
                indices.push(0);
            } else if let Some(at) = indices.last_mut() {
                *at += 1;
            }
            if wanted.remove(&cue.id) {
                let indices = indices.clone();
                found.insert(cue.id, CuePath { list, indices });
            }
            levels.push(cue.children().iter());
        }
    }
    found
}

/// Removes the cues `gone` names from `cues` and the groups in it, the first there is of each, and takes
/// them out of `gone`.
pub(crate) fn remove_all(cues: &mut Vec<Cue>, gone: &mut HashSet<CueId>) {
    if gone.is_empty() {
        return;
    }
    cues.retain_mut(|cue| {
        if gone.remove(&cue.id) {
            return false;
        }
        if let CueKind::Group { children, .. } = &mut cue.kind {
            remove_all(children, gone);
        }
        true
    });
}

/// The cues directly inside the cue list `list` (no `parents`) or inside the group at `parents`.
pub(crate) fn container<'a>(
    workspace: &'a Workspace,
    list: usize,
    parents: &[usize],
) -> Option<&'a Vec<Cue>> {
    let mut cues = &workspace.cue_lists.get(list)?.cues;
    for &i in parents {
        cues = match &cues.get(i)?.kind {
            CueKind::Group { children, .. } => children,
            _ => return None,
        };
    }
    Some(cues)
}

pub(crate) fn container_mut<'a>(
    workspace: &'a mut Workspace,
    list: usize,
    parents: &[usize],
) -> Option<&'a mut Vec<Cue>> {
    let mut cues = &mut workspace.cue_lists.get_mut(list)?.cues;
    for &i in parents {
        cues = match &mut cues.get_mut(i)?.kind {
            CueKind::Group { children, .. } => children,
            _ => return None,
        };
    }
    Some(cues)
}

pub(crate) fn cue_at<'a>(workspace: &'a Workspace, path: &CuePath) -> Option<&'a Cue> {
    let (parents, index) = path.split()?;
    container(workspace, path.list, parents)?.get(index)
}

pub(crate) fn cue_at_mut<'a>(workspace: &'a mut Workspace, path: &CuePath) -> Option<&'a mut Cue> {
    let (parents, index) = path.split()?;
    container_mut(workspace, path.list, parents)?.get_mut(index)
}

/// Removes the cue at `index`, if there is one.
pub(crate) fn take(cues: &mut Vec<Cue>, index: usize) -> Option<Cue> {
    looked_at(cues.len().saturating_sub(index));
    (index < cues.len()).then(|| cues.remove(index))
}

/// Inserts `new` so the first lands at `index`. Gives them back if `index` is past the end.
pub(crate) fn insert_all(cues: &mut Vec<Cue>, index: usize, new: Vec<Cue>) -> Result<(), Vec<Cue>> {
    if index > cues.len() {
        return Err(new);
    }
    looked_at(cues.len().saturating_sub(index));
    cues.splice(index..index, new);
    Ok(())
}

/// Depth of the deepest cue in `cues` (1 for a flat list, 0 for none). Stops counting once it
/// passes `limit`, and is iterative, so a hostile tree cannot overflow the stack.
pub(crate) fn height(cues: &[Cue], limit: usize) -> usize {
    let mut deepest = 0;
    let mut work: Vec<(&[Cue], usize)> = vec![(cues, 1)];
    while let Some((level, depth)) = work.pop() {
        if level.is_empty() {
            continue;
        }
        deepest = deepest.max(depth);
        if deepest > limit {
            break;
        }
        work.extend(level.iter().map(|cue| (cue.children(), depth + 1)));
    }
    deepest
}

/// Every cue in `cues` and inside their groups, parents before children, in workspace order.
/// Iterative, so nesting depth cannot overflow the stack.
pub fn descendants(cues: &[Cue]) -> impl Iterator<Item = &Cue> {
    let mut stack = vec![cues.iter()];
    std::iter::from_fn(move || {
        loop {
            let level = stack.last_mut()?;
            match level.next() {
                Some(cue) => {
                    stack.push(cue.children().iter());
                    return Some(cue);
                }
                None => {
                    stack.pop();
                }
            }
        }
    })
}

/// Calls `f` on every cue, parents before children. Recursive: bound the depth with [`height`]
/// first unless the tree is known to be valid.
pub(crate) fn walk_mut(cues: &mut [Cue], f: &mut impl FnMut(&mut Cue)) {
    for cue in cues {
        f(cue);
        if let CueKind::Group { children, .. } = &mut cue.kind {
            walk_mut(children, f);
        }
    }
}
