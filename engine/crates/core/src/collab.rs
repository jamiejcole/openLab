// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration (NET-06): what a guest, a person at another computer working on this
//! computer's show, may do to it and see of it. Pure decisions; the engine asks them.
//!
//! - [`admit`] judges every message a guest sends: its class ([`GuestClass`]) against the guest's
//!   rights, Show Mode and its age, then the files it names. What has no class is refused: the
//!   class functions list every variant with no default, so a new one does not compile until it
//!   is given one.
//! - [`guest_message`] is what a guest is sent in place of a message of the engine's (`view`).
//! - The path rule: a guest is told where a file is only inside the show folder
//!   ([`guest_media`]) and may name a file only there ([`is_in_show_folder`]), or the one the cue
//!   it edits holds already.

mod found;
mod pairing;
mod view;

use std::collections::{BTreeSet, HashMap};

pub use found::*;
pub use pairing::*;
pub use view::*;

use serde::{Deserialize, Serialize};

use crate::command::{Command, CueProperty};
use crate::command_model::{
    InputPatchProperty, MidiPatchProperty, NetworkPatchProperty, WorkspaceSetting,
};
use crate::cue::{Cue, CueKind, MediaRef, SecondTrigger};
use crate::media_path::{PathStyle, is_absolute, normalize_nfc, to_portable};
use crate::mic::InputDevice;
use crate::model::{CueId, Workspace};
use crate::osc_access::{OscRight, OscRights};
use crate::protocol::{ClientMessage, ErrorBody, ErrorCode, Request, TransportAction};
use crate::tree::walk_mut;
use crate::validate::visit;
use crate::video::StageProperty;

/// What a guest may do: QLab 5's three rights (manual p. 327), which OSC passcodes have too.
/// View is to watch, and to flag cues and write their notes; Edit and Control need it.
pub type CollabRights = OscRights;
/// One of the [`CollabRights`].
pub type CollabRight = OscRight;

/// What to change of a guest's rights: each one named is given or taken away, one left out stays as it
/// is. So two changes made at once, or a sender whose picture of the rights is old, never undo another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<bool>,
}

impl RightsChange {
    /// `now` with the change made.
    pub fn of(self, now: CollabRights) -> CollabRights {
        CollabRights {
            view: self.view.unwrap_or(now.view),
            edit: self.edit.unwrap_or(now.edit),
            control: self.control.unwrap_or(now.control),
        }
    }

    /// Whether it can be made of some rights: it names one, and not Edit or Control given as View is
    /// taken away.
    pub fn is_possible(self) -> bool {
        let gives = self.edit == Some(true) || self.control == Some(true);
        self != Self::default() && !(gives && self.view == Some(false))
    }
}

/// Every right named.
impl From<CollabRights> for RightsChange {
    fn from(rights: CollabRights) -> Self {
        Self {
            view: Some(rights.view),
            edit: Some(rights.edit),
            control: Some(rights.control),
        }
    }
}

/// The rights of a computer that joins for the first time.
pub const NEW_GUEST_RIGHTS: CollabRights = CollabRights {
    view: true,
    edit: false,
    control: false,
};

/// A guest's message that would start or move something is refused when it is older than this,
/// milliseconds: held up by the network, it would act long after the press.
pub const MAX_GUEST_START_AGE_MS: u64 = 1000;

/// Longest path a guest may name, bytes.
const MAX_GUEST_PATH_BYTES: usize = 4096;

/// What a guest's message does to the show, which says what it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestClass {
    /// Reads the show: View.
    Watch,
    /// Flags a cue or writes its notes: View.
    Annotate,
    /// Changes the show: Edit.
    Edit,
    /// Starts or moves something, or changes what the next GO does: Control, and not late.
    Run,
    /// Only stops or pauses: Control, however late.
    Stop,
    /// For the show computer alone, whatever the guest's rights.
    HostOnly,
}

impl GuestClass {
    /// The right it needs; `None`: no right is enough.
    pub fn right(self) -> Option<CollabRight> {
        match self {
            Self::Watch | Self::Annotate => Some(CollabRight::View),
            Self::Edit => Some(CollabRight::Edit),
            Self::Run | Self::Stop => Some(CollabRight::Control),
            Self::HostOnly => None,
        }
    }

    /// The class of two things sent as one. Edits and cue actions never travel together, so
    /// that is no class a guest may send.
    fn with(self, other: Self) -> Self {
        match (self, other) {
            (a, b) if a == b => a,
            (Self::HostOnly, _) | (_, Self::HostOnly) => Self::HostOnly,
            (Self::Run, Self::Stop) | (Self::Stop, Self::Run) => Self::Run,
            (Self::Run | Self::Stop, _) | (_, Self::Run | Self::Stop) => Self::HostOnly,
            (Self::Edit, _) | (_, Self::Edit) => Self::Edit,
            _ => Self::Annotate,
        }
    }
}

