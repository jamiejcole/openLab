// SPDX-License-Identifier: GPL-3.0-or-later

//! The lengths the cue list shows: a group's, and the time a playlist's child has to the next
//! one (its Post-Wait there). For display only. Playback times groups by `span_of`, never by
//! this: the two differ on purpose (a looping playlist has one pass here, a timeline ignores
//! what has no end, a start-first group has no length).
//!
//! A group's length is kept and worked out again only when something it goes by changed: an
//! edit names its cues (`sync_problems`), a file's length or a cue's problems or arming
//! changed. Each group around them is then worked out once, inner ones first.

use std::collections::{BTreeMap, BTreeSet};

use super::crossfade::overlaps;
use super::group::{Pass, step_of};
use super::{Ctx, CueEngine, SampleTime};
use crate::cue::{Cue, CueKind, GroupMode};
use crate::model::{CueId, Workspace};
use crate::protocol::CueShownTimes;

/// How long a group is shown to last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Length {
    /// It has none (start first, random): the cell is blank.
    Blank,
    /// It should have one and it is not known (an endless or unread child of a playlist): zero.
    Unknown,
    Known(SampleTime),
}

#[derive(Clone, Debug)]
struct Kept {
    length: Length,
    /// A timeline whose length only a disarmed child reaches: while it runs, nothing of that
    /// length passes.
    stalled: bool,
    children: Vec<CueId>,
}

#[derive(Clone, Debug)]
pub(super) struct Shown {
    /// Everything is to be worked out again.
    pub(super) all: bool,
    /// Cues something a length goes by changed for.
    pub(super) dirty: BTreeSet<CueId>,
    groups: BTreeMap<CueId, Kept>,
    /// The time to the next one, of each child of a playlist.
    post_waits: BTreeMap<CueId, SampleTime>,
    /// What was last handed out.
    told: BTreeMap<CueId, CueShownTimes>,
    /// Groups worked out so far (a cost measure for tests).
    worked_out: u64,
}

impl Default for Shown {
    fn default() -> Self {
        Self {
            all: true,
            dirty: BTreeSet::new(),
            groups: BTreeMap::new(),
            post_waits: BTreeMap::new(),
            told: BTreeMap::new(),
            worked_out: 0,
        }
    }
}

/// One `take_shown_times`.
#[derive(Default)]
struct Work {
    /// Groups still to be worked out.
    todo: BTreeSet<CueId>,
    /// Cues whose shown times may have changed.
    affected: BTreeSet<CueId>,
}

impl CueEngine {
    /// What of the shown lengths changed since the last call: the new times of each cue, both
    /// absent for one that has none any more. Call it after `handle`, which follows the edits;
    /// it costs a flag check when nothing changed.
    pub fn take_shown_times(&mut self, ws: &Workspace) -> Vec<CueShownTimes> {
        if self.side.is_some()
            || !self.problems_followed()
            || (!self.shown.all && self.shown.dirty.is_empty())
        {
            return Vec::new();
        }
        let cx = Ctx::bare(ws, 0);
        let mut work = Work::default();
        let dirty = std::mem::take(&mut self.shown.dirty);
        if std::mem::take(&mut self.shown.all) {
            work.affected.extend(self.shown.told.keys().copied());
            self.shown.groups.clear();
            self.shown.post_waits.clear();
            let mut stack: Vec<&Cue> = ws.cue_lists.iter().flat_map(|l| &l.cues).collect();
            while let Some(cue) = stack.pop() {
                if let CueKind::Group { children, .. } = &cue.kind {
                    work.todo.insert(cue.id);
                    stack.extend(children);
                }
            }
        } else {
            for cue in dirty {
                work.todo.insert(cue);
                work.todo.extend(self.cue_tree().ancestors(cue));
                work.affected.insert(cue);
            }
        }
        while let Some(cue) = work.todo.pop_first() {
            match self.cue_in(ws, cue) {
                Some(model) if matches!(model.kind, CueKind::Group { .. }) => {
                    self.work_out(model, 0, &mut work, &cx);
                }
                // One that was a group and was added again as another cue.
                Some(_) => self.forget_group(cue, &mut work),
                None => self.forget(cue, &mut work),
            }
        }
        let mut changed = Vec::new();
        for cue in work.affected {
            let times = self.shown_now(cue);
            if times.length.is_none() && times.post_wait.is_none() {
                if self.shown.told.remove(&cue).is_some() {
                    changed.push(times);
                }
            } else if self.shown.told.insert(cue, times.clone()).as_ref() != Some(&times) {
                changed.push(times);
            }
        }
        changed
    }

