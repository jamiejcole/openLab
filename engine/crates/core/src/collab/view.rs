// SPDX-License-Identifier: GPL-3.0-or-later

//! What a guest is sent of the engine's messages: every message, notice and problem is listed,
//! with no default, so a new one is not sent until it is looked at here. Withheld are the show
//! log, OSC passcodes, this computer's lists of devices and displays and its other shows, and
//! where files are: one inside the show folder is named as the show stores it, any other by its
//! file name alone. What the show itself uses is told by name: the device a patch plays on, the
//! display a route is on.

use super::{GuestRefusal, is_in_show_folder, media_mut};
use crate::cue::{Cue, MediaRef};
use crate::mic::InputResolution;
use crate::model::{Workspace, WorkspaceSettings};
use crate::osc_access::{OscAccess, OscRights};
use crate::protocol::{
    CueProblems, DeviceStatus, DocumentState, ErrorBody, ErrorCode, OkBody, Outcome,
    PatchMappingEntry, ResultData, RouteEntry, RuntimeChange, ServerMessage, Snapshot, StageEntry,
    SystemStatus, Upsert, WireProblem, WireResolution, WireWarning,
};
use crate::settings::DisplayChoice;
use crate::stage_link::RouteState;
use crate::tree::walk_mut;
use crate::video::Stage;

/// The folder a guest is told for a file outside the show folder, and for the show file: `:/x.wav`.
/// No file a guest may name has a colon in it, so it never comes back as one.
pub const WITHHELD_FOLDER: &str = ":";

/// Sent in place of a text that may name a place on this computer's disk.
const WITHHELD_TEXT: &str = "The show computer has the details.";

/// `path` as a guest is told it: as it is inside the show folder, else its file name alone.
pub fn guest_path(path: &str) -> String {
    if path.is_empty() || is_in_show_folder(path) {
        return path.to_owned();
    }
    // Every separator of either system: a Windows path is one long name on a Mac.
    let name = path.rsplit(['/', '\\', ':']).next().unwrap_or_default();
    format!("{WITHHELD_FOLDER}/{name}")
}

/// [`guest_path`] of a cue's file.
pub fn guest_media(media: &MediaRef) -> MediaRef {
    MediaRef::new(guest_path(media.as_str()))
}

/// Free text (an error of the system's, a notice) as a guest is told it: whole when no path can be
/// in it, which no text without a separator can.
fn guest_text(text: String) -> String {
    if text.contains(['/', '\\']) {
        WITHHELD_TEXT.to_owned()
    } else {
        text
    }
}

/// `message` as a guest of the show it is about is sent it; `None`: it is not sent.
pub fn guest_message(message: ServerMessage) -> Option<ServerMessage> {
    Some(match message {
        ServerMessage::Welcome {
            protocol_version,
            doc: Some(doc),
            snapshot: Some(snapshot),
            workspaces: _,
            effects,
        } => ServerMessage::Welcome {
            protocol_version,
            doc: Some(doc),
            snapshot: Some(Box::new(guest_snapshot(*snapshot))),
            workspaces: None,
            effects,
        },
        // An app connection's: the shows open here.
        ServerMessage::Welcome { .. } => return None,
        ServerMessage::Snapshot { snapshot } => ServerMessage::Snapshot {
            snapshot: Box::new(guest_snapshot(*snapshot)),
        },
        ServerMessage::ModelChanged {
            revision,
            upserts,
            deletes,
        } => ServerMessage::ModelChanged {
            revision,
            upserts: upserts.into_iter().map(guest_upsert).collect(),
            deletes,
        },
        ServerMessage::Document { document } => ServerMessage::Document {
            document: guest_document(document),
        },
        ServerMessage::Runtime { seq, changes } => ServerMessage::Runtime {
            seq,
            changes: changes.into_iter().map(guest_change).collect(),
        },
        ServerMessage::Status { status } => ServerMessage::Status {
            status: Box::new(guest_status(*status)),
        },
        ServerMessage::Warnings { warnings } => ServerMessage::Warnings {
            warnings: warnings.into_iter().map(guest_warning).collect(),
        },
        ServerMessage::MediaCopied { mut report } => {
            for failure in &mut report.failed {
                failure.file = guest_path(&failure.file);
                failure.message = guest_text(std::mem::take(&mut failure.message));
            }
            ServerMessage::MediaCopied { report }
        }
        ServerMessage::Result { id, outcome } => ServerMessage::Result {
            id,
            outcome: guest_outcome(outcome),
        },
        ServerMessage::Error {
            code,
            message,
            protocol_version,
        } => ServerMessage::Error {
            code,
            message: guest_text(message),
            protocol_version,
        },
        message @ (ServerMessage::Progress { .. }
        | ServerMessage::Meters { .. }
        | ServerMessage::Closed { .. }
        | ServerMessage::MediaCopyProgress { .. }
        // Its own entry is left out where it is sent (`GuestFeed`).
        | ServerMessage::Selections { .. }
        | ServerMessage::WaveformPartial { .. }) => message,
        ServerMessage::Log { .. }
        | ServerMessage::LogEntry { .. }
        | ServerMessage::Workspaces { .. }
        | ServerMessage::VideoOutputs { .. }
        | ServerMessage::OscCaptured { .. }
        | ServerMessage::MidiCaptured { .. }
        | ServerMessage::MidiDevices { .. }
        | ServerMessage::InputDevices { .. }
        | ServerMessage::Collaboration { .. }
        | ServerMessage::RemoteShow { .. }
        | ServerMessage::JoinWaiting { .. } => return None,
    })
}