/// Why a guest's message is refused; nothing was changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GuestRefusal {
    #[error("only the show computer can do that")]
    HostOnly,
    #[error("this computer may not see the show")]
    NoAccess,
    #[error("this computer may not edit the show")]
    NeedsEdit,
    #[error("this computer may not run cues")]
    NeedsControl,
    #[error("the show is in Show Mode: other computers can only watch")]
    ShowModeViewOnly,
    #[error("the message reached the show computer too late to act on")]
    TooLate,
    #[error("another computer can only choose files inside the show folder")]
    FileOutsideShow,
}

impl GuestRefusal {
    pub fn code(self) -> ErrorCode {
        match self {
            Self::HostOnly => ErrorCode::HostOnly,
            Self::NoAccess => ErrorCode::NoAccess,
            Self::NeedsEdit => ErrorCode::NeedsEdit,
            Self::NeedsControl => ErrorCode::NeedsControl,
            Self::ShowModeViewOnly => ErrorCode::ShowModeViewOnly,
            Self::TooLate => ErrorCode::TooLate,
            Self::FileOutsideShow => ErrorCode::FileOutsideShow,
        }
    }
}

impl From<GuestRefusal> for ErrorBody {
    fn from(refusal: GuestRefusal) -> Self {
        Self::new(refusal.code(), refusal.to_string())
    }
}

/// What a guest is told of its rights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestRights {
    /// What it may do now.
    pub now: CollabRights,
    /// What it was given, which Show Mode does not take away.
    pub given: CollabRights,
}

impl GuestRights {
    pub fn new(given: CollabRights, show_mode: bool) -> Self {
        Self {
            now: rights_in_force(given, show_mode),
            given,
        }
    }
}

/// The rights a guest has now: those it was given, and in Show Mode View alone.
pub fn rights_in_force(given: CollabRights, show_mode: bool) -> CollabRights {
    CollabRights {
        view: given.view,
        edit: given.allows(CollabRight::Edit) && !show_mode,
        control: given.allows(CollabRight::Control) && !show_mode,
    }
}

/// Who sent a message and the show it is for.
#[derive(Clone, Copy, Debug)]
pub struct GuestCx<'a> {
    /// The rights the guest was given.
    pub rights: CollabRights,
    /// The show is in Show Mode.
    pub show_mode: bool,
    /// How long ago the guest sent it, milliseconds; `u64::MAX` when that is not known.
    pub age_ms: u64,
    /// The show has a file, so it has a show folder.
    pub saved: bool,
    /// The cues this guest started that a release of its trigger stops, and has not released.
    pub held: &'a BTreeSet<CueId>,
    pub workspace: &'a Workspace,
}

/// A guest's message the engine may carry out.
#[derive(Clone, Debug, PartialEq)]
pub struct Admitted {
    /// The message, each file it was only shown the name of put back as the cue holds it, and
    /// no patch removed that a cue uses.
    pub message: ClientMessage,
    /// The files it names that their cue does not hold already. By their names they are inside
    /// the show folder; a link in it can lead out, which only the file system knows. The engine
    /// refuses the message ([`GuestRefusal::FileOutsideShow`]) unless each file's real path passes
    /// [`real_path_inside`].
    pub new_files: Vec<MediaRef>,
}

/// Whether the engine may carry out `message` of a guest, and as what.
pub fn admit(mut message: ClientMessage, cx: &GuestCx<'_>) -> Result<Admitted, GuestRefusal> {
    let class = message_class(&message, cx.workspace);
    // The end of a press that was allowed: refused, the cue would sound on with nobody at it.
    if class == GuestClass::Stop
        && let ClientMessage::Transport {
            action: TransportAction::TriggerReleased { cue },
            ..
        } = &message
        && cx.held.contains(cue)
    {
        return Ok(Admitted {
            message,
            new_files: Vec::new(),
        });
    }
    let Some(right) = class.right() else {
        return Err(GuestRefusal::HostOnly);
    };
    if !cx.rights.allows(CollabRight::View) {
        return Err(GuestRefusal::NoAccess);
    }
    if !rights_in_force(cx.rights, cx.show_mode).allows(right) {
        return Err(match right {
            _ if cx.rights.allows(right) => GuestRefusal::ShowModeViewOnly,
            CollabRight::View => GuestRefusal::NoAccess,
            CollabRight::Edit => GuestRefusal::NeedsEdit,
            CollabRight::Control => GuestRefusal::NeedsControl,
        });
    }
    if class == GuestClass::Run && cx.age_ms > MAX_GUEST_START_AGE_MS {
        return Err(GuestRefusal::TooLate);
    }
    let mut files = Files {
        cx,
        held: None,
        new: Vec::new(),
    };
    if let ClientMessage::Command { command, .. } = &mut message {
        files.command(command)?;
    }
    Ok(Admitted {
        new_files: files.new,
        message,
    })
}

