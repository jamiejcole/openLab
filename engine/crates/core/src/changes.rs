// SPDX-License-Identifier: GPL-3.0-or-later

//! What an edit changed, as the `model_changed` message a client applies (NFR-01, ED-07).
//!
//! The control thread must tell clients exactly what each command, undo or redo did, without
//! diffing a 2,000-cue workspace. Commands touch cues by id and nothing else, so a [`Footprint`]
//! read off the command (or the undo step, which is a command too) names every cue that may
//! differ; [`model_changes`] then reads those cues out of the new workspace. What is emitted is
//! the size of the footprint, not of the show.

use std::collections::{BTreeSet, HashSet};

use crate::command::Command;
use crate::cue::{Cue, CueKind};
use crate::model::{
    CueId, CueList, CueListId, NetworkPatchId, PatchId, RouteId, StageId, Workspace,
};
use crate::protocol::{Delete, Upsert};

/// What a command did to one of the workspace's ordered collections (cue lists, patches,
/// network patches).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Touched<T: Ord> {
    /// Added, renamed, moved or edited: sent as an upsert at their final place.
    pub changed: BTreeSet<T>,
    pub removed: BTreeSet<T>,
    /// Something moved (or several items changed), so every member is sent: each upsert puts its item at its final index,
    /// ascending, which sorts the client's copy whatever the old order was.
    pub reordered: bool,
}

impl<T: Ord> Default for Touched<T> {
    fn default() -> Self {
        Self {
            changed: BTreeSet::new(),
            removed: BTreeSet::new(),
            reordered: false,
        }
    }
}

impl<T: Ord> Touched<T> {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty() && !self.reordered
    }

    fn extend(&mut self, mut later: Self) {
        self.changed.append(&mut later.changed);
        self.removed.append(&mut later.removed);
        self.reordered |= later.reordered;
    }
}

/// The parts of the model a command may have changed, by how.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Footprint {
    /// Cue lists: added, renamed, moved, removed. A removed list takes its cues with it, so they
    /// are not in the cue sets below.
    pub lists: Touched<CueListId>,
    pub patches: Touched<PatchId>,
    pub network_patches: Touched<NetworkPatchId>,
    pub midi_patches: Touched<crate::model::MidiPatchId>,
    /// Audio input patches (CT-02).
    pub input_patches: Touched<crate::model::InputPatchId>,
    /// Stages (VID-01), their regions included.
    pub stages: Touched<StageId>,
    /// Output routes (VID-01).
    pub routes: Touched<RouteId>,
    /// Workspace settings changed.
    pub settings: bool,
    /// New cues (the top of what was added; a group's descendants come with it).
    pub added: BTreeSet<CueId>,
    /// Removed (a group takes its descendants with it).
    pub removed: BTreeSet<CueId>,
    /// Moved to another place in the tree.
    pub moved: BTreeSet<CueId>,
    /// Same place, different content.
    pub edited: BTreeSet<CueId>,
}

