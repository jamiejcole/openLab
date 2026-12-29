// SPDX-License-Identifier: GPL-3.0-or-later

//! Unlimited undo and redo (ED-07). The engine owns one [`History`] per open workspace and
//! changes the workspace only through it.

use crate::changes::Footprint;
use crate::command::{Command, CommandError, CueProperty, Inverse};
use crate::edit_cost::EditCost;
use crate::model::Workspace;
use crate::step_name::{StepName, step_name};
use crate::weight::{Weight, json_len};

/// The undo and redo stacks. Each entry is the command that reverses one step, so redo needs no
/// memory of the original command.
///
/// If the workspace is replaced or changed behind the history's back (reload, revert), call
/// [`History::clear`]: entries refer to cues by id and would be refused or misapply.
#[derive(Clone, Debug, Default)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The coalesce key of the gesture whose step is on top of `undo`, while it is open.
    open: Option<String>,
}

/// One undo or redo step: the command that applies it and what it is called.
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub(crate) command: Inverse,
    pub(crate) name: Option<StepName>,
    /// When it was made, and what it costs ([`Entry`]).
    pub(crate) at: u64,
    pub(crate) cost: EditCost,
}

/// How an edit is entered into a history that others edit beside.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    /// When it is made, by the count of edits.
    pub(crate) at: u64,
    pub(crate) cost: EditCost,
    /// It becomes an undo step. If not, it ends the redo steps and an open gesture all the same.
    pub(crate) record: bool,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            at: 0,
            cost: EditCost::default(),
            record: true,
        }
    }
}