fn guest_outcome(outcome: Outcome) -> Outcome {
    match outcome {
        Outcome::Error(ErrorBody {
            code,
            message,
            version,
        }) => Outcome::Error(ErrorBody {
            code,
            message: guest_text(message),
            version,
        }),
        Outcome::Ok(OkBody {
            revision,
            data: Some(ResultData::ShowFiles(files)),
        }) => Outcome::Ok(OkBody {
            revision,
            data: Some(ResultData::ShowFiles(Box::new(files.within_limits()))),
        }),
        // Neither computer passes on a piece that is none.
        Outcome::Ok(OkBody {
            data: Some(ResultData::CueStill(piece)),
            ..
        }) if !piece.is_sound() => Outcome::Error(ErrorBody::new(
            ErrorCode::OutcomeUnknown,
            "the picture cannot be read",
        )),
        Outcome::Ok(OkBody {
            revision,
            data: Some(ResultData::PatchMappings { patches }),
        }) => Outcome::Ok(OkBody {
            revision,
            data: Some(ResultData::PatchMappings {
                patches: patches.into_iter().map(guest_mapping).collect(),
            }),
        }),
        Outcome::Ok(OkBody {
            revision,
            data: Some(ResultData::RouteDisplays { routes, stages }),
        }) => Outcome::Ok(OkBody {
            revision,
            data: Some(ResultData::RouteDisplays {
                routes: routes.into_iter().map(guest_route).collect(),
                stages: stages.into_iter().map(guest_stage_entry).collect(),
            }),
        }),
        Outcome::Ok(body) => match &body.data {
            None
            | Some(
                ResultData::Transport { .. }
                | ResultData::SequenceSpan { .. }
                | ResultData::Waveform(_)
                // A small picture, of a file outside the show folder too; nothing says where.
                | ResultData::CueStill(_),
            ) => Outcome::Ok(body),
            // Answers to requests a guest is refused; those it may ask are dealt with above.
            Some(
                ResultData::ShowFiles(_)
                | ResultData::PatchMappings { .. }
                | ResultData::RouteDisplays { .. }
                | ResultData::Opened { .. }
                | ResultData::MidiDevices { .. }
                | ResultData::InputDevices { .. }
                | ResultData::Devices { .. }
                | ResultData::Relink(_)
                | ResultData::RecoveryOffer { .. }
                | ResultData::QlabReport(_)
                | ResultData::RecoveryEntries { .. }
                | ResultData::LogTail { .. }
                | ResultData::PreshowCheck(_)
                | ResultData::Acted { .. }
                | ResultData::Preferences { .. }
                | ResultData::Osc { .. }
                | ResultData::Displays { .. }
                | ResultData::Collaboration(_)
                | ResultData::SharedShows { .. }
                | ResultData::Hosts { .. }
                | ResultData::FoundShows { .. }
                | ResultData::Templates(_),
            ) => Outcome::Error(GuestRefusal::HostOnly.into()),
            #[cfg(feature = "test-support")]
            Some(ResultData::MidiSent { .. } | ResultData::StageProbe { .. }) => {
                Outcome::Error(GuestRefusal::HostOnly.into())
            }
        },
    }
}

