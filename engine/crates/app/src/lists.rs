// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue list or cart as the inspector shows and edits it, and which list GO is on.
//!
//! A list's own settings are read on a stand-in cue with the list's id
//! (`openlab_core::ListSettings::as_cue`), so its triggers are the cue's Triggers tab and not a copy of
//! it. The stand-in's edits are made as a cue's, and [`rewrite`] makes them the list's as they are sent.

use std::borrow::Cow;
use std::collections::BTreeSet;

use openlab_core::{Command, Cue, CueId, CueList, CueListId, Workspace};

use crate::store::Store;

/// The list as a cue with its settings.
pub fn as_cue(list: &CueList) -> Cue {
    list.settings.as_cue(list.id)
}

/// The list a stand-in cue's id names.
pub fn of(id: CueId) -> CueListId {
    CueListId(id.0)
}

/// What the inspector's fields with this id are about: a cue, or a list's stand-in.
pub fn subject(store: &Store, id: CueId) -> Option<Cow<'_, Cue>> {
    match store.cue(id) {
        Some(cue) => Some(Cow::Borrowed(cue)),
        None => store.list(of(id)).map(|l| Cow::Owned(as_cue(l))),
    }
}

/// `command` with every edit of a list's stand-in made the list's own.
pub fn rewrite(store: &Store, command: Command) -> Command {
    match command {
        Command::SetCueProperty { id, property }
            if store.cue(id).is_none() && store.list(of(id)).is_some() =>
        {
            Command::SetCueListProperty {
                id: of(id),
                property,
            }
        }
        Command::Transaction { commands } => Command::Transaction {
            commands: commands.into_iter().map(|c| rewrite(store, c)).collect(),
        },
        other => other,
    }
}

/// The list this app's GO fires: the one the engine says is active, or the one the operator has gone
/// to here since. The engine is told of no choice by itself, only of the GO or playhead move that
/// follows it, so a move it reports for something sent before the choice does not undo the choice.
#[derive(Debug, Default)]
pub struct GoList {
    /// The engine's last word.
    active: Option<CueListId>,
    now: Option<CueListId>,
    /// The transport messages sent, numbered, and those not answered yet.
    sent: u64,
    open: BTreeSet<u64>,
    /// The highest runtime `seq` an answer has named.
    answered: u64,
    /// The last message sent before the operator chose, and the `seq` its answers reach.
    chosen_after: u64,
    chosen_at: u64,
    /// The last active list reported while those messages were unanswered.
    held: Option<(CueListId, u64)>,
}

impl GoList {
    pub fn now(&self) -> Option<CueListId> {
        self.now
    }

    /// The list a console's GO acts on, as the engine last said.
    pub fn active(&self) -> Option<CueListId> {
        self.active
    }

    /// The operator went to `list`: never a cart, which has no playhead.
    pub fn go_to(&mut self, workspace: &Workspace, list: CueListId) {
        if !workspace.has_playhead(list) {
            return;
        }
        self.chosen_after = self.sent;
        self.chosen_at = self.answered;
        self.held = None;
        self.now = Some(list);
    }

    fn unsettled(&self) -> bool {
        self.open.first().is_some_and(|n| *n <= self.chosen_after)
    }

    /// The engine made `list` the active one in the runtime message `seq`.
    pub fn moved(&mut self, list: CueListId, seq: u64) {
        self.active = Some(list);
        if self.unsettled() {
            self.held = Some((list, seq));
        } else if seq > self.chosen_at {
            self.now = Some(list);
        }
    }

    /// A transport message goes out: its number, for [`Self::answered`].
    pub fn sent(&mut self) -> u64 {
        self.sent += 1;
        self.open.insert(self.sent);
        self.sent
    }

    /// The message was answered: `seq` names the runtime message that holds what it did.
    pub fn answered(&mut self, sent: u64, seq: Option<u64>) {
        self.open.remove(&sent);
        if let Some(seq) = seq {
            self.answered = self.answered.max(seq);
            if sent <= self.chosen_after {
                self.chosen_at = self.chosen_at.max(seq);
            }
        }
        if !self.unsettled()
            && let Some((list, seq)) = self.held.take()
            && seq > self.chosen_at
        {
            self.now = Some(list);
        }
    }

