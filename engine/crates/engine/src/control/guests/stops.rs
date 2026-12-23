// SPDX-License-Identifier: GPL-3.0-or-later

//! What a stop that goes ahead of a guest's other messages means for the starts sent before it
//! that still wait. The same on both computers: the guest's own engine may hold them back too.

use std::collections::HashSet;

use openlab_core::protocol::TransportAction;
use openlab_core::{CueId, CueIndex};

/// The cues a stop names.
pub(crate) struct Stopped<'a> {
    cues: HashSet<CueId>,
    /// It is the end of a press, so it is meant for the start that names its cue.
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
            stop => (stop.batch_cue().into_iter().collect(), false),
        };
        Self {
            cues,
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
        TransportAction::Start { cue }
        | TransportAction::Resume { cue }
        | TransportAction::Preview { cue }
        // One that waits here starts its cue again.
        | TransportAction::TriggerReleased { cue }
            if stopped.touches(*cue) =>
        {
            Before::Meant
        }
        TransportAction::GoFrom { cue, .. } if !stopped.release && stopped.touches(*cue) => {
            Before::Meant
        }
        TransportAction::Go { .. } | TransportAction::GoFrom { .. } | TransportAction::ResumeAll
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
        | TransportAction::TriggerReleased { .. }
        | TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::ResumeAll => true,
        TransportAction::Batch { actions } => actions.iter().any(may_start),
        _ => false,
    }
}
