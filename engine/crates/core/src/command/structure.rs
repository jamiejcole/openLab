// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue tree structure commands (ED-03, ED-05): add and paste, `RemoveCue`, `MoveCue` and
//! `ReparentCue`, and the positions they name. Same rules as every command (see `command.rs`).

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use crate::cue::{Cue, CueKind};
use crate::model::{CueId, Workspace};
use crate::tree::{CuePath, container, container_mut, cue_at, find_path, height, insert_all, take};
use crate::validate::{MAX_GROUP_DEPTH, subtree_issues, visit};

use super::cart::enter;
use super::numbers::{last_numbered, neighbours};
use super::{Command, CommandError, Inverse, Position, refuse};

// ---------------------------------------------------------------------------------------------
// Positions

/// A resolved [`Position`]: the cue list's index and the path to the container group.
struct Container {
    list: usize,
    parents: Vec<usize>,
}

fn resolve(ws: &Workspace, at: &Position) -> Result<Container, CommandError> {
    let list = ws
        .cue_lists
        .iter()
        .position(|l| l.id == at.list)
        .ok_or(CommandError::CueListNotFound(at.list))?;
    let parents = match at.parent {
        None => Vec::new(),
        Some(parent) => {
            let path = find_path(ws, parent).ok_or(CommandError::CueNotFound(parent))?;
            if path.list != list {
                return Err(CommandError::ParentNotInList {
                    parent,
                    list: at.list,
                });
            }
            let cue = cue_at(ws, &path).ok_or(CommandError::Internal)?;
            if !matches!(cue.kind, CueKind::Group { .. }) {
                return Err(CommandError::NotAGroup(parent));
            }
            path.indices
        }
    };
    Ok(Container { list, parents })
}

pub(super) fn position_of(ws: &Workspace, path: &CuePath) -> Option<Position> {
    let (parents, index) = path.split()?;
    let parent = if parents.is_empty() {
        None
    } else {
        let parent_path = CuePath {
            list: path.list,
            indices: parents.to_vec(),
        };
        Some(cue_at(ws, &parent_path)?.id)
    };
    Some(Position {
        list: ws.cue_lists.get(path.list)?.id,
        parent,
        index,
    })
}

// ---------------------------------------------------------------------------------------------
// Add, paste, remove, move

/// The ids and numbers the cues of a workspace hold, which new cues must not repeat. Kept by a
/// transaction while its commands add cues one after another (a drop of many files is one
/// transaction of adds), so each add is checked against it instead of collecting the whole show
/// again: that made a drop cost the square of its size.
#[derive(Default)]
pub(super) struct Taken {
    ids: HashSet<CueId>,
    numbers: HashMap<String, CueId>,
}

impl Taken {
    pub(super) fn of(ws: &Workspace) -> Self {
        let mut taken = Self::default();
        for list in &ws.cue_lists {
            visit(&list.cues, &mut |cue| {
                taken.ids.insert(cue.id);
                if let Some(number) = &cue.number {
                    taken.numbers.insert(number.clone(), cue.id);
                }
            });
        }
        taken
    }

    pub(super) fn number_used(&self, number: &str) -> bool {
        self.numbers.contains_key(number)
    }

    /// How many distinct numbers the cues hold.
    pub(super) fn numbers(&self) -> usize {
        self.numbers.len()
    }

    fn take(&mut self, fresh: Taken) {
        self.ids.extend(fresh.ids);
        self.numbers.extend(fresh.numbers);
    }
}

/// Adds that put their cues side by side in one container, one after another, held back and
/// spliced in together when the run ends ([`Run::flush`]): each insert into a long list moves
/// every cue after it, so a drop of many files into the middle of a show cost the square of
/// its size. Held-back cues count for the next add's ids, numbers and checks as if they were
/// in; anything else must see the workspace with them in, so it flushes the run first.
#[derive(Default)]
pub(super) struct Run {
    held: Option<Held>,
}

struct Held {
    at: Position,
    dest: Container,
    /// The numeric neighbours of `at` before the run: the cues after it stay after the run.
    /// Looked up by the first add that asks for a number, as it may walk the whole list (an
    /// undo or a paste never asks).
    around: OnceCell<(Option<f64>, Option<f64>)>,
    cues: Vec<Cue>,
    /// The adds whose cues are held back.
    steps: usize,
}

