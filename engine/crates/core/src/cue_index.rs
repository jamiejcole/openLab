// SPDX-License-Identifier: GPL-3.0-or-later

//! Where every cue sits in the workspace, kept up to date from an edit's footprint instead of
//! rebuilt: the part of the control thread's per-edit bookkeeping (static problems, media use)
//! that must know a cue's container, its ancestors and workspace order.
//!
//! An edit names the cues it touched ([`crate::Footprint`]); [`CueIndex::reconcile`] reads only
//! those cues (and the sibling lists they moved between) out of the new workspace, so it reads
//! the edit's cues and their sibling lists, not the whole show. A cue is found by walking its
//! recorded ancestors and checking each step against the workspace (so a stale record can never
//! give a wrong answer). Each cue's position in its container is recorded too, so a step costs
//! one id comparison, not a scan of the siblings (a flat list of 2,000 cues used to cost
//! up to 2,000 per lookup); a cue an edit shifted along its level is found by scanning that
//! level, and only a cue the index cannot place that way (it moved, or is gone) costs one
//! allocation-free scan of the cue ids. [`CueIndex::build`] is the reference: after any edit the reconciled index equals
//! a freshly built one ([`CueIndex::matches`]).
//!
//! Cue ids are unique in a valid workspace (commands and opening refuse duplicates).
//! With duplicates the first cue (depth first) with an id counts, as for `Workspace::find_cue`,
//! and the index says so ([`CueIndex::has_duplicates`]): it is then only ever rebuilt, never
//! reconciled, because a footprint cannot say which of two cues with one id it means.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cue::{Cue, CueKind};
use crate::model::{CueId, CueListId, Workspace};

/// What holds a cue: a cue list, or a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CueContainer {
    List(CueListId),
    Group(CueId),
}

/// Cue placement for a whole workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CueIndex {
    /// The lists in workspace order.
    lists: Vec<CueListId>,
    /// The container of every cue, and its position among the container's cues.
    place: HashMap<CueId, Place>,
    /// The cues of every non-empty container, in order.
    kids: HashMap<CueContainer, Vec<CueId>>,
    /// Two cues had one id when it was built.
    duplicates: bool,
    /// Cue ids compared by lookups (a cost measure; not part of what the index says).
    steps: Steps,
}

/// Where a cue is: its container and its position in the container's `kids` (one map, so
/// following an edit along a long list hashes each cue once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    container: CueContainer,
    at: usize,
}

/// A cue as the workspace has it ([`CueIndex::find`]).
struct Found<'w> {
    container: CueContainer,
    /// The group it is directly in.
    parent: Option<&'w Cue>,
    cue: &'w Cue,
}

/// The steps of a [`Climb`] kept without an allocation, as a start or stop of thousands of cues looks
/// each of them up many times; groups are seldom nested deeper.
const NEAR: usize = 8;

/// The way from a cue up to its list.
struct Climb {
    container: CueContainer,
    /// The list's position in the workspace.
    list: usize,
    /// The cue and the groups around it, nearest first, each with its recorded position: the first
    /// [`NEAR`], of `len`, and the rest.
    near: [(CueId, usize); NEAR],
    len: usize,
    far: Vec<(CueId, usize)>,
}

impl Climb {
    fn push(&mut self, step: (CueId, usize)) {
        match self.near.get_mut(self.len) {
            Some(near) => *near = step,
            None => self.far.push(step),
        }
        self.len = self.len.saturating_add(1);
    }

    fn steps(&self) -> impl DoubleEndedIterator<Item = &(CueId, usize)> {
        let near = self.near.get(..self.len.min(NEAR)).unwrap_or_default();
        near.iter().chain(&self.far)
    }

    fn groups(&self) -> impl Iterator<Item = CueId> + '_ {
        self.steps().skip(1).map(|(group, _)| *group)
    }
}

/// A cost counter two indexes never differ by: equality, and so [`CueIndex::matches`], is about
/// what the index says, not what finding it cost. Atomic so the index stays `Sync`.
#[derive(Debug, Default)]
struct Steps(AtomicU64);

