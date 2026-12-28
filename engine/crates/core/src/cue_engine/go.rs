// SPDX-License-Identifier: GPL-3.0-or-later

//! GO and the playheads: GO, double-GO protection, moving a list's playhead, and which groups a
//! playhead is visiting.

use crate::cue::Cue;
use crate::model::{CueId, CueListId, Workspace};

use super::audition::Route;
use super::playhead::{self, Playhead};
use super::types::{Action, CueState, EngineWarning, GoIgnoredReason, HeadPut, HeadSeen};
use super::{Ctx, CueEngine};

impl CueEngine {
    // ----- GO and playheads -----

    pub(super) fn go(&mut self, list: CueListId, route: Route, cx: &mut Ctx) {
        let ignored = |reason, cx: &mut Ctx| cx.out.push(Action::GoIgnored { list, reason });
        if !cx.ws.cue_lists.iter().any(|l| l.id == list) {
            return ignored(GoIgnoredReason::UnknownList, cx);
        }
        if self.double_go(list, cx) {
            return ignored(GoIgnoredReason::DoubleGo, cx);
        }
        let (told, started) = (cx.out.len(), self.started.len());
        let paused = (self.playhead(list)).filter(|cue| self.state(*cue) == CueState::Paused);
        match self.go_on(list, cx.now, route, cx) {
            Err(reason) => return ignored(reason, cx),
            Ok(Some(cue)) if route == Route::Show => {
                let resumed = paused == Some(cue) && self.state(cue) != CueState::Paused;
                if resumed || self.started.len() > started {
                    let went = Action::Went {
                        list,
                        cue,
                        audition: false,
                    };
                    // Before what it did, however that is told.
                    cx.out.insert(told.min(cx.out.len()), went);
                }
            }
            // Its cue starts once this engine is done with the call (`run_auditions`).
            Ok(Some(cue)) => self.audition_go = Some((list, cue)),
            Ok(None) => {}
        }
        self.last_go = Some(self.pressed(cx));
        let pressed = self.last_go;
        if let Some(playhead) = self.playheads.get_mut(&list) {
            playhead.last_go = pressed;
        }
        self.begin_go_protection(cx);
    }

    /// Double-GO protection starts with an accepted GO when the interval is above zero; the app
    /// shows the GO button's border until `end_go_protection` says it is over.
    fn begin_go_protection(&mut self, cx: &mut Ctx) {
        let interval = cx.secs(cx.ws.settings.min_go_interval, &self.config);
        if interval == 0 {
            return;
        }
        self.go_protect_until = Some(self.pressed(cx).saturating_add(interval));
        cx.out.push(Action::GoProtection { active: true });
    }

    /// Ends protection once its time is inside this call's window (as every deadline is).
    pub(super) fn end_go_protection(&mut self, cx: &mut Ctx) {
        if self
            .go_protect_until
            .is_some_and(|until| until <= cx.horizon)
        {
            self.go_protect_until = None;
            cx.out.push(Action::GoProtection { active: false });
        }
    }

    /// Whether a GO on `list` now is within `min_go_interval` of the last one, on any list, or of
    /// the list's last start by its own trigger. A clock that went backwards
    /// (device restart) never blocks GO.
    fn double_go(&self, list: CueListId, cx: &Ctx) -> bool {
        let interval = cx.secs(cx.ws.settings.min_go_interval, &self.config);
        let now = self.pressed(cx);
        self.last_go
            .is_some_and(|last| now >= last && now - last < interval)
            || self.list_double_go(list, cx)
    }

    /// GO from `cue`: only if the playhead can rest there.
    pub(super) fn go_from(&mut self, list: CueListId, cue: CueId, route: Route, cx: &mut Ctx) {
        let Some(cues) = cx
            .ws
            .cue_lists
            .iter()
            .find(|l| l.id == list)
            .map(|l| &l.cues)
        else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        if !playhead::positions(cues).contains(&cue) {
            return cx.warn(EngineWarning::NotInList { list, cue });
        }
        // A GO that double-GO protection would refuse leaves the playhead where it was.
        if self.double_go(list, cx) {
            return cx.out.push(Action::GoIgnored {
                list,
                reason: GoIgnoredReason::DoubleGo,
            });
        }
        self.moved_by.insert(list, self.mover());
        self.move_playhead(list, Some(cue), cx);
        self.go(list, route, cx);
    }