impl Footprint {
    /// A runtime change to some cues' content (`SetArmed`).
    pub fn edited(ids: impl IntoIterator<Item = CueId>) -> Self {
        Self {
            edited: ids.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Takes in what another edit, made after this one, changed.
    pub(crate) fn extend(&mut self, later: Self) {
        // Every field is named, so one added is taken in.
        let Self {
            lists,
            patches,
            network_patches,
            midi_patches,
            input_patches,
            stages,
            routes,
            settings,
            added,
            removed,
            moved,
            edited,
        } = later;
        self.lists.extend(lists);
        self.patches.extend(patches);
        self.network_patches.extend(network_patches);
        self.midi_patches.extend(midi_patches);
        self.input_patches.extend(input_patches);
        self.stages.extend(stages);
        self.routes.extend(routes);
        self.settings |= settings;
        self.added.extend(added);
        self.removed.extend(removed);
        self.moved.extend(moved);
        self.edited.extend(edited);
    }

    /// Whether the edit touched more than cues: lists, patches or settings. The cue engine then
    /// needs `model_changed` (patches decide which cues are broken), not
    /// `model_changed_cues`.
    pub fn is_model_wide(&self) -> bool {
        !(self.lists.is_empty()
            && self.patches.is_empty()
            && self.network_patches.is_empty()
            && self.midi_patches.is_empty()
            && self.input_patches.is_empty()
            && self.stages.is_empty()
            && self.routes.is_empty()
            && !self.settings)
    }

    pub fn is_empty(&self) -> bool {
        !self.is_model_wide()
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.moved.is_empty()
            && self.edited.is_empty()
    }
}

impl Command {
    /// Every cue this command can change. A refused command changes nothing, so this is only
    /// read for commands that were applied.
    pub fn footprint(&self) -> Footprint {
        let mut footprint = Footprint::default();
        self.collect(&mut footprint);
        footprint
    }

    fn collect(&self, fp: &mut Footprint) {
        match self {
            Self::AddCue { cue, .. } => {
                fp.added.insert(cue.id);
            }
            Self::Paste { cues, .. } => fp.added.extend(cues.iter().map(|c| c.id)),
            // Replaced by a `Paste` before it is applied, so there is nothing to report.
            Self::PasteClipboard { .. } => {}
            Self::RemoveCue { id } => {
                fp.removed.insert(*id);
            }
            Self::MoveCue { id, .. } | Self::ReparentCue { id, .. } => {
                fp.moved.insert(*id);
            }
            Self::SetCueProperty { id, .. } | Self::MoveCartCue { id, .. } => {
                fp.edited.insert(*id);
            }
            Self::SwapCartCues { a, b } => fp.edited.extend([*a, *b]),
            Self::BatchSet { ids, .. } | Self::Renumber { ids, .. } => {
                fp.edited.extend(ids.iter().copied());
            }
            Self::SetCueNumbers { numbers } => fp.edited.extend(numbers.iter().map(|n| n.id)),
            Self::Transaction { commands } => {
                for command in commands {
                    command.collect(fp);
                }
            }
            Self::SetWorkspaceSetting { .. }
            | Self::SetCueTemplate { .. }
            | Self::SetCueTemplateProperty { .. }
            | Self::RenameWorkspace { .. }
            | Self::AddOscPasscode { .. }
            | Self::RemoveOscPasscode { .. }
            | Self::SetOscRights { .. } => fp.settings = true,
            Self::AddPatch { patch, .. } => {
                fp.patches.changed.insert(patch.id);
            }
            Self::RemovePatch { id, .. } => {
                fp.patches.removed.insert(*id);
                // An audition output that named it changed too.
                fp.settings = true;
            }
            Self::MovePatch { id, .. } => {
                fp.patches.changed.insert(*id);
                fp.patches.reordered = true;
            }
            Self::SetPatchProperty { id, .. } => {
                fp.patches.changed.insert(*id);
            }
            Self::AddNetworkPatch { patch, .. } => {
                fp.network_patches.changed.insert(patch.id);
            }
            Self::RemoveNetworkPatch { id, .. } => {
                fp.network_patches.removed.insert(*id);
                // An audition output that named it changed too.
                fp.settings = true;
            }
            Self::MoveNetworkPatch { id, .. } => {
                fp.network_patches.changed.insert(*id);
                fp.network_patches.reordered = true;
            }
            Self::SetNetworkPatchProperty { id, .. } => {
                fp.network_patches.changed.insert(*id);
            }
            Self::AddMidiPatch { patch, .. } => {
                fp.midi_patches.changed.insert(patch.id);
            }
            Self::RemoveMidiPatch { id, .. } => {
                fp.midi_patches.removed.insert(*id);
                // An audition output that named it changed too.
                fp.settings = true;
            }
            Self::MoveMidiPatch { id, .. } => {
                fp.midi_patches.changed.insert(*id);
                fp.midi_patches.reordered = true;
            }
            Self::SetMidiPatchProperty { id, .. } => {
                fp.midi_patches.changed.insert(*id);
            }
            Self::AddInputPatch { patch, .. } => {
                fp.input_patches.changed.insert(patch.id);
            }
            Self::RemoveInputPatch { id, .. } => {
                fp.input_patches.removed.insert(*id);
            }
            Self::MoveInputPatch { id, .. } => {
                fp.input_patches.changed.insert(*id);
                fp.input_patches.reordered = true;
            }
            Self::SetInputPatchProperty { id, .. } => {
                fp.input_patches.changed.insert(*id);
            }
            Self::AddStage { stage, .. } => {
                fp.stages.changed.insert(stage.id);
            }
            Self::RemoveStage { id } => {
                fp.stages.removed.insert(*id);
                // An audition output that named it changed too.
                fp.settings = true;
            }
            Self::MoveStage { id, .. } => {
                fp.stages.changed.insert(*id);
                fp.stages.reordered = true;
            }
            Self::SetStageProperty { id, .. } => {
                fp.stages.changed.insert(*id);
            }
            Self::AddRoute { route, .. } => {
                fp.routes.changed.insert(route.id);
                // Regions it takes back are on stages: every stage is sent again.
                fp.stages.reordered = true;
            }
            Self::RemoveRoute { id } => {
                fp.routes.removed.insert(*id);
                fp.stages.reordered = true;
            }
            Self::MoveRoute { id, .. } => {
                fp.routes.changed.insert(*id);
                fp.routes.reordered = true;
            }
            Self::SetRouteProperty { id, .. } => {
                fp.routes.changed.insert(*id);
            }
            Self::AddRegion { stage, .. }
            | Self::RemoveRegion { stage, .. }
            | Self::SetRegionProperty { stage, .. } => {
                fp.stages.changed.insert(*stage);
            }
            Self::AddCueList { id, .. }
            | Self::AddCart { id, .. }
            | Self::SetCartGrid { id, .. }
            | Self::RenameCueList { id, .. }
            | Self::SetCueListNumber { id, .. }
            | Self::SetCueListTimecode { id, .. }
            | Self::SetCueListProperty { id, .. } => {
                fp.lists.changed.insert(*id);
            }
            Self::RemoveCueList { id } => {
                fp.lists.removed.insert(*id);
            }
            Self::MoveCueList { id, .. } => {
                fp.lists.changed.insert(*id);
                fp.lists.reordered = true;
            }
        }
    }
}

/// The `model_changed` payload `(upserts, deletes)` for an edit with `footprint`, read from the
/// workspace after it.
///
/// Clients apply `deletes` first, then `upserts` in order (`docs/protocol.md`). Every removed or
/// moved cue is deleted first, so a client never has to reason about where a mover used to be;
/// the upserts then put each cue that exists at its final index, parents before children and
/// ascending within one container, so each lands where the workspace has it. A touched cue
/// inside a touched group is not upserted again: the group's upsert carries its subtree.
pub fn model_changes(workspace: &Workspace, footprint: &Footprint) -> (Vec<Upsert>, Vec<Delete>) {
    let mut deletes: Vec<Delete> = footprint
        .removed
        .union(&footprint.moved)
        .map(|&id| Delete::Cue { id })
        .collect();
    let mut upserts = Vec::new();
    model_parts(workspace, footprint, &mut upserts, &mut deletes);
    let wanted: BTreeSet<CueId> = footprint
        .added
        .iter()
        .chain(&footprint.moved)
        .chain(&footprint.edited)
        .chain(&footprint.removed)
        .copied()
        .collect();
    if wanted.is_empty() {
        return (upserts, deletes);
    }
    for list in &workspace.cue_lists {
        // Iterative pre-order walk: a hostile tree cannot overflow the stack. Each entry is the
        // next cue to visit: its container, the container's group, its index, and whether a
        // touched group above it already carries it.
        let mut work: Vec<(&[Cue], Option<CueId>, usize, bool)> =
            vec![(&list.cues, None, 0, false)];
        while let Some((cues, parent, index, covered)) = work.pop() {
            let Some(cue) = cues.get(index) else {
                continue;
            };
            work.push((cues, parent, index + 1, covered));
            let touched = wanted.contains(&cue.id);
            if touched && !covered {
                upserts.push(Upsert::Cue {
                    list: list.id,
                    parent,
                    index: index as u64,
                    cue: Box::new(cue.clone()),
                });
            }
            if matches!(cue.kind, CueKind::Group { .. }) {
                work.push((cue.children(), Some(cue.id), 0, covered || touched));
            }
        }
    }
    (upserts, deletes)
}

/// Settings, cue list, patch and network patch changes of an edit: put before the cue upserts
/// (cues are placed in lists). An item removed and put back in one step is upserted, not
/// deleted: deleting a list takes its cues with it.
fn model_parts(
    workspace: &Workspace,
    footprint: &Footprint,
    upserts: &mut Vec<Upsert>,
    deletes: &mut Vec<Delete>,
) {
    if footprint.settings {
        upserts.push(Upsert::Settings {
            name: workspace.name.clone(),
            settings: Box::new(workspace.settings.clone()),
        });
    }
    collection(
        &workspace.cue_lists,
        |l| l.id,
        &footprint.lists,
        |id| Delete::CueList { id },
        |l, index| Upsert::CueList {
            id: l.id,
            name: l.name.clone(),
            number: l.number.clone(),
            index,
            timecode: l.timecode.clone(),
            cart: l.cart,
            settings: l.settings.clone(),
        },
        upserts,
        deletes,
    );
    collection(
        &workspace.patches,
        |p| p.id,
        &footprint.patches,
        |id| Delete::Patch { id },
        |p, index| Upsert::Patch {
            index,
            patch: p.clone(),
        },
        upserts,
        deletes,
    );
    collection(
        &workspace.network_patches,
        |p| p.id,
        &footprint.network_patches,
        |id| Delete::NetworkPatch { id },
        |p, index| Upsert::NetworkPatch {
            index,
            patch: p.clone(),
        },
        upserts,
        deletes,
    );
    collection(
        &workspace.midi_patches,
        |p| p.id,
        &footprint.midi_patches,
        |id| Delete::MidiPatch { id },
        |p, index| Upsert::MidiPatch {
            index,
            patch: p.clone(),
        },
        upserts,
        deletes,
    );
    collection(
        &workspace.input_patches,
        |p| p.id,
        &footprint.input_patches,
        |id| Delete::InputPatch { id },
        |p, index| Upsert::InputPatch {
            index,
            patch: p.clone(),
        },
        upserts,
        deletes,
    );
    collection(
        &workspace.routes,
        |r| r.id,
        &footprint.routes,
        |id| Delete::Route { id },
        |r, index| Upsert::Route {
            index,
            route: r.clone(),
        },
        upserts,
        deletes,
    );
    collection(
        &workspace.stages,
        |s| s.id,
        &footprint.stages,
        |id| Delete::Stage { id },
        |s, index| Upsert::Stage {
            index,
            stage: s.clone(),
        },
        upserts,
        deletes,
    );
}

/// Deletes for the `touched` items that are gone from `items`, upserts (in index order) for
/// those that are there, or for all of them if the order changed.
fn collection<T, Id: Ord + Copy>(
    items: &[T],
    id_of: impl Fn(&T) -> Id,
    touched: &Touched<Id>,
    delete: impl Fn(Id) -> Delete,
    upsert: impl Fn(&T, u64) -> Upsert,
    upserts: &mut Vec<Upsert>,
    deletes: &mut Vec<Delete>,
) {
    let present: BTreeSet<Id> = items.iter().map(&id_of).collect();
    deletes.extend(
        touched
            .removed
            .iter()
            .chain(&touched.changed)
            .filter(|id| !present.contains(id))
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(delete),
    );
    // One touched item can be put at its final index on its own: the others keep their relative
    // order. With two or more, upserting just those could leave a client's copy in another
    // order than ours (each upsert moves one item past the still-misplaced other), so the whole
    // collection is sent, ascending: each upsert then places its item after all before it are
    // final.
    let is_touched = |id: &Id| touched.changed.contains(id) || touched.removed.contains(id);
    let everything =
        touched.reordered || items.iter().filter(|i| is_touched(&id_of(i))).count() > 1;
    for (index, item) in items.iter().enumerate() {
        let id = id_of(item);
        if everything || is_touched(&id) {
            upserts.push(upsert(item, index as u64));
        }
    }
}

/// [`model_changes`] read through `index`, an index of `workspace` brought up to date with the
/// edit: it finds each named cue where the index has it instead of walking the cue
/// lists, so it costs the footprint, not the show. `None` when the index cannot serve (it has
/// duplicate ids, or it disagrees with the workspace): the caller then uses [`model_changes`],
/// which is the reference this must equal (property-tested).
pub fn model_changes_indexed(
    workspace: &Workspace,
    footprint: &Footprint,
    index: &crate::cue_index::CueIndex,
) -> Option<(Vec<Upsert>, Vec<Delete>)> {
    use crate::cue_index::CueContainer;
    if index.has_duplicates() {
        return None;
    }
    let mut deletes: Vec<Delete> = footprint
        .removed
        .union(&footprint.moved)
        .map(|&id| Delete::Cue { id })
        .collect();
    let mut upserts = Vec::new();
    model_parts(workspace, footprint, &mut upserts, &mut deletes);
    let wanted: BTreeSet<CueId> = footprint
        .added
        .iter()
        .chain(&footprint.moved)
        .chain(&footprint.edited)
        .chain(&footprint.removed)
        .copied()
        .collect();
    let mut found: Vec<(Vec<usize>, Upsert)> = Vec::new();
    for &id in &wanted {
        // Not in the workspace (removed): nothing to put back.
        let Some(container) = index.container(id) else {
            continue;
        };
        // A touched group above carries it.
        if index.ancestors(id).any(|g| wanted.contains(&g)) {
            continue;
        }
        let cue = index.locate(workspace, id)?;
        let parent = match container {
            CueContainer::Group(g) => Some(g),
            CueContainer::List(_) => None,
        };
        let upsert = Upsert::Cue {
            list: index.list_of(id)?,
            parent,
            index: u64::try_from(index.position(id)?).ok()?,
            cue: Box::new(cue.clone()),
        };
        found.push((index.path(id)?, upsert));
    }
    // Workspace order, as the walk emits them: parents before children, ascending within one
    // container.
    found.sort_by(|a, b| a.0.cmp(&b.0));
    upserts.extend(found.into_iter().map(|(_, u)| u));
    Some((upserts, deletes))
}

/// Why a `model_changed` could not be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ApplyChangesError {
    #[error("cue list not found")]
    NoList,
    #[error("parent group not found")]
    NoParent,
    #[error("index past the end")]
    BadIndex,
    /// No engine sends one: groups never nest deeper than [`crate::MAX_GROUP_DEPTH`].
    #[error("nested too deep")]
    TooDeep,
}

impl Workspace {
    /// Applies a `model_changed` the way a client must: `deletes`, then `upserts` in order. A
    /// delete of an id that is not there is ignored; an upsert of a cue already there replaces
    /// it wherever it is. This is the reference for client implementations and what the tests
    /// check the engine's messages against.
    pub fn apply_changes(
        &mut self,
        upserts: &[Upsert],
        deletes: &[Delete],
    ) -> Result<(), ApplyChangesError> {
        // All at once: one after the other, each would look through the show and move what is behind it.
        let mut gone: HashSet<CueId> = (deletes.iter())
            .filter_map(|d| match d {
                Delete::Cue { id } => Some(*id),
                _ => None,
            })
            .collect();
        for list in &mut self.cue_lists {
            crate::tree::remove_all(&mut list.cues, &mut gone);
        }
        for delete in deletes {
            match delete {
                Delete::Cue { .. } => {}
                Delete::CueList { id } => self.cue_lists.retain(|l| l.id != *id),
                Delete::Patch { id } => self.patches.retain(|p| p.id != *id),
                Delete::NetworkPatch { id } => self.network_patches.retain(|p| p.id != *id),
                Delete::MidiPatch { id } => self.midi_patches.retain(|p| p.id != *id),
                Delete::InputPatch { id } => self.input_patches.retain(|p| p.id != *id),
                Delete::Stage { id } => self.stages.retain(|s| s.id != *id),
                Delete::Route { id } => self.routes.retain(|r| r.id != *id),
            }
        }
        // Where the cues of the container last looked up are, while nothing outside it has moved since.
        let mut near: Option<Container> = None;
        // Cues put in side by side, as a paste sends them, held back to go in together.
        let mut run: Option<Run> = None;
        let mut held = HeldIds::default();
        for upsert in upserts {
            // Whatever does not go on with the run sees the workspace with the run's cues in.
            if let Some(run) = &mut run
                && run.goes_on(upsert, &mut held)
            {
                continue;
            }
            self.put_in(run.take())?;
            if !matches!(upsert, Upsert::Cue { .. }) {
                near = None;
            }
            match upsert {
                Upsert::Cue {
                    list,
                    parent,
                    index,
                    cue,
                } => {
                    let index = usize::try_from(*index).map_err(|_| ApplyChangesError::BadIndex)?;
                    let of = (*list, *parent);
                    let known = near.take().filter(|c| c.of == of);
                    let place = known.map_or_else(|| self.find_container(of), Ok);
                    // New values for a cue that stays where it is, as most edits send, however many
                    // cues they change: nothing is looked for or moved.
                    if let Ok(place) = &place
                        && let Some(there) = self
                            .cues_in(place)
                            .and_then(|cues| cues.get_mut(index))
                            .filter(|there| there.id == cue.id)
                    {
                        place.check_depth(cue)?;
                        *there = (**cue).clone();
                        held.add(cue);
                        near = Some(place.clone());
                        continue;
                    }
                    // A message of one cue looks for it; of more, in the ids, collected once.
                    let may_be_there = upserts.len() == 1 || held.of(self).contains(&cue.id);
                    let place = if may_be_there && take_cue(self, cue.id).is_some() {
                        self.find_container(of)?
                    } else {
                        place?
                    };
                    place.check_depth(cue)?;
                    let cues = self.cues_in(&place).ok_or(ApplyChangesError::NoParent)?;
                    if index > cues.len() {
                        return Err(ApplyChangesError::BadIndex);
                    }
                    held.add(cue);
                    near = Some(place.clone());
                    run = Some(Run {
                        place,
                        at: index,
                        cues: vec![(**cue).clone()],
                    });
                }
                Upsert::CueList {
                    id,
                    name,
                    number,
                    index,
                    timecode,
                    cart,
                    settings,
                } => {
                    let cues = match self.cue_lists.iter().position(|l| l.id == *id) {
                        Some(at) => self.cue_lists.remove(at).cues,
                        None => Vec::new(),
                    };
                    let list = CueList {
                        number: number.clone(),
                        id: *id,
                        name: name.clone(),
                        cues,
                        timecode: timecode.clone(),
                        cart: *cart,
                        settings: settings.clone(),
                    };
                    insert_at(&mut self.cue_lists, *index, list)?;
                }
                Upsert::Patch { index, patch } => {
                    self.patches.retain(|p| p.id != patch.id);
                    insert_at(&mut self.patches, *index, patch.clone())?;
                }
                Upsert::MidiPatch { index, patch } => {
                    self.midi_patches.retain(|p| p.id != patch.id);
                    insert_at(&mut self.midi_patches, *index, patch.clone())?;
                }
                Upsert::InputPatch { index, patch } => {
                    self.input_patches.retain(|p| p.id != patch.id);
                    insert_at(&mut self.input_patches, *index, patch.clone())?;
                }
                Upsert::NetworkPatch { index, patch } => {
                    self.network_patches.retain(|p| p.id != patch.id);
                    insert_at(&mut self.network_patches, *index, patch.clone())?;
                }
                Upsert::Stage { index, stage } => {
                    self.stages.retain(|s| s.id != stage.id);
                    insert_at(&mut self.stages, *index, stage.clone())?;
                }
                Upsert::Route { index, route } => {
                    self.routes.retain(|r| r.id != route.id);
                    insert_at(&mut self.routes, *index, route.clone())?;
                }
                Upsert::Settings { name, settings } => {
                    self.name.clone_from(name);
                    self.settings = (**settings).clone();
                }
            }
        }
        self.put_in(run)
    }