    /// The first word of a snapshot. One that says what the engine last said (a resync) leaves the
    /// operator on the list they chose.
    pub fn take_snapshot(&mut self, before: Self, workspace: &Workspace) {
        let kept = before.now.filter(|l| workspace.has_playhead(*l));
        if before.active == self.active && kept.is_some() {
            self.now = kept;
        }
        self.sent = before.sent;
        self.open = before.open;
        self.chosen_after = before.chosen_after;
    }

    /// Where GO is in a workspace first seen.
    pub fn first(workspace: &Workspace, active: Option<CueListId>) -> Self {
        let active = active.or_else(|| workspace.main_list());
        Self {
            active,
            now: active,
            ..Self::default()
        }
    }

    /// Lists came or went: a list gone gives GO to the main one.
    pub fn keep(&mut self, workspace: &Workspace) {
        let there = |l: &CueListId| workspace.has_playhead(*l);
        self.active = self.active.filter(there).or_else(|| workspace.main_list());
        self.now = self.now.filter(there).or(self.active);
        self.held.take_if(|(l, _)| !there(l));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlab_core::{NetworkPatchId, PatchId, WorkspaceId};

    fn lists(n: u128) -> (Workspace, Vec<CueListId>) {
        let ids: Vec<_> = (1..=n)
            .map(|i| CueListId(uuid::Uuid::from_u128(i)))
            .collect();
        let mut workspace = Workspace::new_empty(
            WorkspaceId(uuid::Uuid::from_u128(100)),
            CueListId(uuid::Uuid::from_u128(1)),
            PatchId(uuid::Uuid::from_u128(101)),
            NetworkPatchId(uuid::Uuid::from_u128(102)),
        );
        for id in ids.iter().skip(1) {
            let list = CueList {
                id: *id,
                ..workspace.cue_lists[0].clone()
            };
            workspace.cue_lists.push(list);
        }
        (workspace, ids)
    }

    /// A GO sent just before the operator went to another list moves GO on the engine; its late
    /// report does not take GO back, and a later move does.
    #[test]
    fn a_late_report_does_not_undo_the_operators_choice() {
        let (workspace, l) = lists(3);
        let mut go = GoList::first(&workspace, Some(l[0]));
        let sent = go.sent();
        go.go_to(&workspace, l[1]);
        go.moved(l[0], 5);
        assert_eq!(go.now(), Some(l[1]));
        go.answered(sent, Some(5));
        assert_eq!(go.now(), Some(l[1]));
        // The answer can come before the report.
        let sent = go.sent();
        go.go_to(&workspace, l[2]);
        go.answered(sent, Some(8));
        go.moved(l[1], 8);
        assert_eq!(go.now(), Some(l[2]));
        go.moved(l[0], 9);
        assert_eq!(go.now(), Some(l[0]));
    }

    /// Something else moved GO after the choice, while an older message was unanswered.
    #[test]
    fn a_later_move_held_back_by_an_open_message_still_counts() {
        let (workspace, l) = lists(2);
        let mut go = GoList::first(&workspace, Some(l[0]));
        let sent = go.sent();
        go.go_to(&workspace, l[1]);
        go.moved(l[0], 7);
        go.answered(sent, Some(6));
        assert_eq!(go.now(), Some(l[0]));
    }

    #[test]
    fn a_resync_keeps_the_choice_and_a_list_gone_gives_go_to_the_main_one() {
        let (mut workspace, l) = lists(2);
        let mut go = GoList::first(&workspace, Some(l[0]));
        go.go_to(&workspace, l[1]);
        let mut same = GoList::first(&workspace, Some(l[0]));
        same.take_snapshot(go, &workspace);
        assert_eq!(same.now(), Some(l[1]));
        workspace.cue_lists.pop();
        same.keep(&workspace);
        assert_eq!(same.now(), Some(l[0]));
    }
}