    /// What a group `elapsed` into its action has left of its shown length, for its bar; `None`
    /// inside: past it, or blank, empty or unknown. `None`: `cue` is no group. Report only: the
    /// group's end goes by what plays.
    pub fn shown_left(&self, cue: CueId, elapsed: SampleTime) -> Option<Option<SampleTime>> {
        self.shown.groups.get(&cue).map(|g| match g.length {
            Length::Known(length) => Some(length.saturating_sub(elapsed)).filter(|left| *left > 0),
            Length::Blank | Length::Unknown => None,
        })
    }

    /// Whether a running group's shown length is one that does not count ([`Kept::stalled`]).
    pub(super) fn shown_stalled(&self, cue: CueId) -> bool {
        self.shown.groups.get(&cue).is_some_and(|g| g.stalled)
    }

    /// The shown lengths as last handed out, in id order.
    pub fn shown_times(&self) -> Vec<CueShownTimes> {
        self.shown.told.values().cloned().collect()
    }

    /// The shown lengths of `ws` worked out from nothing, with what this engine knows of files,
    /// problems and arming: what the kept ones must equal (tests).
    pub fn shown_times_afresh(&mut self, ws: &Workspace) -> Vec<CueShownTimes> {
        let kept = std::mem::take(&mut self.shown);
        self.take_shown_times(ws);
        let fresh = self.shown_times();
        self.shown = kept;
        fresh
    }

    /// Groups worked out so far (a cost measure for tests).
    pub fn shown_groups_worked_out(&self) -> u64 {
        self.shown.worked_out
    }

    /// The groups inside each of `cues` that is a group are worked out again too: one added,
    /// or removed and added again, may have other cues under ids kept from before.
    pub(super) fn shown_look_inside(&mut self, ws: &Workspace, cues: &BTreeSet<CueId>) {
        let mut inside: Vec<&Cue> = cues.iter().filter_map(|c| self.cue_in(ws, *c)).collect();
        let mut found = Vec::new();
        while let Some(cue) = inside.pop() {
            if let CueKind::Group { children, .. } = &cue.kind {
                found.push(cue.id);
                inside.extend(children);
            }
        }
        self.shown.dirty.extend(found);
    }

    fn shown_now(&self, cue: CueId) -> CueShownTimes {
        let seconds = |frames: SampleTime| {
            let rate = u64::from(self.config.sample_rate().get());
            (frames.saturating_mul(1000) / rate) as f64 / 1000.0
        };
        let length = match self.shown.groups.get(&cue).map(|g| g.length) {
            None | Some(Length::Blank) => None,
            Some(Length::Unknown) => Some(0.0),
            Some(Length::Known(frames)) => Some(seconds(frames)),
        };
        CueShownTimes {
            cue,
            length,
            post_wait: self.shown.post_waits.get(&cue).copied().map(seconds),
        }
    }

    /// Drops what is kept of a cue that is gone, and of those that went with it.
    fn forget(&mut self, cue: CueId, work: &mut Work) {
        work.affected.insert(cue);
        self.shown.post_waits.remove(&cue);
        self.forget_group(cue, work);
    }

    /// Drops what is kept of `cue` as a group, and the cues that were in it and are gone.
    fn forget_group(&mut self, cue: CueId, work: &mut Work) {
        let Some(kept) = self.shown.groups.remove(&cue) else {
            return;
        };
        for child in kept.children {
            self.left(child, work);
        }
    }

    /// `child` may have left the group it was in: gone, or still there elsewhere.
    fn left(&mut self, child: CueId, work: &mut Work) {
        let tree = self.cue_tree();
        if !tree.contains(child) {
            return self.forget(child, work);
        }
        // Out at the top of a list, no playlist is around it.
        if tree.parent(child).is_none() {
            self.shown.post_waits.remove(&child);
        }
        work.affected.insert(child);
    }

