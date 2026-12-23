// SPDX-License-Identifier: GPL-3.0-or-later

//! The undo histories of a workspace several people edit (NET-06): one [`History`] for the show
//! computer and one for each guest, so an undo takes back the person's own edits only.
//!
//! A step is the command that puts an old value back, so it only fits while nobody else has
//! changed what it changes. Whatever one person does, the steps of the others that it leaves
//! without a place to go are dropped:
//! - a step that sets a value somebody else set since would take their edit back. What is inside a
//!   cue's kind (levels, times, its file) counts as one value, as the undo of any of it is the
//!   whole old kind;
//! - a step about a cue that is gone, or that removes something somebody else edited since;
//! - after a cue or list is added, removed or moved: every step that adds, removes or moves one,
//!   as it names a place, or sets numbers, which may be taken.
//!
//! While another person can edit, adding, removing and moving are not undoable at all (as QLab 5,
//! manual p. 330). Alone, the show computer's history is exactly a [`History`].

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::mem::Discriminant;

use crate::command::{Command, CommandError, CueProperty};
use crate::cue::Cue;
use crate::history::{History, replaced_by_kind};
use crate::model::{CueId, CueListId, Workspace};
use crate::weight::Weight;

/// A guest's connection to a show, never reused in one engine run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuestId(pub u64);

/// Whose edit: `None` is the show computer's own.
pub type Editor = Option<GuestId>;

#[derive(Clone, Debug, Default)]
pub struct Histories {
    host: History,
    guests: BTreeMap<GuestId, History>,
    /// A guest has edited: a step may be refused for what they did.
    mixed: bool,
}

impl Histories {
    /// `who`'s history; an editor who did nothing yet has an empty one.
    pub fn of(&self, who: Editor) -> &History {
        static EMPTY: History = History::new();
        match who {
            None => &self.host,
            Some(guest) => self.guests.get(&guest).unwrap_or(&EMPTY),
        }
    }

    fn of_mut(&mut self, who: Editor) -> &mut History {
        match who {
            None => &mut self.host,
            Some(guest) => self.guests.entry(guest).or_default(),
        }
    }

    fn others(&mut self, who: Editor) -> impl Iterator<Item = &mut History> {
        let host = who.is_some().then_some(&mut self.host);
        let guests = self.guests.iter_mut();
        host.into_iter()
            .chain(guests.filter_map(move |(g, h)| (Some(*g) != who).then_some(h)))
    }

    /// A guest is gone, and its steps with it.
    pub fn leave(&mut self, guest: GuestId) {
        self.guests.remove(&guest);
    }

    /// The workspace changed behind the histories' back.
    pub fn clear(&mut self) {
        self.host.clear();
        self.guests.clear();
    }

    /// As [`History::execute_within`], for `who`. `shared`: another person can edit now, so an
    /// add, a removal or a move is not undoable.
    pub fn execute_within(
        &mut self,
        who: Editor,
        shared: bool,
        workspace: &mut Workspace,
        command: Command,
        key: Option<&str>,
        weight: &mut Weight,
    ) -> Result<bool, CommandError> {
        if self.guests.is_empty() && who.is_none() && !shared {
            return self.host.execute_within(workspace, command, key, weight);
        }
        self.mixed |= who.is_some();
        let change = Change::of(&command, workspace, self);
        let result = self
            .of_mut(who)
            .execute_within(workspace, command, key, weight);
        match &result {
            Ok(true) => {
                self.give_way(who, &change);
                if shared && change.structural {
                    self.of_mut(who).drop_steps(names_a_place);
                }
            }
            Ok(false) => {}
            Err(e) => self.clear_if_partly_changed(e),
        }
        result
    }

    /// As [`History::step_within`], for `who`. A step another person's edit made impossible is
    /// refused and dropped, so it does not stand in the way of the steps before it.
    pub fn step_within(
        &mut self,
        who: Editor,
        workspace: &mut Workspace,
        undo: bool,
        weight: &mut Weight,
    ) -> Result<bool, CommandError> {
        if self.guests.is_empty() && who.is_none() && !self.mixed {
            return self.host.step_within(workspace, undo, weight);
        }
        let Some(step) = self.peek(who, undo).cloned() else {
            return Ok(false);
        };
        let change = Change::of(&step, workspace, self);
        let result = self.of_mut(who).step_within(workspace, undo, weight);
        match &result {
            Ok(true) => self.give_way(who, &change),
            Ok(false) | Err(CommandError::WorkspaceTooLarge { .. }) => {}
            Err(e @ CommandError::RollbackFailed { .. }) => self.clear_if_partly_changed(e),
            Err(_) => self.of_mut(who).drop_next(undo),
        }
        result
    }