impl Steps {
    fn add(&self, n: usize) {
        self.0
            .fetch_add(u64::try_from(n).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Clone for Steps {
    fn clone(&self) -> Self {
        Self(AtomicU64::new(self.get()))
    }
}

impl PartialEq for Steps {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Steps {}

/// What a [`CueIndex::reconcile`] changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexChange {
    /// The index follows the edit; the cues it names.
    Delta(IndexDelta),
    /// The cue lists themselves differ from the index (a list was added, removed or reordered),
    /// which no command does today: the index was rebuilt and the caller must treat every cue
    /// as changed.
    Rebuilt,
}

/// The cues whose place changed, found by [`CueIndex::reconcile`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexDelta {
    /// No longer in the workspace (a removed group's descendants included).
    pub gone: Vec<CueId>,
    /// Newly in the workspace (an added group's descendants included).
    pub fresh: Vec<CueId>,
    /// Still there, in another container.
    pub moved: Vec<CueId>,
    /// The groups a cue left (moved out of, or removed from) that are still in the workspace.
    pub former_parents: BTreeSet<CueId>,
}

impl CueIndex {
    /// The reference: the index of `ws`, built from scratch.
    pub fn build(ws: &Workspace) -> Self {
        Self::build_visiting(ws, |_| {})
    }

    /// Builds the index and calls `visit` for each indexed cue in workspace order (lists in
    /// order, cues depth first). Iterative, so a hostile nesting depth cannot overflow the stack.
    pub fn build_visiting<'w>(ws: &'w Workspace, mut visit: impl FnMut(&'w Cue)) -> Self {
        let mut index = Self {
            lists: ws.cue_lists.iter().map(|l| l.id).collect(),
            ..Self::default()
        };
        for list in &ws.cue_lists {
            let list_container = CueContainer::List(list.id);
            // Each level: the cues still to visit and the container they are in.
            let mut stack: Vec<(std::slice::Iter<'w, Cue>, CueContainer)> =
                vec![(list.cues.iter(), list_container)];
            while let Some((level, container)) = stack.last_mut() {
                let container = *container;
                let Some(cue) = level.next() else {
                    stack.pop();
                    continue;
                };
                if let std::collections::hash_map::Entry::Vacant(e) = index.place.entry(cue.id) {
                    let kids = index.kids.entry(container).or_default();
                    e.insert(Place {
                        container,
                        at: kids.len(),
                    });
                    kids.push(cue.id);
                    visit(cue);
                } else {
                    index.duplicates = true;
                }
                if matches!(cue.kind, CueKind::Group { .. }) {
                    stack.push((cue.children().iter(), CueContainer::Group(cue.id)));
                }
            }
        }
        index
    }

    /// Whether two cues had the same id when the index was built (an invalid workspace).
    pub fn has_duplicates(&self) -> bool {
        self.duplicates
    }

    pub fn contains(&self, id: CueId) -> bool {
        self.place.contains_key(&id)
    }

    /// How many cues the workspace has.
    pub fn len(&self) -> usize {
        self.place.len()
    }

    pub fn is_empty(&self) -> bool {
        self.place.is_empty()
    }

    /// The container of `id`.
    pub fn container(&self, id: CueId) -> Option<CueContainer> {
        self.place.get(&id).map(|p| p.container)
    }

    /// The group `id` is in (`None` at the top level of a list, or for an unknown cue).
    pub fn parent(&self, id: CueId) -> Option<CueId> {
        match self.container(id) {
            Some(CueContainer::Group(g)) => Some(g),
            _ => None,
        }
    }

    /// The groups around `id`, nearest first. Bounded by the number of cues, so a damaged index
    /// cannot loop.
    pub fn ancestors(&self, id: CueId) -> impl Iterator<Item = CueId> + '_ {
        std::iter::successors(self.parent(id), |g| self.parent(*g)).take(self.place.len())
    }

    /// The cues of a container, in order.
    pub fn kids(&self, container: CueContainer) -> &[CueId] {
        self.kids.get(&container).map_or(&[], Vec::as_slice)
    }

    /// Every cue's rank in workspace order (lists in order, cues depth first).
    pub fn ranks(&self) -> HashMap<CueId, usize> {
        let mut rank = HashMap::with_capacity(self.place.len());
        let mut stack: Vec<std::slice::Iter<'_, CueId>> = Vec::new();
        for list in self.lists.iter().rev() {
            stack.push(self.kids(CueContainer::List(*list)).iter());
        }
        // Lists were pushed last-first, so the first list is on top and its cues are walked
        // before the next list's. A damaged index (a cue under itself) ends at the cue count.
        while let Some(level) = stack.last_mut() {
            if rank.len() > self.place.len() {
                break;
            }
            match level.next() {
                Some(id) => {
                    let n = rank.len();
                    // Only the first time a cue is met: its kids are walked once.
                    if rank.insert(*id, n).is_none() {
                        stack.push(self.kids(CueContainer::Group(*id)).iter());
                    }
                }
                None => {
                    stack.pop();
                }
            }
        }
        rank
    }

    /// `id`'s place as list index followed by the position in each container down to it:
    /// comparing these orders cues as the workspace does. `None` for an unknown cue.
    pub fn path(&self, id: CueId) -> Option<Vec<usize>> {
        let mut path = Vec::new();
        let mut at = id;
        for _ in 0..=self.place.len() {
            let container = self.container(at)?;
            path.push(self.position(at)?);
            match container {
                CueContainer::Group(g) => at = g,
                CueContainer::List(list) => {
                    path.push(self.lists.iter().position(|l| *l == list)?);
                    path.reverse();
                    return Some(path);
                }
            }
        }
        None
    }

    /// `id`'s position among the cues of its container.
    pub fn position(&self, id: CueId) -> Option<usize> {
        let place = *self.place.get(&id)?;
        let kids = self.kids(place.container);
        match place.at {
            at if kids.get(at) == Some(&id) => Some(at),
            // Kept in step with `kids`; looking along is the safety net.
            _ => kids.iter().position(|k| *k == id),
        }
    }

    /// The list `id` is in.
    pub fn list_of(&self, id: CueId) -> Option<CueListId> {
        let mut container = self.container(id)?;
        for _ in 0..=self.place.len() {
            match container {
                CueContainer::List(list) => return Some(list),
                CueContainer::Group(g) => container = self.container(g)?,
            }
        }
        None
    }

    /// The cue after `id` in its list's order (depth first): its first cue if it holds any, else
    /// the next cue at its level or, past the last, at the nearest level above. `None` at the
    /// end of the list.
    pub fn next_in_list(&self, id: CueId) -> Option<CueId> {
        if let Some(first) = self.kids(CueContainer::Group(id)).first() {
            return Some(*first);
        }
        let mut at = id;
        for _ in 0..=self.place.len() {
            let container = self.container(at)?;
            let next = self.position(at)?.saturating_add(1);
            if let Some(next) = self.kids(container).get(next) {
                return Some(*next);
            }
            match container {
                CueContainer::Group(g) => at = g,
                CueContainer::List(_) => return None,
            }
        }
        None
    }

    /// A list's cues in order, depth first (the positions a playhead can stand on).
    pub fn list_order(&self, list: CueListId) -> Vec<CueId> {
        let mut out = Vec::new();
        let mut stack: Vec<std::slice::Iter<'_, CueId>> =
            vec![self.kids(CueContainer::List(list)).iter()];
        while let Some(level) = stack.last_mut() {
            // A damaged index (a cue under itself) ends at the cue count.
            if out.len() > self.place.len() {
                break;
            }
            match level.next() {
                Some(id) => {
                    out.push(*id);
                    stack.push(self.kids(CueContainer::Group(*id)).iter());
                }
                None => {
                    stack.pop();
                }
            }
        }
        out
    }

    /// Cue ids compared by lookups (`locate`, and finding the cues an edit touched) since the
    /// index was made: one per level for a cue the index has where the workspace has it. A
    /// cost measure for tests.
    pub fn lookup_steps(&self) -> u64 {
        self.steps.get()
    }

    /// The cue `id` in `ws`, if the index places it correctly there: each step down from its
    /// list is checked against the workspace, so a wrong record gives `None`, never a wrong cue.
    pub fn locate<'w>(&self, ws: &'w Workspace, id: CueId) -> Option<&'w Cue> {
        self.find(ws, id).map(|found| found.cue)
    }