/// Where a patch plays, by its device's name.
fn guest_mapping(entry: PatchMappingEntry) -> PatchMappingEntry {
    let PatchMappingEntry {
        patch,
        mapping,
        resolution,
    } = entry;
    PatchMappingEntry {
        patch,
        mapping,
        resolution: resolution.map(guest_resolution),
    }
}

fn guest_resolution(resolution: WireResolution) -> WireResolution {
    match resolution {
        WireResolution::DeviceMissing { device, reason } => WireResolution::DeviceMissing {
            device,
            reason: reason.map(guest_text),
        },
        resolution @ (WireResolution::Mapped { .. }
        | WireResolution::Unmapped
        | WireResolution::ChannelsMissing { .. }
        | WireResolution::OutputCountMismatch { .. }) => resolution,
    }
}

/// The display a route is on, by its name: the system's own id of it is nothing to a guest.
fn guest_route(entry: RouteEntry) -> RouteEntry {
    let RouteEntry {
        route,
        mapping,
        state,
        guides,
        guide_colour,
    } = entry;
    let unnamed = String::new;
    RouteEntry {
        route,
        mapping: mapping.map(|choice| {
            let DisplayChoice {
                display: _,
                name,
                width,
                height,
                partial,
            } = choice;
            DisplayChoice {
                display: unnamed(),
                name,
                width,
                height,
                partial,
            }
        }),
        state: state.map(|state| match state {
            RouteState::Shown { .. } => RouteState::Shown { display: unnamed() },
            RouteState::GuidesOnly { .. } => RouteState::GuidesOnly { display: unnamed() },
            RouteState::DisplayMissing { .. } => RouteState::DisplayMissing { display: unnamed() },
            RouteState::Failed { reason } => RouteState::Failed {
                reason: guest_text(reason),
            },
            state @ (RouteState::Hidden | RouteState::NoDisplay) => state,
        }),
        guides,
        guide_colour,
    }
}

fn guest_stage_entry(mut entry: StageEntry) -> StageEntry {
    // Every field is named, so one added is looked at.
    let StageEntry {
        stage: _,
        panicked: _,
        monitor: _,
        audition_window: _,
        grids: _,
        grid_shade: _,
        grid_blends_off: _,
        mask_problem: _,
        mask_missing: _,
    } = &entry;
    entry.mask_problem = entry.mask_problem.take().map(guest_text);
    entry
}

/// Every field is named, so one added is looked at.
fn guest_snapshot(snapshot: Snapshot) -> Snapshot {
    let Snapshot {
        revision,
        runtime_seq,
        document,
        workspace,
        cue_states,
        problems,
        group_warnings,
        playheads,
        active_list,
        previewing,
        previews_fading,
        auditioning,
        played,
        playlist_next,
        warnings,
        media_durations,
        shown_times,
    } = snapshot;
    Snapshot {
        revision,
        runtime_seq,
        document: guest_document(document),
        workspace: guest_workspace(workspace),
        cue_states,
        problems: problems
            .into_iter()
            .map(|CueProblems { cue, problems }| CueProblems {
                cue,
                problems: problems.into_iter().map(guest_problem).collect(),
            })
            .collect(),
        group_warnings,
        playheads,
        active_list,
        previewing,
        previews_fading,
        auditioning,
        played,
        playlist_next,
        warnings: warnings.into_iter().map(guest_warning).collect(),
        media_durations,
        shown_times,
    }
}

/// The engine's health, without this computer's output devices: they serve its other shows too.
fn guest_status(mut status: SystemStatus) -> SystemStatus {
    // Every field is named, so one added is looked at.
    let SystemStatus {
        cpu_percent: _,
        engine_load: _,
        xruns: _,
        disk: _,
        device: _,
        outputs: _,
        log_dropped: _,
        log_seq: _,
        // Told: why its Network cues send nothing.
        network_output_disabled: _,
        network_external_output_disabled: _,
        network_local_output_disabled: _,
        timecode_output_disabled: _,
        // Told: why incoming timecode starts nothing in the show it sees.
        timecode_input_disabled: _,
        // Told: why remotes start nothing in it.
        network_external_input_disabled: _,
        network_local_input_disabled: _,
        midi_overrides: _,
    } = &status;
    let DeviceStatus {
        name: _,
        state: _,
        sample_rate: _,
        block_frames: _,
        channels: _,
        latency_ms: _,
    } = &status.device;
    status.device.name = None;
    status.outputs.clear();
    status
}