    /// The command `who`'s next undo (`undo`) or redo applies.
    pub fn peek(&self, who: Editor, undo: bool) -> Option<&Command> {
        let history = self.of(who);
        if undo {
            history.peek_undo()
        } else {
            history.peek_redo()
        }
    }

    /// Drops the steps of everyone but `who` that `change` leaves stale.
    fn give_way(&mut self, who: Editor, change: &Change) {
        for history in self.others(who) {
            history.drop_steps(|step| change.makes_stale(step));
        }
    }

    /// A workspace partly changed by a failed rollback fits nobody's steps.
    fn clear_if_partly_changed(&mut self, error: &CommandError) {
        if matches!(error, CommandError::RollbackFailed { .. }) {
            self.clear();
        }
    }
}

/// One value a guest and the show computer can both set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Cue(CueId, Discriminant<CueProperty>),
    /// Everything inside the cue's kind.
    Kind(CueId),
    /// Every cue's number: they must differ from each other.
    Numbers,
    List(CueListId, Discriminant<Command>),
}

/// What one edit changed, as other people's steps need to know it.
struct Change {
    slots: HashSet<Slot>,
    /// Cues gone with it, those inside them included.
    removed: HashSet<CueId>,
    /// The edited cues, the groups around them and their lists: a step that removes one of these
    /// would take the edit with it. Worked out only when somebody has such a step.
    cues: BTreeSet<CueId>,
    lists: BTreeSet<CueListId>,
    /// A cue or list was added, removed or moved.
    structural: bool,
}

impl Change {
    /// What `command`, about to be applied to `workspace`, changes.
    fn of(command: &Command, workspace: &Workspace, histories: &Histories) -> Self {
        let mut change = Self {
            slots: HashSet::new(),
            removed: HashSet::new(),
            cues: BTreeSet::new(),
            lists: BTreeSet::new(),
            structural: false,
        };
        let mut gone_lists = BTreeSet::new();
        let mut gone = BTreeSet::new();
        for command in flat(command) {
            each_slot(command, &mut |slot| {
                change.slots.insert(slot);
            });
            change.structural |= is_structural(command);
            match command {
                Command::RemoveCue { id } => {
                    gone.insert(*id);
                }
                Command::RemoveCueList { id } => {
                    gone_lists.insert(*id);
                }
                _ => {}
            }
        }
        if !gone.is_empty() || !gone_lists.is_empty() {
            for list in &workspace.cue_lists {
                let all = gone_lists.contains(&list.id);
                walk(&list.cues, &mut |cue, above| {
                    if all || gone.contains(&cue.id) || above.iter().any(|a| gone.contains(a)) {
                        change.removed.insert(cue.id);
                    }
                });
            }
        }
        let removes = |step: &Command| flat(step).any(is_removal);
        if std::iter::once(&histories.host)
            .chain(histories.guests.values())
            .any(|h| h.any_step(removes))
        {
            change.find_containers(workspace);
        }
        change
    }

    fn find_containers(&mut self, workspace: &Workspace) {
        let mut edited = HashSet::new();
        for slot in &self.slots {
            match slot {
                Slot::Cue(cue, _) | Slot::Kind(cue) => {
                    edited.insert(*cue);
                }
                Slot::List(list, _) => {
                    self.lists.insert(*list);
                }
                Slot::Numbers => {}
            }
        }
        for list in &workspace.cue_lists {
            walk(&list.cues, &mut |cue, above| {
                if edited.contains(&cue.id) {
                    self.cues.insert(cue.id);
                    self.cues.extend(above);
                    self.lists.insert(list.id);
                }
            });
        }
    }

    /// Whether `step`, an undo or redo step of another person, no longer fits after this.
    fn makes_stale(&self, step: &Command) -> bool {
        if self.structural && names_a_place(step) {
            return true;
        }
        flat(step).any(|command| {
            let mut stale = match command {
                Command::RemoveCue { id } => self.cues.contains(id) || self.removed.contains(id),
                Command::RemoveCueList { id } => self.lists.contains(id),
                _ => false,
            };
            each_slot(command, &mut |slot| {
                stale |= self.slots.contains(&slot)
                    || match slot {
                        Slot::Cue(cue, _) | Slot::Kind(cue) => self.removed.contains(&cue),
                        Slot::Numbers => self.structural,
                        Slot::List(..) => false,
                    };
            });
            stale
        })
    }
}

