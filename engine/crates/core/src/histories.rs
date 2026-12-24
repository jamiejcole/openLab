// SPDX-License-Identifier: GPL-3.0-or-later

//! The undo histories of a workspace several people edit (NET-06): one [`History`] for the show
//! computer and one for each guest, so an undo takes back the person's own edits only.
//!
//! Nobody's steps are dropped or held up because of what somebody else did. A step is fitted
//! when it is applied: what no longer fits is left out, and the answer says so ([`Stepped`]).
//! - A value somebody else set since stays as they set it. Of a cue's kind each field is such a
//!   value (its levels, its rate), though the step holds the whole old kind.
//! - What is about a cue, list or patch that is gone is left out.
//! - What somebody else uses by now stays: an undone add does not take away a patch or stage
//!   that a cue plays on, or a route a region is sent to.
//! - A cue the step brings back always comes back: without its number if another cue has it now,
//!   at the end of its list or of the first one if its place is gone.
//!
//! While another person can edit, adding, removing and moving are not undoable at all (as QLab 5,
//! manual p. 330), so the places in older steps may be off by then: they are taken as near as
//! they fit. There is one way for everyone, and for a show nobody joined: then every step fits.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::mem::Discriminant;

use crate::changes::Footprint;
use crate::command::{Command, CommandError, CueProperty, Inverse, NumberAssignment, Position};
use crate::command_model::{
    PatchPlace, PatchProperty, WorkspaceSetting, input_patch_user, midi_patch_user,
    network_patch_user, patch_user, stage_cue,
};
use crate::cue::{Cue, CueKind};
use crate::edit_cost::{EditCost, MAX_GUEST_EDIT};
use crate::effects::Medium;
use crate::history::{Entry, History, Step, replaced_by_kind};
use crate::model::{
    CueId, CueListId, InputPatchId, MidiPatchId, NetworkPatchId, PatchId, RouteId, StageId,
    Workspace,
};
use crate::tree::{descendants, walk_mut};
use crate::video::{Region, RegionProperty, Stage, StageProperty};
use crate::weight::Weight;

/// The most one guest's undo and redo steps take together; the oldest go first.
const MAX_GUEST_HISTORY_BYTES: usize = 4 * 1024 * 1024;
const MAX_GUEST_STEPS: usize = 1000;
/// Values remembered as changed before those of cues that are gone are forgotten.
const MIN_REMEMBERED: usize = 4096;

/// A guest's connection to a show, never reused in one engine run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuestId(pub u64);

/// Whose edit: `None` is the show computer's own.
pub type Editor = Option<GuestId>;

/// Who makes an edit, and beside whom.
#[derive(Clone, Copy, Debug, Default)]
pub struct EditBy {
    pub who: Editor,
    /// Another person can edit now, so an add, a removal or a move is not undoable.
    pub shared: bool,
    /// What it costs ([`crate::edit_cost`]); of a guest's edits only.
    pub cost: EditCost,
}

/// What an undo or redo did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stepped {
    /// There was a step; it is done with, whether or not anything of it still fitted.
    pub stepped: bool,
    /// The workspace changed.
    pub changed: bool,
    /// What changed in it.
    pub footprint: Footprint,
    /// Parts left out: somebody else has changed or removed what they are about.
    pub left_out: usize,
    /// Cues that came back without their number, which another cue has.
    pub unnumbered: Vec<CueId>,
    /// Cues that came back in another place, as theirs is gone.
    pub misplaced: Vec<CueId>,
}

#[derive(Clone, Debug, Default)]
pub struct Histories {
    host: History,
    guests: BTreeMap<GuestId, History>,
    /// Counts the edits, to tell which came after a step.
    clock: u64,
    changed: Changed,
    /// A guest has edited, so what a step adds or removes may be in somebody else's use.
    several: bool,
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

    /// A guest is gone, and its steps with it.
    pub fn leave(&mut self, guest: GuestId) {
        self.guests.remove(&guest);
    }

    /// The workspace changed behind the histories' back.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// As [`History::execute_within`], for `by.who`.
    pub fn execute_within(
        &mut self,
        by: EditBy,
        workspace: &mut Workspace,
        command: Command,
        key: Option<&str>,
        weight: &mut Weight,
    ) -> Result<bool, CommandError> {
        let who = by.who;
        self.clock += 1;
        let mut slots = Vec::new();
        flat(&command).for_each(|c| each_slot(c, &mut |slot| slots.push(slot)));
        // A step taken before somebody else's edit of the same value holds the value before
        // theirs: this edit is a step of its own, and holds theirs.
        let changed = &self.changed;
        let limit = who.map(|_| MAX_GUEST_EDIT);
        let history = match who {
            None => &mut self.host,
            Some(guest) => self.guests.entry(guest).or_default(),
        };
        history.close_gesture_if(|top| {
            slots.iter().any(|slot| changed.since(slot, top.at, who))
                || limit.is_some_and(|limit| {
                    !top.cost.plus(by.cost).within(limit) && !holds_all(&top.command, &slots)
                })
        });
        let entry = Entry {
            at: self.clock,
            cost: by.cost,
            record: !(by.shared && flat(&command).any(is_structural)),
        };
        let footprint = command.footprint();
        let result = history.execute_entry(workspace, command, key, (weight, &footprint), entry);
        match &result {
            Ok(true) => {
                self.remember(slots, who, workspace);
                if who.is_some() {
                    self.of_mut(who)
                        .trim(MAX_GUEST_STEPS, MAX_GUEST_HISTORY_BYTES);
                }
            }
            Ok(false) => {}
            // A workspace partly changed by a failed rollback fits nobody's steps.
            Err(CommandError::RollbackFailed { .. }) => self.clear(),
            Err(_) => {}
        }
        result
    }

    /// Notes who set `slots` last. Not before a guest has a step: no step can be older.
    fn remember(&mut self, slots: Vec<Slot>, who: Editor, workspace: &Workspace) {
        if self.guests.is_empty() {
            return;
        }
        self.several = true;
        for slot in slots {
            self.changed.set(slot, who, self.clock);
        }
        self.changed.forget_the_gone(workspace);
    }

    /// The command `who`'s next undo (`undo`) or redo applies, before it is fitted.
    pub fn peek(&self, who: Editor, undo: bool) -> Option<&Command> {
        let history = self.of(who);
        if undo {
            history.peek_undo()
        } else {
            history.peek_redo()
        }
    }

    /// As [`History::step_within`], for `who`. Refused only when the workspace would grow too
    /// large: then nothing changes and the step stays.
    pub fn step_within(
        &mut self,
        who: Editor,
        workspace: &mut Workspace,
        undo: bool,
        weight: &mut Weight,
    ) -> Result<Stepped, CommandError> {
        let Some(step) = self.of_mut(who).take_next(undo) else {
            return Ok(Stepped::default());
        };
        let mut doing = Doing {
            workspace,
            weight,
            inverses: Vec::new(),
            slots: Vec::new(),
            out: Stepped {
                stepped: true,
                ..Stepped::default()
            },
        };
        match self.apply_fitted(&step, who, &mut doing) {
            Ok(()) => {}
            Err(e @ CommandError::RollbackFailed { .. }) => {
                self.clear();
                return Err(e);
            }
            Err(e) => {
                if let Err(e) = doing.take_back(e.clone()) {
                    self.clear();
                    return Err(e);
                }
                self.of_mut(who).put_back(undo, step);
                return Err(e);
            }
        }
        let Doing {
            workspace,
            inverses,
            slots,
            mut out,
            ..
        } = doing;
        out.changed = !inverses.is_empty();
        self.clock += 1;
        if out.changed {
            let mut commands: Vec<Command> = Vec::new();
            for inverse in inverses.into_iter().rev() {
                match inverse {
                    Command::Transaction { commands: all } => commands.extend(all),
                    one => commands.push(one),
                }
            }
            let command = match <[Command; 1]>::try_from(commands) {
                Ok([only]) => only,
                Err(commands) => Command::Transaction { commands },
            };
            let reverse = Step {
                command,
                at: self.clock,
                ..step
            };
            self.of_mut(who).push_reverse(undo, reverse);
            self.remember(slots, who, workspace);
        }
        Ok(out)
    }