fn guest_document(mut document: DocumentState) -> DocumentState {
    // Every field is named, so one added is looked at.
    let DocumentState {
        path: _,
        dirty: _,
        can_undo: _,
        can_redo: _,
        undo_name: _,
        redo_name: _,
        show_mode: _,
        live_fade_preview: _,
        osc_capture: _,
        midi_capture: _,
        // Told: its own GO auditions too while this is on.
        always_audition: _,
        // Told: the marks of its cues.
        network_held_back: _,
    } = &document;
    document.path = document.path.as_deref().map(guest_path);
    document
}

/// Every field is named, so one added is looked at.
fn guest_workspace(workspace: Workspace) -> Workspace {
    let Workspace {
        id,
        name,
        settings,
        patches,
        network_patches,
        midi_patches,
        input_patches,
        routes,
        stages,
        show_mode,
        mut cue_lists,
    } = workspace;
    for list in &mut cue_lists {
        guest_cues(&mut list.cues);
    }
    Workspace {
        id,
        name,
        settings: guest_settings(settings),
        patches,
        network_patches,
        midi_patches,
        input_patches,
        routes,
        stages: stages.into_iter().map(guest_stage).collect(),
        show_mode,
        cue_lists,
    }
}

fn guest_settings(mut settings: WorkspaceSettings) -> WorkspaceSettings {
    // Every field is named, so one added is looked at.
    let WorkspaceSettings {
        min_go_interval: _,
        panic_duration: _,
        osc_access: _,
        output_max_db: _,
        output_min_db: _,
        hotkeys: _,
        osc_controls: _,
        auto_number_increment: _,
        new_cues_auto_load: _,
        auto_number_new_cues: _,
        lock_playhead: _,
        go_needs_key_up: _,
        autosave: _,
        backup_automatically: _,
        backup_before_saving: _,
        rotate_backups: _,
        osc_port: _,
        osc_text_port: _,
        active_cues_newest_top: _,
        osc_enabled: _,
        copy_media_on_add: _,
        log_osc_in: _,
        log_osc_out: _,
        cue_list_row_size: _,
        cart_tile_size: _,
        toolbox_order: _,
        open_cue: _,
        open_cue_on: _,
        close_cue: _,
        close_cue_on: _,
        cue_templates: _,
        midi_controls: _,
        log_midi_in: _,
        log_midi_out: _,
        audition: _,
    } = &settings;
    settings.osc_access = OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: Vec::new(),
    };
    for template in settings.cue_templates.values_mut() {
        guest_cues(std::slice::from_mut(template));
    }
    settings
}

fn guest_stage(mut stage: Stage) -> Stage {
    // Every field is named, so one added is looked at.
    let Stage {
        id: _,
        name: _,
        width: _,
        height: _,
        keep_black: _,
        layer: _,
        regions: _,
        blend_gamma: _,
        mask: _,
    } = &stage;
    stage.mask = stage.mask.as_ref().map(guest_media);
    stage
}

fn guest_cues(cues: &mut [Cue]) {
    walk_mut(cues, &mut |cue| {
        if let Some(media) = media_mut(&mut cue.kind) {
            *media = guest_media(media);
        }
    });
}

fn guest_upsert(upsert: Upsert) -> Upsert {
    match upsert {
        Upsert::Cue {
            list,
            parent,
            index,
            mut cue,
        } => {
            guest_cues(std::slice::from_mut(&mut *cue));
            Upsert::Cue {
                list,
                parent,
                index,
                cue,
            }
        }
        Upsert::Stage { index, stage } => Upsert::Stage {
            index,
            stage: guest_stage(stage),
        },
        Upsert::Settings { name, settings } => Upsert::Settings {
            name,
            settings: Box::new(guest_settings(*settings)),
        },
        upsert @ (Upsert::CueList { .. }
        | Upsert::Patch { .. }
        | Upsert::NetworkPatch { .. }
        | Upsert::MidiPatch { .. }
        | Upsert::InputPatch { .. }
        | Upsert::Route { .. }) => upsert,
    }
}

fn guest_change(change: RuntimeChange) -> RuntimeChange {
    match change {
        RuntimeChange::Problems { cue, problems } => RuntimeChange::Problems {
            cue,
            problems: problems.into_iter().map(guest_problem).collect(),
        },
        RuntimeChange::Warning { warning } => RuntimeChange::Warning {
            warning: guest_warning(warning),
        },
        change @ (RuntimeChange::CueState { .. }
        | RuntimeChange::GroupWarning { .. }
        | RuntimeChange::Playhead { .. }
        | RuntimeChange::Preview { .. }
        | RuntimeChange::Auditioning { .. }
        | RuntimeChange::Played { .. }
        | RuntimeChange::PlaylistNext { .. }
        | RuntimeChange::GoProtection { .. }
        | RuntimeChange::MediaDuration(_)
        | RuntimeChange::ShownTimes(_)
        | RuntimeChange::TimecodeInput(_)) => change,
    }
}

