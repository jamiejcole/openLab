// SPDX-License-Identifier: GPL-3.0-or-later

//! What a stop that goes ahead of a guest's other messages means for the starts sent before it
//! that still wait. The same on both computers: the guest's own engine may hold them back too.

use std::collections::HashSet;

use openlab_core::protocol::{ErrorBody, ErrorCode, Outcome, TransportAction};
use openlab_core::{CueId, CueIndex, CueListId};

/// The cues a stop names.
pub(crate) struct Stopped<'a> {
    cues: HashSet<CueId>,
    /// The list whose press it ends.
    list: Option<CueListId>,
    /// It is the end of a press, so it is meant for the start that names its cue or list.
    release: bool,
    index: &'a CueIndex,
}

impl<'a> Stopped<'a> {
    pub(crate) fn by(stop: &TransportAction, index: &'a CueIndex) -> Self {
        let (cues, release) = match stop {
            TransportAction::Batch { actions } => {
                let cues = actions.iter().filter_map(TransportAction::batch_cue);
                (cues.collect(), false)
            }
            TransportAction::TriggerReleased { cue } => (HashSet::from([*cue]), true),
            TransportAction::ListTriggerReleased { .. } => (HashSet::new(), true),
            stop => (stop.batch_cue().into_iter().collect(), false),
        };
        let list = match stop {
            TransportAction::ListTriggerReleased { list } => Some(*list),
            _ => None,
        };
        Self {
            cues,
            list,
            release,
            index,
        }
    }

    /// Whether `cue`, what it is in or what is in it is stopped.
    fn touches(&self, cue: CueId) -> bool {
        self.cues.contains(&cue)
            || self.index.ancestors(cue).any(|at| self.cues.contains(&at))
            || (self.cues.iter()).any(|stopped| self.index.ancestors(*stopped).any(|at| at == cue))
    }
}

/// What a waiting action is to a stop sent after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Before {
    /// Nothing: a playhead move, a load, or the start of another cue.
    Apart,
    /// It starts something, and which cue is not known before it does. Made first if it can be;
    /// else called off, as the stop may be meant for it.
    Unnamed,
    /// It starts what is stopped: called off.
    Meant,
}

/// What `action` is to a stop of `stopped` sent after it.
pub(crate) fn before_stop(action: &TransportAction, stopped: &Stopped<'_>) -> Before {
    match action {
        // Letting go of a press ends nothing on the audition outputs.
        TransportAction::Start {
            audition: true, ..
        } if stopped.release => Before::Apart,
        TransportAction::Start { cue, .. }
        | TransportAction::Resume { cue }
        | TransportAction::Preview { cue, .. }
        | TransportAction::PlaylistNext { cue }
        | TransportAction::PlaylistPrevious { cue }
        // One that waits here starts its cue again.
        | TransportAction::TriggerReleased { cue }
            if stopped.touches(*cue) =>
        {
            Before::Meant
        }
        // It starts the child, so a stop of either was sent after it.
        TransportAction::PlaylistGo { cue, child }
            if stopped.touches(*cue) || stopped.touches(*child) =>
        {
            Before::Meant
        }
        TransportAction::GoFrom { cue, .. }
        | TransportAction::GoSeen {
            cue: Some(cue),
            pending: 0,
            ..
        } if !stopped.release && stopped.touches(*cue) => {
            Before::Meant
        }
        // The end of the press on a list is meant for its start.
        TransportAction::StartList { list } | TransportAction::ListTriggerReleased { list }
            if stopped.list == Some(*list) =>
        {
            Before::Meant
        }
        TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::GoSeen { .. }
        | TransportAction::StartList { .. }
        | TransportAction::ListTriggerReleased { .. }
        | TransportAction::ResumeAll
            if !stopped.release =>
        {
            Before::Unnamed
        }
        TransportAction::Batch { actions } => (actions.iter())
            .map(|a| before_stop(a, stopped))
            .max()
            .unwrap_or(Before::Apart),
        _ => Before::Apart,
    }
}