    fn put_in(&mut self, run: Option<Run>) -> Result<(), ApplyChangesError> {
        let Some(Run { place, at, cues }) = run else {
            return Ok(());
        };
        let into = self.cues_in(&place).ok_or(ApplyChangesError::NoParent)?;
        crate::tree::insert_all(into, at, cues).map_err(|_| ApplyChangesError::BadIndex)
    }

    fn find_container(
        &self,
        of: (CueListId, Option<CueId>),
    ) -> Result<Container, ApplyChangesError> {
        let list = (self.cue_lists.iter())
            .position(|l| l.id == of.0)
            .ok_or(ApplyChangesError::NoList)?;
        let parents = match of.1 {
            None => Vec::new(),
            Some(parent) => {
                crate::tree::find_path(self, parent)
                    .filter(|p| p.list == list)
                    .ok_or(ApplyChangesError::NoParent)?
                    .indices
            }
        };
        Ok(Container { of, list, parents })
    }

    fn cues_in(&mut self, place: &Container) -> Option<&mut Vec<Cue>> {
        crate::tree::container_mut(self, place.list, &place.parents)
    }
}

/// Where the cues of a cue list, or of a group in it, are: the list's place and the group's path.
#[derive(Clone)]
struct Container {
    of: (CueListId, Option<CueId>),
    list: usize,
    parents: Vec<usize>,
}

impl Container {
    fn check_depth(&self, cue: &Cue) -> Result<(), ApplyChangesError> {
        let limit = crate::MAX_GROUP_DEPTH.saturating_sub(self.parents.len());
        if crate::tree::height(std::slice::from_ref(cue), limit) > limit {
            return Err(ApplyChangesError::TooDeep);
        }
        Ok(())
    }
}

/// New cues that go side by side from `at` on in the container `place`.
struct Run {
    place: Container,
    at: usize,
    cues: Vec<Cue>,
}

impl Run {
    /// Takes the cue of `upsert` if it is new, sound and goes right behind the run's last.
    fn goes_on(&mut self, upsert: &Upsert, held: &mut HeldIds) -> bool {
        let Upsert::Cue {
            list,
            parent,
            index,
            cue,
        } = upsert
        else {
            return false;
        };
        let next = self.at.checked_add(self.cues.len());
        let goes_on = self.place.of == (*list, *parent)
            && usize::try_from(*index).ok() == next
            && (held.0.as_ref()).is_some_and(|ids| !ids.contains(&cue.id))
            && self.place.check_depth(cue).is_ok();
        if goes_on {
            held.add(cue);
            self.cues.push((**cue).clone());
        }
        goes_on
    }
}

/// The ids of the workspace's cues, collected when first asked for, so that a new cue need not be looked
/// for in the whole show. Ids are only added: one that is not here is in no cue, one that is here may be.
#[derive(Default)]
struct HeldIds(Option<HashSet<CueId>>);

impl HeldIds {
    fn of(&mut self, workspace: &Workspace) -> &HashSet<CueId> {
        self.0.get_or_insert_with(|| {
            let ids: HashSet<_> = workspace.cues().map(|cue| cue.id).collect();
            crate::tree::looked_at(ids.len());
            ids
        })
    }