impl History {
    pub const fn new() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            open: None,
        }
    }

    /// Applies `command` as one undo step and clears redo. A refused command changes nothing,
    /// neither workspace nor history (except [`CommandError::RollbackFailed`], which clears
    /// the history). Returns whether the command changed anything: a change
    /// to the value a field already has (and an empty transaction) is not an edit and is not
    /// recorded.
    pub fn execute(
        &mut self,
        workspace: &mut Workspace,
        command: Command,
    ) -> Result<bool, CommandError> {
        self.execute_coalescing(workspace, command, None)
    }

    /// As [`execute`](Self::execute). With a `key`, an edit that follows another edit with the
    /// same key (nothing else, no undo or redo in between) joins that edit's undo step: one
    /// fader drag is one step however many values it sent. A client uses a fresh key for each
    /// gesture. Steps that set the same single value collapse to the oldest (so a long drag
    /// stays one command); others are chained, newest undone first.
    pub fn execute_coalescing(
        &mut self,
        workspace: &mut Workspace,
        command: Command,
        key: Option<&str>,
    ) -> Result<bool, CommandError> {
        self.execute_checked(workspace, command, key, Entry::default(), |_| Ok(()))
    }

    /// As [`execute_coalescing`](Self::execute_coalescing), refused with
    /// [`CommandError::WorkspaceTooLarge`] (nothing changes, neither workspace nor history) if
    /// it would take the workspace over [`crate::MAX_WORKSPACE_WEIGHT`]; `weight` is the
    /// document's and follows the edit.
    pub fn execute_within(
        &mut self,
        workspace: &mut Workspace,
        command: Command,
        key: Option<&str>,
        weight: &mut Weight,
    ) -> Result<bool, CommandError> {
        let footprint = command.footprint();
        let entry = Entry::default();
        self.execute_entry(workspace, command, key, (weight, &footprint), entry)
    }

    /// [`Self::execute_within`] an edit with `footprint`, entered as `entry`.
    pub(crate) fn execute_entry(
        &mut self,
        workspace: &mut Workspace,
        command: Command,
        key: Option<&str>,
        (weight, footprint): (&mut Weight, &Footprint),
        entry: Entry,
    ) -> Result<bool, CommandError> {
        let before = Weight::before(workspace, footprint);
        self.execute_checked(workspace, command, key, entry, |ws| {
            weight.after(ws, footprint, &before)
        })
    }

    /// Applies `command`, then `check`s the workspace: refused, it is put back as it was and
    /// nothing is recorded.
    fn execute_checked(
        &mut self,
        workspace: &mut Workspace,
        command: Command,
        key: Option<&str>,
        entry: Entry,
        check: impl FnOnce(&Workspace) -> Result<(), CommandError>,
    ) -> Result<bool, CommandError> {
        let name = step_name(&command, workspace);
        let view_aid = command.is_view_aid();
        let inverse = workspace
            .apply(command)
            .inspect_err(|e| self.drop_if_stale(e))?;
        if is_empty_transaction(&inverse) {
            // Not an edit: an open gesture stays open.
            return Ok(false);
        }
        if let Err(refused) = check(workspace) {
            return Err(match workspace.apply_restoring(inverse) {
                Ok(_) => refused,
                Err(rollback) => {
                    self.clear();
                    CommandError::RollbackFailed {
                        index: 0,
                        source: Box::new(refused),
                        rollback: Box::new(rollback),
                    }
                }
            });
        }
        if view_aid {
            // Saved with the show but no editing step: undo and redo, and an open gesture, stay as
            // they were.
            return Ok(true);
        }
        self.redo.clear();
        if !entry.record {
            self.open = None;
            return Ok(true);
        }
        let joins = key.is_some() && self.open.as_deref() == key;
        let mut cost = entry.cost;
        if cost.work > 0 {
            // What it keeps: most often far less than the edit touched.
            cost.bytes = json_len(&inverse, false, usize::MAX).unwrap_or(cost.bytes);
        }
        let step = Step {
            command: inverse,
            name,
            at: entry.at,
            cost,
        };
        match self.undo.pop() {
            // A gesture keeps the name of its first edit, and is as old as that.
            Some(older) if joins => {
                let held = parts(&older.command);
                let command = merge(older.command, step.command);
                let cost = if parts(&command) == held {
                    older.cost
                } else {
                    older.cost.plus(step.cost)
                };
                self.undo.push(Step {
                    command,
                    cost,
                    ..older
                });
            }
            Some(older) => {
                self.undo.push(older);
                self.undo.push(step);
            }
            None => self.undo.push(step),
        }
        self.open = key.map(str::to_owned);
        Ok(true)
    }

    /// Undoes the latest step. `Ok(false)` if there is nothing to undo. If the step is refused
    /// it stays on the stack and the workspace is unchanged.
    pub fn undo(&mut self, workspace: &mut Workspace) -> Result<bool, CommandError> {
        self.open = None;
        step(&mut self.undo, &mut self.redo, workspace).inspect_err(|e| self.drop_if_stale(e))
    }

    /// Redoes the latest undone step. `Ok(false)` if there is nothing to redo.
    pub fn redo(&mut self, workspace: &mut Workspace) -> Result<bool, CommandError> {
        self.open = None;
        step(&mut self.redo, &mut self.undo, workspace).inspect_err(|e| self.drop_if_stale(e))
    }

    /// As [`undo`](Self::undo) (`undo`) or [`redo`](Self::redo), refused as
    /// [`execute_within`](Self::execute_within) is: the step stays where it was.
    pub fn step_within(
        &mut self,
        workspace: &mut Workspace,
        undo: bool,
        weight: &mut Weight,
    ) -> Result<bool, CommandError> {
        let next = if undo {
            self.undo.last()
        } else {
            self.redo.last()
        };
        let Some(footprint) = next.map(|s| s.command.footprint()) else {
            return Ok(false);
        };
        let before = Weight::before(workspace, &footprint);
        self.open = None;
        let (from, to) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        if !step(from, to, workspace).inspect_err(|e| self.drop_if_stale(e))? {
            return Ok(false);
        }
        let Err(refused) = weight.after(workspace, &footprint, &before) else {
            return Ok(true);
        };
        let (from, to) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        match step(to, from, workspace) {
            Ok(_) => Err(refused),
            Err(rollback) => {
                self.clear();
                Err(CommandError::RollbackFailed {
                    index: 0,
                    source: Box::new(refused),
                    rollback: Box::new(rollback),
                })
            }
        }
    }

    /// The command the next [`undo`](Self::undo) applies: its [`footprint`](Command::footprint)
    /// is what that undo changes.
    pub fn peek_undo(&self) -> Option<&Command> {
        self.undo.last().map(|s| &s.command)
    }

    /// As [`peek_undo`](Self::peek_undo), for [`redo`](Self::redo).
    pub fn peek_redo(&self) -> Option<&Command> {
        self.redo.last().map(|s| &s.command)
    }

    /// What the step the next [`undo`](Self::undo) applies is called, if it has a name.
    pub fn undo_name(&self) -> Option<StepName> {
        self.undo.last().and_then(|s| s.name)
    }

    /// As [`undo_name`](Self::undo_name), for [`redo`](Self::redo).
    pub fn redo_name(&self) -> Option<StepName> {
        self.redo.last().and_then(|s| s.name)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open = None;
    }

    /// Closes an open gesture if `is` holds for its step: the next edit is a step of its own.
    pub(crate) fn close_gesture_if(&mut self, is: impl FnOnce(&Step) -> bool) {
        if self.open.is_some() && self.undo.last().is_some_and(is) {
            self.open = None;
        }
    }

    /// Takes the step the next undo (`undo`) or redo applies.
    pub(crate) fn take_next(&mut self, undo: bool) -> Option<Step> {
        self.open = None;
        if undo { &mut self.undo } else { &mut self.redo }.pop()
    }

    /// The step [`Self::take_next`] gave was not applied.
    pub(crate) fn put_back(&mut self, undo: bool, step: Step) {
        if undo { &mut self.undo } else { &mut self.redo }.push(step);
    }

    /// What reverses the step [`Self::take_next`] gave.
    pub(crate) fn push_reverse(&mut self, undo: bool, reverse: Step) {
        self.put_back(!undo, reverse);
    }

    /// Drops the oldest undo steps, then the redo steps furthest away, until at most `steps`
    /// are left and they take at most `bytes`.
    pub(crate) fn trim(&mut self, steps: usize, bytes: usize) {
        let all = self.undo.iter().chain(&self.redo);
        let mut left = (
            all.clone().count(),
            all.map(|s| s.cost.bytes).sum::<usize>(),
        );
        for stack in [&mut self.undo, &mut self.redo] {
            let over = stack.iter().take_while(|step| {
                let over = left.0 > steps || left.1 > bytes;
                if over {
                    left = (left.0 - 1, left.1.saturating_sub(step.cost.bytes));
                }
                over
            });
            let over = over.count();
            stack.drain(..over);
        }
        if self.undo.is_empty() {
            self.open = None;
        }
    }

    /// A transaction that could not be rolled back left the workspace partly changed: the
    /// steps were made for the state before it and could misapply, so they go.
    fn drop_if_stale(&mut self, error: &CommandError) {
        if matches!(error, CommandError::RollbackFailed { .. }) {
            self.clear();
        }
    }
}