/// The class of a guest's message for the show `workspace`.
pub fn message_class(message: &ClientMessage, workspace: &Workspace) -> GuestClass {
    match message {
        ClientMessage::Command { command, .. } => command_class(command),
        ClientMessage::Transport { action, .. } => action_class(action, workspace),
        // The guest's own steps: each person has a history of their own.
        ClientMessage::Undo { .. } | ClientMessage::Redo { .. } => GuestClass::Edit,
        ClientMessage::Request { request, .. } => request_class(request),
        ClientMessage::Goodbye { shutdown: false } => GuestClass::Watch,
        // These act on every show open here, not only the one shared: a guest's Esc and its
        // hotkeys come as `transport` actions on its show.
        ClientMessage::Panic { .. } | ClientMessage::Hotkey { .. } => GuestClass::HostOnly,
        ClientMessage::Goodbye { shutdown: true }
        | ClientMessage::Hello { .. }
        | ClientMessage::Close { .. } => GuestClass::HostOnly,
    }
}

fn action_class(action: &TransportAction, workspace: &Workspace) -> GuestClass {
    match action {
        TransportAction::TriggerReleased { cue } => match workspace.find_cue(*cue) {
            Some(cue) if cue.second_trigger_on_release && !release_only_stops(cue) => {
                GuestClass::Run
            }
            // Nothing happens, or the cue stops.
            _ => GuestClass::Stop,
        },
        // A list's or cart's the same way, by its own settings.
        TransportAction::ListTriggerReleased { list } => {
            match workspace.cue_lists.iter().find(|l| l.id == *list) {
                Some(list)
                    if list.settings.second_trigger_on_release
                        && !list.settings.release_only_stops() =>
                {
                    GuestClass::Run
                }
                _ => GuestClass::Stop,
            }
        }
        action => transport_class(action),
    }
}

/// Whether `action` is not carried out once its sender was told that nobody answered
/// ([`Timing`](crate::protocol::Timing)): all that starts, loads or moves on something, and the playhead
/// moves. What stops, pauses or resets is better late than never. Of a batch, whether any item is.
pub fn expires(action: &TransportAction, workspace: &Workspace) -> bool {
    match action {
        TransportAction::Reset { .. } | TransportAction::ResetAll => false,
        TransportAction::Batch { actions } => actions.iter().any(|a| expires(a, workspace)),
        action => action_class(action, workspace) == GuestClass::Run,
    }
}

/// What is still carried out of a guest's `batch` whose starts are not, as they came too late or were
/// called off: its stops and pauses. `None`: it has none, or `action` is no batch.
pub fn stops_of_batch(action: &TransportAction) -> Option<TransportAction> {
    let TransportAction::Batch { actions } = action else {
        return None;
    };
    let mut actions = actions.clone();
    actions.retain(|action| transport_class(action) == GuestClass::Stop);
    (!actions.is_empty()).then_some(TransportAction::Batch { actions })
}

/// Whether letting go of `cue`'s trigger can only end it: its second trigger comes on release and
/// stops it, or lets it leave its loop.
pub fn release_only_stops(cue: &Cue) -> bool {
    on_release_only_stops(
        cue.second_trigger_on_release,
        cue.second_trigger.effective(&cue.kind),
    )
}

/// [`release_only_stops`] by the settings: a cue's, or a list's own.
pub(crate) fn on_release_only_stops(on_release: bool, option: SecondTrigger) -> bool {
    on_release
        && match option {
            SecondTrigger::Panic
            | SecondTrigger::Stop
            | SecondTrigger::HardStop
            | SecondTrigger::Devamp => true,
            SecondTrigger::Nothing
            | SecondTrigger::HardStopAndRestart
            | SecondTrigger::PlayNext
            | SecondTrigger::PlayPrevious => false,
        }
}

/// Whether `action` only stops or pauses the show, or is a release, which may: what a guest can
/// always get through, ahead of what else of it waits. The end of a preview is not: it belongs
/// after the preview's start.
pub fn may_only_stop(action: &TransportAction) -> bool {
    match action {
        TransportAction::TriggerReleased { .. } | TransportAction::ListTriggerReleased { .. } => {
            true
        }
        TransportAction::StopPreview { .. } => false,
        action => transport_class(action) == GuestClass::Stop,
    }
}

