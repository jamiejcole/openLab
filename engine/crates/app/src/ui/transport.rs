// SPDX-License-Identifier: GPL-3.0-or-later

//! What the transport commands send for the selected cues. Pure: from the store to messages.

use openlab_core::protocol::{TransportAction, WireCueState};
use openlab_core::{ContinueMode, CueContainer, CueId, CueKind, CueListId};

use super::actions::Action;
use crate::cues;
use crate::rows::Rows;
use crate::store::Store;

/// The messages of a transport command. `selected` in the order of the list.
pub fn messages(
    store: &Store,
    list: CueListId,
    selected: &[CueId],
    action: Action,
) -> Vec<TransportAction> {
    // A preview is a playing cue to the operator: stopping the selection ends it too.
    let previews = || {
        selected
            .iter()
            .filter(|id| store.previewing.contains(id))
            .map(|id| TransportAction::StopPreview { cue: Some(*id) })
    };
    // As the GO button shows it: always audition turns the app's own GO and Preview into auditions.
    let audition =
        matches!(action, Action::AuditionGo | Action::AuditionPreview) || store.always_audition();
    match action {
        // A cart has no playhead: its GO (Space, the GO area's Preview button) starts the selected
        // tiles and moves nothing (QLab 5, manual p. 136).
        Action::Go | Action::AuditionGo if store.list(list).is_some_and(|l| l.is_cart()) => {
            (selected.iter())
                .map(|cue| TransportAction::Start {
                    cue: *cue,
                    audition,
                })
                .collect()
        }
        Action::Go | Action::AuditionGo => vec![TransportAction::Go { list, audition }],
        Action::PauseAll => vec![TransportAction::PauseAll],
        Action::ResumeAll => vec![TransportAction::ResumeAll],
        Action::ResetAll => vec![TransportAction::ResetAll],
        Action::StopAll => vec![TransportAction::StopAll],
        Action::LoadSelected => selected
            .last()
            .map(|cue| TransportAction::Load { cue: *cue, at: 0.0 })
            .into_iter()
            .collect(),
        // A group's panic fades all in it: a cue in a selected group is left out, or its own panic
        // would read as a second press and cut it off.
        Action::PanicSelected => previews()
            .chain(
                cues::top_level(store, selected)
                    .into_iter()
                    .map(|cue| TransportAction::PanicCue { cue }),
            )
            .collect(),
        Action::RevertFade => (selected.iter())
            .filter(|id| {
                let cue = store.cue(**id);
                cue.is_some_and(|c| matches!(c.kind, CueKind::Fade { .. }))
            })
            .map(|cue| TransportAction::RevertFade { cue: *cue })
            .collect(),
        Action::PauseResumeSelected => super::cue_list::pause_resume(store, selected),
        Action::PreviewSelected | Action::AuditionPreview => selected
            .iter()
            .filter_map(|id| preview(store, *id, selected, audition))
            .collect(),
        _ => Vec::new(),
    }
}

fn preview(
    store: &Store,
    id: CueId,
    selected: &[CueId],
    audition: bool,
) -> Option<TransportAction> {
    match store.cue(id)?.kind {
        CueKind::Network { .. } | CueKind::Midi { .. } => {
            Some(TransportAction::Preview { cue: id, audition })
        }
        // Run on its target now, the playhead left where it is.
        CueKind::Fade { .. } => Some(TransportAction::Start { cue: id, audition }),
        CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Group { .. } => {
            let already = store.is_previewing(id) || in_previewed_group(store, id, selected);
            (!already).then_some(TransportAction::Preview { cue: id, audition })
        }
        _ => None,
    }
}

/// Whether a selected group's own preview starts this cue.
fn in_previewed_group(store: &Store, id: CueId, selected: &[CueId]) -> bool {
    let mut armed = store.cue(id).is_some_and(|c| c.armed);
    for group in store.index().ancestors(id) {
        let group_armed = store.cue(group).is_some_and(|c| c.armed);
        if armed && group_armed && selected.contains(&group) && !store.is_previewing(group) {
            return true;
        }
        armed &= group_armed;
    }
    false
}

/// Where the playhead goes by one row from the cue `from`.
pub fn playhead_by_row(
    store: &Store,
    from: Option<CueId>,
    rows: &Rows,
    down: bool,
) -> Option<CueId> {
    let count = rows.all().len();
    let now = from
        .and_then(|cue| rows.shown(store, cue))
        .and_then(|cue| rows.index(cue));
    let to = match (now, down) {
        (Some(at), true) => at + 1,
        (Some(at), false) => at.checked_sub(1)?,
        (None, true) => 0,
        (None, false) => count.checked_sub(1)?,
    };
    rows.all().get(to).map(|r| r.cue)
}

/// Where the playhead goes by one sequence from the cue `from`: to the top of the next or previous run of top-level
/// cues joined by auto-continue or auto-follow.
pub fn playhead_by_sequence(
    store: &Store,
    list: CueListId,
    from: Option<CueId>,
    next: bool,
) -> Option<CueId> {
    let top = store.index().kids(CueContainer::List(list));
    let now = from.and_then(|cue| {
        let outer = store.index().ancestors(cue).last().unwrap_or(cue);
        top.iter().position(|id| *id == outer)
    });
    let continues = |id: &CueId| {
        store
            .cue(*id)
            .is_some_and(|c| c.continue_mode != ContinueMode::DoNotContinue)
    };
    let mut heads = Vec::new();
    let mut joined = false;
    for (i, id) in top.iter().enumerate() {
        if !joined {
            heads.push(i);
        }
        joined = continues(id);
    }
    let to = if next {
        heads.into_iter().find(|h| now.is_none_or(|n| *h > n))
    } else {
        let own = match now {
            Some(n) => heads.iter().copied().rfind(|h| *h <= n)?,
            None => top.len(),
        };
        heads.into_iter().rfind(|h| *h < own)
    };
    top.get(to?).copied()
}

/// Whether any cue of the workspace plays or waits, so that closing it would cut it off.
pub fn is_playing(store: &Store) -> bool {
    store.is_playing()
        || store
            .active()
            .any(|(_, run)| run.state == WireCueState::Paused)
}