/// One step that undoes `older` and `newer` (the step of the edit after it), `newer` first.
///
/// Dropping a command of `newer` is only done where it is provably redundant, because applying
/// the rest of the chain around it would otherwise see a different state:
/// - `newer` and `older` are each one command setting the same value (or moving the same item):
///   `older` alone is the step.
/// - `newer` only sets values (cue properties, settings, patch and list names), no two the
///   same value, with no add, remove or move: each of its commands for a value `older` also sets
///   is left out. The values are independent, so `older`, which comes later, wins. This keeps
///   a multi-cue level drag at one command per cue however long it runs.
///
/// Anything else is chained flat, which is always right.
fn merge(older: Inverse, newer: Inverse) -> Inverse {
    let flat = |step: Inverse| match step {
        Command::Transaction { commands } => commands,
        other => vec![other],
    };
    let (older, newer) = (flat(older), flat(newer));
    if let ([a], [b]) = (older.as_slice(), newer.as_slice())
        && a.same_slot(b)
    {
        return a.clone();
    }
    let droppable = only_value_sets(&newer);
    let mut commands: Vec<Command> = newer
        .into_iter()
        .filter(|step| {
            !(droppable && older.iter().any(|o| o.same_slot(step)) && kind_is_safe(step, &older))
        })
        .collect();
    commands.extend(older);
    match <[Command; 1]>::try_from(commands) {
        Ok([only]) => only,
        Err(commands) => Command::Transaction { commands },
    }
}

/// Whether every command only sets a value, no two set the same one, and none sets both the
/// `Kind` and a field inside the kind of one cue ([`replaced_by_kind`]).
fn only_value_sets(commands: &[Command]) -> bool {
    let mut keys = std::collections::HashSet::new();
    let mut kinds = std::collections::HashSet::new();
    for c in commands {
        match c.value_key() {
            Some(key) if keys.insert(key) => {}
            _ => return false,
        }
        if let Command::SetCueProperty {
            id,
            property: CueProperty::Kind { .. },
        } = c
        {
            kinds.insert(*id);
        }
    }
    !commands.iter().any(|c| {
        matches!(
            c,
            Command::SetCueProperty { id, property } if kinds.contains(id) && replaced_by_kind(property)
        )
    })
}