impl Run {
    /// Whether `command` adds its cues straight after the ones held back.
    pub(super) fn continues(&self, command: &Command) -> bool {
        let (Command::AddCue { at, .. } | Command::Paste { at, .. }) = command else {
            return false;
        };
        self.continues_at(at)
    }

    fn continues_at(&self, at: &Position) -> bool {
        self.held.as_ref().is_some_and(|h| {
            h.at.list == at.list
                && h.at.parent == at.parent
                && h.at.index.checked_add(h.cues.len()) == Some(at.index)
        })
    }

    /// The numeric neighbours of `at` ([`neighbours`]), the cues held back counted as in when
    /// `at` continues the run (otherwise the run must have been flushed).
    pub(super) fn neighbours(&self, ws: &Workspace, at: &Position) -> (Option<f64>, Option<f64>) {
        match &self.held {
            Some(h) if self.continues_at(at) => {
                let &(before, after) = h.around.get_or_init(|| neighbours(ws, &h.at));
                (last_numbered(&h.cues).or(before), after)
            }
            _ => neighbours(ws, at),
        }
    }

    /// Puts the cues held back in. `Err(n)`: they could not be (the container changed, which
    /// only another command could do, and that flushes first), so the last `n` adds were not
    /// made.
    pub(super) fn flush(&mut self, ws: &mut Workspace) -> Result<(), usize> {
        let Some(h) = self.held.take() else {
            return Ok(());
        };
        let list = container_mut(ws, h.dest.list, &h.dest.parents).ok_or(h.steps)?;
        insert_all(list, h.at.index, h.cues).map_err(|_| h.steps)
    }
}

/// With `restoring` (undo, redo, rollback: the cues are ones the workspace held), values are
/// not judged, as for a property set: a cue load kept with a warning must be able to come back.
/// Ids, numbers, positions and nesting still are.
/// `taken` holds the workspace's ids and numbers; once the cues are in, it holds theirs too.
/// The cues are held back in `run` ([`Run`]). Unless `at` continues the run, the caller flushes
/// it before this; it flushes it again when the cues have to be in the workspace.
pub(super) fn insert(
    ws: &Workspace,
    at: &Position,
    mut cues: Vec<Cue>,
    restoring: bool,
    taken: &mut Taken,
    run: &mut Run,
) -> Result<(), CommandError> {
    if run.continues_at(at)
        && let Some(held) = run.held.as_mut()
    {
        let depth = held.dest.parents.len() + 1;
        if depth - 1 + height(&cues, MAX_GROUP_DEPTH) > MAX_GROUP_DEPTH {
            return Err(CommandError::NestingTooDeep);
        }
        enter(ws, held.dest.list, depth > 1, &held.cues, &mut cues)?;
        let fresh = check_new_cues(ws, &cues, depth, restoring, taken)?;
        held.cues.extend(cues);
        held.steps += 1;
        taken.take(fresh);
        return Ok(());
    }
    if run.held.is_some() {
        return Err(CommandError::Internal);
    }
    let dest = resolve(ws, at)?;
    let len = container(ws, dest.list, &dest.parents)
        .ok_or(CommandError::Internal)?
        .len();
    if at.index > len {
        return Err(CommandError::IndexOutOfRange {
            index: at.index,
            len,
        });
    }
    // Bound the nesting before anything recurses over the new cues.
    let depth = dest.parents.len() + 1;
    if depth - 1 + height(&cues, MAX_GROUP_DEPTH) > MAX_GROUP_DEPTH {
        return Err(CommandError::NestingTooDeep);
    }
    enter(ws, dest.list, depth > 1, &[], &mut cues)?;
    let fresh = check_new_cues(ws, &cues, depth, restoring, taken)?;
    run.held = Some(Held {
        at: at.clone(),
        dest,
        around: OnceCell::new(),
        cues,
        steps: 1,
    });
    taken.take(fresh);
    Ok(())
}

