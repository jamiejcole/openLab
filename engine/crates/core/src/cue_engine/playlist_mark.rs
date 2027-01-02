// SPDX-License-Identifier: GPL-3.0-or-later

//! The child each Playlist group plays next (QLab 5.5 marks it in the cue list), kept for the
//! client and reported as it changes (`Action::PlaylistNextChanged`).

use std::collections::BTreeSet;
use std::collections::btree_map::{BTreeMap, Entry};

use crate::cue::{Cue, CueKind, GroupMode, SecondTrigger};
use crate::model::{CueId, Workspace};

use super::operations::StartPath;
use super::run::{Aim, Phase, Run, Slot};
use super::slot_index::SlotFacts;
use super::time::SampleTime;
use super::{Action, Ctx, CueEngine};

/// What an edit not yet followed changed, for the marks: every cue, or these.
#[derive(Clone, Debug)]
pub(super) enum MarksEdit {
    All,
    Cues(BTreeSet<CueId>),
}

/// The Playlist groups whose mark can change though nothing of them does, so they are looked at on
/// every call, by the cue that is why:
/// - one broken or left paused by a lost device is why for itself and the group it is in: whether a
///   start plays it can change with no state change (its device comes back; a broken run settles into
///   a break, or its frozen timers end);
/// - one whose voice's start, or a command for it, is still ahead is why for every group around it,
///   until then: whether a panic fades it out or stops it at once depends on `now`.
#[derive(Clone, Debug, Default)]
pub(super) struct MarksNear {
    /// Until when each cue is why (a failed one: always), and for which playlists.
    why: BTreeMap<CueId, (SampleTime, Vec<CueId>)>,
    /// The same by time, the first over first.
    ends: BTreeSet<(SampleTime, CueId)>,
    /// How many cues are why for each playlist.
    playlists: BTreeMap<CueId, usize>,
}

impl MarksNear {
    fn add(&mut self, cue: CueId, until: SampleTime, playlists: Vec<CueId>) {
        if playlists.is_empty() {
            return;
        }
        for playlist in &playlists {
            *self.playlists.entry(*playlist).or_default() += 1;
        }
        self.ends.insert((until, cue));
        self.why.insert(cue, (until, playlists));
    }

    fn remove(&mut self, cue: CueId) {
        let Some((until, playlists)) = self.why.remove(&cue) else {
            return;
        };
        self.ends.remove(&(until, cue));
        for playlist in playlists {
            if let Entry::Occupied(mut count) = self.playlists.entry(playlist) {
                *count.get_mut() -= 1;
                if *count.get() == 0 {
                    count.remove();
                }
            }
        }
    }

    /// Lets go of the cues that are why no longer on `now`.
    fn pass(&mut self, now: SampleTime) {
        while let Some((until, cue)) = self.ends.first().copied()
            && until <= now
        {
            self.remove(cue);
        }
    }
}

impl CueEngine {
    /// The child the Playlist group `group` plays next. Not running: the first child that a
    /// start plays, as `start` decides ([`Self::start_path`]): a run of its own is kept as the
    /// one playing (a broken one too) unless its second trigger ends it (a stop, or a panic
    /// that stops it at once rather than fading it out); a cue broken at run time with no run,
    /// one left paused by a lost device still away, a skipped one and a new run of one with
    /// static problems are passed over. A looping one goes round again after every pass that
    /// plays none but started a run, to the children whose runs it ended as new runs. Playing:
    /// the one after its current child as the group stands (wrapping when it loops, the current
    /// one as a new run). None once it is stopping, devamped or halted, past its last child, or
    /// for a shuffled playlist whose order is not drawn yet (not running, or between passes);
    /// none too, before its action, for a disarmed one or one loaded to a time at or past its
    /// span (its start plays no child), and for any other cue.
    /// `Action::PlaylistNextChanged` reports each change.
    pub fn next_in_playlist(&self, group: CueId) -> Option<CueId> {
        self.playlist_marks.get(&group).copied()
    }

    /// The child the Playlist group `group` is on: the one it plays or has paused (in a
    /// crossfade the one arriving), the one a load put it before, or none while it does not run.
    /// Of its audition where that is what shows.
    pub fn current_in_playlist(&self, group: CueId) -> Option<CueId> {
        match self.awake().filter(|_| self.shows_audition(group)) {
            // The auditions keep no marks: asked of their runs, which are few.
            Some(auditions) => auditions.compute_current(group),
            None => self.playlist_currents.get(&group).copied(),
        }
    }