fn transport_class(action: &TransportAction) -> GuestClass {
    match action {
        TransportAction::Panic { .. }
        | TransportAction::StopAll
        | TransportAction::HardStopAll
        | TransportAction::PanicCue { .. }
        | TransportAction::PauseAll
        | TransportAction::Stop { .. }
        | TransportAction::HardStop { .. }
        | TransportAction::Pause { .. }
        | TransportAction::StopPreview { .. } => GuestClass::Stop,
        TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::GoSeen { .. }
        | TransportAction::ResumeAll
        // A reset also moves the playhead or unloads the cue: late, the next GO is another one.
        | TransportAction::ResetAll
        | TransportAction::Reset { .. }
        | TransportAction::SetPlayhead { .. }
        | TransportAction::SetPlayheadByNumber { .. }
        | TransportAction::PlayheadNext { .. }
        | TransportAction::PlayheadPrevious { .. }
        | TransportAction::PlayheadNextSequence { .. }
        | TransportAction::PlayheadPreviousSequence { .. }
        | TransportAction::Start { .. }
        | TransportAction::Resume { .. }
        | TransportAction::Load { .. }
        | TransportAction::Seek { .. }
        | TransportAction::Scrub { .. }
        | TransportAction::PlaylistNext { .. }
        | TransportAction::PlaylistPrevious { .. }
        | TransportAction::PlaylistGo { .. }
        | TransportAction::RevertFade { .. }
        // A GO on the list, or a load of the cart.
        | TransportAction::StartList { .. }
        // Judged by their cue or list in `message_class`.
        | TransportAction::TriggerReleased { .. }
        | TransportAction::ListTriggerReleased { .. }
        | TransportAction::Preview { .. } => GuestClass::Run,
        TransportAction::Batch { actions } => actions
            .iter()
            .map(|action| match action {
                TransportAction::Batch { .. } => GuestClass::HostOnly,
                action => transport_class(action),
            })
            .reduce(GuestClass::with)
            .unwrap_or(GuestClass::HostOnly),
    }
}

fn request_class(request: &Request) -> GuestClass {
    match request {
        Request::Snapshot
        | Request::SequenceSpan { .. }
        | Request::Waveform { .. }
        // Which of this computer's devices the show's patches play on, and which displays its
        // routes are on: to be read beside them, by name (`view`).
        | Request::ListPatchMappings
        | Request::ListRouteDisplays
        // The picture of a cue's file, small.
        | Request::CueStill { .. }
        // What the others see it is at; it changes nothing of the show.
        | Request::SetSelection { .. } => GuestClass::Watch,
        // A list to choose a cue's file from.
        Request::Save | Request::ListShowFiles { .. } => GuestClass::Edit,
        // Other shows and files of this computer.
        Request::New {}
        | Request::Open { .. }
        | Request::OpenRecovery { .. }
        | Request::ScanRecovery
        | Request::DiscardRecovery { .. }
        | Request::InspectQlab { .. }
        | Request::ImportQlab { .. }
        | Request::SaveAs { .. }
        | Request::ListTemplates
        | Request::SaveTemplate { .. }
        | Request::NewFromTemplate { .. }
        | Request::RenameTemplate { .. }
        | Request::DeleteTemplate { .. }
        | Request::SetDefaultTemplate { .. }
        | Request::Relink { .. }
        | Request::CopyMedia
        // This computer's devices, displays, ports and preferences, and what its operator sees.
        | Request::ListDevices
        | Request::SetOutputDevice { .. }
        | Request::SetBufferSize { .. }
        | Request::ListMidiDevices
        | Request::ListInputDevices
        | Request::SetPatchMapping { .. }
        | Request::StorePatchMapping { .. }
        | Request::ListDisplays
        | Request::SetRouteDisplay { .. }
        | Request::StoreRouteDisplay { .. }
        | Request::SetStageMonitor { .. }
        | Request::SetRouteGuides { .. }
        | Request::SetRegionGrids { .. }
        | Request::SetGridShade { .. }
        | Request::SetGridBlends { .. }
        | Request::SetStandBack { .. }
        | Request::Preferences
        | Request::SetPreferences { .. }
        | Request::OscState
        | Request::PreshowCheck
        | Request::LogTail { .. }
        // How the show runs for everyone. A capture takes the next message meant for the show.
        | Request::SetOutputOverrides { .. }
        | Request::SetTimecodeInputOverride { .. }
        | Request::SetNetworkInputOverrides { .. }
        | Request::SetShowMode { .. }
        | Request::SetLiveFadePreview { .. }
        | Request::SetAlwaysAudition { .. }
        | Request::SetAuditionWindows { .. }
        | Request::SetOscCapture { .. }
        | Request::SetMidiCapture { .. }
        // Who else may join, and the shows this computer has joined.
        | Request::Collaboration
        | Request::SetSharing { .. }
        | Request::SetGuestRights { .. }
        | Request::ForgetGuest { .. }
        | Request::SetAskFirst { .. }
        | Request::AnswerGuest { .. }
        | Request::JoinShow { .. }
        // It never leaves the computer it is chosen on.
        | Request::SetRemoteRights { .. }
        | Request::CancelJoin { .. }
        | Request::ListHosts
        | Request::ForgetHost { .. }
        | Request::FindShows { .. } => GuestClass::HostOnly,
        #[cfg(feature = "test-support")]
        Request::Advance { .. }
        | Request::LoseDevice { .. }
        | Request::RestoreDevice { .. }
        | Request::DropOut { .. }
        | Request::SetDefaultDevice { .. }
        | Request::MidiPlug { .. }
        | Request::MidiUnplug { .. }
        | Request::MidiPlay { .. }
        | Request::MidiSent
        | Request::InputPlug { .. }
        | Request::InputUnplug { .. }
        | Request::InputAccess { .. }
        | Request::InputLtc { .. }
        | Request::StageTestCard { .. }
        | Request::StageProbe { .. }
        | Request::DisplayProbe { .. }
        | Request::MonitorProbe { .. } => GuestClass::HostOnly,
    }
}