/// Ids and numbers must be unique across the workspace (`taken`) and the new cues and, unless
/// `restoring`, values valid. The new cues' ids and numbers.
fn check_new_cues(
    ws: &Workspace,
    cues: &[Cue],
    depth: usize,
    restoring: bool,
    taken: &Taken,
) -> Result<Taken, CommandError> {
    let mut fresh = Taken::default();
    let mut problem = None;
    visit(cues, &mut |cue| {
        if problem.is_some() {
            return;
        }
        if taken.ids.contains(&cue.id) || !fresh.ids.insert(cue.id) {
            problem = Some(CommandError::DuplicateCueId(cue.id));
        } else if let Some(number) = &cue.number {
            if number.is_empty() {
                problem = Some(CommandError::EmptyNumber(cue.id));
            } else if let Some(&used_by) = taken
                .numbers
                .get(number)
                .or_else(|| fresh.numbers.get(number))
            {
                problem = Some(CommandError::DuplicateNumber {
                    number: number.clone(),
                    used_by,
                });
            } else {
                fresh.numbers.insert(number.clone(), cue.id);
            }
        }
    });
    if let Some(error) = problem {
        return Err(error);
    }
    if !restoring {
        refuse(subtree_issues(ws, cues, depth))?;
    }
    Ok(fresh)
}

pub(super) fn remove(ws: &mut Workspace, id: CueId) -> Result<Inverse, CommandError> {
    let path = find_path(ws, id).ok_or(CommandError::CueNotFound(id))?;
    let at = position_of(ws, &path).ok_or(CommandError::Internal)?;
    let (parents, index) = path.split().ok_or(CommandError::Internal)?;
    let list = container_mut(ws, path.list, parents).ok_or(CommandError::Internal)?;
    let cue = take(list, index).ok_or(CommandError::Internal)?;
    Ok(Command::AddCue {
        at,
        cue,
        auto_number: false,
    })
}

pub(super) fn relocate(
    ws: &mut Workspace,
    id: CueId,
    path: &CuePath,
    to: &Position,
) -> Result<(), CommandError> {
    let dest = resolve(ws, to)?;
    if dest.list == path.list && dest.parents.starts_with(&path.indices) {
        return Err(CommandError::MoveIntoSelf(id));
    }
    let cue = cue_at(ws, path).ok_or(CommandError::Internal)?;
    let subtree = height(std::slice::from_ref(cue), MAX_GROUP_DEPTH);
    if dest.parents.len() + subtree > MAX_GROUP_DEPTH {
        return Err(CommandError::NestingTooDeep);
    }
    let (src_parents, src_index) = path.split().ok_or(CommandError::Internal)?;
    let len = container(ws, dest.list, &dest.parents)
        .ok_or(CommandError::Internal)?
        .len();
    let same = dest.list == path.list && dest.parents == src_parents;
    let len = if same { len.saturating_sub(1) } else { len };
    if to.index > len {
        return Err(CommandError::IndexOutOfRange {
            index: to.index,
            len,
        });
    }

    let source = container_mut(ws, path.list, src_parents).ok_or(CommandError::Internal)?;
    let cue = take(source, src_index).ok_or(CommandError::Internal)?;
    let original = cue.clone();
    let mut moving = vec![cue];
    // A cue entering a cart takes a tile (keeping its own within one cart) and stops
    // continuing; one leaving it keeps none.
    if let Err(error) = enter(ws, dest.list, !dest.parents.is_empty(), &[], &mut moving) {
        if let Some(list) = container_mut(ws, path.list, src_parents) {
            let _ = insert_all(list, src_index, vec![original]);
        }
        return Err(error);
    }
    // Taking the cue out may have shifted the destination's path: resolve it again.
    let left_over = match resolve(ws, to)
        .ok()
        .and_then(|d| container_mut(ws, d.list, &d.parents))
    {
        Some(list) => insert_all(list, to.index, moving).err(),
        None => Some(moving),
    };
    if left_over.is_some() {
        // Not expected after the checks above. Put the cue back as it was; nothing else has
        // changed.
        if let Some(list) = container_mut(ws, path.list, src_parents) {
            let _ = insert_all(list, src_index, vec![original]);
        }
        return Err(CommandError::Internal);
    }
    Ok(())
}