    /// [`Self::locate`], with the group the cue is directly in.
    pub fn locate_in<'w>(
        &self,
        ws: &'w Workspace,
        id: CueId,
    ) -> Option<(Option<&'w Cue>, &'w Cue)> {
        self.find(ws, id).map(|found| (found.parent, found.cue))
    }

    /// Where `id` stands in `ws`, for a cue [`Self::locate`] finds: the position of its list, and the
    /// groups around it, nearest first.
    pub fn place_in(&self, ws: &Workspace, id: CueId) -> Option<(usize, Vec<CueId>)> {
        let up = self.climb(ws, id)?;
        self.descend(ws, &up)?;
        Some((up.list, up.groups().collect()))
    }

    fn find<'w>(&self, ws: &'w Workspace, id: CueId) -> Option<Found<'w>> {
        self.descend(ws, &self.climb(ws, id)?)
    }

    /// The recorded way from `id` up to its list.
    fn climb(&self, ws: &Workspace, id: CueId) -> Option<Climb> {
        let place = *self.place.get(&id)?;
        let mut up = Climb {
            container: place.container,
            list: 0,
            near: [(id, place.at); NEAR],
            len: 1,
            far: Vec::new(),
        };
        let mut container = place.container;
        let list = loop {
            match container {
                CueContainer::List(list) => break list,
                CueContainer::Group(g) => {
                    if up.len > self.place.len() {
                        return None;
                    }
                    let place = *self.place.get(&g)?;
                    up.push((g, place.at));
                    container = place.container;
                }
            }
        };
        up.list = ws.cue_lists.iter().position(|l| l.id == list)?;
        Some(up)
    }

    /// The cue at the end of `up`, each step looked at in `ws`.
    fn descend<'w>(&self, ws: &'w Workspace, up: &Climb) -> Option<Found<'w>> {
        let mut cues: &[Cue] = &ws.cue_lists.get(up.list)?.cues;
        let (mut parent, mut found) = (None, None);
        for &(step, at) in up.steps().rev() {
            let cue = self.child(cues, step, at)?;
            cues = cue.children();
            parent = found.replace(cue);
        }
        found.map(|cue| Found {
            container: up.container,
            parent,
            cue,
        })
    }

    /// The cue `id` among `cues`: at its recorded position `at`, else (an edit shifted it along its
    /// level, or the record is stale) the first with the id.
    fn child<'w>(&self, cues: &'w [Cue], id: CueId, at: usize) -> Option<&'w Cue> {
        if let Some(cue) = cues.get(at)
            && cue.id == id
        {
            self.steps.add(1);
            return Some(cue);
        }
        let at = cues.iter().position(|c| c.id == id);
        self.steps
            .add(1 + at.map_or(cues.len(), |at| at.saturating_add(1)));
        at.and_then(|at| cues.get(at))
    }

    /// Whether the index equals the one built from `ws` (the reference).
    pub fn matches(&self, ws: &Workspace) -> bool {
        *self == Self::build(ws)
    }

    /// Brings the index in line with `ws` after an edit. `touched` names every cue the edit may
    /// have changed; `structural` those it added, removed or moved (a subset of `touched`;
    /// sibling order is only re-read around these). Cost: the touched cues and the sibling lists
    /// of the structural ones, plus one scan of the cue ids when one of them cannot be found
    /// where the index had it; when anything was added, also the subtrees of the structural
    /// cues (new and old), which are walked as added tops (see below).
    ///
    /// `added` is the part of `structural` that was added (the top of each added subtree). An
    /// added subtree is new as a whole: a cue in it that had been in the index (removed and
    /// added again with the same id, alone or inside another group, as a group or not) is
    /// reported gone and fresh, with every descendant of the old cue and of the new one,
    /// whether or not the ids are the same. With anything added, a cue moved out of an added
    /// subtree in the same footprint is new as a whole too (every structural cue is then walked
    /// as a top).
    pub fn reconcile(
        &mut self,
        ws: &Workspace,
        touched: &BTreeSet<CueId>,
        structural: &BTreeSet<CueId>,
        added: &BTreeSet<CueId>,
    ) -> IndexChange {
        if self.duplicates
            || !ws
                .cue_lists
                .iter()
                .map(|l| l.id)
                .eq(self.lists.iter().copied())
        {
            let steps = std::mem::take(&mut self.steps);
            *self = Self::build(ws);
            self.steps = steps;
            return IndexChange::Rebuilt;
        }
        let mut located: HashMap<CueId, (CueContainer, &Cue)> = HashMap::new();
        let mut missing: Vec<CueId> = Vec::new();
        for &id in touched {
            match self.find(ws, id) {
                Some(found) => {
                    located.insert(id, (found.container, found.cue));
                }
                None => missing.push(id),
            }
        }
        scan(ws, &mut missing, &mut located);
        // What is still missing is not in the workspace.
        let absent = missing;

        // Cues in an added subtree that the index already has were removed and added again:
        // forget where they were, so they are placed (fresh) like any new cue, and report them
        // gone too. The walk covers everything the old tops held, not just the re-added ids.
        let mut delta = IndexDelta::default();
        let mut new_ids: HashSet<CueId> = HashSet::new();
        // An added subtree holds its cues only until something moves one out (later in the
        // transaction, or in another edit whose footprint was added to this one): that cue is
        // under no added top any more yet carries the new content. The sets do not say where a
        // moved cue came from, so with anything added every structural cue is walked as a top:
        // a moved one's subtree counts as new (right either way, at the cost of that subtree);
        // a removed one is not located and adds nothing.
        let tops = if added.is_empty() { added } else { structural };
        for top in tops {
            if let Some(&(_, cue)) = located.get(top) {
                subtree_ids(cue, &mut new_ids);
            }
        }
        let mut purged_from: Vec<CueContainer> = Vec::new();
        if !new_ids.is_empty() {
            let mut seen: HashSet<CueId> = HashSet::new();
            let mut stack: Vec<CueId> = structural
                .iter()
                .filter(|id| self.place.contains_key(id))
                .copied()
                .collect();
            while let Some(id) = stack.pop() {
                if !seen.insert(id) {
                    continue;
                }
                if new_ids.contains(&id)
                    && let Some(Place { container: old, .. }) = self.place.remove(&id)
                {
                    if let CueContainer::Group(g) = old {
                        delta.former_parents.insert(g);
                    }
                    purged_from.push(old);
                    delta.gone.push(id);
                }
                if let Some(kids) = self.kids.get(&CueContainer::Group(id)) {
                    stack.extend(kids.iter().copied());
                }
            }
        }

        let mut queued: HashSet<CueContainer> = HashSet::new();
        let mut work: Vec<CueContainer> = Vec::new();
        let mut enqueue = |c: CueContainer, work: &mut Vec<CueContainer>| {
            if queued.insert(c) {
                work.push(c);
            }
        };
        for (&id, &(container, cue)) in &located {
            let before = self.container(id);
            if structural.contains(&id) || before != Some(container) {
                enqueue(container, &mut work);
                if let Some(old) = before {
                    enqueue(old, &mut work);
                }
            }
            // A structural id may be a different cue than the index knew (removed and added
            // again in one edit, as a group, or no longer one): its kids are re-read whenever
            // it is a group now or held kids before.
            if (before.is_none() || structural.contains(&id))
                && (matches!(cue.kind, CueKind::Group { .. })
                    || self.kids.contains_key(&CueContainer::Group(id)))
            {
                enqueue(CueContainer::Group(id), &mut work);
            }
        }
        for id in &absent {
            if let Some(old) = self.container(*id) {
                enqueue(old, &mut work);
            }
        }
        for old in purged_from {
            enqueue(old, &mut work);
        }

        // Cues a container no longer lists, to be gone unless another container took them.
        let mut left: Vec<(CueId, CueContainer)> = Vec::new();
        while let Some(container) = work.pop() {
            let cues: &[Cue] = match container {
                CueContainer::List(list) => match ws.cue_lists.iter().find(|l| l.id == list) {
                    Some(l) => &l.cues,
                    None => continue,
                },
                CueContainer::Group(g) => {
                    let found = match located.get(&g) {
                        Some(&(_, cue)) => Some(cue),
                        None => match self.find(ws, g) {
                            Some(Found {
                                container: c, cue, ..
                            }) => {
                                located.insert(g, (c, cue));
                                Some(cue)
                            }
                            None => {
                                // Not where the index has it (an ancestor moved this edit), or
                                // gone: one scan settles it.
                                let mut one = vec![g];
                                scan(ws, &mut one, &mut located);
                                located.get(&g).map(|&(_, cue)| cue)
                            }
                        },
                    };
                    match found {
                        Some(cue) => cue.children(),
                        None => continue,
                    }
                }
            };
            let same = self
                .kids
                .get(&container)
                .is_some_and(|o| o.iter().eq(cues.iter().map(|c| &c.id)));
            if same && cues.iter().all(|c| self.place.contains_key(&c.id)) {
                continue;
            }
            let new: Vec<CueId> = cues.iter().map(|c| c.id).collect();
            let old = if new.is_empty() {
                self.kids.remove(&container)
            } else {
                self.kids.insert(container, new.clone())
            };
            for (at, cue) in cues.iter().enumerate() {
                match self
                    .place
                    .insert(cue.id, Place { container, at })
                    .map(|p| p.container)
                {
                    None => {
                        delta.fresh.push(cue.id);
                        if matches!(cue.kind, CueKind::Group { .. })
                            || self.kids.contains_key(&CueContainer::Group(cue.id))
                        {
                            enqueue(CueContainer::Group(cue.id), &mut work);
                        }
                    }
                    Some(before) if before != container => {
                        delta.moved.push(cue.id);
                        if let CueContainer::Group(g) = before {
                            delta.former_parents.insert(g);
                        }
                    }
                    Some(_) => {}
                }
            }
            if let Some(old) = old {
                let now: HashSet<CueId> = new.into_iter().collect();
                left.extend(
                    old.into_iter()
                        .filter(|id| !now.contains(id))
                        .map(|id| (id, container)),
                );
            }
        }

        // A cue its container dropped and no other took is gone, with what it held.
        let mut tops: Vec<(CueId, CueContainer)> = left
            .into_iter()
            .filter(|(id, from)| self.container(*id) == Some(*from))
            .collect();
        for id in absent {
            if let Some(from) = self.container(id)
                && !tops.iter().any(|(t, _)| *t == id)
            {
                tops.push((id, from));
            }
        }
        for (top, from) in tops {
            if let CueContainer::Group(g) = from {
                delta.former_parents.insert(g);
            }
            let mut stack = vec![top];
            while let Some(id) = stack.pop() {
                if self.place.remove(&id).is_none() {
                    continue;
                }
                delta.gone.push(id);
                for kid in self
                    .kids
                    .remove(&CueContainer::Group(id))
                    .unwrap_or_default()
                {
                    // A kid that moved elsewhere this edit is no longer this group's.
                    if self.container(kid) == Some(CueContainer::Group(id)) {
                        stack.push(kid);
                    }
                }
            }
        }
        // A group that is itself gone is not somewhere cues can have left.
        delta.former_parents.retain(|g| self.place.contains_key(g));
        IndexChange::Delta(delta)
    }
}