fn guest_problem(problem: WireProblem) -> WireProblem {
    match problem {
        WireProblem::MediaMissing { media } => WireProblem::MediaMissing {
            media: guest_media(&media),
        },
        WireProblem::MediaUnsupported { media, reason } => WireProblem::MediaUnsupported {
            media: guest_media(&media),
            reason: guest_text(reason),
        },
        WireProblem::DeviceUnavailable {
            patch,
            resolution:
                WireResolution::DeviceMissing {
                    device,
                    reason: Some(reason),
                },
        } => WireProblem::DeviceUnavailable {
            patch,
            resolution: WireResolution::DeviceMissing {
                device,
                reason: Some(guest_text(reason)),
            },
        },
        WireProblem::InputUnavailable {
            patch,
            resolution: InputResolution::Unusable { device, reason },
        } => WireProblem::InputUnavailable {
            patch,
            resolution: InputResolution::Unusable {
                device,
                reason: guest_text(reason),
            },
        },
        // The reasons here are core's own words about the cue's values.
        problem @ (WireProblem::NoTarget
        | WireProblem::TargetMissing { .. }
        | WireProblem::TargetSelf
        | WireProblem::TargetWrongKind { .. }
        | WireProblem::NothingToFade
        | WireProblem::EffectMissing { .. }
        | WireProblem::PathTooShort
        | WireProblem::NoMedia
        | WireProblem::PatchMissing { .. }
        | WireProblem::DeviceUnavailable { .. }
        | WireProblem::NetworkPatchMissing { .. }
        | WireProblem::NetworkHostInvalid { .. }
        | WireProblem::NetworkMessageInvalid { .. }
        | WireProblem::NetworkTextInvalid { .. }
        | WireProblem::MidiPatchUnset
        | WireProblem::MidiPatchMissing { .. }
        | WireProblem::MidiDeviceMissing { .. }
        | WireProblem::MidiSysexInvalid { .. }
        | WireProblem::SlicesUnplayable { .. }
        | WireProblem::NothingPlays
        | WireProblem::ContinueInTimeline
        | WireProblem::ShorterThanCrossfade
        | WireProblem::StartedBroken
        | WireProblem::MissingFont { .. }
        | WireProblem::InvalidSize
        | WireProblem::NoStage
        | WireProblem::StageMissing { .. }
        | WireProblem::NoPatch
        | WireProblem::NoChannel
        | WireProblem::ChannelMissing { .. }
        | WireProblem::NoInputPatch
        | WireProblem::InputPatchMissing { .. }
        | WireProblem::InputUnavailable { .. }
        | WireProblem::InputChannelsMissing { .. }
        | WireProblem::NoNewTarget
        | WireProblem::NewTargetMissing { .. }
        | WireProblem::NewTargetWrongKind { .. }
        | WireProblem::NewTargetUnnumbered { .. }) => problem,
    }
}

fn guest_warning(warning: WireWarning) -> WireWarning {
    match warning {
        WireWarning::Notice {
            code,
            message,
            cue,
            device,
            patch,
            count,
        } => WireWarning::Notice {
            code,
            message: guest_text(message),
            cue,
            device,
            patch,
            count,
        },
        warning @ (WireWarning::UnknownList { .. }
        | WireWarning::UnknownCue { .. }
        | WireWarning::NotInList { .. }
        | WireWarning::NumberNotFound { .. }
        | WireWarning::CueBroken { .. }
        | WireWarning::TriggerIgnored { .. }
        | WireWarning::LoadIgnored { .. }
        | WireWarning::LateStart { .. }
        | WireWarning::ChainLimit { .. }
        | WireWarning::NoTarget { .. }
        | WireWarning::TargetMissing { .. }
        | WireWarning::TargetWrongKind { .. }
        | WireWarning::TargetNotRunning { .. }
        | WireWarning::PreviewIgnored { .. }
        | WireWarning::PreviewFailed { .. }
        | WireWarning::DevampIgnored { .. }
        | WireWarning::GoIgnored { .. }) => warning,
    }
}
