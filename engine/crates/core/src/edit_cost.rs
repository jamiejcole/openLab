// SPDX-License-Identifier: GPL-3.0-or-later

//! What an edit costs the thread that carries it out, before it is made: a GO that comes
//! meanwhile waits for it. Edits of another computer's (NET-06) are held to
//! [`MAX_GUEST_EDIT`]; one that costs more is refused, whatever makes it so: many cues, a long
//! list to look through for each, or long texts.

use std::collections::HashSet;

use crate::command::{Command, Position};
use crate::command_prepare::limit_change;
use crate::model::{CueId, Workspace};
use crate::tree::descendants;
use crate::weight::json_len;

/// What an edit costs, or may cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditCost {
    /// Work, one unit about what it takes to change one cue in a show of 2,000.
    pub work: usize,
    /// What it writes, and the whole of the cues it changes: about as much goes to every client,
    /// and no more than that into the undo step.
    pub bytes: usize,
}

/// The most an edit from another computer may cost, and an undo step of its: within the engine's
/// budget for one edit, in a show of 10,000 cues too (the engine's `tests/perf.rs` measures it).
pub const MAX_GUEST_EDIT: EditCost = EditCost {
    work: 300,
    bytes: 1024 * 1024,
};

impl EditCost {
    pub fn within(self, limit: Self) -> bool {
        self.work <= limit.work && self.bytes <= limit.bytes
    }

    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            work: self.work.saturating_add(other.work),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }
}

/// What `command` costs in `workspace`. Counting stops once it is past `limit`, so asking costs
/// no more than an edit that is allowed.
pub fn edit_cost(command: &Command, workspace: &Workspace, limit: EditCost) -> EditCost {
    let mut count = Count {
        cues: workspace.cues().count(),
        limit,
        cost: EditCost::default(),
        touched: HashSet::new(),
        taken: HashSet::new(),
        sent: HashSet::new(),
        last_add: None,
    };
    let all = match command {
        Command::Transaction { commands } => commands.as_slice(),
        other => std::slice::from_ref(other),
    };
    for command in all {
        if count.over() {
            return count.cost;
        }
        count.command(command, workspace);
    }
    count.existing(workspace);
    count.cost
}

struct Count {
    /// The show's cues.
    cues: usize,
    limit: EditCost,
    cost: EditCost,
    /// Cues changed where they are.
    touched: HashSet<CueId>,
    /// Where the command before this one added a cue.
    last_add: Option<Position>,
    /// Cues moved or removed with all that is in them.
    taken: HashSet<CueId>,
    /// The patches and stages counted as sent whole; nil: the settings.
    sent: HashSet<uuid::Uuid>,
}

impl Count {
    fn over(&self) -> bool {
        !self.cost.within(self.limit)
    }

    fn work(&mut self, units: usize) {
        self.cost.work = self.cost.work.saturating_add(units);
    }

    /// Finding a cue, or a place for one, looks through the show.
    fn finds(&mut self, cues: usize) {
        self.work(cues.saturating_mul(1 + self.cues / 2500));
    }

    /// A cue put in or taken out moves those after it, and is checked against them all.
    fn shifts(&mut self) {
        self.work(2 + self.cues / 120);
    }