    /// Applies what still fits of `step`.
    fn apply_fitted(
        &self,
        step: &Step,
        who: Editor,
        doing: &mut Doing<'_>,
    ) -> Result<(), CommandError> {
        // First without what somebody else has set since, all at once: as cheap as any edit,
        // and nearly always all there is to it.
        let parts = self.parts_left(step, who, doing);
        if parts.is_empty() {
            return Ok(());
        }
        let whole = match <[Command; 1]>::try_from(parts) {
            Ok([only]) => only,
            Err(commands) => Command::Transaction { commands },
        };
        match doing.apply(whole) {
            Ok(()) => return Ok(()),
            Err(
                e @ (CommandError::RollbackFailed { .. } | CommandError::WorkspaceTooLarge { .. }),
            ) => return Err(e),
            Err(_) => {}
        }
        // Something in it has no place any more: part by part, each as it fits by then.
        let parts = self.parts_left(step, who, doing);
        for part in parts {
            let Some(part) = fitted(part, doing) else {
                doing.out.left_out += 1;
                continue;
            };
            // A cue is never lost for want of its place.
            let brings_back = match &part {
                Command::AddCue { cue, .. } => vec![cue.clone()],
                Command::Paste { cues, .. } => cues.clone(),
                _ => Vec::new(),
            };
            match doing.apply(part) {
                Ok(()) => {}
                Err(
                    e @ (CommandError::RollbackFailed { .. }
                    | CommandError::WorkspaceTooLarge { .. }),
                ) => return Err(e),
                Err(_) if brings_back.is_empty() => doing.out.left_out += 1,
                Err(_) => {
                    doing.out.misplaced.extend(brings_back.iter().map(|c| c.id));
                    let at = end_of_first_list(doing.workspace).ok_or(CommandError::Internal)?;
                    doing.apply(Command::Paste {
                        at,
                        cues: brings_back,
                    })?;
                }
            }
        }
        Ok(())
    }

    /// The parts of `step` with what nobody else has set since. Counts what it leaves out, afresh.
    fn parts_left(&self, step: &Step, who: Editor, doing: &mut Doing<'_>) -> Vec<Command> {
        doing.slots.clear();
        doing.out.left_out = 0;
        flat(&step.command)
            .filter_map(|part| self.without_later_values(part, step.at, who, doing))
            .collect()
    }

    /// `part` of a step taken at `at`, without the values somebody but `who` set since; `None`:
    /// nothing is left of it. Counts what it leaves out.
    fn without_later_values(
        &self,
        part: &Command,
        at: u64,
        who: Editor,
        doing: &mut Doing<'_>,
    ) -> Option<Command> {
        let later = |slot: &Slot| self.changed.since(slot, at, who);
        let kept = match part {
            // Nobody else set anything in it, if none of its fields is remembered.
            Command::SetCueProperty {
                id,
                property: CueProperty::Kind { value },
            } if self.changed.has_kind_of(*id) => {
                let workspace: &Workspace = doing.workspace;
                let merged = (workspace.find_cue(*id))
                    .and_then(|now| self.changed.merge_kind(*id, value, &now.kind, at, who));
                let Some((value, fields)) = merged else {
                    doing.out.left_out += 1;
                    return None;
                };
                let slots = (fields.into_iter()).map(|f| Slot::Cue(*id, Value::Kind(Some(f))));
                doing.slots.extend(slots);
                let property = CueProperty::Kind { value };
                return Some(Command::SetCueProperty { id: *id, property });
            }
            Command::BatchSet { ids, property } => {
                let values = values_of(property);
                let mut kept = ids.clone();
                kept.retain(|id| !values.iter().any(|v| later(&Slot::Cue(*id, v.clone()))));
                doing.out.left_out += ids.len() - kept.len();
                (!kept.is_empty()).then(|| Command::BatchSet {
                    ids: kept,
                    property: property.clone(),
                })?
            }
            Command::SetCueNumbers { numbers } => {
                let mut kept = numbers.clone();
                kept.retain(|n| !later(&Slot::Cue(n.id, Value::Number)));
                doing.out.left_out += numbers.len() - kept.len();
                (!kept.is_empty()).then_some(Command::SetCueNumbers { numbers: kept })?
            }
            other if self.several && takes_what_is_used(other, doing.workspace) => {
                doing.out.left_out += 1;
                return None;
            }
            other => {
                let mut set_since = false;
                each_slot(other, &mut |slot| set_since |= later(&slot));
                if set_since {
                    doing.out.left_out += 1;
                    return None;
                }
                other.clone()
            }
        };
        each_slot(&kept, &mut |slot| doing.slots.push(slot));
        Some(kept)
    }
}

/// A step being applied.
struct Doing<'a> {
    workspace: &'a mut Workspace,
    weight: &'a mut Weight,
    /// What takes back what is done so far, oldest first.
    inverses: Vec<Inverse>,
    /// The values it set.
    slots: Vec<Slot>,
    out: Stepped,
}

impl Doing<'_> {
    fn apply(&mut self, command: Command) -> Result<(), CommandError> {
        let footprint = command.footprint();
        let before = Weight::before(self.workspace, &footprint);
        let inverse = self.workspace.apply_restoring(command)?;
        if matches!(&inverse, Command::Transaction { commands } if commands.is_empty()) {
            return Ok(());
        }
        self.inverses.push(inverse);
        self.weight.after(self.workspace, &footprint, &before)?;
        self.out.footprint.extend(footprint);
        Ok(())
    }

    /// Takes back what was done, `why` being the reason.
    fn take_back(self, why: CommandError) -> Result<(), CommandError> {
        for inverse in self.inverses.into_iter().rev() {
            if let Err(rollback) = self.workspace.apply_restoring(inverse) {
                return Err(CommandError::RollbackFailed {
                    index: 0,
                    source: Box::new(why),
                    rollback: Box::new(rollback),
                });
            }
        }
        self.weight.measure(self.workspace);
        Ok(())
    }
}