    /// The playhead of `list` was put somewhere, if only where it stood, or a GO was made there: the
    /// change has a number of its own, higher than any before it in the workspace.
    pub(super) fn playhead_changed(&mut self, list: CueListId, cx: &mut Ctx) {
        self.head_rev = self.head_rev.saturating_add(1);
        let rev = self.head_rev;
        if let Some(playhead) = self.playheads.get_mut(&list) {
            playhead.rev = rev;
            let cue = playhead.cue;
            cx.out.push(Action::PlayheadChanged { list, cue, rev });
        }
    }

    /// A GO on `list` was for `cue`; `before`: the last change of a playhead before it.
    pub(super) fn note_go(
        &mut self,
        list: CueListId,
        cue: CueId,
        route: Route,
        before: u64,
        cx: &mut Ctx,
    ) {
        // Everybody has to hear of a GO, or the next they press would be older than it.
        if self.head_rev == before {
            self.playhead_changed(list, cx);
        }
        let rev = self.head_rev;
        if let Some(playhead) = self.playheads.get_mut(&list) {
            playhead.gone.add(rev, cue, route != Route::Show);
        }
    }

    /// Where the playhead of `list` stands, and the number of the change that put it there.
    pub fn head(&self, list: CueListId) -> Option<(Option<CueId>, u64)> {
        self.playheads.get(&list).map(|p| (p.cue, p.rev))
    }

    /// The number of the last change of a playhead.
    pub fn head_rev(&self) -> u64 {
        self.head_rev
    }

