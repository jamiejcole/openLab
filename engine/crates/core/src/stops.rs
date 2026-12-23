// SPDX-License-Identifier: GPL-3.0-or-later

//! Which messages stop something: those never wait behind others and are never dropped.

use crate::cue::{Cue, CueKind, SecondTrigger, TargetType};
use crate::list_settings::ListSettings;
use crate::model::{CueId, CueListId};
use crate::protocol::TransportAction;

/// Whether letting go of `cue`'s trigger stops it, if anything.
pub fn release_stops(cue: &Cue) -> bool {
    cue.second_trigger_on_release && stops(cue.second_trigger.effective(&cue.kind))
}

/// [`release_stops`] of a list's own trigger.
pub fn list_release_stops(settings: &ListSettings) -> bool {
    let option = settings.second_trigger.effective(&CueKind::Memo);
    settings.second_trigger_on_release && stops(option)
}

/// Whether a second trigger with this option stops and does nothing else.
fn stops(option: SecondTrigger) -> bool {
    match option {
        SecondTrigger::Panic | SecondTrigger::Stop | SecondTrigger::HardStop => true,
        SecondTrigger::Nothing
        | SecondTrigger::HardStopAndRestart
        | SecondTrigger::Devamp
        | SecondTrigger::PlayNext
        | SecondTrigger::PlayPrevious => false,
    }
}

impl CueKind {
    /// Whether a cue of this kind is there to stop, pause or reset its target cue.
    pub fn stops_target(&self) -> bool {
        match self {
            Self::Stop { .. } | Self::Pause { .. } => true,
            Self::Reset { .. } => self.target_type() != TargetType::Patch,
            Self::Fade {
                stop_target_when_done,
                ..
            } => *stop_target_when_done && self.target_type() != TargetType::Patch,
            Self::Audio { .. }
            | Self::Mic { .. }
            | Self::Video { .. }
            | Self::Text { .. }
            | Self::Timecode { .. }
            | Self::Group { .. }
            | Self::Wait { .. }
            | Self::Memo
            | Self::Network { .. }
            | Self::Midi { .. }
            | Self::Start { .. }
            | Self::Load { .. }
            | Self::Devamp { .. }
            | Self::GoTo { .. }
            | Self::Arm { .. }
            | Self::Disarm { .. }
            | Self::Target { .. } => false,
        }
    }
}

/// Whether `action` is a stop, pause, panic or reset, or the start by name of a cue that is there to
/// make one. `cue` and `list` look up what it names.
pub fn is_stop<'a>(
    action: &TransportAction,
    cue: &impl Fn(CueId) -> Option<&'a Cue>,
    list: &impl Fn(CueListId) -> Option<&'a ListSettings>,
) -> bool {
    match action {
        TransportAction::Panic
        | TransportAction::StopAll
        | TransportAction::HardStopAll
        | TransportAction::PauseAll
        | TransportAction::ResetAll
        | TransportAction::PanicCue { .. }
        | TransportAction::Stop { .. }
        | TransportAction::HardStop { .. }
        | TransportAction::Pause { .. }
        | TransportAction::Reset { .. }
        | TransportAction::StopPreview { .. } => true,
        TransportAction::Start { cue: id, .. } => cue(*id).is_some_and(|c| c.kind.stops_target()),
        TransportAction::TriggerReleased { cue: id } => cue(*id).is_some_and(release_stops),
        TransportAction::ListTriggerReleased { list: id } => {
            list(*id).is_some_and(list_release_stops)
        }
        TransportAction::Batch { actions } => {
            !actions.is_empty() && actions.iter().all(|action| is_stop(action, cue, list))
        }
        TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::ResumeAll
        | TransportAction::SetPlayhead { .. }
        | TransportAction::SetPlayheadByNumber { .. }
        | TransportAction::PlayheadNext { .. }
        | TransportAction::PlayheadPrevious { .. }
        | TransportAction::PlayheadNextSequence { .. }
        | TransportAction::PlayheadPreviousSequence { .. }
        | TransportAction::Resume { .. }
        | TransportAction::Load { .. }
        | TransportAction::Seek { .. }
        | TransportAction::RevertFade { .. }
        | TransportAction::StartList { .. }
        | TransportAction::Preview { .. } => false,
    }
}