fn command_class(command: &Command) -> GuestClass {
    match command {
        Command::SetCueProperty { property, .. } | Command::BatchSet { property, .. } => {
            property_class(property)
        }
        Command::AddCue { .. }
        | Command::Paste { .. }
        | Command::PasteClipboard { .. }
        | Command::RemoveCue { .. }
        | Command::MoveCue { .. }
        | Command::ReparentCue { .. }
        | Command::SetCueNumbers { .. }
        | Command::Renumber { .. }
        | Command::AddCueList { .. }
        | Command::RemoveCueList { .. }
        | Command::MoveCueList { .. }
        | Command::RenameCueList { .. }
        | Command::SetCueListNumber { .. }
        | Command::SetCueListTimecode { .. }
        // Its notes and flag too: View is for those of cues.
        | Command::SetCueListProperty { .. }
        | Command::AddCart { .. }
        | Command::SetCartGrid { .. }
        | Command::MoveCartCue { .. }
        | Command::SwapCartCues { .. } => GuestClass::Edit,
        // Who may run this computer over OSC, by which passcode: a guest is not even told.
        Command::AddOscPasscode { .. }
        | Command::RemoveOscPasscode { .. }
        | Command::SetOscRights { .. } => GuestClass::HostOnly,
        // The settings that are the show's. What they name of this computer's is refused.
        Command::SetWorkspaceSetting { setting } => setting_class(setting),
        Command::RenameWorkspace { .. }
        | Command::SetCueTemplate { .. }
        | Command::SetCueTemplateProperty { .. }
        // Where a patch plays is no part of it: that is this machine's mapping.
        | Command::AddPatch { .. }
        | Command::RemovePatch { .. }
        | Command::MovePatch { .. }
        | Command::SetPatchProperty { .. }
        | Command::RemoveNetworkPatch { .. }
        | Command::MoveNetworkPatch { .. }
        | Command::RemoveMidiPatch { .. }
        | Command::MoveMidiPatch { .. }
        | Command::RemoveInputPatch { .. }
        | Command::MoveInputPatch { .. }
        | Command::RemoveStage { .. }
        | Command::MoveStage { .. }
        // Nor is the display a route is on.
        | Command::AddRoute { .. }
        | Command::RemoveRoute { .. }
        | Command::MoveRoute { .. }
        | Command::SetRouteProperty { .. }
        | Command::AddRegion { .. }
        | Command::RemoveRegion { .. }
        | Command::SetRegionProperty { .. } => GuestClass::Edit,
        // A new one comes with nothing of this computer's chosen.
        Command::AddNetworkPatch { patch, .. } => edit_unless(patch.interface.is_some()),
        Command::AddMidiPatch { patch, .. } => edit_unless(patch.device.is_some()),
        Command::AddInputPatch { patch, .. } => edit_unless(patch.device != InputDevice::None),
        Command::AddStage { stage, .. } => edit_unless(stage.mask.is_some()),
        Command::SetNetworkPatchProperty { property, .. } => match property {
            NetworkPatchProperty::Name { .. }
            | NetworkPatchProperty::Host { .. }
            | NetworkPatchProperty::Port { .. }
            | NetworkPatchProperty::Protocol { .. }
            | NetworkPatchProperty::Message { .. } => GuestClass::Edit,
            NetworkPatchProperty::Interface { .. } => GuestClass::HostOnly,
        },
        Command::SetMidiPatchProperty { property, .. } => match property {
            MidiPatchProperty::Name { .. } => GuestClass::Edit,
            MidiPatchProperty::Device { .. } => GuestClass::HostOnly,
        },
        Command::SetInputPatchProperty { property, .. } => match property {
            InputPatchProperty::Name { .. } => GuestClass::Edit,
            InputPatchProperty::Device { .. } => GuestClass::HostOnly,
        },
        Command::SetStageProperty { property, .. } => match property {
            StageProperty::Name { .. }
            | StageProperty::Size { .. }
            | StageProperty::KeepBlack { .. }
            | StageProperty::Layer { .. }
            | StageProperty::BlendGamma { .. } => GuestClass::Edit,
            // A file: `list_show_files` lists those of cues only.
            StageProperty::Mask { .. } => GuestClass::HostOnly,
        },
        Command::Transaction { commands } => commands
            .iter()
            .map(|command| match command {
                Command::Transaction { .. } => GuestClass::HostOnly,
                command => command_class(command),
            })
            .reduce(GuestClass::with)
            .unwrap_or(GuestClass::Edit),
    }
}

fn edit_unless(names_this_computers: bool) -> GuestClass {
    if names_this_computers {
        GuestClass::HostOnly
    } else {
        GuestClass::Edit
    }
}