/// The commands of `command`: itself, or those of a transaction.
fn flat(command: &Command) -> impl Iterator<Item = &Command> {
    let (one, many) = match command {
        Command::Transaction { commands } => (None, commands.as_slice()),
        other => (Some(other), &[][..]),
    };
    one.into_iter().chain(many)
}

/// Whether `step` holds a command that names a place in the cue lists.
fn names_a_place(step: &Command) -> bool {
    flat(step).any(is_structural)
}

fn is_removal(command: &Command) -> bool {
    matches!(
        command,
        Command::RemoveCue { .. } | Command::RemoveCueList { .. }
    )
}

/// Adds, removes or moves a cue or a list. Everything about patches, stages and routes is the
/// show computer's alone, so no one else's edit moves those.
fn is_structural(command: &Command) -> bool {
    matches!(
        command,
        Command::AddCue { .. }
            | Command::Paste { .. }
            | Command::PasteClipboard { .. }
            | Command::RemoveCue { .. }
            | Command::MoveCue { .. }
            | Command::ReparentCue { .. }
            | Command::MoveCartCue { .. }
            | Command::SwapCartCues { .. }
            | Command::SetCartGrid { .. }
            | Command::AddCueList { .. }
            | Command::AddCart { .. }
            | Command::RemoveCueList { .. }
            | Command::MoveCueList { .. }
    )
}

/// Calls `f` with each value `command` sets that a guest can set too.
fn each_slot(command: &Command, f: &mut impl FnMut(Slot)) {
    let slot = |id: CueId, property: &CueProperty| {
        let kind = replaced_by_kind(property)
            || matches!(
                property,
                CueProperty::Kind { .. }
                    | CueProperty::KindFields { .. }
                    | CueProperty::EditEffects { .. }
            );
        if kind {
            Slot::Kind(id)
        } else {
            Slot::Cue(id, std::mem::discriminant(property))
        }
    };
    match command {
        Command::SetCueProperty { id, property } => f(slot(*id, property)),
        Command::BatchSet { ids, property } => ids.iter().for_each(|id| f(slot(*id, property))),
        Command::SetCueNumbers { .. } | Command::Renumber { .. } => f(Slot::Numbers),
        Command::RenameCueList { id, .. }
        | Command::SetCueListNumber { id, .. }
        | Command::SetCueListTimecode { id, .. } => {
            f(Slot::List(*id, std::mem::discriminant(command)));
        }
        _ => {}
    }
}