/// The ids of `cue` and of everything below it.
fn subtree_ids(cue: &Cue, out: &mut HashSet<CueId>) {
    let mut stack = vec![cue];
    while let Some(c) = stack.pop() {
        out.insert(c.id);
        stack.extend(c.children());
    }
}

/// Finds the cues in `wanted` anywhere in `ws`, recording them in `located` and removing them
/// from `wanted` (what is left is not in the workspace). Ids are compared in a depth-first
/// walk that stops once everything is found; nothing is allocated per cue.
fn scan<'w>(
    ws: &'w Workspace,
    wanted: &mut Vec<CueId>,
    located: &mut HashMap<CueId, (CueContainer, &'w Cue)>,
) {
    if wanted.is_empty() {
        return;
    }
    for list in &ws.cue_lists {
        let mut stack: Vec<(std::slice::Iter<'w, Cue>, CueContainer)> =
            vec![(list.cues.iter(), CueContainer::List(list.id))];
        while let Some((level, container)) = stack.last_mut() {
            let container = *container;
            let Some(cue) = level.next() else {
                stack.pop();
                continue;
            };
            if let Some(at) = wanted.iter().position(|w| *w == cue.id) {
                wanted.swap_remove(at);
                located.insert(cue.id, (container, cue));
                if wanted.is_empty() {
                    return;
                }
            }
            if matches!(cue.kind, CueKind::Group { .. }) {
                stack.push((cue.children().iter(), CueContainer::Group(cue.id)));
            }
        }
    }
}