    fn command(&mut self, command: &Command, workspace: &Workspace) {
        let last_add = self.last_add.take();
        if matches!(command, Command::AddCue { .. }) {
            self.last_add = last_add;
        }
        match command {
            Command::SetCueProperty { id, .. } | Command::MoveCartCue { id, .. } => {
                self.touched.insert(*id);
                self.finds(1);
            }
            Command::SwapCartCues { a, b } => {
                self.touched.extend([*a, *b]);
                self.finds(2);
            }
            Command::BatchSet { ids, property } => {
                self.touched.extend(ids);
                self.finds(ids.len());
                return self.writes(property, ids.len());
            }
            Command::Renumber { ids, .. } => {
                self.touched.extend(ids);
                self.finds(ids.len());
                self.shifts();
            }
            Command::SetCueNumbers { numbers } => {
                self.touched.extend(numbers.iter().map(|n| n.id));
                self.finds(numbers.len());
                self.shifts();
            }
            Command::AddCue { at, cue, .. } => {
                // Adds side by side go in together, as a paste does.
                let beside = self.last_add.as_ref().is_some_and(|last| {
                    (last.list, last.parent) == (at.list, at.parent) && last.index + 1 == at.index
                });
                if !beside {
                    self.shifts();
                }
                self.last_add = Some(at.clone());
                self.finds(1 + descendants(cue.children()).count());
                return self.writes(command, 1);
            }
            Command::Paste { cues, .. } | Command::PasteClipboard { cues, .. } => {
                self.shifts();
                self.finds(descendants(cues).count());
            }
            Command::RemoveCue { id }
            | Command::MoveCue { id, .. }
            | Command::ReparentCue { id, .. } => {
                self.taken.insert(*id);
                self.shifts();
            }
            Command::RemoveCueList { id } => {
                let list = workspace.cue_lists.iter().find(|l| l.id == *id);
                self.taken
                    .extend(list.iter().flat_map(|l| &l.cues).map(|c| c.id));
                self.whole_show();
            }
            Command::SetCueListProperty { id, .. } => {
                // The list's settings go to every client whole, the old notes into the undo step.
                if let Some(list) = workspace.cue_lists.iter().find(|l| l.id == *id) {
                    self.writes(&list.settings, 1);
                }
                self.whole_show();
            }
            Command::SetWorkspaceSetting { setting } => {
                // A new limit puts the levels beyond it at it, cue by cue.
                if let Command::Transaction { commands } = limit_change(workspace, setting.clone())
                {
                    for clamp in &commands {
                        match clamp {
                            Command::SetWorkspaceSetting { .. } => {}
                            clamp => self.command(clamp, workspace),
                        }
                    }
                }
                self.settings(workspace);
                self.whole_show();
            }
            Command::RenameWorkspace { .. }
            | Command::SetCueTemplate { .. }
            | Command::SetCueTemplateProperty { .. } => {
                self.settings(workspace);
                self.whole_show();
            }
            // A patch and a stage go to every client whole.
            Command::SetPatchProperty { id, .. } => {
                if let Some(patch) = workspace.patches.iter().find(|p| p.id == *id)
                    && self.sent.insert(id.0)
                {
                    self.writes(patch, 1);
                }
                self.whole_show();
            }
            Command::AddRegion { stage: id, .. }
            | Command::RemoveRegion { stage: id, .. }
            | Command::SetRegionProperty { stage: id, .. }
            | Command::SetStageProperty { id, .. } => {
                if let Some(stage) = workspace.stages.iter().find(|s| s.id == *id)
                    && self.sent.insert(id.0)
                {
                    self.writes(stage, 1);
                }
                self.whole_show();
            }
            // Every other: a list, a patch, a route. The whole show follows it.
            _ => self.whole_show(),
        }
        self.writes(command, 1);
    }

    /// The settings go to every client whole, the cue templates with them, once an edit.
    fn settings(&mut self, workspace: &Workspace) {
        if self.sent.insert(uuid::Uuid::nil()) {
            self.writes(&workspace.settings, 1);
        }
    }

    /// `what` is written `times`.
    fn writes(&mut self, what: &impl serde::Serialize, times: usize) {
        let room = self.limit.bytes.saturating_sub(self.cost.bytes);
        let one = json_len(what, false, room).unwrap_or(room.saturating_add(1));
        self.cost.bytes = (self.cost.bytes).saturating_add(one.saturating_mul(times));
    }

    fn whole_show(&mut self) {
        self.work(2 + self.cues / 50);
    }

    /// Adds the cues that are there already, in one pass over the show.
    fn existing(&mut self, workspace: &Workspace) {
        if self.touched.is_empty() && self.taken.is_empty() {
            return;
        }
        for cue in workspace.cues() {
            if self.over() {
                return;
            }
            if self.taken.contains(&cue.id) {
                self.work(1 + descendants(cue.children()).count());
                self.writes(cue, 1);
            } else if self.touched.contains(&cue.id) {
                if cue.children().is_empty() {
                    self.writes(cue, 1);
                } else {
                    // Without what is in the group: its row alone is sent.
                    self.cost.bytes = self.cost.bytes.saturating_add(cue.notes.len());
                }
            }
        }
    }
}