    /// Whether the Playlist group `group` takes `child` as the cue it is on, told so now
    /// ([`Input::PlaylistGo`](super::Input::PlaylistGo)): it starts, or is the one already.
    /// Of its audition where that is what shows.
    pub fn takes_child(&self, ws: &Workspace, group: CueId, child: CueId) -> bool {
        match self.awake().filter(|_| self.shows_audition(group)) {
            Some(auditions) => auditions.child_to_play(ws, group, child).is_ok(),
            None => self.child_to_play(ws, group, child).is_ok(),
        }
    }

    /// Every Playlist group that is on a child, with it ([`Self::current_in_playlist`]).
    pub fn playlist_currents(&self) -> impl Iterator<Item = (CueId, CueId)> + '_ {
        let auditions = (self.awake().into_iter())
            .flat_map(|a| a.slots.iter())
            .map(|s| *s.0);
        let groups: BTreeSet<CueId> =
            (self.playlist_currents.keys().copied().chain(auditions)).collect();
        groups
            .into_iter()
            .filter_map(|group| Some((group, self.current_in_playlist(group)?)))
    }

    /// [`Self::current_in_playlist`] from the group's slot now.
    fn compute_current(&self, group: CueId) -> Option<CueId> {
        match self.slots.get(&group)? {
            Slot::Loaded(_) => self.next_in_playlist(group),
            Slot::Active(run) => {
                let (child, seq) = run.group.as_ref()?.playlist.as_ref()?.current?;
                matches!(self.slots.get(&child), Some(Slot::Active(r)) if r.seq == seq)
                    .then_some(child)
            }
            _ => None,
        }
    }

    /// Every Playlist group with a next child, in group id order.
    pub fn playlist_marks(&self) -> impl Iterator<Item = (CueId, CueId)> + '_ {
        self.playlist_marks.iter().map(|(g, c)| (*g, *c))
    }

    /// The cues the pending edit touched, with the groups they were in before it (the index is
    /// not yet brought up to date): taken before the edit is followed.
    pub(super) fn marks_edit_before_sync(&self) -> MarksEdit {
        match self.pending_cues() {
            None => MarksEdit::All,
            Some(touched) => {
                let tree = self.problems.tree();
                let parents: Vec<CueId> = touched.iter().filter_map(|c| tree.parent(*c)).collect();
                let mut cues: BTreeSet<CueId> = touched.into_iter().collect();
                cues.extend(parents);
                MarksEdit::Cues(cues)
            }
        }
    }

    /// Notes the cues whose state, arming or problems what the call has done so far changes.
    pub(super) fn note_reported(&mut self, cx: &Ctx) {
        self.reported.extend(cx.out.iter().filter_map(|a| match a {
            Action::StateChanged { cue, .. }
            | Action::SetArmed { cue, .. }
            // Of a cue that runs, its state stays; the span of what is around it does not.
            | Action::ProblemsChanged { cue, .. } => Some(*cue),
            _ => None,
        }));
    }

    /// Brings the marks up to date at the end of a moment and reports each that changed, in group id
    /// order. Looked at: every group after an edit with no footprint; else the cues an edit touched,
    /// the groups they were and are in, and the groups inside a touched group (an added subtree);
    /// the groups that had a mark (one may be gone); every group with a run; those in
    /// [`MarksNear`] before this moment or after it; each cue loaded in this moment; and each cue whose
    /// state, arming, problems or length changed in this moment, with the groups around it. So a moment
    /// costs what it touched (and how deep it is nested).
    pub(super) fn sync_playlist_marks(&mut self, edit: Option<MarksEdit>, cx: &mut Ctx) {
        self.note_reported(cx);
        let ws = cx.ws;
        let mut look: BTreeSet<CueId> = self.slots.groups().collect();
        // Before too: a cue that is why no longer may have ended with no state change.
        look.extend(self.marks_near.playlists.keys());
        self.follow_marks_near(edit.is_some(), cx);
        look.extend(self.marks_near.playlists.keys());
        look.extend(self.playlist_currents.keys());
        let tree = self.problems.tree();
        // A playlist moved on by its trigger takes no other on that sample (`skip_ends`): what is
        // around it looks again once that has passed.
        let moved = |id: &CueId| {
            matches!(self.slots.run(id), Some(Run { group: Some(g), .. })
                if g.skipped.is_some())
        };
        let moved: Vec<CueId> = look.iter().copied().filter(moved).collect();
        look.extend(moved.into_iter().flat_map(|id| tree.ancestors(id)));
        match edit {
            None => {}
            Some(MarksEdit::All) => {
                self.whole_show_passes = self.whole_show_passes.saturating_add(1);
                look.extend(ws.cues().filter(|c| is_playlist(c)).map(|c| c.id));
                look.extend(self.playlist_marks.keys().copied());
            }
            Some(MarksEdit::Cues(cues)) => {
                for id in &cues {
                    look.insert(*id);
                    look.extend(tree.parent(*id));
                    if let Some(cue) = tree.locate(ws, *id)
                        && !cue.children().is_empty()
                    {
                        look.extend(super::group::descendants(cue));
                    }
                }
                look.extend(self.playlist_marks.keys().copied());
            }
        }
        // A length that arrived, or a cue that broke or was disarmed, may put every playlist
        // above it loaded to a time past its span (the span counts nested children).
        for cue in std::mem::take(&mut self.lengths_changed) {
            look.extend(tree.ancestors(cue));
        }
        look.extend(std::mem::take(&mut self.loaded_now));
        let mut reported = std::mem::take(&mut self.reported);
        reported.sort_unstable();
        reported.dedup();
        for cue in reported {
            // Most are no playlist, and have no mark to lose.
            if self.playlist_marks.contains_key(&cue)
                || tree.locate(ws, cue).is_some_and(is_playlist)
            {
                look.insert(cue);
            }
            look.extend(tree.ancestors(cue));
        }
        let mut changed = Vec::new();
        let mut looked = Vec::new();
        for id in look {
            let next = tree
                .locate(ws, id)
                .filter(|c| is_playlist(c))
                .and_then(|group| self.compute_next(group, cx));
            if self.playlist_marks.get(&id).copied() != next {
                changed.push((id, next));
            }
            looked.push(id);
        }
        for (group, next) in changed {
            match next {
                Some(child) => self.playlist_marks.insert(group, child),
                None => self.playlist_marks.remove(&group),
            };
            cx.out.push(Action::PlaylistNextChanged { group, next });
        }
        // After the marks: a loaded group is on the child marked.
        for group in looked {
            match self.compute_current(group) {
                Some(child) => self.playlist_currents.insert(group, child),
                None => self.playlist_currents.remove(&group),
            };
        }
    }

    /// Brings [`MarksNear`] up to date from the runs that changed in this call; after an edit, which
    /// can move cues and make a group a playlist, from all runs.
    fn follow_marks_near(&mut self, edited: bool, cx: &Ctx) {
        let mut changed = self.slots.take_news();
        if edited {
            self.marks_near = MarksNear::default();
            let news = |slot| SlotFacts::of(Some(slot)).is_news();
            changed = (self.slots.iter())
                .filter(|(_, slot)| news(*slot))
                .map(|(id, _)| *id)
                .collect();
        }
        self.marks_near.pass(cx.now);
        let tree = self.problems.tree();
        let playlist = |id: &CueId| tree.locate(cx.ws, *id).is_some_and(is_playlist);
        for id in changed {
            self.marks_near.remove(id);
            let facts = SlotFacts::of(self.slots.get(&id));
            if facts.failed {
                let around = [Some(id), tree.parent(id)].into_iter().flatten();
                let around = around.filter(playlist).collect();
                self.marks_near.add(id, SampleTime::MAX, around);
            } else if facts.ahead > cx.now {
                let around = tree.ancestors(id).filter(playlist).collect();
                self.marks_near.add(id, facts.ahead, around);
            }
        }
    }

    /// The runs that changed are only of use to the marks, which are the show's.
    pub(super) fn skip_marks(&mut self) {
        self.lengths_changed.clear();
        self.loaded_now.clear();
        self.slots.take_news();
    }

    /// [`Self::next_in_playlist`] worked out from the group's run and children now.
    fn compute_next(&self, group: &Cue, cx: &Ctx) -> Option<CueId> {
        let (ws, now) = (cx.ws, cx.now);
        let CueKind::Group {
            mode: GroupMode::Playlist { loop_, shuffle },
            children,
            ..
        } = &group.kind
        else {
            return None;
        };
        let overlap = self.crossfade_in(group).map(|s| s.frames);
        // One pass over `kids` as `playlist_next` makes it: the child that plays, else whether a
        // child started a run in it. The runs it ends join `ended`, idle when it meets them again,
        // as is the child playing now (it has ended by the time the playlist moves on).
        let pass = |kids: &[Cue], ended: &mut Vec<CueId>| {
            let mut started = false;
            for c in kids {
                match self.child_meets(c, (ended.contains(&c.id), overlap.is_some()), now, ws) {
                    Meet::Plays => return (Some(c.id), started),
                    Meet::Passed {
                        started: s,
                        ended: e,
                    } => {
                        started |= s;
                        if e {
                            ended.push(c.id);
                        }
                    }
                }
            }
            (None, started)
        };
        // The pass from `from`, then round again while it loops: a running playlist goes round
        // at the end of its pass, and after any pass in which a child started a run (that run's
        // end moves it on again); a start of the playlist opens with a pass, so it goes round only
        // that way. A round that ended no run is the same as the one after it: none plays.
        let walk = |from: usize, idle: Option<CueId>, opens_with_pass: bool| {
            let mut ended: Vec<CueId> = idle.into_iter().collect();
            let (mut next, mut started) =
                pass(children.get(from..).unwrap_or_default(), &mut ended);
            let mut round = *loop_ && (started || !opens_with_pass);
            while next.is_none() && round {
                let before = ended.len();
                (next, started) = pass(children, &mut ended);
                round = started && ended.len() > before;
            }
            next
        };
        // Of a shuffled pass, from its place `from` on.
        let ordered = |order: &[CueId], from: usize| {
            (order.iter().skip(from))
                .filter_map(|id| children.get(self.position_in(children, *id)?))
                .find(|c| self.child_meets(c, (false, overlap.is_some()), now, ws) == Meet::Plays)
                .map(|c| c.id)
        };
        // A disarmed group keeps only its timing: its start plays no child.
        let plays_children = !*shuffle && self.is_armed(group);
        let first = || plays_children.then(|| walk(0, None, true)).flatten();
        // Loaded to a time: from the child that falls in, then as a running one goes on.
        let from = |offset: SampleTime, aim: Option<&Aim>| {
            if offset == 0 || !self.is_armed(group) {
                return first();
            }
            let order = aim.map_or(&[][..], |a| &a.order);
            if *shuffle && order.is_empty() {
                return None;
            }
            let order = if *shuffle { order } else { &[] };
            match self.child_at(children, (*loop_, overlap), order, offset, cx) {
                Some(a) if *shuffle => ordered(order, a.place),
                Some(a) => walk(a.place, None, false),
                None => first(),
            }
        };
        let run = match self.slots.get(&group.id) {
            // Loaded to a time at or past its span, its start plays no child either.
            Some(Slot::Loaded(l))
                if self.playlist_spent(children, (*loop_, overlap), l.action_offset, cx) =>
            {
                return None;
            }
            Some(Slot::Loaded(l)) => return from(l.action_offset, l.aim.as_deref()),
            Some(Slot::Active(run)) => run,
            _ => return first(),
        };
        let Some(g) = &run.group else {
            return first();
        };
        if g.stopping || g.devamp.is_some() || g.halt.is_some() || g.cut_short {
            return None;
        }
        match run.phase {
            Phase::PreWait { .. } => return from(run.action_offset, g.aim.as_deref()),
            Phase::Done => return None,
            Phase::Action { .. } => {}
        }
        // It started no child (loaded past its span, or no playlist then) and starts none now: it
        // only lasts while one that was started on its own does.
        let p = g.playlist.as_ref()?;
        if !p.order.is_empty() {
            let from = if p.current.is_some() {
                p.pos.saturating_add(1)
            } else {
                p.pos
            };
            return ordered(&p.order, from);
        }
        // As the group stands now: after the current child, or the one that took its place.
        let from = p
            .current
            .and_then(|(c, _)| self.position_in(children, c))
            .map_or(p.index, |i| i.saturating_add(1));
        walk(from, p.current.map(|(c, _)| c), false)
    }

    /// Whether "play next" (`back`: "play previous") on the playlist `group` ends its run at once, as
    /// [`Self::playlist_skip`] would: no child it goes on to starts or keeps a run, and none that
    /// was started on its own holds it.
    pub(super) fn skip_ends(
        &self,
        group: &Cue,
        back: bool,
        now: SampleTime,
        ws: &Workspace,
    ) -> bool {
        let CueKind::Group {
            mode: GroupMode::Playlist { loop_, .. },
            children,
            ..
        } = &group.kind
        else {
            return false;
        };
        let Some(Slot::Active(run)) = self.slots.get(&group.id) else {
            return false;
        };
        let Some(g) = run.group.as_ref() else {
            return false;
        };
        let in_action = matches!(run.phase, Phase::Action { .. });
        if !in_action || g.stopping || g.devamp.is_some() || g.skipped == Some(now) {
            return false;
        }
        let Some(p) = &g.playlist else { return false };
        let current = p.current.map(|(c, _)| c);
        let crossfades = self.crossfade_in(group).is_some();
        // It falls first, and so do those that do already.
        if crossfades
            && run.paused_at.is_none()
            && (current.is_some_and(|c| self.can_fall(c))
                || (self.slots.has_child(group.id, current.as_slice())))
        {
            return false;
        }
        // The pass as it goes on: each child's place in it, and where the current one stands.
        let (pass, here): (Vec<&Cue>, usize) = if p.order.is_empty() {
            let here = current.and_then(|c| self.position_in(children, c));
            (children.iter().collect(), here.unwrap_or(p.index))
        } else {
            let known = |id: &CueId| children.get(self.position_in(children, *id)?);
            let before = p.order.iter().take(p.pos).filter_map(known).count();
            (p.order.iter().filter_map(known).collect(), before)
        };
        let from = if back {
            let playable = |c: &&Cue| {
                self.is_armed(c)
                    && !self.has_problems(c.id)
                    && !matches!(self.slots.get(&c.id), Some(Slot::Broken(_)))
            };
            let before = pass.iter().take(here).rposition(playable);
            match before.or_else(|| pass.iter().rposition(playable).filter(|_| *loop_)) {
                Some(at) => at,
                None if *loop_ => here,
                // Before its first child it stops.
                None => return true,
            }
        } else if current.is_some() {
            here.saturating_add(1)
        } else {
            here
        };
        // The current child is stopped first.
        let mut over: Vec<CueId> = current.into_iter().collect();
        let mut holds =
            |c: &Cue| match self.child_meets(c, (over.contains(&c.id), crossfades), now, ws) {
                Meet::Plays => true,
                Meet::Passed { started, ended } => {
                    if ended {
                        over.push(c.id);
                    }
                    started
                }
            };
        let goes_on =
            pass.iter().skip(from).any(|c| holds(c)) || (*loop_ && children.iter().any(&mut holds));
        !goes_on && run.post_wait.is_none() && !self.slots.has_child(group.id, &over)
    }

    /// What a start of the playlist's child `c` does, by what `start` does with its runtime
    /// (`idle`: as if it had none). One left as it is is taken as the child playing if it is a
    /// run (a broken one, or one fading out in a panic); a trigger that ends the run passes it
    /// and leaves it idle; a new run of a cue with static problems only keeps its timing (C-G3),
    /// so it is passed though it started. In a playlist that crossfades (`crossfades`) that one is
    /// passed over with no run, and a disarmed one with it, and one that falls is started again.
    fn child_meets(
        &self,
        c: &Cue,
        (idle, crossfades): (bool, bool),
        now: SampleTime,
        ws: &Workspace,
    ) -> Meet {
        let fresh = || {
            if !self.is_armed(c) || (crossfades && self.has_problems(c.id)) {
                Meet::Passed {
                    started: false,
                    ended: false,
                }
            } else if !self.is_skipped(c) && !self.has_problems(c.id) {
                Meet::Plays
            } else {
                Meet::Passed {
                    started: !self.is_skipped(c),
                    ended: false,
                }
            }
        };
        if idle || self.is_leaving(c.id) {
            return fresh();
        }
        match self.start_path(c) {
            StartPath::Refused | StartPath::Skipped
                if matches!(self.slots.get(&c.id), Some(Slot::Active(_))) =>
            {
                Meet::Plays
            }
            StartPath::Refused | StartPath::Skipped => Meet::Passed {
                started: false,
                ended: false,
            },
            StartPath::Trigger(SecondTrigger::HardStopAndRestart) | StartPath::Fresh => fresh(),
            StartPath::Trigger(option) if self.trigger_stops(c, option, now, ws) => Meet::Passed {
                started: false,
                ended: true,
            },
            StartPath::Trigger(_) | StartPath::Resume => Meet::Plays,
        }
    }
}

/// What a playlist does with a child it meets ([`CueEngine::child_meets`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meet {
    Plays,
    /// Passed over: `started` a run of it (one that ends at once, or keeps only its timing),
    /// `ended` the run it had.
    Passed {
        started: bool,
        ended: bool,
    },
}

fn is_playlist(cue: &Cue) -> bool {
    matches!(
        cue.kind,
        CueKind::Group {
            mode: GroupMode::Playlist { .. },
            ..
        }
    )
}