/// Whether `action` can start something: a stop of the whole show calls it off.
pub(crate) fn may_start(action: &TransportAction) -> bool {
    match action {
        TransportAction::Start { .. }
        | TransportAction::Resume { .. }
        | TransportAction::Preview { .. }
        // A group's children that play at the time it is moved to.
        | TransportAction::Scrub { .. }
        | TransportAction::PlaylistNext { .. }
        | TransportAction::PlaylistPrevious { .. }
        | TransportAction::PlaylistGo { .. }
        | TransportAction::TriggerReleased { .. }
        | TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::GoSeen { .. }
        | TransportAction::StartList { .. }
        | TransportAction::ListTriggerReleased { .. }
        | TransportAction::ResumeAll => true,
        TransportAction::Batch { actions } => actions.iter().any(may_start),
        _ => false,
    }
}

/// The answer to a batch whose starts were called off, once the stops and pauses left of it had
/// `outcome`.
pub(crate) fn answer_in_part(outcome: Outcome) -> Outcome {
    match outcome {
        Outcome::Ok(_) => Outcome::Error(ErrorBody::new(
            ErrorCode::CommandRefused,
            "only its stops and pauses were done: the rest was still waiting when it was stopped",
        )),
        refused => refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a list names no cue, so a stop treats it as a GO; letting go of the list is
    /// meant for its own start alone. Letting go of a cue's key is meant for its start in the show,
    /// not for an audition of it, which a stop is.
    #[test]
    fn a_list_start_is_as_a_go_and_a_release_leaves_an_audition() {
        let uuid = uuid::Uuid::from_u128;
        let (cue, one, two) = (CueId(uuid(1)), CueListId(uuid(8)), CueListId(uuid(9)));
        let empty = openlab_core::Workspace::new_empty(
            openlab_core::WorkspaceId(uuid(5)),
            one,
            openlab_core::PatchId(uuid(6)),
            openlab_core::NetworkPatchId(uuid(7)),
        );
        let index = CueIndex::build(&empty);
        let of = |action: &TransportAction, stop| before_stop(action, &Stopped::by(&stop, &index));
        let start = |audition| TransportAction::Start { cue, audition };
        let list = |list| TransportAction::StartList { list };
        let stop = || TransportAction::HardStop { cue };
        let up = || TransportAction::TriggerReleased { cue };
        let list_up = || TransportAction::ListTriggerReleased { list: one };
        assert_eq!(of(&list(one), stop()), Before::Unnamed);
        assert_eq!(of(&list(one), up()), Before::Apart);
        assert_eq!(of(&list(one), list_up()), Before::Meant);
        assert_eq!(of(&list(two), list_up()), Before::Apart);
        assert_eq!(of(&start(false), list_up()), Before::Apart);
        assert_eq!(of(&start(false), up()), Before::Meant);
        assert_eq!(of(&start(true), up()), Before::Apart);
        assert_eq!(of(&start(true), stop()), Before::Meant);
        assert!(may_start(&list(one)) && may_start(&list_up()));
        // Moving a playlist on starts a cue of it, so a stop sent after it calls it off.
        let next = TransportAction::PlaylistNext { cue };
        let back = TransportAction::PlaylistPrevious { cue };
        assert!(may_start(&next) && may_start(&back));
        assert_eq!(of(&next, stop()), Before::Meant);
        assert_eq!(of(&back, stop()), Before::Meant);
        // Setting the cue a playlist is on starts it too.
        let child = CueId(uuid(2));
        let go = TransportAction::PlaylistGo { cue, child };
        assert!(may_start(&go));
        assert_eq!(of(&go, stop()), Before::Meant);
        assert_eq!(
            of(&go, TransportAction::HardStop { cue: child }),
            Before::Meant
        );
    }
}