/// Which workspace settings are the show's, for whoever may edit it, and which are about the
/// show computer although they are kept in the show file.
fn setting_class(setting: &WorkspaceSetting) -> GuestClass {
    match setting {
        WorkspaceSetting::MinGoInterval { .. }
        | WorkspaceSetting::PanicDuration { .. }
        | WorkspaceSetting::OutputMaxDb { .. }
        | WorkspaceSetting::OutputMinDb { .. }
        | WorkspaceSetting::Hotkey { .. }
        | WorkspaceSetting::Hotkeys { .. }
        | WorkspaceSetting::OscControl { .. }
        | WorkspaceSetting::MidiControls { .. }
        | WorkspaceSetting::AutoNumberIncrement { .. }
        | WorkspaceSetting::NewCuesAutoLoad { .. }
        | WorkspaceSetting::AutoNumberNewCues { .. }
        | WorkspaceSetting::LockPlayhead { .. }
        | WorkspaceSetting::GoNeedsKeyUp { .. }
        | WorkspaceSetting::ActiveCuesNewestTop { .. }
        | WorkspaceSetting::CueListRowSize { .. }
        | WorkspaceSetting::CartTileSize { .. }
        | WorkspaceSetting::ToolboxOrder { .. }
        | WorkspaceSetting::OpenCue { .. }
        | WorkspaceSetting::CloseCue { .. }
        | WorkspaceSetting::Audition { .. } => GuestClass::Edit,
        // Who reaches this computer over the network, and at which of its ports.
        WorkspaceSetting::OscEnabled { .. }
        | WorkspaceSetting::OscPort { .. }
        | WorkspaceSetting::OscTextPort { .. }
        // What is kept, copied and deleted on its disk.
        | WorkspaceSetting::Autosave { .. }
        | WorkspaceSetting::BackupAutomatically { .. }
        | WorkspaceSetting::BackupBeforeSaving { .. }
        | WorkspaceSetting::RotateBackups { .. }
        | WorkspaceSetting::CopyMediaOnAdd { .. }
        // What its show log records, which a guest is not sent.
        | WorkspaceSetting::LogOscIn { .. }
        | WorkspaceSetting::LogOscOut { .. }
        | WorkspaceSetting::LogMidiIn { .. }
        | WorkspaceSetting::LogMidiOut { .. } => GuestClass::HostOnly,
    }
}

fn property_class(property: &CueProperty) -> GuestClass {
    match property {
        CueProperty::Flagged { .. } | CueProperty::Notes { .. } => GuestClass::Annotate,
        CueProperty::Name { .. }
        | CueProperty::Color { .. }
        | CueProperty::SecondColor { .. }
        | CueProperty::Armed { .. }
        | CueProperty::AutoLoad { .. }
        | CueProperty::SkipIfDisarmed { .. }
        | CueProperty::PreWait { .. }
        | CueProperty::PostWait { .. }
        | CueProperty::ContinueMode { .. }
        | CueProperty::Triggers { .. }
        | CueProperty::SecondTrigger { .. }
        | CueProperty::SecondTriggerOnRelease { .. }
        | CueProperty::FadeAndStopOthers { .. }
        | CueProperty::DuckOthers { .. }
        | CueProperty::Target { .. }
        | CueProperty::GroupMode { .. }
        | CueProperty::Crossfade { .. }
        | CueProperty::Kind { .. }
        | CueProperty::KindFields { .. }
        | CueProperty::Media { .. }
        | CueProperty::Stage { .. }
        | CueProperty::Effects { .. }
        | CueProperty::EditEffects { .. }
        | CueProperty::BlendMode { .. }
        | CueProperty::Destination { .. }
        | CueProperty::Address { .. }
        | CueProperty::Args { .. }
        | CueProperty::Duration { .. }
        | CueProperty::LoadToTime { .. } => GuestClass::Edit,
    }
}

/// The file a cue's kind names. Every kind is listed, so one that gains a file is looked at.
fn media_mut(kind: &mut CueKind) -> Option<&mut MediaRef> {
    match kind {
        CueKind::Audio { media, .. } | CueKind::Video { media, .. } => media.as_mut(),
        CueKind::Fade { .. }
        | CueKind::Group { .. }
        | CueKind::Start { .. }
        | CueKind::Stop { .. }
        | CueKind::Pause { .. }
        | CueKind::Load { .. }
        | CueKind::Reset { .. }
        | CueKind::Devamp { .. }
        | CueKind::GoTo { .. }
        | CueKind::Arm { .. }
        | CueKind::Disarm { .. }
        | CueKind::Target { .. }
        | CueKind::Wait { .. }
        | CueKind::Memo
        | CueKind::Network { .. }
        | CueKind::Text { .. }
        | CueKind::Timecode { .. }
        | CueKind::Mic { .. }
        | CueKind::Midi { .. } => None,
    }
}

/// The path rule over the files one guest command names.
struct Files<'a> {
    cx: &'a GuestCx<'a>,
    /// The file each cue and cue template of the show holds, collected once when the command names one.
    held: Option<HashMap<CueId, &'a MediaRef>>,
    new: Vec<MediaRef>,
}

