// SPDX-License-Identifier: GPL-3.0-or-later

//! What an operator's request does to a playhead (NET-06). Beside other people a GO comes with
//! what its operator saw, or after a request of theirs that is not answered yet; both ends judge
//! those requests by this one list. There is no arm for "any other": a new action has to say what
//! it does.

use std::collections::BTreeSet;

use crate::cue::{ContinueMode, CueKind, Hotkey};
use crate::model::{CueId, CueListId, Workspace};
use crate::protocol::{HotkeyPhase, TransportAction};
use crate::tree;

/// What a request does to a playhead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadUse {
    Nothing,
    /// A GO for a cue it names or that was seen: where the playhead is after it only the engine
    /// knows.
    Go(CueListId),
    /// Goes or moves from wherever the playhead is by then, which nobody may have seen.
    Blind(CueListId),
    /// Puts it on this cue.
    Put(CueListId, Option<CueId>),
    /// Puts every list's on its first cue.
    First,
    /// Starts these cues: a GoTo among them or behind them moves one, no matter whose.
    Starts(Vec<CueId>),
}

/// Where a request leaves the playhead of one list, as far as its sender can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaves {
    Known(Option<CueId>),
    Unknown,
}

impl TransportAction {
    pub fn head_use(&self) -> HeadUse {
        match self {
            Self::GoFrom { list, .. } | Self::GoSeen { list, .. } => HeadUse::Go(*list),
            Self::Go { list, .. }
            | Self::StartList { list }
            | Self::ListTriggerReleased { list }
            | Self::SetPlayheadByNumber { list, .. }
            | Self::PlayheadNext { list }
            | Self::PlayheadPrevious { list }
            | Self::PlayheadNextSequence { list }
            | Self::PlayheadPreviousSequence { list } => HeadUse::Blind(*list),
            Self::SetPlayhead { list, cue } => HeadUse::Put(*list, *cue),
            Self::ResetAll => HeadUse::First,
            Self::Start { cue, .. } | Self::Preview { cue, .. } | Self::TriggerReleased { cue } => {
                HeadUse::Starts(vec![*cue])
            }
            Self::Batch { actions } => {
                let starts: Vec<CueId> = (actions.iter())
                    .flat_map(|a| match a.head_use() {
                        HeadUse::Starts(cues) => cues,
                        HeadUse::Nothing
                        | HeadUse::Go(_)
                        | HeadUse::Blind(_)
                        | HeadUse::Put(..)
                        | HeadUse::First => Vec::new(),
                    })
                    .collect();
                if starts.is_empty() {
                    HeadUse::Nothing
                } else {
                    HeadUse::Starts(starts)
                }
            }
            Self::Panic
            | Self::StopAll
            | Self::HardStopAll
            | Self::PanicCue { .. }
            | Self::PauseAll
            | Self::ResumeAll
            | Self::Stop { .. }
            | Self::HardStop { .. }
            | Self::Pause { .. }
            // What a cue does once its wait goes on or is over it does by itself.
            | Self::Resume { .. }
            | Self::Load { .. }
            | Self::Seek { .. }
            | Self::Reset { .. }
            | Self::RevertFade { .. }
            | Self::StopPreview { .. } => HeadUse::Nothing,
        }
    }
}

impl Workspace {
    /// The lists whose playhead `action` may move, and where to.
    pub fn heads_moved(&self, action: &TransportAction) -> Vec<(CueListId, Leaves)> {
        match action.head_use() {
            HeadUse::Nothing => Vec::new(),
            HeadUse::Go(list) | HeadUse::Blind(list) => vec![(list, Leaves::Unknown)],
            HeadUse::Put(list, cue) => vec![(list, Leaves::Known(cue))],
            HeadUse::First => (self.with_playheads())
                .map(|l| (l.id, Leaves::Known(l.cues.first().map(|c| c.id))))
                .collect(),
            HeadUse::Starts(cues) if cues.iter().any(|cue| self.goes_to(*cue)) => self.any_head(),
            HeadUse::Starts(_) => Vec::new(),
        }
    }

    /// As [`Self::heads_moved`], for a key that starts cues and lists.
    pub fn heads_moved_by_key(
        &self,
        hotkey: &Hotkey,
        phase: HotkeyPhase,
    ) -> Vec<(CueListId, Leaves)> {
        let up = phase == HotkeyPhase::Up;
        let cues = self.cues_with_hotkey(hotkey);
        let goes_to = cues.into_iter().any(|cue| {
            let on_release =
                |cue| (self.find_cue(cue)).is_some_and(|c| c.second_trigger_on_release);
            (!up || on_release(cue)) && self.goes_to(cue)
        });
        if goes_to {
            return self.any_head();
        }
        let mut lists = self.lists_with_hotkey(hotkey);
        lists.retain(|id| {
            (self.with_playheads())
                .any(|l| l.id == *id && (!up || l.settings.second_trigger_on_release))
        });
        lists.into_iter().map(|l| (l, Leaves::Unknown)).collect()
    }

    fn with_playheads(&self) -> impl Iterator<Item = &crate::model::CueList> {
        self.cue_lists.iter().filter(|l| !l.is_cart())
    }

    fn any_head(&self) -> Vec<(CueListId, Leaves)> {
        (self.with_playheads())
            .map(|l| (l.id, Leaves::Unknown))
            .collect()
    }

    /// Whether starting `cue` may run a GoTo cue: itself, one in it, or one it takes along or
    /// starts. Which list that moves a Target cue may have changed, so nobody asks here.
    fn goes_to(&self, cue: CueId) -> bool {
        let mut next = vec![cue];
        let mut seen = BTreeSet::new();
        while let Some(cue) = next.pop() {
            let Some(path) = tree::find_path(self, cue).filter(|_| seen.insert(cue)) else {
                continue;
            };
            let Some((siblings, at)) = (path.split())
                .and_then(|(parents, at)| Some((tree::container(self, path.list, parents)?, at)))
            else {
                continue;
            };
            let Some(cue) = siblings.get(at) else {
                continue;
            };
            match &cue.kind {
                CueKind::GoTo { .. } => return true,
                CueKind::Start { target } => next.extend(*target),
                _ => next.extend(cue.children().iter().map(|c| c.id)),
            }
            if cue.continue_mode != ContinueMode::DoNotContinue {
                next.extend(siblings.get(at.saturating_add(1)).map(|c| c.id));
            }
        }
        false
    }
}