    fn add(&mut self, cue: &Cue) {
        if let Some(ids) = &mut self.0 {
            let cues = crate::tree::descendants(std::slice::from_ref(cue));
            ids.extend(cues.map(|cue| cue.id));
        }
    }
}

fn insert_at<T>(items: &mut Vec<T>, index: u64, item: T) -> Result<(), ApplyChangesError> {
    let index = usize::try_from(index).map_err(|_| ApplyChangesError::BadIndex)?;
    if index > items.len() {
        return Err(ApplyChangesError::BadIndex);
    }
    items.insert(index, item);
    Ok(())
}

fn take_cue(ws: &mut Workspace, id: CueId) -> Option<Cue> {
    let path = crate::tree::find_path(ws, id)?;
    let (parents, index) = path.split()?;
    let cues = crate::tree::container_mut(ws, path.list, parents)?;
    crate::tree::take(cues, index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Position, blank_cue};
    use crate::cue::GroupMode;
    use crate::model::WorkspaceId;
    use uuid::Uuid;

    const LIST: CueListId = CueListId(Uuid::from_u128(1));

    fn id(n: usize) -> CueId {
        CueId(Uuid::from_u128(n as u128))
    }

    fn cue(n: usize) -> Cue {
        blank_cue(id(n))
    }

    fn group(n: usize, children: Vec<Cue>) -> Cue {
        let mode = GroupMode::Timeline;
        Cue {
            kind: CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
            ..cue(n)
        }
    }

    fn show(cues: Vec<Cue>) -> Workspace {
        let (patch, network) = (Uuid::from_u128(1), Uuid::from_u128(1));
        let id = WorkspaceId(Uuid::from_u128(1));
        let mut ws = Workspace::new_empty(id, LIST, PatchId(patch), NetworkPatchId(network));
        ws.cue_lists[0].cues = cues;
        ws
    }

    /// Cues pasted into the middle of a list, and into a group in it, in a show of as many: a copy that
    /// follows looks at and moves a few times as many cues as there are, not their number squared.
    #[test]
    fn a_copy_follows_a_paste_of_many_cues_in_proportion_to_them() {
        let work = |n: usize, parent: Option<CueId>| {
            let inside = (n + 1..=n + n / 2).map(cue).collect();
            let mut cues: Vec<_> = (1..=n / 2).map(cue).collect();
            cues.insert(n / 4, group(n, inside));
            let mut ws = show(cues);
            let mut copy = ws.clone();
            let paste = Command::Paste {
                at: Position {
                    list: LIST,
                    parent,
                    index: 5,
                },
                cues: (2 * n..3 * n).map(cue).collect(),
            };
            let footprint = paste.footprint();
            ws.apply(paste).unwrap();
            let (upserts, deletes) = model_changes(&ws, &footprint);
            assert_eq!(upserts.len(), n);
            crate::tree::LOOKED_AT.set(0);
            copy.apply_changes(&upserts, &deletes).unwrap();
            assert_eq!(copy, ws);
            crate::tree::LOOKED_AT.get()
        };
        for (n, in_group) in [(200, false), (800, false), (200, true), (800, true)] {
            let looked_at = work(n, in_group.then(|| id(n)));
            assert!(looked_at <= 6 * n, "{n} cues: {looked_at} looked at");
        }
    }

    /// Whatever comes together does what it does one after the other, in a refused message too: cues side
    /// by side, one that is there already (in the list, in a group, among the new ones, inside a new
    /// group), one too deep, one past the end or in no group.
    #[test]
    fn cues_put_in_together_end_up_as_one_after_the_other() {
        let put = |parent: Option<usize>, index, cue| Upsert::Cue {
            list: LIST,
            parent: parent.map(id),
            index,
            cue: Box::new(cue),
        };
        let was = show(vec![cue(1), group(2, vec![cue(3), cue(4)]), cue(5)]);
        let deep =
            (0..crate::MAX_GROUP_DEPTH).fold(cue(30), |inside, n| group(31 + n, vec![inside]));
        let grid = |upserts: Vec<Upsert>, right| {
            let mut together = was.clone();
            let mut apart = was.clone();
            let went = together.apply_changes(&upserts, &[]);
            let one_by_one = upserts
                .iter()
                .try_for_each(|upsert| apart.apply_changes(std::slice::from_ref(upsert), &[]));
            assert_eq!((went, one_by_one), (right, right));
            assert_eq!(together, apart);
        };
        let new = || vec![put(None, 1, cue(10)), put(None, 2, cue(11))];
        let and = |more: Vec<Upsert>| [new(), more].concat();
        grid(and(vec![put(None, 3, cue(12))]), Ok(()));
        grid(
            and(vec![put(None, 3, cue(5)), put(None, 4, cue(1))]),
            Ok(()),
        );
        grid(
            and(vec![put(None, 3, cue(3)), put(None, 4, cue(12))]),
            Ok(()),
        );
        grid(and(vec![put(None, 3, cue(10))]), Ok(()));
        grid(
            and(vec![put(None, 2, cue(12)), put(None, 1, cue(13))]),
            Ok(()),
        );
        let inside = vec![put(Some(2), 1, cue(12)), put(Some(2), 2, cue(13))];
        grid(and(inside), Ok(()));
        // A group that is new, one that is given other cues, and those cues again elsewhere.
        let filled = put(None, 3, group(20, vec![cue(21)]));
        grid(and(vec![filled.clone(), put(None, 4, cue(21))]), Ok(()));
        grid(and(vec![filled, put(Some(20), 1, cue(22))]), Ok(()));
        let given = put(None, 3, group(2, vec![cue(23)]));
        grid(and(vec![given, put(None, 4, cue(23))]), Ok(()));
        grid(
            and(vec![put(None, 3, deep)]),
            Err(ApplyChangesError::TooDeep),
        );
        grid(
            and(vec![put(None, 9, cue(12))]),
            Err(ApplyChangesError::BadIndex),
        );
        grid(
            and(vec![put(Some(77), 0, cue(12))]),
            Err(ApplyChangesError::NoParent),
        );
        // The first of its kind in a place that is not there.
        grid(
            vec![put(Some(1), 0, cue(12))],
            Err(ApplyChangesError::NoParent),
        );
    }
}