impl Files<'_> {
    fn command(&mut self, command: &mut Command) -> Result<(), GuestRefusal> {
        match command {
            Command::AddCue { cue, .. } => self.cues(std::slice::from_mut(cue)),
            Command::Paste { cues, .. } => self.cues(cues),
            Command::PasteClipboard {
                cues, source_dir, ..
            } => {
                // Files of a show on the guest's own computer. The folder of the show it is a
                // guest of, as it was told it, says nothing.
                let elsewhere = source_dir.take().is_some_and(|dir| dir != WITHHELD_FOLDER);
                let mut has_file = false;
                walk_mut(cues, &mut |cue| {
                    has_file |= media_mut(&mut cue.kind).is_some_and(|m| !m.as_str().is_empty());
                });
                if elsewhere && has_file {
                    return Err(GuestRefusal::FileOutsideShow);
                }
                self.cues(cues)
            }
            Command::SetCueProperty { id, property } => self.property(Some(*id), property),
            Command::BatchSet { property, .. } => self.property(None, property),
            Command::Transaction { commands } => {
                commands.iter_mut().try_for_each(|c| self.command(c))
            }
            Command::RemoveCue { .. }
            | Command::MoveCue { .. }
            | Command::ReparentCue { .. }
            | Command::SetCueNumbers { .. }
            | Command::Renumber { .. }
            | Command::AddCueList { .. }
            | Command::RemoveCueList { .. }
            | Command::MoveCueList { .. }
            | Command::RenameCueList { .. }
            | Command::SetCueListNumber { .. }
            | Command::SetCueListTimecode { .. }
            // A list has no file: a property that names one is refused by the edit.
            | Command::SetCueListProperty { .. }
            | Command::AddCart { .. }
            | Command::SetCartGrid { .. }
            | Command::MoveCartCue { .. }
            | Command::SwapCartCues { .. } => Ok(()),
            // A template of a type is set whole; its cue is known by its id as those in lists are.
            Command::SetCueTemplate { template, .. } => match template {
                Some(cue) => self.cues(std::slice::from_mut(&mut **cue)),
                None => Ok(()),
            },
            Command::SetCueTemplateProperty { kind, property } => {
                let templates = &self.cx.workspace.settings.cue_templates;
                let cue = templates.get(kind).map(|cue| cue.id);
                self.property(cue, property)
            }
            // The flag is an undo's own: a guest takes no patch away from a cue that uses it.
            Command::RemovePatch { even_if_used, .. }
            | Command::RemoveNetworkPatch { even_if_used, .. }
            | Command::RemoveMidiPatch { even_if_used, .. }
            | Command::RemoveInputPatch { even_if_used, .. } => {
                *even_if_used = false;
                Ok(())
            }
            // None of these names a file; a stage's mask is refused by its class.
            Command::SetWorkspaceSetting { .. }
            | Command::RenameWorkspace { .. }
            | Command::AddPatch { .. }
            | Command::MovePatch { .. }
            | Command::SetPatchProperty { .. }
            | Command::AddNetworkPatch { .. }
            | Command::MoveNetworkPatch { .. }
            | Command::SetNetworkPatchProperty { .. }
            | Command::AddMidiPatch { .. }
            | Command::MoveMidiPatch { .. }
            | Command::SetMidiPatchProperty { .. }
            | Command::AddInputPatch { .. }
            | Command::MoveInputPatch { .. }
            | Command::SetInputPatchProperty { .. }
            | Command::AddStage { .. }
            | Command::RemoveStage { .. }
            | Command::MoveStage { .. }
            | Command::SetStageProperty { .. }
            | Command::AddRoute { .. }
            | Command::RemoveRoute { .. }
            | Command::MoveRoute { .. }
            | Command::SetRouteProperty { .. }
            | Command::AddRegion { .. }
            | Command::RemoveRegion { .. }
            | Command::SetRegionProperty { .. } => Ok(()),
            // Refused by their class before this.
            Command::AddOscPasscode { .. }
            | Command::RemoveOscPasscode { .. }
            | Command::SetOscRights { .. } => Err(GuestRefusal::HostOnly),
        }
    }

    fn property(
        &mut self,
        cue: Option<CueId>,
        property: &mut CueProperty,
    ) -> Result<(), GuestRefusal> {
        match property {
            CueProperty::Media { value } => match value {
                Some(media) => self.file(cue, media),
                None => Ok(()),
            },
            // A Group is refused as a kind; what is in one is looked at all the same.
            CueProperty::Kind {
                value: CueKind::Group { children, .. },
            } => self.cues(children),
            CueProperty::Kind { value } => match media_mut(value) {
                Some(media) => self.file(cue, media),
                None => Ok(()),
            },
            // A file has a property of its own; the edit is refused with one in here as well.
            CueProperty::KindFields { value } if value.contains_key("media") => {
                Err(GuestRefusal::FileOutsideShow)
            }
            CueProperty::KindFields { .. }
            | CueProperty::Name { .. }
            | CueProperty::Notes { .. }
            | CueProperty::Flagged { .. }
            | CueProperty::Color { .. }
            | CueProperty::SecondColor { .. }
            | CueProperty::Armed { .. }
            | CueProperty::AutoLoad { .. }
            | CueProperty::SkipIfDisarmed { .. }
            | CueProperty::PreWait { .. }
            | CueProperty::PostWait { .. }
            | CueProperty::ContinueMode { .. }
            | CueProperty::Triggers { .. }
            | CueProperty::SecondTrigger { .. }
            | CueProperty::SecondTriggerOnRelease { .. }
            | CueProperty::FadeAndStopOthers { .. }
            | CueProperty::DuckOthers { .. }
            | CueProperty::Target { .. }
            | CueProperty::GroupMode { .. }
            | CueProperty::Crossfade { .. }
            | CueProperty::Stage { .. }
            | CueProperty::Effects { .. }
            | CueProperty::EditEffects { .. }
            | CueProperty::BlendMode { .. }
            | CueProperty::Destination { .. }
            | CueProperty::Address { .. }
            | CueProperty::Args { .. }
            | CueProperty::Duration { .. }
            | CueProperty::LoadToTime { .. } => Ok(()),
        }
    }

    fn cues(&mut self, cues: &mut [Cue]) -> Result<(), GuestRefusal> {
        let mut result = Ok(());
        walk_mut(cues, &mut |cue| {
            let id = cue.id;
            if result.is_ok()
                && let Some(media) = media_mut(&mut cue.kind)
            {
                result = self.file(Some(id), media);
            }
        });
        result
    }

    /// `media` as a guest sent it for `cue`: the file that cue holds, as the guest was told it,
    /// is that file; any other has to be inside the show folder.
    fn file(&mut self, cue: Option<CueId>, media: &mut MediaRef) -> Result<(), GuestRefusal> {
        // "No file yet".
        if media.as_str().is_empty() {
            return Ok(());
        }
        let workspace = self.cx.workspace;
        let held = self.held.get_or_insert_with(|| {
            let mut held = HashMap::new();
            for list in &workspace.cue_lists {
                visit(&list.cues, &mut |cue| {
                    if let Some(media) = cue.kind.media() {
                        held.insert(cue.id, media);
                    }
                });
            }
            for cue in workspace.settings.cue_templates.values() {
                if let Some(media) = cue.kind.media() {
                    held.insert(cue.id, media);
                }
            }
            held
        });
        if let Some(held) = cue.and_then(|cue| held.get(&cue))
            && guest_media(held) == *media
        {
            *media = (*held).clone();
            return Ok(());
        }
        if !self.cx.saved || !is_in_show_folder(media.as_str()) {
            return Err(GuestRefusal::FileOutsideShow);
        }
        // Kept as it is spelled, as the engine stores it: the file looked up is the one played.
        self.new.push(media.clone());
        Ok(())
    }
}