/// `part` as it fits the workspace now; `None`: what it is about is gone.
fn fitted(part: Command, doing: &mut Doing<'_>) -> Option<Command> {
    let ws: &Workspace = doing.workspace;
    let has = |id: &CueId| ws.find_cue(*id).is_some();
    let list = |id: &CueListId| ws.cue_lists.iter().any(|l| l.id == *id);
    Some(match part {
        Command::AddCue { at, cue, .. } => {
            let (at, mut cues) = returning(at, vec![cue], doing)?;
            Command::AddCue {
                at,
                cue: cues.pop()?,
                auto_number: false,
            }
        }
        Command::Paste { at, cues } => {
            let (at, cues) = returning(at, cues, doing)?;
            Command::Paste { at, cues }
        }
        Command::BatchSet { ids, property } => Command::BatchSet {
            ids: Some(ids.into_iter().filter(has).collect::<Vec<_>>()).filter(|i| !i.is_empty())?,
            property,
        },
        Command::SetCueNumbers { numbers } => {
            let mut numbers: Vec<NumberAssignment> =
                numbers.into_iter().filter(|n| has(&n.id)).collect();
            // A number another cue has now stays there; the cue keeps the one it has, which may
            // in turn be one another of these was to get.
            loop {
                let changing: HashSet<CueId> = numbers.iter().map(|n| n.id).collect();
                let taken: HashSet<&str> = (ws.cues())
                    .filter(|c| !changing.contains(&c.id))
                    .filter_map(|c| c.number.as_deref())
                    .collect();
                let free = |n: &NumberAssignment| {
                    n.number
                        .as_deref()
                        .is_none_or(|number| !taken.contains(number))
                };
                let before = numbers.len();
                numbers.retain(free);
                if numbers.len() == before {
                    break;
                }
            }
            if numbers.is_empty() {
                return None;
            }
            Command::SetCueNumbers { numbers }
        }
        Command::MoveCue { id, index } => {
            let last = siblings(ws, id)?.saturating_sub(1);
            Command::MoveCue {
                id,
                index: index.min(last),
            }
        }
        Command::ReparentCue { id, to } => {
            let inside = |parent: &CueId| {
                (ws.find_cue(id)).is_none_or(|c| descendants(c.children()).any(|d| d.id == *parent))
            };
            if !has(&id) || to.parent.as_ref().is_some_and(inside) {
                return None;
            }
            let (to, _) = near(ws, to)?;
            Command::ReparentCue { id, to }
        }
        Command::AddCueList { index, id, name } if !list(&id) => Command::AddCueList {
            index: index.min(ws.cue_lists.len()),
            id,
            name,
        },
        Command::AddCart {
            index,
            id,
            name,
            grid,
        } if !list(&id) => Command::AddCart {
            index: index.min(ws.cue_lists.len()),
            id,
            name,
            grid,
        },
        Command::AddPatch { index, patch } => Command::AddPatch {
            index: index.min(ws.patches.len()),
            patch,
        },
        Command::AddNetworkPatch { index, patch } => Command::AddNetworkPatch {
            index: index.min(ws.network_patches.len()),
            patch,
        },
        Command::AddMidiPatch { index, patch } => Command::AddMidiPatch {
            index: index.min(ws.midi_patches.len()),
            patch,
        },
        Command::AddInputPatch { index, patch } => Command::AddInputPatch {
            index: index.min(ws.input_patches.len()),
            patch,
        },
        Command::AddStage { index, stage } => Command::AddStage {
            index: index.min(ws.stages.len()),
            stage: Stage {
                regions: (stage.regions.into_iter())
                    .map(|r| with_routes_there(r, ws))
                    .collect(),
                ..stage
            },
        },
        Command::AddRoute {
            index,
            route,
            mut regions,
        } => {
            // Those that are there and were sent nowhere else since.
            regions.retain(|id| {
                let mut all = ws.stages.iter().flat_map(|s| &s.regions);
                all.any(|r| r.id == *id && r.route.is_none())
            });
            Command::AddRoute {
                index: index.min(ws.routes.len()),
                route,
                regions,
            }
        }
        Command::AddRegion {
            stage,
            index,
            region,
        } => {
            let there = ws.stages.iter().find(|s| s.id == stage)?;
            Command::AddRegion {
                stage,
                index: index.min(there.regions.len()),
                region: with_routes_there(region, ws),
            }
        }
        Command::MovePatch { id, index } => Command::MovePatch {
            id,
            index: index.min(ws.patches.len().saturating_sub(1)),
        },
        Command::MoveNetworkPatch { id, index } => Command::MoveNetworkPatch {
            id,
            index: index.min(ws.network_patches.len().saturating_sub(1)),
        },
        Command::MoveMidiPatch { id, index } => Command::MoveMidiPatch {
            id,
            index: index.min(ws.midi_patches.len().saturating_sub(1)),
        },
        Command::MoveInputPatch { id, index } => Command::MoveInputPatch {
            id,
            index: index.min(ws.input_patches.len().saturating_sub(1)),
        },
        Command::MoveStage { id, index } => Command::MoveStage {
            id,
            index: index.min(ws.stages.len().saturating_sub(1)),
        },
        Command::MoveRoute { id, index } => Command::MoveRoute {
            id,
            index: index.min(ws.routes.len().saturating_sub(1)),
        },
        // Tried as it is: refused, it is left out.
        other => other,
    })
}

/// `region`, sent nowhere if its route is gone.
fn with_routes_there(mut region: Region, ws: &Workspace) -> Region {
    region.route = region
        .route
        .filter(|r| ws.routes.iter().any(|x| x.id == *r));
    region
}

/// Whether `part` removes a patch, stage or route the show plays through now. A step may do that
/// where one person edits, as it only goes back; beside others it would cut off what they made.
fn takes_what_is_used(part: &Command, ws: &Workspace) -> bool {
    match part {
        Command::RemovePatch { id, .. } => patch_user(ws, *id).is_some(),
        Command::RemoveNetworkPatch { id, .. } => network_patch_user(ws, *id).is_some(),
        Command::RemoveMidiPatch { id, .. } => midi_patch_user(ws, *id).is_some(),
        Command::RemoveInputPatch { id, .. } => input_patch_user(ws, *id).is_some(),
        Command::RemoveStage { id } => stage_cue(ws, *id).is_some(),
        Command::RemoveRoute { id } => {
            let mut regions = ws.stages.iter().flat_map(|s| &s.regions);
            regions.any(|r| r.route == Some(*id))
        }
        _ => false,
    }
}

/// The cues of an undone removal and the place they go back to: those not back already, their
/// numbers only if they are still free.
fn returning(
    at: Position,
    mut cues: Vec<Cue>,
    doing: &mut Doing<'_>,
) -> Option<(Position, Vec<Cue>)> {
    let ws: &Workspace = doing.workspace;
    let ids: HashSet<CueId> = ws.cues().map(|c| c.id).collect();
    let numbers: HashSet<&str> = ws.cues().filter_map(|c| c.number.as_deref()).collect();
    without(&mut cues, &ids);
    let mut unnumbered = Vec::new();
    walk_mut(&mut cues, &mut |cue| {
        if cue.number.as_deref().is_some_and(|n| numbers.contains(n)) {
            cue.number = None;
            unnumbered.push(cue.id);
        }
    });
    let (at, near) = near(ws, at).or_else(|| Some((end_of_first_list(ws)?, false)))?;
    if !near {
        doing.out.misplaced.extend(cues.iter().map(|c| c.id));
    }
    doing.out.unnumbered.extend(unnumbered);
    (!cues.is_empty()).then_some((at, cues))
}

/// Takes the cues with these ids out of `cues`, at any depth.
fn without(cues: &mut Vec<Cue>, ids: &HashSet<CueId>) {
    cues.retain(|c| !ids.contains(&c.id));
    walk_mut(cues, &mut |cue| {
        if let CueKind::Group { children, .. } = &mut cue.kind {
            children.retain(|c| !ids.contains(&c.id));
        }
    });
}

/// `at`, or the nearest to it there is in its list, and whether that is the same group; `None`:
/// the list is gone.
fn near(ws: &Workspace, at: Position) -> Option<(Position, bool)> {
    let list = ws.cue_lists.iter().find(|l| l.id == at.list)?;
    let group = |parent| {
        descendants(&list.cues)
            .find(|c| c.id == parent)
            .filter(|c| matches!(c.kind, CueKind::Group { .. }))
    };
    Some(match at.parent.map(group) {
        None => {
            let index = at.index.min(list.cues.len());
            (Position { index, ..at }, true)
        }
        Some(Some(group)) => {
            let index = at.index.min(group.children().len());
            (Position { index, ..at }, true)
        }
        Some(None) => {
            let end = Position {
                list: at.list,
                parent: None,
                index: list.cues.len(),
            };
            (end, false)
        }
    })
}

