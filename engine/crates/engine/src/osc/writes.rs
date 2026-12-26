// SPDX-License-Identifier: GPL-3.0-or-later

//! What a write over OSC may change in a cue, and what counts as running, by the workspace alone: the OSC side's copy of it, or the
//! control loop's own.

use openlab_core::protocol::WireCueState;
use openlab_core::{CueId, CueKind, CueListId, NetworkFadeType, NetworkSend, Workspace};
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
    let Some(cue) = ws.find_cue(id) else {
        return false;
    };
    match field {
        CueField::Duration => {
            matches!(cue.kind, CueKind::Wait { .. } | CueKind::Fade { .. })
                || osc_message(ws, &cue.kind).is_some()
        }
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
            matches!(cue.kind, CueKind::Fade { .. }) || osc_message(ws, &cue.kind).is_some()
        }
        // A text or hex message goes out once: only an OSC one can fade, as in QLab.
        CueField::FadeType
        | CueField::FadeFrom
        | CueField::FadeTo
        | CueField::FadeNumberType
        | CueField::Fps => osc_message(ws, &cue.kind).is_some(),
        CueField::TargetMode | CueField::PatchTargetId => {
            matches!(cue.kind, CueKind::Fade { .. } | CueKind::Reset { .. })
        }
        CueField::Rate | CueField::PreservePitch => cue.kind.playback_rate().is_some(),
        _ => true,
    }
}

/// How a Network cue sends its message over time, if its patch sends OSC; `None` for one on a
/// text or hex patch, which has no duration and no fade, and for any other cue.
pub fn osc_message<'a>(ws: &Workspace, kind: &'a CueKind) -> Option<&'a NetworkSend> {
    match kind {
        CueKind::Network {
            destination, send, ..
        } if ws.network_message_type(*destination).is_osc() => Some(send),
        _ => None,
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