/// A `Kind` replaces the fields inside a cue's kind too ([`replaced_by_kind`]): it may only be
/// dropped if the older chain, which then runs on the state before it, sets none on that cue.
fn kind_is_safe(step: &Command, older: &[Command]) -> bool {
    let Command::SetCueProperty {
        id,
        property: CueProperty::Kind { .. },
    } = step
    else {
        return true;
    };
    !older.iter().any(|c| {
        matches!(
            c,
            Command::SetCueProperty { id: other, property } if other == id && replaced_by_kind(property)
        )
    })
}

/// Fields that live inside a cue's kind, so a `Kind` overwrites them and a set of one only
/// applies to some kinds: a merge must keep the `Kind` steps they are ordered against.
pub(crate) fn replaced_by_kind(property: &CueProperty) -> bool {
    matches!(
        property,
        CueProperty::Target { .. }
            | CueProperty::GroupMode { .. }
            | CueProperty::Crossfade { .. }
            | CueProperty::Media { .. }
            | CueProperty::Stage { .. }
            | CueProperty::Effects { .. }
            | CueProperty::BlendMode { .. }
            | CueProperty::Destination { .. }
            | CueProperty::Address { .. }
            | CueProperty::Args { .. }
            | CueProperty::Duration { .. }
            | CueProperty::LoadToTime { .. }
            // A Wait cue keeps it in its kind (its duration).
            | CueProperty::PostWait { .. }
    )
}

/// How many commands a step holds.
fn parts(command: &Command) -> usize {
    match command {
        Command::Transaction { commands } => commands.len(),
        _ => 1,
    }
}

fn is_empty_transaction(command: &Command) -> bool {
    matches!(command, Command::Transaction { commands } if commands.is_empty())
}

/// Pops `from`, applies it, and pushes what reverses it onto `to`, under the same name.
fn step(
    from: &mut Vec<Step>,
    to: &mut Vec<Step>,
    workspace: &mut Workspace,
) -> Result<bool, CommandError> {
    let Some(step) = from.pop() else {
        return Ok(false);
    };
    // Applying consumes the command, so keep a copy to put back if it is refused.
    match workspace.apply_restoring(step.command.clone()) {
        Ok(reverse) => {
            to.push(Step {
                command: reverse,
                ..step
            });
            Ok(true)
        }
        Err(error) => {
            from.push(step);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CueListId, PatchId, WorkspaceId};
    use uuid::Uuid;

    /// After a rollback that failed, the workspace is no longer the state the steps were made
    /// for: undo and redo are emptied and an open gesture is closed. Other refusals keep them.
    #[test]
    fn a_failed_rollback_drops_the_steps() {
        let mut ws = Workspace::new_empty(
            WorkspaceId(Uuid::from_u128(1)),
            CueListId(Uuid::from_u128(1)),
            PatchId(Uuid::from_u128(1)),
            crate::NetworkPatchId(Uuid::from_u128(1)),
        );
        let rename = |name: &str| Command::RenameCueList {
            id: CueListId(Uuid::from_u128(1)),
            name: name.into(),
        };
        let mut history = History::new();
        history.execute(&mut ws, rename("a")).unwrap();
        history.execute(&mut ws, rename("b")).unwrap();
        history.undo(&mut ws).unwrap();
        assert!(history.can_undo() && history.can_redo());

        history.drop_if_stale(&CommandError::InTransaction {
            index: 0,
            source: Box::new(CommandError::Internal),
        });
        assert!(history.can_undo() && history.can_redo());

        history.drop_if_stale(&CommandError::RollbackFailed {
            index: 1,
            source: Box::new(CommandError::Internal),
            rollback: Box::new(CommandError::Internal),
        });
        assert!(!history.can_undo() && !history.can_redo());

        // An open gesture is closed: the next edit with its key is a step of its own.
        history
            .execute_coalescing(&mut ws, rename("c"), Some("k"))
            .unwrap();
        assert_eq!(history.open.as_deref(), Some("k"));
        history.drop_if_stale(&CommandError::RollbackFailed {
            index: 0,
            source: Box::new(CommandError::Internal),
            rollback: Box::new(CommandError::Internal),
        });
        assert_eq!(history.open, None);
        assert!(!history.can_undo());
    }
}