/// Every cue of `cues` with the groups around it, outermost first. Not recursive: a tree of any
/// depth is walked.
fn walk<'a>(cues: &'a [Cue], f: &mut impl FnMut(&'a Cue, &[CueId])) {
    let mut above = Vec::new();
    let mut work = vec![cues.iter()];
    while let Some(level) = work.last_mut() {
        let Some(cue) = level.next() else {
            work.pop();
            above.pop();
            continue;
        };
        f(cue, &above);
        above.push(cue.id);
        work.push(cue.children().iter());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::blank_cue;
    use crate::cue::GroupMode;
    use crate::model::{NetworkPatchId, PatchId, WorkspaceId};
    use crate::{CueKind, Position};
    use uuid::Uuid;

    const GUEST: Editor = Some(GuestId(1));

    struct Show {
        ws: Workspace,
        histories: Histories,
        weight: Weight,
    }

    fn id(n: u128) -> CueId {
        CueId(Uuid::from_u128(n))
    }

    fn list() -> CueListId {
        CueListId(Uuid::from_u128(1))
    }

    fn cue(n: u128, kind: CueKind) -> Cue {
        Cue {
            kind,
            ..blank_cue(id(n))
        }
    }

    fn wait(n: u128) -> Cue {
        cue(n, CueKind::Wait { duration: 1.0 })
    }

    impl Show {
        /// Cues 1 to 3, and group 10 holding cue 11.
        fn new() -> Self {
            let mut ws = Workspace::new_empty(
                WorkspaceId(Uuid::from_u128(1)),
                list(),
                PatchId(Uuid::from_u128(1)),
                NetworkPatchId(Uuid::from_u128(1)),
            );
            let group = CueKind::Group {
                mode: GroupMode::Timeline,
                children: vec![wait(11)],
            };
            ws.cue_lists[0].cues = vec![wait(1), wait(2), wait(3), cue(10, group)];
            let weight = Weight::of(&ws);
            Self {
                ws,
                histories: Histories::default(),
                weight,
            }
        }

        fn edit(&mut self, who: Editor, shared: bool, key: Option<&str>, command: Command) {
            let done = self.histories.execute_within(
                who,
                shared,
                &mut self.ws,
                command,
                key,
                &mut self.weight,
            );
            assert_eq!(done, Ok(true));
        }

        /// An edit while both people can edit.
        fn by(&mut self, who: Editor, command: Command) {
            self.edit(who, true, None, command);
        }

        fn undo(&mut self, who: Editor) -> Result<bool, CommandError> {
            self.histories
                .step_within(who, &mut self.ws, true, &mut self.weight)
        }

        fn redo(&mut self, who: Editor) -> Result<bool, CommandError> {
            self.histories
                .step_within(who, &mut self.ws, false, &mut self.weight)
        }

        fn name(&self, n: u128) -> &str {
            &self.ws.find_cue(id(n)).unwrap().name
        }

        fn steps(&self, who: Editor) -> usize {
            self.histories.of(who).undo_len()
        }
    }

    fn set(n: u128, property: CueProperty) -> Command {
        Command::SetCueProperty {
            id: id(n),
            property,
        }
    }

    fn rename(n: u128, name: &str) -> Command {
        set(n, CueProperty::Name { value: name.into() })
    }

    fn length(n: u128, seconds: f64) -> Command {
        set(n, CueProperty::Duration { value: seconds })
    }

    fn remove(n: u128) -> Command {
        Command::RemoveCue { id: id(n) }
    }

    fn add(n: u128) -> Command {
        Command::AddCue {
            at: Position {
                list: list(),
                parent: None,
                index: 0,
            },
            cue: wait(n),
            auto_number: false,
        }
    }

    #[test]
    fn each_person_undoes_their_own_edits_and_nobody_elses() {
        let mut s = Show::new();
        s.by(None, rename(1, "host"));
        s.by(GUEST, rename(2, "guest"));
        assert_eq!(s.undo(None), Ok(true));
        assert_eq!((s.name(1), s.name(2)), ("", "guest"));
        assert_eq!(
            s.undo(None),
            Ok(false),
            "the guest's edit is not the host's"
        );
        assert_eq!(s.undo(GUEST), Ok(true));
        assert_eq!(s.undo(GUEST), Ok(false));
        assert_eq!((s.redo(GUEST), s.name(2)), (Ok(true), "guest"));
        s.histories.leave(GuestId(1));
        assert_eq!(s.undo(GUEST), Ok(false));
    }

    /// The last edit stays: an undo that would put an older value over it is gone, a redo too,
    /// and the edits of other values are still there to undo.
    #[test]
    fn an_undo_never_takes_back_what_somebody_else_changed_since() {
        let mut s = Show::new();
        s.by(None, rename(1, "a"));
        s.by(None, set(1, CueProperty::Flagged { value: true }));
        s.by(GUEST, rename(1, "b"));
        assert_eq!(s.steps(None), 1);
        assert_eq!(s.undo(None), Ok(true));
        assert_eq!((s.undo(None), s.name(1)), (Ok(false), "b"));

        s.by(GUEST, rename(2, "x"));
        s.undo(GUEST).unwrap();
        s.by(None, rename(2, "y"));
        assert_eq!((s.redo(GUEST), s.name(2)), (Ok(false), "y"));
    }

    /// The undo of a change inside a cue's kind is the whole old kind, so any two changes in
    /// there are changes of one value.
    #[test]
    fn a_change_inside_a_kind_drops_other_peoples_steps_inside_it() {
        let mut s = Show::new();
        let mut fields = serde_json::Map::new();
        fields.insert("duration".into(), 5.0.into());
        s.by(None, set(1, CueProperty::KindFields { value: fields }));
        s.by(None, length(2, 5.0));
        s.by(GUEST, length(1, 7.0));
        assert_eq!(s.steps(None), 1);
        assert_eq!(s.undo(None), Ok(true));
        assert_eq!(s.undo(None), Ok(false));
        let kind = |n| s.ws.find_cue(id(n)).unwrap().kind.clone();
        assert_eq!(kind(1), CueKind::Wait { duration: 7.0 });
        assert_eq!(kind(2), CueKind::Wait { duration: 1.0 });
    }

    #[test]
    fn adding_removing_and_moving_are_undoable_only_while_nobody_else_can_edit() {
        let mut s = Show::new();
        s.edit(None, false, None, rename(1, "a"));
        s.edit(None, false, None, add(20));
        // Somebody joins: the step still fits, and a value edit leaves it alone.
        s.by(GUEST, rename(2, "b"));
        assert_eq!(s.steps(None), 2);
        s.by(None, remove(3));
        assert_eq!(s.steps(None), 1, "neither the removal nor the older add");
        s.by(
            GUEST,
            Command::MoveCue {
                id: id(1),
                index: 0,
            },
        );
        assert_eq!(s.steps(GUEST), 1);
        assert_eq!((s.undo(None), s.name(1)), (Ok(true), ""));
        // Alone again.
        s.histories.leave(GuestId(1));
        s.edit(None, false, None, remove(2));
        assert_eq!(s.undo(None), Ok(true));
        assert_eq!(s.name(2), "b");
    }

    #[test]
    fn a_step_about_a_cue_somebody_removed_is_gone_and_blocks_nothing() {
        let mut s = Show::new();
        s.by(GUEST, rename(1, "kept"));
        s.by(GUEST, rename(11, "in the group"));
        s.by(GUEST, rename(2, "gone"));
        let both = vec![remove(2), remove(10)];
        s.by(None, Command::Transaction { commands: both });
        assert_eq!(s.steps(GUEST), 1);
        assert_eq!((s.undo(GUEST), s.name(1)), (Ok(true), ""));
    }

    /// The undo of an add removes the cue: not once somebody else has worked on what is in it.
    #[test]
    fn an_undone_add_never_takes_somebody_elses_edit_with_it() {
        let mut s = Show::new();
        let mut group = s.ws.cue_lists[0].cues[3].clone();
        group.id = id(30);
        if let CueKind::Group { children, .. } = &mut group.kind {
            children[0].id = id(31);
        }
        let at = Position {
            list: list(),
            parent: None,
            index: 0,
        };
        let paste = Command::Paste {
            at,
            cues: vec![group],
        };
        s.edit(None, false, None, paste);
        s.by(GUEST, rename(31, "mine"));
        assert_eq!(s.undo(None), Ok(false));
        assert_eq!(s.name(31), "mine");
    }

    /// A drag of one person's goes on over another's edit of the same value as a step of its own.
    #[test]
    fn a_gesture_does_not_join_a_step_from_before_somebody_elses_edit() {
        let mut s = Show::new();
        s.by(GUEST, rename(2, "before"));
        s.edit(GUEST, true, Some("drag"), length(1, 2.0));
        s.edit(GUEST, true, Some("drag"), length(1, 3.0));
        assert_eq!(s.steps(GUEST), 2);
        s.by(None, length(1, 9.0));
        s.edit(GUEST, true, Some("drag"), length(1, 4.0));
        assert_eq!(s.steps(GUEST), 2);
        s.undo(GUEST).unwrap();
        let kind = &s.ws.find_cue(id(1)).unwrap().kind;
        assert_eq!(*kind, CueKind::Wait { duration: 9.0 });
        assert_eq!(s.name(2), "before");
        // The other's edit with the same key is no part of it.
        s.edit(None, true, Some("k"), rename(1, "a"));
        s.edit(GUEST, true, Some("k"), rename(3, "b"));
        s.undo(GUEST).unwrap();
        assert_eq!((s.name(1), s.name(3)), ("a", ""));
    }

    /// Whatever made a step impossible, being refused once is enough: it must not stand in front
    /// of the steps under it for good.
    #[test]
    fn a_step_that_is_refused_is_dropped() {
        let mut s = Show::new();
        s.by(GUEST, rename(2, "under"));
        s.by(GUEST, rename(1, "over"));
        s.ws.cue_lists[0].cues.remove(0);
        assert_eq!(s.undo(GUEST), Err(CommandError::CueNotFound(id(1))));
        assert_eq!((s.undo(GUEST), s.name(2)), (Ok(true), ""));
    }
}