    /// The playheads that were put somewhere after change `rev`, by whatever chain of cues.
    pub fn heads_put_since(&self, rev: u64) -> impl Iterator<Item = HeadPut> + '_ {
        (self.playheads.iter())
            .filter(move |(_, p)| p.rev > rev)
            .map(move |(list, p)| HeadPut {
                list: *list,
                cue: p.cue,
                rev: p.rev,
                went: p.gone.last().is_some_and(|went| went > rev),
            })
    }

    /// What becomes of a GO on `list` by somebody who saw `cue` stand by since change `rev`: they
    /// may not know what others did since. `audition`: one of those, which are for themselves.
    pub fn head_seen(
        &self,
        ws: &Workspace,
        list: CueListId,
        cue: Option<CueId>,
        rev: u64,
        audition: bool,
    ) -> HeadSeen {
        let Some(playhead) = self.playheads.get(&list).filter(|_| rev <= self.head_rev) else {
            return HeadSeen::Outdated;
        };
        let Some(cue) = cue else {
            return match playhead.cue {
                None => HeadSeen::StandsBy,
                Some(_) => HeadSeen::Outdated,
            };
        };
        match playhead.gone.after(rev, cue, audition) {
            Some(true) => HeadSeen::Started,
            Some(false) if playhead.cue == Some(cue) => HeadSeen::StandsBy,
            Some(false) if in_list(ws, list, cue) => HeadSeen::Elsewhere(cue),
            Some(false) | None => HeadSeen::Outdated,
        }
    }

    pub(super) fn navigate(
        &mut self,
        list: CueListId,
        cx: &mut Ctx,
        step: fn(&mut Playhead, &[Cue]) -> bool,
    ) {
        let Some(cues) = cx
            .ws
            .cue_lists
            .iter()
            .find(|l| l.id == list)
            .map(|l| &l.cues)
        else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        let mover = self.mover();
        if let Some(playhead) = self.playheads.get_mut(&list)
            && step(playhead, cues)
        {
            self.moved_by.insert(list, mover);
            self.playhead_changed(list, cx);
            self.forget_continues(cx.ws, list, None);
        }
    }

    /// Where MSC SEQUENCE+ (`down`) or SEQUENCE- puts the list's playhead (QLab 5 manual p. 103:
    /// one cue sequence down or up; a sequence is a cue and the cues its auto-continue and
    /// auto-follow chain starts). Down: where a GO on the playhead's cue would put it. Up: the
    /// first cue of the sequence before the playhead's cue. `None`: the playhead stays.
    pub fn sequence_step(
        &self,
        ws: &Workspace,
        list: CueListId,
        down: bool,
    ) -> Option<Option<CueId>> {
        let cues = &ws.cue_lists.iter().find(|l| l.id == list)?.cues;
        let armed = |c: &Cue| self.is_armed(c);
        let broken = |c: &Cue| self.has_problems(c.id);
        match (self.playhead(list), down) {
            (None, true) => None,
            (Some(cue), true) => {
                let path = playhead::locate(cues, cue)?;
                Some(playhead::after_go(&path, armed, broken, |c| {
                    self.busy(c.id) || self.continued.contains(&c.id)
                }))
            }
            (cue, false) => {
                let path = match cue {
                    Some(cue) => playhead::locate(cues, cue)?,
                    None => vec![(cues.as_slice(), cues.len())],
                };
                playhead::sequence_before(&path, &armed, &broken).map(Some)
            }
        }
    }

    pub(super) fn set_playhead(&mut self, list: CueListId, cue: Option<CueId>, cx: &mut Ctx) {
        let Some(cues) = cx
            .ws
            .cue_lists
            .iter()
            .find(|l| l.id == list)
            .map(|l| &l.cues)
        else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        if let Some(id) = cue
            && !playhead::positions(cues).contains(&id)
        {
            return cx.warn(EngineWarning::NotInList { list, cue: id });
        }
        self.moved_by.insert(list, self.mover());
        self.move_playhead(list, cue, cx);
    }

    /// Told as a change of its playhead with the number it has: it did not move.
    pub(super) fn operator_goes_to(&mut self, list: CueListId, cx: &mut Ctx) {
        let Some((cue, rev)) = self.head(list) else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        self.moved_by.insert(list, self.mover());
        cx.out.push(Action::PlayheadChanged { list, cue, rev });
    }

    pub(super) fn set_playhead_by_number(&mut self, list: CueListId, number: String, cx: &mut Ctx) {
        let Some(cues) = cx
            .ws
            .cue_lists
            .iter()
            .find(|l| l.id == list)
            .map(|l| &l.cues)
        else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        let numbered = |c: &&Cue| c.number.as_deref() == Some(number.as_str());
        match playhead::position_cues(cues).into_iter().find(numbered) {
            Some(cue) => {
                self.moved_by.insert(list, self.mover());
                self.move_playhead(list, Some(cue.id), cx);
            }
            None => cx.warn(EngineWarning::NumberNotFound { list, number }),
        }
    }

    pub(super) fn move_playhead(&mut self, list: CueListId, cue: Option<CueId>, cx: &mut Ctx) {
        if self.playheads.get(&list).is_some_and(|p| p.cue == cue) {
            // Others may have moved it there, unseen by who puts it there now: that is said.
            return self.playhead_changed(list, cx);
        }
        self.move_playhead_after(list, cue, None, cx);
    }

    /// Moves the playhead; `gone` is the cue a GO started, whose own enter step (into an
    /// armed "start first and enter" group) is the one way into a group that keeps what the
    /// group's run fired (see `forget_continues`).
    pub(super) fn move_playhead_after(
        &mut self,
        list: CueListId,
        cue: Option<CueId>,
        gone: Option<CueId>,
        cx: &mut Ctx,
    ) {
        if let Some(playhead) = self.playheads.get_mut(&list)
            && playhead.set(cue)
        {
            self.playhead_changed(list, cx);
            self.forget_continues(cx.ws, list, gone);
        }
    }

    /// The list's playhead moved, or the list was edited: every group the playhead is in now
    /// and was not in when the engine last looked (`Playhead::around`) has been entered, and,
    /// unless it was entered by the GO on that group itself (`gone`), forgets that its run fired
    /// its continue. That memory belongs to the visit it was made in, so leaving a group
    /// entered afresh (a jump, stepping, a GoTo, an edit that moves the playhead or the cue into
    /// it) stands on the cue right after it, whatever the group did earlier in the show; an edit
    /// that leaves the playhead in the same groups keeps the visit (see `playhead::after_go`).
    pub(super) fn forget_continues(
        &mut self,
        ws: &Workspace,
        list: CueListId,
        gone: Option<CueId>,
    ) {
        let Some(cues) = ws.cue_lists.iter().find(|l| l.id == list).map(|l| &l.cues) else {
            return;
        };
        let Some(id) = self.playheads.get(&list).map(|p| p.cue) else {
            return;
        };
        let now = id
            .map(|id| playhead::groups_around(cues, id))
            .unwrap_or_default();
        self.enter_groups(list, now, gone);
    }

    /// [`Self::forget_continues`] with the groups around the playhead now (`now`, outermost
    /// first) already found.
    pub(super) fn enter_groups(&mut self, list: CueListId, now: Vec<CueId>, gone: Option<CueId>) {
        let Some(playhead) = self.playheads.get_mut(&list) else {
            return;
        };
        let before = std::mem::replace(&mut playhead.around, now);
        for group in &playhead.around {
            if !before.contains(group) && Some(*group) != gone {
                self.continued.remove(group);
                if let Some(auditions) = &mut self.auditions {
                    auditions.continued.remove(group);
                }
            }
        }
    }
}

/// Whether the playhead of `list` can stand on `cue`.
fn in_list(ws: &Workspace, list: CueListId, cue: CueId) -> bool {
    let list = ws.cue_lists.iter().find(|l| l.id == list);
    list.is_some_and(|l| playhead::positions(&l.cues).contains(&cue))
}