/// The end of the first list that is no cart: there is always one.
fn end_of_first_list(ws: &Workspace) -> Option<Position> {
    let list = ws.cue_lists.iter().find(|l| !l.is_cart())?;
    Some(Position {
        list: list.id,
        parent: None,
        index: list.cues.len(),
    })
}

/// How many cues are beside `id`, itself included.
fn siblings(ws: &Workspace, id: CueId) -> Option<usize> {
    let of = |cues: &[Cue]| cues.iter().any(|c| c.id == id).then_some(cues.len());
    (ws.cue_lists.iter())
        .find_map(|l| of(&l.cues))
        .or_else(|| ws.cues().find_map(|c| of(c.children())))
}

/// One value of a cue that two people can both set.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Property(Discriminant<CueProperty>),
    Number,
    /// A field of its kind, by its name in the show file; `None`: the whole of it.
    Kind(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Cue(CueId, Value),
    List(CueListId, ListValue),
    Setting(SettingItem, SettingValue),
}

/// What a setting is one of: the workspace, a patch, a stage, a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SettingItem {
    Workspace,
    Patch(PatchId),
    Network(NetworkPatchId),
    Midi(MidiPatchId),
    Input(InputPatchId),
    Stage(StageId),
    Route(RouteId),
}

/// One value of the settings that two people can both set: a table (or a value that is no
/// table), and the place in it; no place is the whole table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SettingValue {
    table: u64,
    place: Option<u64>,
}

impl SettingValue {
    fn whole(table: impl Hash) -> Self {
        Self {
            table: hashed(table),
            place: None,
        }
    }

    fn at(table: impl Hash, place: impl Hash) -> Self {
        Self {
            place: Some(hashed(place)),
            ..Self::whole(table)
        }
    }
}

fn hashed(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// One value of a cue list or cart that two people can both set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListValue {
    /// What a command of its own sets: the name, the number, the timecode.
    Command(Discriminant<Command>),
    /// One of its own settings.
    Setting(Discriminant<CueProperty>),
}

/// Who set a value last, and when.
#[derive(Clone, Copy, Debug)]
struct Last {
    by: Editor,
    at: u64,
    /// When anyone but `by` set it last.
    others: Option<u64>,
}

impl Last {
    fn next(previous: Option<Self>, by: Editor, at: u64) -> Self {
        let others = previous.and_then(|p| if p.by == by { p.others } else { Some(p.at) });
        Self { by, at, others }
    }

    /// Whether somebody but `who` set it after `at`.
    fn since(&self, at: u64, who: Editor) -> bool {
        let theirs = if self.by == who {
            self.others
        } else {
            Some(self.at)
        };
        theirs.is_some_and(|theirs| theirs > at)
    }
}

/// Who changed what last, of the values people have set beside each other.
#[derive(Clone, Debug, Default)]
struct Changed {
    cues: HashMap<CueId, Vec<(Value, Last)>>,
    lists: HashMap<CueListId, Vec<(ListValue, Last)>>,
    /// By item and table, then by place.
    settings: HashMap<(SettingItem, u64), HashMap<Option<u64>, Last>>,
    settings_swept: usize,
    /// Cues remembered when those gone were last forgotten.
    swept: usize,
}

impl Changed {
    fn set(&mut self, slot: Slot, by: Editor, at: u64) {
        fn note<T: PartialEq>(values: &mut Vec<(T, Last)>, value: T, by: Editor, at: u64) {
            match values.iter_mut().find(|(v, _)| *v == value) {
                Some((_, last)) => *last = Last::next(Some(*last), by, at),
                None => values.push((value, Last::next(None, by, at))),
            }
        }
        match slot {
            Slot::Cue(cue, value) => note(self.cues.entry(cue).or_default(), value, by, at),
            Slot::List(list, value) => note(self.lists.entry(list).or_default(), value, by, at),
            Slot::Setting(item, value) => {
                let places = self.settings.entry((item, value.table)).or_default();
                let last = places.get(&value.place).copied();
                places.insert(value.place, Last::next(last, by, at));
            }
        }
    }

    /// Whether somebody but `who` set `slot` after `at`.
    fn since(&self, slot: &Slot, at: u64, who: Editor) -> bool {
        match slot {
            Slot::Cue(cue, value) => self.cues.get(cue).is_some_and(|values| {
                values
                    .iter()
                    .any(|(v, last)| overlap(v, value) && last.since(at, who))
            }),
            Slot::List(list, value) => (self.lists.get(list))
                .is_some_and(|values| values.iter().any(|(v, l)| v == value && l.since(at, who))),
            Slot::Setting(item, value) => {
                (self.settings.get(&(*item, value.table))).is_some_and(|places| match value.place {
                    None => places.values().any(|l| l.since(at, who)),
                    place => [None, place]
                        .iter()
                        .any(|p| places.get(p).is_some_and(|l| l.since(at, who))),
                })
            }
        }
    }

    /// Whether anybody set anything in the kind of `cue`.
    fn has_kind_of(&self, cue: CueId) -> bool {
        (self.cues.get(&cue)).is_some_and(|v| v.iter().any(|(v, _)| matches!(v, Value::Kind(_))))
    }

    /// The kind `old` with each field somebody but `who` set after `at` as it is in `now`, and
    /// the names of the fields that differ from `now`. `None`: nothing of it is left to put back.
    fn merge_kind(
        &self,
        cue: CueId,
        old: &CueKind,
        now: &CueKind,
        at: u64,
        who: Editor,
    ) -> Option<(CueKind, Vec<String>)> {
        let mut theirs = Vec::new();
        for (value, last) in self.cues.get(&cue).into_iter().flatten() {
            if let Value::Kind(field) = value
                && last.since(at, who)
            {
                theirs.push(field.as_deref()?);
            }
        }
        let (Ok(serde_json::Value::Object(mut old)), Ok(serde_json::Value::Object(now))) =
            (serde_json::to_value(old), serde_json::to_value(now))
        else {
            return None;
        };
        if !theirs.is_empty() && old.get("type") != now.get("type") {
            return None;
        }
        for field in theirs {
            match now.get(field) {
                Some(value) => old.insert(field.to_owned(), value.clone()),
                None => old.remove(field),
            };
        }
        let differ: Vec<String> = (old.keys().chain(now.keys()))
            .filter(|field| old.get(*field) != now.get(*field))
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if differ.is_empty() {
            return None;
        }
        let kind = serde_json::from_value(serde_json::Value::Object(old)).ok()?;
        Some((kind, differ))
    }

    /// Forgets the cues that are gone, now and then, so what is kept is bounded by the show.
    fn forget_the_gone(&mut self, workspace: &Workspace) {
        if self.settings.len() > self.settings_swept.saturating_mul(2).max(MIN_REMEMBERED) {
            let ws = workspace;
            self.settings.retain(|(item, _), _| match item {
                SettingItem::Workspace => true,
                SettingItem::Patch(id) => ws.patches.iter().any(|p| p.id == *id),
                SettingItem::Network(id) => ws.network_patches.iter().any(|p| p.id == *id),
                SettingItem::Midi(id) => ws.midi_patches.iter().any(|p| p.id == *id),
                SettingItem::Input(id) => ws.input_patches.iter().any(|p| p.id == *id),
                SettingItem::Stage(id) => ws.stages.iter().any(|s| s.id == *id),
                SettingItem::Route(id) => ws.routes.iter().any(|r| r.id == *id),
            });
            self.settings_swept = self.settings.len();
        }
        if self.cues.len() <= self.swept.saturating_mul(2).max(MIN_REMEMBERED) {
            return;
        }
        let there: HashSet<CueId> = workspace.cues().map(|c| c.id).collect();
        self.cues.retain(|cue, _| there.contains(cue));
        self.lists
            .retain(|list, _| workspace.cue_lists.iter().any(|l| l.id == *list));
        self.swept = self.cues.len();
    }
}

