// SPDX-License-Identifier: GPL-3.0-or-later

//! What a write over OSC may change in a cue, and what counts as running, by the workspace alone: the OSC side's copy of it, or the
//! control loop's own.

use openlab_core::protocol::WireCueState;
use openlab_core::{Cue, CueId, CueKind, CueListId, NetworkFadeType, Workspace};
use uuid::Uuid;

use super::CueField;

/// [`OscShow::new_target`](super::OscShow::new_target).
pub fn new_target(ws: &Workspace, id: CueId, field: CueField, text: &str) -> Option<Option<CueId>> {
    let cue = ws.find_cue(id).filter(|c| c.kind.has_target())?;
    let by_id = field == CueField::CueTargetId;
    if text.is_empty() || (by_id && text == "none") {
        return Some(None);
    }
    let target = if by_id {
        ws.target(CueId(Uuid::parse_str(text).ok()?))
    } else {
        ws.target_numbered(text)
    }?;
    (!openlab_core::target_refused(cue, target)).then_some(Some(target.id()))
}

/// [`OscShow::writable`](super::OscShow::writable).
pub fn writable(ws: &Workspace, id: CueId, field: CueField) -> bool {
    ws.find_cue(id).is_some_and(|cue| takes(cue, field))
}

/// Whether a cue of `cue`'s kind has `field` to write.
pub fn takes(cue: &Cue, field: CueField) -> bool {
    match field {
        CueField::Duration => matches!(
            cue.kind,
            CueKind::Wait { .. } | CueKind::Fade { .. } | CueKind::Network { .. }
        ),
        CueField::Opacity
        | CueField::Layer
        | CueField::FillStage
        | CueField::FillStyle
        | CueField::Smooth
        | CueField::PreserveAspectRatio
        | CueField::CropTop
        | CueField::CropBottom
        | CueField::CropLeft
        | CueField::CropRight => matches!(cue.kind, CueKind::Video { .. }),
        CueField::PathSmooth => {
            matches!(cue.kind, CueKind::Fade { .. } | CueKind::Network { .. })
        }
        // Every Network patch sends OSC, so every Network cue can fade (QLab: only a cue
        // whose patch is an OSC message can).
        CueField::FadeType
        | CueField::FadeFrom
        | CueField::FadeTo
        | CueField::FadeNumberType
        | CueField::Fps => matches!(cue.kind, CueKind::Network { .. }),
        CueField::TargetMode | CueField::PatchTargetId => {
            matches!(cue.kind, CueKind::Fade { .. } | CueKind::Reset { .. })
        }
        CueField::Rate | CueField::PreservePitch => cue.kind.playback_rate().is_some(),
        _ => true,
    }
}

/// [`OscShow::writes_take_effect`](super::OscShow::writes_take_effect).
pub fn writes_take_effect(ws: &Workspace, id: CueId, field: CueField) -> bool {
    let Some(CueKind::Network { send, .. }) = ws.find_cue(id).map(|c| &c.kind) else {
        return true;
    };
    match field {
        // The values of a 1D fade only; a 2D fade's belong to its path.
        CueField::FadeFrom | CueField::FadeTo => send.fade_type == NetworkFadeType::Fade1d,
        CueField::FadeNumberType => send.fade_type != NetworkFadeType::None,
        _ => true,
    }
}

/// [`OscShow::top_level_list`](super::OscShow::top_level_list).
pub fn top_level_list(ws: &Workspace, cue: CueId) -> Option<CueListId> {
    ws.cue_lists
        .iter()
        .find(|l| l.cues.iter().any(|c| c.id == cue))
        .map(|l| l.id)
}

/// Running: waiting, playing, fading or stopping (not paused, loaded or broken).
pub fn is_running(state: Option<WireCueState>) -> bool {
    matches!(
        state,
        Some(
            WireCueState::PreWaiting
                | WireCueState::Running
                | WireCueState::PostWaiting
                | WireCueState::Fading
                | WireCueState::Stopping
        )
    )
}