    /// Works the group `group` out and keeps it, and first those inside it that need it.
    fn work_out(&mut self, group: &Cue, depth: usize, work: &mut Work, cx: &Ctx) -> Length {
        work.todo.remove(&group.id);
        let CueKind::Group { mode, children, .. } = &group.kind else {
            return Length::Unknown;
        };
        if depth > crate::validate::MAX_GROUP_DEPTH {
            return Length::Unknown;
        }
        // The groups inside, then the actions: `None` is unknown or endless.
        let actions: Vec<Option<SampleTime>> = children
            .iter()
            .map(|c| {
                if !matches!(c.kind, CueKind::Group { .. }) {
                    return self.action_span(c, 0, false, cx);
                }
                let kept = self.shown.groups.get(&c.id).map(|k| k.length);
                let length = match kept {
                    Some(length) if !work.todo.contains(&c.id) => length,
                    _ => self.work_out(c, depth.saturating_add(1), work, cx),
                };
                match length {
                    Length::Known(frames) => Some(frames),
                    Length::Blank | Length::Unknown => None,
                }
            })
            .collect();
        self.shown.worked_out = self.shown.worked_out.saturating_add(1);
        let mut post_waits = Vec::new();
        let mut stalled = false;
        let length = match mode {
            GroupMode::Timeline => {
                let (mut all, mut armed) = (0, 0);
                for (c, action) in children.iter().zip(&actions) {
                    let span = self.in_timeline(c, *action, cx).unwrap_or(0);
                    all = span.max(all);
                    if self.is_armed(c) {
                        armed = span.max(armed);
                    }
                }
                stalled = armed < all;
                Length::Known(all)
            }
            GroupMode::Playlist { loop_, .. } => {
                let overlap = self.crossfade_in(group).map(|s| s.frames);
                let last = children.iter().rposition(|c| self.is_armed(c));
                let mut pass = Some(Pass::default());
                for (at, (c, action)) in children.iter().zip(&actions).enumerate() {
                    let mut to_next = 0;
                    let broken = self.has_problems(c.id);
                    let pre = cx.secs(c.pre_wait, &self.config);
                    let turn = if !self.is_armed(c) || (broken && overlap.is_some()) {
                        Some((0, 0))
                    } else if broken {
                        // Its start keeps the timing: the pre-wait alone.
                        Some((pre, pre))
                    } else {
                        action.map(|action| {
                            let span = pre.saturating_add(action);
                            let step = step_of(span, action, &c.kind, overlap);
                            // A group in a crossfading playlist shows none, as in QLab 5.
                            let none = overlap.is_some()
                                && !overlaps(&c.kind)
                                && matches!(c.kind, CueKind::Group { .. });
                            if !none && (*loop_ || last != Some(at)) {
                                to_next = step.saturating_sub(pre);
                            }
                            (span, step)
                        })
                    };
                    pass = pass.zip(turn).map(|(pass, turn)| pass.then(turn));
                    post_waits.push((c.id, to_next));
                }
                match pass {
                    Some(pass) => Length::Known(if *loop_ { pass.next } else { pass.end }),
                    None => Length::Unknown,
                }
            }
            GroupMode::StartFirstAndEnter
            | GroupMode::StartFirstAndGoToNext
            | GroupMode::StartRandom => Length::Blank,
        };
        let ids: Vec<CueId> = children.iter().map(|c| c.id).collect();
        work.affected.insert(group.id);
        work.affected.extend(&ids);
        for child in &ids {
            self.shown.post_waits.remove(child);
        }
        self.shown.post_waits.extend(post_waits);
        let old = self.shown.groups.insert(
            group.id,
            Kept {
                length,
                stalled,
                children: ids.clone(),
            },
        );
        if let Some(old) = old {
            let now: BTreeSet<CueId> = ids.into_iter().collect();
            for child in old.children.into_iter().filter(|c| !now.contains(c)) {
                self.left(child, work);
            }
        }
        length
    }

    /// What the child `c` of a timeline, whose action lasts `action`, gives it: nothing if that
    /// is not known, but one pass of a loop, and the pre-wait of a cue that cannot play.
    fn in_timeline(&self, c: &Cue, action: Option<SampleTime>, cx: &Ctx) -> Option<SampleTime> {
        let pre = cx.secs(c.pre_wait, &self.config);
        let one_pass = || match &c.kind {
            CueKind::Audio { .. } | CueKind::Video { .. } => self.pass_lengths.get(&c.id).copied(),
            CueKind::Network {
                send, destination, ..
            } => {
                let on = cx.ws.network_message_type(*destination);
                Some(cx.secs(send.length(on), &self.config))
            }
            _ => None,
        };
        match action.or_else(one_pass) {
            Some(action) => Some(pre.saturating_add(action)),
            None => self.has_problems(c.id).then_some(pre),
        }
    }
}