/// Whether setting one is setting the other, or part of it.
fn overlap(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Kind(a), Value::Kind(b)) => a.is_none() || b.is_none() || a == b,
        (a, b) => a == b,
    }
}

/// Whether a step whose command is `step` holds each of `slots` already, so an edit of them that
/// joins it adds nothing to it.
fn holds_all(step: &Command, slots: &[Slot]) -> bool {
    let mut held = Vec::new();
    flat(step).for_each(|c| each_slot(c, &mut |slot| held.push(slot)));
    let same = |a: &Slot, b: &Slot| match (a, b) {
        (Slot::Cue(a, x), Slot::Cue(b, y)) => a == b && overlap(x, y),
        // The whole table holds each place in it.
        (Slot::Setting(a, x), Slot::Setting(b, y)) => {
            a == b && x.table == y.table && (x.place.is_none() || x.place == y.place)
        }
        (a, b) => a == b,
    };
    slots.iter().all(|slot| held.iter().any(|h| same(h, slot)))
}

/// The commands of `command`: itself, or those of a transaction.
fn flat(command: &Command) -> impl Iterator<Item = &Command> {
    let (one, many) = match command {
        Command::Transaction { commands } => (None, commands.as_slice()),
        other => (Some(other), &[][..]),
    };
    one.into_iter().chain(many)
}

/// Adds, removes or moves a cue or a list. Settings keep their undo beside others (as in QLab 5):
/// an add or removal of a patch, stage, route or region is fitted as it is undone.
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

/// The values setting `property` sets.
fn values_of(property: &CueProperty) -> Vec<Value> {
    if let CueProperty::KindFields { value } = property {
        return (value.keys().cloned())
            .map(|f| Value::Kind(Some(f)))
            .collect();
    }
    if !replaced_by_kind(property)
        && !matches!(
            property,
            CueProperty::Kind { .. } | CueProperty::EditEffects { .. }
        )
    {
        return vec![Value::Property(std::mem::discriminant(property))];
    }
    vec![Value::Kind(field_of(property).map(str::to_owned))]
}

/// The one field of the cue's kind that `property` sets; `None`: more than one, or not told here.
fn field_of(property: &CueProperty) -> Option<&'static str> {
    match property {
        CueProperty::Target { .. } => Some("target"),
        CueProperty::GroupMode { .. } => Some("mode"),
        CueProperty::Media { .. } => Some("media"),
        CueProperty::Stage { .. } => Some("stage"),
        CueProperty::Destination { .. } => Some("destination"),
        CueProperty::Address { .. } => Some("address"),
        CueProperty::Args { .. } => Some("args"),
        // On a Wait cue the post-wait is its duration.
        CueProperty::Duration { .. } | CueProperty::PostWait { .. } => Some("duration"),
        CueProperty::Effects { list, .. } | CueProperty::EditEffects { list, .. } => {
            Some(match list {
                Medium::Sound => "effects",
                Medium::Picture => "picture_effects",
            })
        }
        CueProperty::BlendMode { .. } => Some("blend_mode"),
        _ => None,
    }
}

/// Calls `f` with each value `command` sets that a guest can set too.
fn each_slot(command: &Command, f: &mut impl FnMut(Slot)) {
    let mut property = |id: CueId, property: &CueProperty| {
        for value in values_of(property) {
            f(Slot::Cue(id, value));
        }
    };
    match command {
        Command::SetCueProperty { id, property: p } => property(*id, p),
        Command::BatchSet { ids, property: p } => ids.iter().for_each(|id| property(*id, p)),
        Command::Renumber { ids, .. } => {
            ids.iter().for_each(|id| f(Slot::Cue(*id, Value::Number)));
        }
        Command::SetCueNumbers { numbers } => {
            (numbers.iter()).for_each(|n| f(Slot::Cue(n.id, Value::Number)));
        }
        Command::RenameCueList { id, .. }
        | Command::SetCueListNumber { id, .. }
        | Command::SetCueListTimecode { id, .. } => {
            f(Slot::List(
                *id,
                ListValue::Command(std::mem::discriminant(command)),
            ));
        }
        Command::SetCueListProperty { id, property } => {
            f(Slot::List(
                *id,
                ListValue::Setting(std::mem::discriminant(property)),
            ));
        }
        _ => {
            each_setting(command, &mut |item, value| f(Slot::Setting(item, value)));
        }
    }
}

/// [`each_slot`] of the workspace's settings, patches, stages and routes.
fn each_setting(command: &Command, f: &mut impl FnMut(SettingItem, SettingValue)) {
    use SettingValue as V;
    match command {
        Command::RenameWorkspace { .. } => f(SettingItem::Workspace, V::whole("name")),
        Command::SetCueTemplate { kind, .. } | Command::SetCueTemplateProperty { kind, .. } => {
            f(SettingItem::Workspace, V::at("templates", kind));
        }
        Command::SetWorkspaceSetting { setting } => {
            let value = match setting {
                WorkspaceSetting::Hotkey { key, .. } => V::at("hotkeys", *key as u8),
                WorkspaceSetting::Hotkeys { .. } => V::whole("hotkeys"),
                WorkspaceSetting::OscControl { action, .. } => V::at("osc_controls", action),
                WorkspaceSetting::Audition { row } => V::at("audition", row.name()),
                other => V::whole(std::mem::discriminant(other)),
            };
            f(SettingItem::Workspace, value);
        }
        Command::SetPatchProperty { id, property } => {
            let kind = std::mem::discriminant(property);
            let at_place = |at: &PatchPlace| match at {
                PatchPlace::Output { output } => {
                    V::at("outputs", (kind_of_chain(property), output))
                }
                PatchPlace::DeviceOutput { device_output } => {
                    V::at("device_outputs", (kind_of_chain(property), device_output))
                }
            };
            let value = match property {
                PatchProperty::Name { .. } | PatchProperty::MasterDb { .. } => V::whole(kind),
                PatchProperty::OutputLevel { output, .. } => V::at("outputs", ("level", output)),
                PatchProperty::OutputMute { output, .. } => V::at("outputs", ("mute", output)),
                PatchProperty::OutputPolarity { output, .. } => {
                    V::at("outputs", ("polarity", output))
                }
                PatchProperty::OutputName { output, .. } => V::at("outputs", ("name", output)),
                PatchProperty::ChannelCount { .. } | PatchProperty::Outputs { .. } => {
                    V::whole("outputs")
                }
                PatchProperty::Crosspoint {
                    output,
                    device_output,
                    ..
                } => V::at("crosspoints", (output, device_output)),
                PatchProperty::Crosspoints { .. } => V::whole("crosspoints"),
                PatchProperty::DeviceOutputLevel { device_output, .. } => {
                    V::at("device_outputs", ("level", device_output))
                }
                PatchProperty::DeviceOutputMute { device_output, .. } => {
                    V::at("device_outputs", ("mute", device_output))
                }
                PatchProperty::DeviceOutputSolo { device_output, .. } => {
                    V::at("device_outputs", ("solo", device_output))
                }
                PatchProperty::DeviceOutputs { .. } => V::whole("device_outputs"),
                PatchProperty::Effects { at, .. }
                | PatchProperty::EditEffects { at, .. }
                | PatchProperty::Channels { at, .. } => at_place(at),
            };
            f(SettingItem::Patch(*id), value);
        }
        Command::SetNetworkPatchProperty { id, property } => {
            let value = V::whole(std::mem::discriminant(property));
            f(SettingItem::Network(*id), value);
        }
        Command::SetMidiPatchProperty { id, property } => {
            let value = V::whole(std::mem::discriminant(property));
            f(SettingItem::Midi(*id), value);
        }
        Command::SetInputPatchProperty { id, property } => {
            let value = V::whole(std::mem::discriminant(property));
            f(SettingItem::Input(*id), value);
        }
        Command::SetStageProperty { id, property } => {
            let kind = std::mem::discriminant(property);
            f(SettingItem::Stage(*id), V::whole(kind));
            // A new size scales the regions, and its undo puts them all back.
            if matches!(property, StageProperty::Size { .. }) {
                f(SettingItem::Stage(*id), V::whole("regions"));
            }
        }
        Command::SetRouteProperty { id, property } => {
            let value = V::whole(std::mem::discriminant(property));
            f(SettingItem::Route(*id), value);
        }
        Command::SetRegionProperty {
            stage,
            id,
            property,
        } => {
            let mut at = |what: &str| f(SettingItem::Stage(*stage), V::at("regions", (id, what)));
            match property {
                // Its undo puts the blends back too.
                RegionProperty::Bounds { .. } => {
                    at("bounds");
                    at("blend");
                }
                RegionProperty::Route { .. } => at("route"),
                RegionProperty::Blend { .. } => at("blend"),
                RegionProperty::Warp { .. } | RegionProperty::MeshSplits { .. } => at("warp"),
            }
        }
        _ => {}
    }
}