/// Whether `path`, in the show file's spelling, names a file inside the show folder by its text
/// alone: relative, and with nothing in it that either system reads as a way out. One rule for
/// every host, so a show made on one opens on the other: a backslash (a separator on Windows), a
/// colon (a drive, or a file's hidden stream), a name of dots, spaces and invisible characters
/// only, a name ending in a dot or a space (Windows drops those) and Windows' device names
/// (`NUL`, `COM1.wav`) are refused on a Mac too. A link inside the folder is
/// [`real_path_inside`]'s question.
pub fn is_in_show_folder(path: &str) -> bool {
    // As it is spelled, and as a disk that composes names reads it.
    [path, &normalize_nfc(path)]
        .iter()
        .all(|path| path.len() <= MAX_GUEST_PATH_BYTES && path.split('/').all(is_plain_name))
}

fn is_plain_name(name: &str) -> bool {
    let blank = |c: char| c == '.' || c.is_whitespace() || is_invisible(c);
    !name.chars().all(blank)
        && !name.ends_with(['.', ' '])
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && !is_device_name(name)
}

/// Characters that show nothing or only turn the direction of others, which some file systems
/// leave out when they compare names, and which make a computer's name read as another.
pub fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Whether Windows reads `name` as a device, with any extension: opening one can wait for ever.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    let mut number = port.unwrap_or_default().chars();
    matches!(
        (number.next(), number.next()),
        (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
    )
}

/// Whether the file at `file` lies inside the folder at `folder`, both the real paths the file
/// system gives (absolute, links followed), so compared byte for byte.
pub fn real_path_inside(file: &str, folder: &str, style: PathStyle) -> bool {
    let (file, folder) = (to_portable(file, style), to_portable(folder, style));
    is_absolute(&folder)
        && file
            .strip_prefix(folder.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|rest| !rest.split('/').any(|c| matches!(c, "" | "." | "..")))
}

#[cfg(test)]
mod tests;