/// Whether `property` is an output's effects or how many channels go through them.
fn kind_of_chain(property: &PatchProperty) -> &'static str {
    match property {
        PatchProperty::Channels { .. } => "channels",
        _ => "effects",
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
            let limit = EditCost {
                work: usize::MAX,
                bytes: usize::MAX,
            };
            let by = EditBy {
                who,
                shared,
                cost: crate::edit_cost::edit_cost(&command, &self.ws, limit),
            };
            let done =
                (self.histories).execute_within(by, &mut self.ws, command, key, &mut self.weight);
            assert_eq!(done, Ok(true));
        }

        /// An edit while both people can edit.
        fn by(&mut self, who: Editor, command: Command) {
            self.edit(who, true, None, command);
        }

        fn undo(&mut self, who: Editor) -> Stepped {
            (self.histories)
                .step_within(who, &mut self.ws, true, &mut self.weight)
                .unwrap()
        }

        fn redo(&mut self, who: Editor) -> Stepped {
            (self.histories)
                .step_within(who, &mut self.ws, false, &mut self.weight)
                .unwrap()
        }

        fn cue(&self, n: u128) -> &Cue {
            self.ws.find_cue(id(n)).unwrap()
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
        assert!(s.undo(None).changed);
        assert_eq!((s.name(1), s.name(2)), ("", "guest"));
        assert!(!s.undo(None).stepped, "the guest's edit is not the host's");
        assert!(s.undo(GUEST).changed);
        assert!(!s.undo(GUEST).stepped);
        s.redo(GUEST);
        assert_eq!(s.name(2), "guest");
        s.histories.leave(GuestId(1));
        assert!(!s.undo(GUEST).stepped);
    }

    fn setting(setting: WorkspaceSetting) -> Command {
        Command::SetWorkspaceSetting { setting }
    }

    fn new_patch(n: u128) -> crate::model::OutputPatch {
        crate::model::OutputPatch {
            id: PatchId(Uuid::from_u128(n)),
            ..Show::new().ws.patches[0].clone()
        }
    }

    /// Settings are undone by whoever set them, and one somebody else set since stays theirs:
    /// told apart down to a key, a patch's output and a part of a region.
    #[test]
    fn an_undo_leaves_a_setting_somebody_else_changed_since() {
        let mut s = Show::new();
        let panic = |value| setting(WorkspaceSetting::PanicDuration { value });
        let gap = |value| setting(WorkspaceSetting::MinGoInterval { value });
        s.by(GUEST, panic(3.0));
        s.by(None, gap(1.5));
        s.by(GUEST, gap(2.5));
        s.by(None, panic(4.0));
        let undone = s.undo(GUEST);
        assert_eq!((undone.changed, undone.left_out), (true, 0));
        assert_eq!(s.ws.settings.min_go_interval, 1.5);
        let undone = s.undo(GUEST);
        assert_eq!((undone.changed, undone.left_out), (false, 1));
        assert_eq!(s.ws.settings.panic_duration, 4.0);

        let patch = s.ws.patches[0].id;
        let of = |property| Command::SetPatchProperty {
            id: patch,
            property,
        };
        let level = |output, value| of(PatchProperty::OutputLevel { output, value });
        s.by(GUEST, level(0, -6.0));
        s.by(None, level(1, -9.0));
        assert!(s.undo(GUEST).changed, "another output's level");
        assert_eq!(s.ws.patches[0].outputs[0].level_db, 0.0);
        s.by(GUEST, of(PatchProperty::ChannelCount { value: 4 }));
        s.by(None, level(1, -12.0));
        assert_eq!(s.undo(GUEST).left_out, 1, "it would put all outputs back");
        assert_eq!(s.ws.patches[0].outputs[1].level_db, -12.0);
        s.by(GUEST, level(1, -3.0));
        s.by(None, of(PatchProperty::ChannelCount { value: 3 }));
        assert_eq!(s.undo(GUEST).left_out, 1);
    }

    /// An undone add takes nothing away that is in use by then, whoever undoes it, and an undone
    /// removal comes back at the nearest place there is.
    #[test]
    fn an_undo_removes_no_patch_that_somebody_uses_by_now() {
        for (adds, uses) in [(GUEST, None), (None, GUEST)] {
            let mut s = Show::new();
            let network = NetworkPatchId(Uuid::from_u128(7));
            let mut patch = s.ws.network_patches[0].clone();
            patch.id = network;
            s.by(adds, Command::AddNetworkPatch { index: 1, patch });
            let value = CueKind::Network {
                destination: network,
                address: "/go".into(),
                args: Vec::new(),
                send: Box::default(),
            };
            s.by(uses, set(1, CueProperty::Kind { value }));
            if adds.is_none() {
                assert_eq!(s.histories.of(None).undo_len(), 1);
            }
            assert_eq!(s.undo(adds).left_out, 1);
            assert_eq!(s.ws.network_patches.len(), 2);
        }
        let mut s = Show::new();
        for n in [2, 3] {
            let (index, patch) = (s.ws.patches.len(), new_patch(n));
            s.by(None, Command::AddPatch { index, patch });
        }
        let gone = |n| Command::RemovePatch {
            id: PatchId(Uuid::from_u128(n)),
            even_if_used: false,
        };
        s.by(GUEST, gone(3));
        s.by(None, gone(2));
        assert!(s.undo(GUEST).changed);
        assert_eq!(s.ws.patches[1].id, PatchId(Uuid::from_u128(3)));
    }

    /// Settings go to everybody whole, so a long one counts, and a new limit counts the levels it
    /// brings down.
    #[test]
    fn an_edit_of_settings_costs_what_it_sends_and_changes() {
        let mut s = Show::new();
        let cost = |s: &Show, c: &Command| crate::edit_cost::edit_cost(c, &s.ws, MAX_GUEST_EDIT);
        let within = |s: &Show, c: &Command| cost(s, c).within(MAX_GUEST_EDIT);
        let max = setting(WorkspaceSetting::OutputMaxDb { value: -20.0 });
        assert!(within(&s, &max));
        let mut loud: Cue = blank_cue(id(1));
        let snapshot = include_str!("../../../fixtures/protocol/server/snapshot.json");
        match crate::protocol::decode_server(snapshot).unwrap() {
            crate::protocol::ServerMessage::Snapshot { snapshot } => {
                loud.kind = snapshot.workspace.cue_lists[0].cues[0].kind.clone();
            }
            other => panic!("{other:?}"),
        }
        s.ws.cue_lists[0].cues = (1000..1400)
            .map(|n| Cue {
                id: id(n),
                ..loud.clone()
            })
            .collect();
        assert!(!within(&s, &max));
        let mut template = wait(5);
        template.notes = "x".repeat(MAX_GUEST_EDIT.bytes);
        s.ws.settings.cue_templates.insert("wait".into(), template);
        let small = setting(WorkspaceSetting::PanicDuration { value: 1.0 });
        assert!(!within(&s, &small));
    }

    /// The last edit stays: an undo, or a redo, leaves what somebody else set since, does the
    /// rest, and says so.
    #[test]
    fn an_undo_leaves_what_somebody_else_changed_since() {
        let mut s = Show::new();
        let both = vec![rename(1, "a"), rename(3, "c")];
        s.by(None, Command::Transaction { commands: both });
        s.by(None, set(1, CueProperty::Flagged { value: true }));
        s.by(GUEST, rename(1, "b"));
        let out = s.undo(None);
        assert!(out.changed && out.left_out == 0 && !s.cue(1).flagged);
        let out = s.undo(None);
        assert!(out.changed && out.left_out == 1);
        assert_eq!((s.name(1), s.name(3)), ("b", ""));

        s.by(GUEST, rename(2, "x"));
        s.undo(GUEST);
        s.by(None, rename(2, "y"));
        let out = s.redo(GUEST);
        assert!(out.stepped && !out.changed && out.left_out == 1);
        assert_eq!(s.name(2), "y");
    }

    /// The step of a change inside a cue's kind holds the whole old kind; it puts back the
    /// fields the person changed, and none that somebody else did.
    #[test]
    fn an_undo_inside_a_kind_leaves_other_peoples_fields() {
        let mut s = Show::new();
        let kind = |address: &str| CueKind::Network {
            destination: NetworkPatchId(Uuid::from_u128(1)),
            address: address.into(),
            args: Vec::new(),
            send: Box::default(),
        };
        s.ws.cue_lists[0].cues[0].kind = kind("/old");
        let args = |n| CueProperty::Args {
            value: vec![crate::OscArg::Int { value: n }],
        };
        s.by(GUEST, rename(2, "a guest is here"));
        let mut fields = serde_json::Map::new();
        fields.insert("address".into(), "/host".into());
        s.by(None, set(1, CueProperty::KindFields { value: fields }));
        s.by(GUEST, set(1, args(5)));
        assert!(s.undo(None).changed);
        let CueKind::Network { address, args, .. } = &s.cue(1).kind else {
            panic!("another kind");
        };
        assert_eq!((address.as_str(), args.len()), ("/old", 1));
        assert!(s.undo(GUEST).changed);
        assert_eq!(s.cue(1).kind, kind("/old"));
    }

    /// Each setting of a list is a value by itself: what one person set there since is left
    /// alone by another's undo, which takes back the rest.
    #[test]
    fn an_undo_leaves_the_settings_of_a_list_others_changed_since() {
        let set = |property| Command::SetCueListProperty {
            id: list(),
            property,
        };
        let armed = |value| set(CueProperty::Armed { value });
        let mut s = Show::new();
        s.by(GUEST, armed(false));
        s.by(None, set(CueProperty::Flagged { value: true }));
        assert!(s.undo(GUEST).changed, "another setting");
        assert!(s.ws.cue_lists[0].settings.armed && s.ws.cue_lists[0].settings.flagged);
        s.redo(GUEST);
        s.by(None, armed(true));
        let out = s.undo(GUEST);
        assert!(out.stepped && !out.changed && out.left_out == 1);
        s.undo(None);
        assert!(!s.ws.cue_lists[0].settings.armed, "as the guest had set it");
    }

    /// The effects of a cue's sound, those of its picture and its blend mode are values by
    /// themselves too.
    #[test]
    fn an_undo_tells_a_cues_sound_effects_from_its_pictures() {
        use crate::{BlendMode, Effect, EffectId, EffectKind};
        let mut s = Show::new();
        s.ws.cue_lists[0].cues[0].kind =
            serde_json::from_value(serde_json::json!({ "type": "video", "media": null })).unwrap();
        let add = |list, kind| {
            let effect = Effect::new(EffectId(Uuid::from_u128(9)), kind);
            let edit = crate::EffectEdit::Add { index: 0, effect };
            set(1, CueProperty::EditEffects { list, edit })
        };
        let held = |s: &Show, list| s.cue(1).kind.own_effects(list).unwrap().len();
        s.by(GUEST, add(Medium::Picture, EffectKind::Invert));
        s.by(None, add(Medium::Sound, EffectKind::Delay));
        let value = BlendMode::Multiply;
        s.by(None, set(1, CueProperty::BlendMode { value }));
        assert!(s.undo(GUEST).changed);
        assert_eq!((held(&s, Medium::Sound), held(&s, Medium::Picture)), (1, 0));
        assert!(s.undo(None).changed && s.undo(None).changed);
        assert_eq!(held(&s, Medium::Sound), 0);
        // Both at one list: the last stays.
        s.by(GUEST, add(Medium::Sound, EffectKind::Delay));
        let (list, value) = (Medium::Sound, Default::default());
        s.by(None, set(1, CueProperty::Effects { list, value }));
        assert_eq!(s.undo(GUEST).left_out, 1);
    }

    #[test]
    fn adding_removing_and_moving_are_undoable_only_while_nobody_else_can_edit() {
        let mut s = Show::new();
        s.edit(None, false, None, rename(1, "a"));
        s.by(GUEST, rename(2, "b"));
        s.by(None, remove(3));
        s.by(
            GUEST,
            Command::MoveCue {
                id: id(1),
                index: 1,
            },
        );
        assert_eq!((s.steps(None), s.steps(GUEST)), (1, 1));
        s.undo(None);
        assert_eq!(s.name(1), "");
        // Alone again.
        s.histories.leave(GuestId(1));
        s.edit(None, false, None, remove(2));
        assert!(s.undo(None).changed);
        assert_eq!(s.name(2), "b");
    }

    /// The show computer is never stuck: a step about a cue it removed itself, which had no step
    /// as somebody else could edit, is done with, and the ones before it can be reached.
    #[test]
    fn a_step_about_a_cue_that_is_gone_holds_nothing_up() {
        let mut s = Show::new();
        s.by(None, rename(1, "under"));
        s.by(None, rename(2, "gone"));
        s.by(None, remove(2));
        let out = s.undo(None);
        assert!(out.stepped && !out.changed && out.left_out == 1);
        assert!(s.undo(None).changed);
        assert_eq!(s.name(1), "");
    }

    /// A cue that was deleted always comes back: without the number another cue took meanwhile,
    /// and at the end of the first list if what it was in is gone.
    #[test]
    fn an_undone_removal_always_brings_the_cue_back() {
        let mut s = Show::new();
        let number = |n, number: &str| Command::SetCueNumbers {
            numbers: vec![NumberAssignment {
                id: id(n),
                number: Some(number.into()),
            }],
        };
        s.edit(None, false, None, number(2, "7"));
        s.edit(None, false, None, rename(11, "in the group"));
        s.edit(None, false, None, remove(11));
        s.edit(None, false, None, remove(2));
        s.by(GUEST, number(1, "7"));
        s.by(GUEST, remove(10));
        let out = s.undo(None);
        assert_eq!((out.changed, out.unnumbered), (true, vec![id(2)]));
        assert_eq!(s.cue(2).number, None);
        assert_eq!(s.cue(1).number.as_deref(), Some("7"));
        let out = s.undo(None);
        assert_eq!((out.changed, out.misplaced), (true, vec![id(11)]));
        assert_eq!(s.ws.cue_lists[0].cues.last().unwrap().id, id(11));
        // What is under them is reached, and a redo takes them away again.
        assert!(s.undo(None).changed);
        assert_eq!(s.name(11), "");
        let out = s.undo(None);
        assert!(out.stepped && s.cue(1).number.is_some());
        s.redo(None);
        s.redo(None);
        assert!(s.ws.find_cue(id(11)).is_none());
    }

    /// Whatever somebody else did inside it, the undo of an add takes the cue away, and its redo
    /// brings it back with that.
    #[test]
    fn an_add_is_undone_whatever_was_done_to_the_cue_since() {
        let mut s = Show::new();
        s.edit(None, false, None, rename(1, "earlier"));
        s.edit(None, false, None, add(20));
        s.by(GUEST, set(20, CueProperty::Flagged { value: true }));
        assert!(s.undo(None).changed);
        assert!(s.ws.find_cue(id(20)).is_none());
        assert_eq!(s.name(1), "earlier");
        s.redo(None);
        assert!(s.cue(20).flagged);
    }

    /// A drag of one person's goes on over another's edit of the same value as a step of its own.
    #[test]
    fn a_gesture_does_not_join_a_step_from_before_somebody_elses_edit() {
        let mut s = Show::new();
        s.by(GUEST, rename(2, "before"));
        s.edit(GUEST, true, Some("drag"), length(1, 2.0));
        s.by(None, rename(3, "another cue"));
        s.edit(GUEST, true, Some("drag"), length(1, 3.0));
        assert_eq!(s.steps(GUEST), 2);
        s.by(None, length(1, 9.0));
        s.edit(GUEST, true, Some("drag"), length(1, 4.0));
        assert_eq!(s.steps(GUEST), 3);
        s.undo(GUEST);
        assert_eq!(s.cue(1).kind, CueKind::Wait { duration: 9.0 });
        s.undo(GUEST);
        assert_eq!(s.cue(1).kind, CueKind::Wait { duration: 9.0 });
        assert_eq!(s.name(2), "before");
    }

    /// A guest's steps are bounded, in number, together and each: a gesture over ever more cues
    /// is not one step without end, while one that only moves on is.
    #[test]
    fn a_guests_history_and_each_step_of_it_are_bounded() {
        let mut s = Show::new();
        let notes = |n: u128, i: usize| {
            let value = char::from(b'a' + (i % 26) as u8).to_string().repeat(60_000);
            let runs = Vec::new();
            set(n, CueProperty::Notes { value, runs })
        };
        for i in 0..90 {
            s.by(GUEST, notes(1 + i as u128 % 3, i));
        }
        let kept = s.steps(GUEST);
        assert!((60..75).contains(&kept), "{kept}");
        s.histories.leave(GuestId(1));
        for i in 0..50 {
            s.edit(GUEST, true, Some("drag"), length(1, 2.0 + f64::from(i)));
        }
        assert_eq!(s.steps(GUEST), 1);
        // Every cue's old text is held once, however long the gesture goes on.
        for i in 0..9 {
            s.edit(GUEST, true, Some("notes"), notes(1 + i as u128 % 3, i));
        }
        assert_eq!(s.steps(GUEST), 2);
        for n in 1..=3 {
            s.by(
                GUEST,
                set(
                    n,
                    CueProperty::Notes {
                        value: String::new(),
                        runs: Vec::new(),
                    },
                ),
            );
        }
        for i in 0..1100 {
            s.by(GUEST, rename(2, &i.to_string()));
        }
        assert_eq!(s.steps(GUEST), MAX_GUEST_STEPS);
    }

    /// Every property of a cue's kind says which one field it sets, or that it may be any.
    #[test]
    fn each_property_of_a_kind_sets_the_field_it_says() {
        let kinds = [
            serde_json::json!({"type": "wait", "duration": 1.0}),
            serde_json::json!({"type": "start", "target": null}),
        ];
        let network = CueKind::Network {
            destination: NetworkPatchId(Uuid::from_u128(1)),
            address: "/a".into(),
            args: Vec::new(),
            send: Box::default(),
        };
        let kinds = (kinds
            .into_iter()
            .map(|k| serde_json::from_value(k).unwrap()))
        .chain([network, s_group()])
        .collect::<Vec<CueKind>>();
        let mut seen = 0;
        for kind in kinds {
            for property in [
                CueProperty::Target { value: Some(id(2)) },
                CueProperty::GroupMode {
                    value: GroupMode::StartRandom,
                },
                CueProperty::Address { value: "/b".into() },
                CueProperty::Args {
                    value: vec![crate::OscArg::Int { value: 1 }],
                },
                CueProperty::Duration { value: 3.0 },
                CueProperty::PostWait { value: 4.0 },
            ] {
                let mut s = Show::new();
                s.ws.cue_lists[0].cues[0].kind = kind.clone();
                let json = |s: &Show| serde_json::to_value(&s.cue(1).kind).unwrap();
                let before = json(&s);
                if s.ws.apply(set(1, property.clone())).is_err() {
                    continue;
                }
                let after = json(&s);
                for (field, value) in after.as_object().unwrap() {
                    if before.get(field) != Some(value) {
                        assert_eq!(field_of(&property), Some(field.as_str()));
                        seen += 1;
                    }
                }
            }
        }
        assert!(seen >= 6, "{seen}");
    }

    fn s_group() -> CueKind {
        CueKind::Group {
            mode: GroupMode::Timeline,
            children: Vec::new(),
        }
    }

    /// However an edit is made dear, its cost says so.
    #[test]
    fn an_edits_cost_counts_cues_texts_and_the_size_of_the_show() {
        let mut s = Show::new();
        let cost = |s: &Show, c: &Command| crate::edit_cost::edit_cost(c, &s.ws, MAX_GUEST_EDIT);
        let within = |s: &Show, c: &Command| cost(s, c).within(MAX_GUEST_EDIT);
        assert!(within(&s, &rename(1, "x")));
        let ids: Vec<CueId> = (1..=600).map(id).collect();
        let property = CueProperty::Flagged { value: true };
        assert!(!within(&s, &Command::BatchSet { ids, property }));
        let ids: Vec<CueId> = (1..=60).map(id).collect();
        let property = CueProperty::Notes {
            value: "x".repeat(60_000),
            runs: Vec::new(),
        };
        assert!(!within(&s, &Command::BatchSet { ids, property }));
        let adds = Command::Transaction {
            commands: (100..150).map(add).collect(),
        };
        assert!(within(&s, &adds));
        s.ws.cue_lists[0].cues = (1000..11_000).map(wait).collect();
        assert!(!within(&s, &adds), "each is a look through the whole show");
        assert!(!within(&s, &Command::RemoveCueList { id: list() }));
        assert!(within(&s, &remove(1000)));
        // Long texts there already are read and sent again.
        for cue in &mut s.ws.cue_lists[0].cues[..60] {
            cue.notes = "x".repeat(60_000);
        }
        let ids: Vec<CueId> = (1000..1060).map(id).collect();
        let property = CueProperty::Flagged { value: true };
        assert!(!within(&s, &Command::BatchSet { ids, property }));
    }
}
