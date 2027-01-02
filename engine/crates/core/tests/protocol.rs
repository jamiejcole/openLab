// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The UI protocol (docs/protocol.md): golden fixtures, codec and
//! hostile input. Regenerate the fixtures after an intended change with
//! `UPDATE_PROTOCOL_FIXTURES=1 cargo test -p openlab-core --test protocol`.

mod common;

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::PathBuf;

use common::*;
use openlab_core::protocol::*;
use openlab_core::*;
use proptest::prelude::*;

/// The list ids the fixtures hold.
fn list_id(n: u128) -> CueListId {
    CueListId(uuid::Uuid::from_u128(n))
}

/// The common workspace, its list under the id the fixtures hold.
fn workspace(cues: Vec<Cue>) -> Workspace {
    let mut ws = common::workspace(cues);
    ws.cue_lists[0].id = list_id(1);
    ws
}

enum Sample {
    Client(ClientMessage),
    Timed(ClientMessage, Timing),
    Server(Box<ServerMessage>),
}

impl Sample {
    fn encode(&self) -> String {
        match self {
            Self::Client(m) => encode_client_pretty(m).unwrap(),
            Self::Timed(m, timing) => encode_client_timed_pretty(m, *timing).unwrap(),
            Self::Server(m) => encode_server_pretty(m).unwrap(),
        }
    }
}

fn client(m: ClientMessage) -> Sample {
    Sample::Client(m)
}

fn server(m: ServerMessage) -> Sample {
    Sample::Server(Box::new(m))
}

fn workspace_id(n: u128) -> WorkspaceId {
    WorkspaceId(uuid::Uuid::from_u128(n))
}

fn cue_id(n: u128) -> CueId {
    CueId(uuid::Uuid::from_u128(n))
}

fn rid(n: u64) -> RequestId {
    RequestId(n)
}

fn transport(n: u64, action: TransportAction) -> ClientMessage {
    ClientMessage::Transport { id: rid(n), action }
}

fn request(n: u64, request: Request) -> ClientMessage {
    ClientMessage::Request {
        id: rid(n),
        request,
    }
}

const LIST: u128 = 1;
fn list() -> CueListId {
    list_id(LIST)
}

fn sample_cue() -> Cue {
    Cue {
        number: Some("1".into()),
        name: "Intro".into(),
        ..cue(10, audio())
    }
}

fn snapshot() -> Snapshot {
    Snapshot {
        revision: 7,
        runtime_seq: 42,
        document: DocumentState {
            midi_capture: None,
            path: Some("/Users/sam/Shows/Hamlet.openlab".into()),
            dirty: true,
            can_undo: true,
            can_redo: false,
            undo_name: None,
            redo_name: None,
            show_mode: false,
            live_fade_preview: false,
            osc_capture: None,
            always_audition: false,
            network_held_back: Vec::new(),
        },
        workspace: workspace(vec![sample_cue(), {
            // A Fade that moves its target's first input level, the second left alone.
            let mut kind = fade(10);
            if let CueKind::Fade { levels, .. } = &mut kind {
                *levels.input_db = vec![None, Some(-6.0)];
            }
            cue(11, kind)
        }]),
        cue_states: vec![CueStateEntry {
            crossfade: Some(WireCrossfade::Out),
            cue: cue_id(10),
            state: WireCueState::Running,
            reason: None,
            tailing: false,
        }],
        problems: vec![CueProblems {
            cue: cue_id(11),
            problems: vec![WireProblem::TargetMissing { target: cue_id(99) }],
        }],
        group_warnings: vec![cue_id(12)],
        playheads: vec![PlayheadEntry {
            list: list(),
            cue: Some(cue_id(11)),
            rev: 7,
        }],
        active_list: Some(list()),
        previewing: vec![cue_id(10)],
        previews_fading: Vec::new(),
        played: vec![cue_id(10)],
        playlist_next: vec![PlaylistNextEntry {
            group: cue_id(12),
            cue: cue_id(13),
        }],
        warnings: vec![WireWarning::Notice {
            patch: None,
            code: "media_damaged".into(),
            message: "intro.wav has a damaged tail".into(),
            cue: Some(cue_id(10)),
            device: None,
            count: None,
        }],
        media_durations: vec![
            CueMediaDuration {
                audio_file: None,
                cue: cue_id(10),
                file: Some(62.5),
                trimmed: Some(60.0),
                duration: Some(120.0),
                channels: Some(2),
                picture: None,
                audio_tracks: Vec::new(),
                audio_track: None,
            }
            .into(),
        ],
        shown_times: vec![CueShownTimes {
            cue: cue_id(12),
            length: Some(17.0),
            post_wait: None,
        }],
        auditioning: Vec::new(),
    }
}

/// A list's own settings, each other than a new list's.
fn sample_list_settings() -> ListSettings {
    let mut settings = ListSettings {
        notes: "Fly cues".into(),
        color: CueColor::Green,
        flagged: true,
        armed: false,
        auto_load: true,
        second_trigger: SecondTrigger::Panic,
        second_trigger_on_release: true,
        ..ListSettings::default()
    };
    settings.triggers.hotkey = Some(Hotkey {
        key: "f5".into(),
        modifiers: Modifiers::default(),
    });
    settings.triggers.hotkey_enabled = true;
    settings.triggers.wall_clock.enabled = true;
    settings.triggers.wall_clock.hours = 19;
    settings.triggers.midi.enabled = true;
    settings.triggers.timecode.enabled = true;
    settings.fade_and_stop_others.enabled = true;
    settings.duck_others.enabled = true;
    settings
}

fn all_actions() -> Vec<(&'static str, TransportAction)> {
    let c = cue_id(10);
    vec![
        (
            "go",
            TransportAction::Go {
                list: list(),
                audition: false,
            },
        ),
        ("panic", TransportAction::PANIC),
        ("pause_all", TransportAction::PauseAll),
        ("resume_all", TransportAction::ResumeAll),
        (
            "set_playhead",
            TransportAction::SetPlayhead {
                list: list(),
                cue: Some(c),
            },
        ),
        (
            "set_playhead_by_number",
            TransportAction::SetPlayheadByNumber {
                list: list(),
                number: "12.5".into(),
            },
        ),
        (
            "playhead_next",
            TransportAction::PlayheadNext { list: list() },
        ),
        (
            "playhead_previous",
            TransportAction::PlayheadPrevious { list: list() },
        ),
        (
            "start",
            TransportAction::Start {
                cue: c,
                audition: false,
            },
        ),
        (
            "stop",
            TransportAction::Stop {
                cue: c,
                fade_out: Some(FadeSpec {
                    duration: 2.5,
                    curve: FadeCurve::Linear,
                }),
            },
        ),
        ("hard_stop", TransportAction::HardStop { cue: c }),
        ("pause", TransportAction::Pause { cue: c }),
        ("resume", TransportAction::Resume { cue: c }),
        ("load", TransportAction::Load { cue: c, at: 12.25 }),
        ("reset", TransportAction::Reset { cue: c }),
        (
            "trigger_released",
            TransportAction::TriggerReleased { cue: c },
        ),
        (
            "preview",
            TransportAction::Preview {
                cue: c,
                audition: false,
            },
        ),
        (
            "stop_preview",
            TransportAction::StopPreview { cue: Some(c) },
        ),
        // Added last: a fixture's request id is its position in this list.
        ("stop_all", TransportAction::StopAll),
        ("hard_stop_all", TransportAction::HardStopAll),
        ("panic_cue", TransportAction::PanicCue { cue: c }),
        (
            "go_from",
            TransportAction::GoFrom {
                list: list(),
                cue: c,
                audition: false,
            },
        ),
        // Start/Pause Selected: items in selection order, one scheduling time.
        (
            "batch",
            TransportAction::Batch {
                actions: vec![
                    TransportAction::Start {
                        cue: c,
                        audition: false,
                    },
                    TransportAction::Start {
                        cue: cue_id(11),
                        audition: false,
                    },
                    TransportAction::Pause { cue: cue_id(12) },
                    TransportAction::Resume { cue: cue_id(13) },
                ],
            },
        ),
        ("reset_all", TransportAction::ResetAll),
        (
            "seek",
            TransportAction::Seek {
                cue: c,
                position: 3.5,
            },
        ),
        ("revert_fade", TransportAction::RevertFade { cue: c }),
        ("playlist_next", TransportAction::PlaylistNext { cue: c }),
        (
            "playlist_previous",
            TransportAction::PlaylistPrevious { cue: c },
        ),
        (
            "playlist_go",
            TransportAction::PlaylistGo {
                cue: c,
                child: cue_id(11),
            },
        ),
        (
            "playhead_next_sequence",
            TransportAction::PlayheadNextSequence { list: list() },
        ),
        (
            "playhead_previous_sequence",
            TransportAction::PlayheadPreviousSequence { list: list() },
        ),
        ("start_list", TransportAction::StartList { list: list() }),
        (
            "list_trigger_released",
            TransportAction::ListTriggerReleased { list: list() },
        ),
        (
            "go_seen",
            TransportAction::GoSeen {
                list: list(),
                cue: Some(c),
                rev: 7,
                pending: 0,
                audition: false,
            },
        ),
        (
            "scrub",
            TransportAction::Scrub {
                cue: c,
                to: 3.5,
                of: ScrubOf::Action,
            },
        ),
    ]
}

/// The four actions that can go to the audition outputs (PB-09), doing so.
fn audition_actions() -> Vec<(&'static str, TransportAction)> {
    let (list, cue, audition) = (list(), cue_id(10), true);
    vec![
        ("go", TransportAction::Go { list, audition }),
        (
            "go_from",
            TransportAction::GoFrom {
                list,
                cue,
                audition,
            },
        ),
        (
            "go_seen",
            TransportAction::GoSeen {
                list,
                cue: None,
                rev: 7,
                pending: 2,
                audition,
            },
        ),
        ("start", TransportAction::Start { cue, audition }),
        ("preview", TransportAction::Preview { cue, audition }),
    ]
}

fn all_requests() -> Vec<(&'static str, Request)> {
    vec![
        ("new", Request::New {}),
        (
            "open",
            Request::Open {
                path: "/Users/sam/Shows/Hamlet.openlab".into(),
                recovery: None,
                standby: None,
            },
        ),
        ("save", Request::Save),
        (
            "save_as",
            Request::SaveAs {
                path: "/Users/sam/Shows/Hamlet 2.openlab".into(),
            },
        ),
        (
            "relink",
            Request::Relink {
                folder: "/Volumes/Audio/Hamlet".into(),
                preview: true,
            },
        ),
        ("list_devices", Request::ListDevices),
        ("snapshot", Request::Snapshot),
        (
            "open_recovery",
            Request::OpenRecovery {
                workspace_id: workspace_id(7),
                path_hash: Some("0123456789abcdef".into()),
                modified_ms: Some(1_700_000_000_000),
                standby: None,
            },
        ),
        ("scan_recovery", Request::ScanRecovery),
        ("log_tail", Request::LogTail { max: None }),
        (
            "set_output_overrides",
            Request::SetOutputOverrides {
                midi: openlab_core::MidiOverrides {
                    voice_input_disabled: true,
                    msc_output_disabled: true,
                    ..Default::default()
                },
                network_disabled: true,
                network: None,
                timecode_disabled: false,
            },
        ),
        ("list_midi_devices", Request::ListMidiDevices),
        ("set_midi_capture", Request::SetMidiCapture { on: true }),
        (
            "set_output_device",
            Request::SetOutputDevice {
                device: Some("Scarlett 2i2".into()),
            },
        ),
        ("list_patch_mappings", Request::ListPatchMappings),
        ("preshow_check", Request::PreshowCheck),
        ("set_show_mode", Request::SetShowMode { on: true }),
        (
            "set_patch_mapping",
            Request::SetPatchMapping {
                patch: PatchId(uuid::Uuid::from_u128(0x70)),
                mapping: Some(PatchMapping {
                    device: "Scarlett 18i20".into(),
                    channels: vec![2, 3],
                    system: false,
                }),
            },
        ),
        (
            "waveform",
            Request::Waveform {
                cue: cue_id(10),
                start: 0.0,
                end: 62.5,
                buckets: 800,
            },
        ),
        // Test support only (the `test-support` feature, `--virtual-device`).
        ("advance", Request::Advance { frames: 4800 }),
        ("lose_device", Request::LoseDevice { device: None }),
        ("restore_device", Request::RestoreDevice { device: None }),
        (
            "discard_recovery",
            Request::DiscardRecovery {
                workspace_id: workspace_id(7),
                path_hash: Some("0123456789abcdef".into()),
                modified_ms: Some(1_700_000_000_000),
            },
        ),
        (
            "set_buffer_size",
            Request::SetBufferSize {
                device: "Scarlett 2i2".into(),
                frames: 256,
            },
        ),
        ("list_displays", Request::ListDisplays),
        ("list_route_displays", Request::ListRouteDisplays),
        (
            "set_route_display",
            Request::SetRouteDisplay {
                route: RouteId(uuid::Uuid::from_u128(0x90)),
                display: Some("37D8832A-2D66-02CA-B9F7-8F30A301B230".into()),
                partial: Some(openlab_core::Partial {
                    columns: 2,
                    rows: 1,
                    index: 1,
                }),
            },
        ),
        // Test support only (stage host test card and probe).
        (
            "stage_test_card",
            Request::StageTestCard {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                frame: 4321,
            },
        ),
        (
            "stage_probe",
            Request::StageProbe {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                points: vec![[0.25, 0.3], [0.75, 0.8]],
            },
        ),
        (
            "display_probe",
            Request::DisplayProbe {
                display: "V1".into(),
                points: vec![[0.5, 0.5]],
            },
        ),
        (
            "set_default_device",
            Request::SetDefaultDevice {
                device: "openlab:virtual-2".into(),
            },
        ),
        ("sequence_span", Request::SequenceSpan { cue: cue_id(10) }),
        (
            "set_stage_monitor",
            Request::SetStageMonitor {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                open: true,
            },
        ),
        (
            "monitor_probe",
            Request::MonitorProbe {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                width: 640,
                height: 480,
                points: vec![[0.5, 0.05], [0.5, 0.5]],
            },
        ),
        ("copy_media", Request::CopyMedia),
        (
            "set_region_grids",
            Request::SetRegionGrids {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                regions: vec![
                    openlab_core::RegionId(uuid::Uuid::from_u128(0xa0)),
                    openlab_core::RegionId(uuid::Uuid::from_u128(0xa1)),
                ],
                show: true,
            },
        ),
        (
            "set_grid_shade",
            Request::SetGridShade {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                shade: openlab_core::stage_link::GridShade::Light,
            },
        ),
        (
            "set_grid_blends",
            Request::SetGridBlends {
                stage: StageId(uuid::Uuid::from_u128(0x80)),
                blends: false,
            },
        ),
        (
            "set_route_guides",
            Request::SetRouteGuides {
                routes: vec![
                    RouteId(uuid::Uuid::from_u128(0x90)),
                    RouteId(uuid::Uuid::from_u128(0x91)),
                ],
                show: true,
            },
        ),
        (
            "inspect_qlab",
            Request::InspectQlab {
                path: "/Users/sam/Shows/Hamlet.qlab5".into(),
            },
        ),
        (
            "import_qlab",
            Request::ImportQlab {
                path: "/Users/sam/Shows/Hamlet.qlab5".into(),
                cues: vec![
                    QlabCueChoice {
                        qlab_id: "2C0A6F55-1D3E-4B8A-9F10-6E7D8C9B0A11".into(),
                        action: QlabCueAction::Delete,
                    },
                    QlabCueChoice {
                        qlab_id: "6B1E3C47-8A2D-4F5E-B7C9-0D1E2F3A4B5C".into(),
                        action: QlabCueAction::Placeholder,
                    },
                ],
                other_cues: QlabCueAction::Delete,
                audio_patches: vec![
                    QlabPatchChoice {
                        qlab_id: "7E1C0A52-2C3B-4E39-9E57-6A5C1B2D3E4F".into(),
                        mapping: Some(PatchMapping {
                            device: "Scarlett 18i20".into(),
                            channels: vec![0, 1],
                            system: false,
                        }),
                    },
                    QlabPatchChoice {
                        qlab_id: "8A96A925-AAD9-4DA8-A91F-12C23C153B1B".into(),
                        mapping: None,
                    },
                ],
                video_outputs: vec![QlabOutputChoice {
                    qlab_id: "4EEADB84-09F2-4220-943E-EB979E6297DE".into(),
                    display: Some("37D8832A-2D66-02CA-B9F7-8F30A301B230".into()),
                }],
            },
        ),
        (
            "set_live_fade_preview",
            Request::SetLiveFadePreview { on: true },
        ),
        ("set_osc_capture", Request::SetOscCapture { on: true }),
        (
            "store_patch_mapping",
            Request::StorePatchMapping {
                patch: PatchId(uuid::Uuid::from_u128(0x70)),
                mapping: PatchMapping {
                    device: "Studio Interface 99".into(),
                    channels: vec![0, 1],
                    system: false,
                },
            },
        ),
        (
            "store_route_display",
            Request::StoreRouteDisplay {
                route: RouteId(uuid::Uuid::from_u128(0x90)),
                choice: DisplayChoice {
                    display: "ghost-display".into(),
                    name: "Projector 3".into(),
                    width: 1920,
                    height: 1080,
                    partial: None,
                },
            },
        ),
        (
            "midi_plug",
            Request::MidiPlug {
                name: "Keys".into(),
                output: false,
            },
        ),
        (
            "midi_unplug",
            Request::MidiUnplug {
                name: "Desk".into(),
            },
        ),
        (
            "midi_play",
            Request::MidiPlay {
                device: "Keys".into(),
                bytes: vec![0x90, 60, 127],
            },
        ),
        ("midi_sent", Request::MidiSent),
        ("list_input_devices", Request::ListInputDevices),
        (
            "input_plug",
            Request::InputPlug {
                name: "USB Interface".into(),
                channels: 2,
            },
        ),
        (
            "input_unplug",
            Request::InputUnplug {
                name: "USB Interface".into(),
            },
        ),
        (
            "input_access",
            Request::InputAccess {
                access: openlab_core::MicrophoneAccess::Denied,
            },
        ),
        (
            "input_ltc",
            Request::InputLtc {
                name: "USB Interface".into(),
                channel: 2,
                code: Some(openlab_core::protocol::InputLtcCode {
                    rate: openlab_core::TimecodeRate::Fps30Nd,
                    start_frame: 107_970,
                    level: 0.5,
                }),
            },
        ),
        (
            "set_timecode_input_override",
            Request::SetTimecodeInputOverride { disabled: true },
        ),
        ("list_templates", Request::ListTemplates),
        (
            "save_template",
            Request::SaveTemplate {
                name: "Panto".into(),
                replace: false,
            },
        ),
        (
            "new_from_template",
            Request::NewFromTemplate {
                name: Some("Panto".into()),
            },
        ),
        (
            "rename_template",
            Request::RenameTemplate {
                name: "Panto".into(),
                new_name: "Panto 2027".into(),
            },
        ),
        (
            "delete_template",
            Request::DeleteTemplate {
                name: "Panto".into(),
            },
        ),
        (
            "set_default_template",
            Request::SetDefaultTemplate {
                name: Some("Panto".into()),
            },
        ),
        ("collaboration", Request::Collaboration),
        ("set_sharing", Request::SetSharing { on: true }),
        (
            "set_guest_rights",
            Request::SetGuestRights {
                key: collab_key(1),
                rights: RightsChange {
                    edit: Some(false),
                    ..RightsChange::default()
                },
            },
        ),
        ("forget_guest", Request::ForgetGuest { key: collab_key(1) }),
        (
            "set_selection",
            Request::SetSelection {
                cues: vec![cue_id(1), cue_id(2)],
            },
        ),
        ("set_ask_first", Request::SetAskFirst { on: false }),
        (
            "answer_guest",
            Request::AnswerGuest {
                key: collab_key(4),
                rights: Some(NEW_GUEST_RIGHTS),
            },
        ),
        (
            "set_remote_rights",
            Request::SetRemoteRights {
                rights: CollabRights {
                    view: true,
                    edit: true,
                    control: false,
                },
            },
        ),
        ("cancel_join", Request::CancelJoin { join: rid(7) }),
        (
            "join_show",
            Request::JoinShow {
                address: "192.0.2.10".into(),
                code: CollabCode::parse("40718926"),
                workspace: None,
                found: None,
            },
        ),
        ("list_hosts", Request::ListHosts),
        ("forget_host", Request::ForgetHost { key: collab_key(2) }),
        (
            "set_always_audition",
            Request::SetAlwaysAudition { on: true },
        ),
        (
            "set_audition_windows",
            Request::SetAuditionWindows {
                open: true,
                every: false,
            },
        ),
        ("find_shows", Request::FindShows { again: false }),
        (
            "list_show_files",
            Request::ListShowFiles {
                kind: ShowFileKind::Audio,
            },
        ),
        (
            "cue_still",
            Request::CueStill {
                cue: cue_id(1),
                have: Some("00112233445566778899aabbccddeeff".into()),
                from: 0,
            },
        ),
        (
            "set_network_input_overrides",
            Request::SetNetworkInputOverrides {
                external_disabled: true,
                local_disabled: false,
            },
        ),
    ]
}

fn collab_key(n: u8) -> CollabKey {
    CollabKey::from_hash([n; 32])
}

/// A list on a cue, the active one, and one past its last.
fn standby() -> Standby {
    Standby {
        playheads: vec![
            StandbyHead {
                list: list_id(1),
                cue: Some(cue_id(2)),
            },
            StandbyHead {
                list: list_id(2),
                cue: None,
            },
        ],
        active_list: Some(list_id(1)),
        last_heard_ms: Some(1_766_563_200_250),
    }
}

/// Requests with their flags set, beyond the one sample per type of [`all_requests`].
fn request_variants() -> Vec<(&'static str, Request)> {
    vec![
        (
            "cue_still_next",
            Request::CueStill {
                cue: cue_id(1),
                have: None,
                from: 12_000,
            },
        ),
        (
            "open_restore",
            Request::Open {
                path: "/Users/sam/Shows/Hamlet.openlab".into(),
                recovery: Some(RecoveryChoice::Restore),
                standby: None,
            },
        ),
        (
            "open_ignore_recovery",
            Request::Open {
                path: "/Users/sam/Shows/Hamlet.openlab".into(),
                recovery: Some(RecoveryChoice::Ignore),
                standby: None,
            },
        ),
        (
            "open_recovery_newest",
            Request::OpenRecovery {
                workspace_id: workspace_id(7),
                path_hash: None,
                modified_ms: None,
                standby: None,
            },
        ),
        ("log_tail_max", Request::LogTail { max: Some(50) }),
        (
            "clear_patch_mapping",
            Request::SetPatchMapping {
                patch: PatchId(uuid::Uuid::from_u128(0x70)),
                mapping: None,
            },
        ),
        (
            "set_patch_mapping_system_output",
            Request::SetPatchMapping {
                patch: PatchId(uuid::Uuid::from_u128(0x71)),
                mapping: Some(PatchMapping::system_output(vec![0, 1])),
            },
        ),
        (
            "lose_device_second",
            Request::LoseDevice {
                device: Some("openlab:virtual-2".into()),
            },
        ),
        (
            "restore_device_second",
            Request::RestoreDevice {
                device: Some("openlab:virtual-2".into()),
            },
        ),
        ("preferences", Request::Preferences),
        (
            "set_preferences",
            Request::SetPreferences {
                autosave_interval: Some(5),
                log_level: Some(2),
                duplicate_osc_ms: Some(0),
            },
        ),
        ("osc_state", Request::OscState),
        ("set_stand_back", Request::SetStandBack { on: true }),
        (
            "drop_out",
            Request::DropOut {
                device: None,
                count: 3,
            },
        ),
        (
            "input_ltc_steady",
            Request::InputLtc {
                name: "USB Interface".into(),
                channel: 2,
                code: None,
            },
        ),
        (
            "join_show_again",
            Request::JoinShow {
                address: "booth.local:53101".into(),
                code: None,
                workspace: Some(workspace_id(7)),
                found: None,
            },
        ),
        (
            "join_show_found",
            Request::JoinShow {
                address: "192.0.2.10".into(),
                code: None,
                workspace: None,
                found: Some(ShowTag::from_bytes([7; ShowTag::BYTES])),
            },
        ),
        (
            "open_standby",
            Request::Open {
                path: "/Users/sam/Shows/Hamlet.openlab".into(),
                recovery: None,
                standby: Some(Box::new(standby())),
            },
        ),
        (
            "open_recovery_standby",
            Request::OpenRecovery {
                workspace_id: workspace_id(7),
                path_hash: None,
                modified_ms: None,
                standby: Some(Box::new(standby())),
            },
        ),
        ("find_shows_again", Request::FindShows { again: true }),
    ]
}

/// `(file name without extension, message)`, grouped by direction. The first fixture of a
/// type is named after the type.
fn fixtures() -> Vec<(String, Sample)> {
    let mut out: Vec<(String, Sample)> = Vec::new();
    let mut add = |name: &str, sample: Sample| {
        let dir = match sample {
            Sample::Client(_) | Sample::Timed(..) => "client",
            Sample::Server(_) => "server",
        };
        out.push((format!("{dir}/{name}"), sample));
    };

    add(
        "hello",
        client(ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: "3f9a1c0e5b7d42a8".into(),
            client_name: "openLab for macOS 0.0.1".into(),
            workspace: Some(DocId(3)),
            pid: Some(4242),
        }),
    );
    add(
        "hello_app",
        client(ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: "3f9a1c0e5b7d42a8".into(),
            client_name: "openLab for macOS 0.0.1".into(),
            workspace: None,
            pid: Some(4242),
        }),
    );
    add(
        "hello_version_mismatch",
        client(ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION + 1,
            token: "3f9a1c0e5b7d42a8".into(),
            client_name: "openLab for macOS from the future".into(),
            workspace: None,
            pid: None,
        }),
    );
    add(
        "command",
        client(ClientMessage::Command {
            id: rid(1),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::Name {
                    value: "Storm".into(),
                },
            }),
            coalesce: None,
        }),
    );
    // Styled notes: the words and their styled parts together.
    add(
        "command_styled_notes",
        client(ClientMessage::Command {
            id: rid(1),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::Notes {
                    value: "Watch the door".into(),
                    runs: vec![TextRun {
                        start: 6,
                        length: 3,
                        font: Some("Menlo-Regular".into()),
                        font_size: Some(18.0),
                        bold: true,
                        italic: true,
                        underline: true,
                        colour: Some("#ff0000".into()),
                        background: Some("#202020".into()),
                    }],
                },
            }),
            coalesce: None,
        }),
    );
    // Renumber with a prefix and a suffix: cues read "A10b", "A11b".
    add(
        "command_renumber",
        client(ClientMessage::Command {
            id: rid(4),
            command: Box::new(Command::Renumber {
                ids: vec![cue_id(10), cue_id(11)],
                start: 10.0,
                increment: 1.0,
                prefix: "A".into(),
                suffix: "b".into(),
            }),
            coalesce: None,
        }),
    );
    // A cart's cue to an empty tile, and two cart cues swapping tiles.
    add(
        "command_move_cart_cue",
        client(ClientMessage::Command {
            id: rid(1),
            command: Box::new(Command::MoveCartCue {
                id: cue_id(10),
                to: CartPosition { row: 2, column: 3 },
            }),
            coalesce: None,
        }),
    );
    add(
        "command_swap_cart_cues",
        client(ClientMessage::Command {
            id: rid(1),
            command: Box::new(Command::SwapCartCues {
                a: cue_id(10),
                b: cue_id(11),
            }),
            coalesce: None,
        }),
    );
    add(
        "command_coalesce",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetWorkspaceSetting {
                setting: WorkspaceSetting::PanicDuration { value: 60.0 },
            }),
            coalesce: Some("panic:1".into()),
        }),
    );
    add(
        "command_add_cue",
        client(ClientMessage::Command {
            id: rid(2),
            command: Box::new(Command::Transaction {
                commands: vec![
                    Command::AddCue {
                        at: Position {
                            list: list(),
                            parent: None,
                            index: 0,
                        },
                        cue: sample_cue(),
                        auto_number: true,
                    },
                    Command::RemoveCue { id: cue_id(11) },
                ],
            }),
            coalesce: None,
        }),
    );
    // A new Audio cue exactly as the app's Finder drop sends it (`NewCueKind.audio.cueJSON`, the
    // Swift test compares): no number, the file, one cue output per patch output and file
    // channel n on cue output n at 0 dB. The engine's real-audio tests play this message.
    let mut dropped = cue(13, audio());
    // The app's new cues store the hotkey switch off (an unticked box beside an empty field).
    dropped.triggers.hotkey_enabled = false;
    if let CueKind::Audio { media, levels, .. } = &mut dropped.kind {
        *media = Some(MediaRef::new("/Volumes/Show/thunder.wav"));
        levels.crosspoints = (0..2)
            .map(|n| Crosspoint {
                input: n,
                output: n,
                db: 0.0,
                mute: false,
            })
            .collect();
    }
    add(
        "command_add_new_audio_cue",
        client(ClientMessage::Command {
            id: rid(4),
            command: Box::new(Command::AddCue {
                at: Position {
                    list: list(),
                    parent: None,
                    index: 0,
                },
                cue: dropped,
                auto_number: true,
            }),
            coalesce: None,
        }),
    );
    // A new Network cue in a workspace with no network patch, exactly as the app's Cues menu
    // sends it (`CueEditor.add(.network)`, the Swift test compares): the default patch and the
    // cue, one transaction, one undo step. The cue has no address, so it shows broken until one
    // is typed. The engine tests play this message.
    let mut network = cue(
        14,
        CueKind::Network {
            destination: net_id(5),
            address: String::new(),
            args: vec![],
            send: Default::default(),
        },
    );
    network.number = None;
    network.triggers.hotkey_enabled = false;
    add(
        "command_add_new_network_cue",
        client(ClientMessage::Command {
            id: rid(5),
            command: Box::new(Command::Transaction {
                commands: vec![
                    Command::AddNetworkPatch {
                        index: 0,
                        patch: NetworkPatch {
                            id: net_id(5),
                            name: "Network 1".into(),
                            host: "127.0.0.1".into(),
                            port: 53000,
                            protocol: NetworkProtocol::Udp,
                            interface: None,
                            message: Default::default(),
                        },
                    },
                    Command::AddCue {
                        at: Position {
                            list: list(),
                            parent: None,
                            index: 0,
                        },
                        cue: network,
                        auto_number: true,
                    },
                ],
            }),
            coalesce: None,
        }),
    );
    // A new Video cue on the workspace's first stage, with a still image's duration typed; its
    // stage set to another and to "none"; a still's duration alone (null: until stopped).
    let mut video = cue(
        15,
        CueKind::Video {
            picture: Default::default(),
            media: Some(MediaRef::new("/Volumes/Show/Backdrop.mov")),
            stage: Some(openlab_core::StageId(uuid::Uuid::from_u128(1))),
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        },
    );
    video.triggers.hotkey_enabled = false;
    video.number = None;
    add(
        "command_add_new_video_cue",
        client(ClientMessage::Command {
            id: rid(4),
            command: Box::new(Command::AddCue {
                at: Position {
                    list: list(),
                    parent: None,
                    index: 0,
                },
                cue: video,
                auto_number: true,
            }),
            coalesce: None,
        }),
    );
    for (name, value) in [
        (
            "stage",
            Some(openlab_core::StageId(uuid::Uuid::from_u128(2))),
        ),
        ("stage_none", None),
    ] {
        add(
            &format!("command_set_cue_{name}"),
            client(ClientMessage::Command {
                id: rid(3),
                command: Box::new(Command::SetCueProperty {
                    id: cue_id(15),
                    property: CueProperty::Stage { value },
                }),
                coalesce: None,
            }),
        );
    }
    let mut still = serde_json::Map::new();
    still.insert("duration".into(), serde_json::json!(5.0));
    add(
        "command_set_video_still_duration",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(15),
                property: CueProperty::KindFields { value: still },
            }),
            coalesce: None,
        }),
    );
    // A Devamp cue's settings, `devamp_mode` included, travel as its kind.
    add(
        "command_set_devamp_kind",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(12),
                property: CueProperty::Kind {
                    value: CueKind::Devamp {
                        target: Some(cue_id(10)),
                        start_next_cue: true,
                        stop_target_when_slice_ends: false,
                        devamp_mode: DevampMode::LoopingCue,
                    },
                },
            }),
            coalesce: None,
        }),
    );
    // An Audio cue's timing as the Timing & Loops tab sends it (AUD-10, AUD-12): trims, slice
    // markers with their play counts, the last slice's count, and the integrated fade-in and
    // fade-out on one curve. The Swift test builds these fields through the tab; the engine's
    // real-audio tests play this message.
    let mut timed = audio();
    if let CueKind::Audio {
        start_time,
        end_time,
        fade_in,
        fade_out,
        slices,
        last_slice_play_count,
        ..
    } = &mut timed
    {
        *start_time = 0.25;
        *end_time = Some(1.75);
        *fade_in = FadeSpec {
            duration: 0.1,
            curve: FadeCurve::SCurve,
        };
        *fade_out = FadeSpec {
            duration: 0.2,
            curve: FadeCurve::SCurve,
        };
        *slices = vec![
            SliceMarker {
                time: 0.5,
                play_count: 3.into(),
            },
            SliceMarker {
                time: 1.0,
                play_count: 1.into(),
            },
        ];
        *last_slice_play_count = 2.into();
    }
    // The three ways a slice plays, as they are written: a count, 0 for "until devamped" and
    // "skip" for a slice that is not played.
    let mut counted = timed.clone();
    if let CueKind::Audio { slices, .. } = &mut counted {
        *slices = vec![
            SliceMarker {
                time: 0.5,
                play_count: PlayCount::Skip,
            },
            SliceMarker {
                time: 1.0,
                play_count: PlayCount::Endless,
            },
        ];
    }
    add(
        "command_set_slice_play_counts",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::Kind { value: counted },
            }),
            coalesce: None,
        }),
    );
    add(
        "command_set_audio_timing",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::Kind { value: timed },
            }),
            coalesce: None,
        }),
    );
    // What a Network cue sends on a text or hex patch, typed in its box.
    add(
        "command_set_network_cue_text",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::KindFields {
                    value: serde_json::json!({ "text": "02 41 4F 0D" })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                },
            }),
            coalesce: None,
        }),
    );
    // Only the named kind fields are written (here an Audio cue's last slice play count and
    // preload), so another client's edit to the rest of the kind is kept.
    add(
        "command_set_kind_fields",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::KindFields {
                    value: serde_json::json!({ "last_slice_play_count": 2, "preload": true })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                },
            }),
            coalesce: Some("levels:10:1:1".into()),
        }),
    );
    // A Fade cue's curve, as a drag of one of its points sends it: every step of one drag
    // shares a coalesce key, so the drag is one undo step.
    add(
        "command_set_fade_curve",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(11),
                property: CueProperty::KindFields {
                    value: serde_json::json!({ "curve": FadeCueCurve {
                        audio_domain: AudioDomain::Decibel,
                        rising: CurveShape {
                            kind: CurveType::Custom,
                            parameter: 1.0,
                            points: vec![CurvePoint { t: 0.5, v: 0.75 }],
                        },
                        falling: CurveShape::default(),
                    } })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                },
            }),
            coalesce: Some("curve:11:4".into()),
        }),
    );
    // An Audio cue's built-in fade shape, as a drag of a point on the waveform's fade line sends
    // it: every step of one drag shares a coalesce key, so the drag is one undo step.
    add(
        "command_set_built_in_fade_shape",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(10),
                property: CueProperty::KindFields {
                    value: serde_json::json!({ "fade_shape": BuiltInFadeShape {
                        rising: CurveShape {
                            kind: CurveType::Linear,
                            parameter: 1.0,
                            points: vec![CurvePoint { t: 0.4, v: 0.8 }],
                        },
                        falling: CurveShape {
                            kind: CurveType::Linear,
                            parameter: 1.0,
                            points: vec![],
                        },
                        lock: true,
                    } })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                },
            }),
            coalesce: Some("fade_shape:10:2".into()),
        }),
    );
    // An Audio or Video cue's playback rate and pitch switch, and a Fade cue's "fade rate to".
    for (name, cue, fields) in [
        (
            "command_set_playback_rate",
            10,
            serde_json::json!({ "rate": 1.5, "preserve_pitch": true }),
        ),
        (
            "command_set_fade_rate",
            11,
            serde_json::json!({ "rate": { "on": true, "to": 2.0 } }),
        ),
    ] {
        add(
            name,
            client(ClientMessage::Command {
                id: rid(3),
                command: Box::new(Command::SetCueProperty {
                    id: cue_id(cue),
                    property: CueProperty::KindFields {
                        value: fields.as_object().cloned().unwrap_or_default(),
                    },
                }),
                coalesce: None,
            }),
        );
    }
    // An Audio cue's file alone, and a raw clipboard to paste.
    add(
        "command_set_cue_media",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(12),
                property: CueProperty::Media {
                    value: Some(MediaRef::new("/Volumes/Show/thunder.wav")),
                },
            }),
            coalesce: None,
        }),
    );
    // A Wait or Fade cue's duration, a Load cue's time, and the Basics and Triggers fields, alone.
    for (name, property) in [
        ("duration", CueProperty::Duration { value: 12.5 }),
        ("load_to_time", CueProperty::LoadToTime { value: 90.25 }),
        (
            "second_color",
            CueProperty::SecondColor {
                value: CueColor::LightBlue,
            },
        ),
        ("auto_load", CueProperty::AutoLoad { value: true }),
        (
            "skip_if_disarmed",
            CueProperty::SkipIfDisarmed { value: true },
        ),
        (
            "duck_others",
            CueProperty::DuckOthers {
                value: DuckOthers {
                    enabled: true,
                    db: -18.0,
                    duration: 1.5,
                },
            },
        ),
        (
            "fade_and_stop_others",
            CueProperty::FadeAndStopOthers {
                value: FadeAndStopOthers {
                    enabled: true,
                    scope: OthersScope::List,
                    duration: 2.0,
                },
            },
        ),
        (
            "triggers",
            CueProperty::Triggers {
                value: Triggers {
                    midi: Default::default(),
                    hotkey: Some(Hotkey {
                        key: "j".into(),
                        modifiers: Modifiers::default(),
                    }),
                    hotkey_enabled: false,
                    wall_clock: WallClockTrigger {
                        enabled: true,
                        hours: 19,
                        minutes: 25,
                        seconds: 0,
                        days: Weekdays::EVERY_DAY.with(Weekday::Sunday, false),
                        twelve_hour: true,
                    },
                    timecode: Default::default(),
                },
            },
        ),
    ] {
        add(
            &format!("command_set_cue_{name}"),
            client(ClientMessage::Command {
                id: rid(3),
                command: Box::new(Command::SetCueProperty {
                    id: cue_id(12),
                    property,
                }),
                coalesce: None,
            }),
        );
    }
    add(
        "command_paste_clipboard",
        client(ClientMessage::Command {
            id: rid(5),
            command: Box::new(Command::PasteClipboard {
                at: Position {
                    list: list(),
                    parent: Some(cue_id(10)),
                    index: 2,
                },
                cues: vec![sample_cue()],
                source_dir: None,
            }),
            coalesce: None,
        }),
    );
    add(
        "command_paste_clipboard_from_folder",
        client(ClientMessage::Command {
            id: rid(5),
            command: Box::new(Command::PasteClipboard {
                at: Position {
                    list: list(),
                    parent: Some(cue_id(10)),
                    index: 2,
                },
                cues: vec![sample_cue()],
                source_dir: Some("/Volumes/Show A".to_owned()),
            }),
            coalesce: None,
        }),
    );
    // A Network cue's destination, address and arguments.
    for property in [
        CueProperty::Destination { value: net_id(4) },
        CueProperty::Address {
            value: "/cue/1/start".into(),
        },
        CueProperty::Args {
            value: vec![
                OscArg::Int { value: 3 },
                OscArg::Float { value: 0.5 },
                OscArg::String { value: "go".into() },
                OscArg::Bool { value: true },
            ],
        },
    ] {
        add(
            &format!("command_set_network_cue_{}", tag(&property)),
            client(ClientMessage::Command {
                id: rid(3),
                command: Box::new(Command::SetCueProperty {
                    id: cue_id(12),
                    property,
                }),
                coalesce: None,
            }),
        );
    }
    // A Group's mode, every variant (the Mac app's encoding is checked against these).
    for mode in [
        GroupMode::Timeline,
        GroupMode::StartFirstAndEnter,
        GroupMode::StartFirstAndGoToNext,
        GroupMode::Playlist {
            loop_: true,
            shuffle: false,
        },
        GroupMode::StartRandom,
    ] {
        add(
            &format!("command_set_group_mode_{}", tag(&mode)),
            client(ClientMessage::Command {
                id: rid(3),
                command: Box::new(Command::SetCueProperty {
                    id: cue_id(12),
                    property: CueProperty::GroupMode { value: mode },
                }),
                coalesce: None,
            }),
        );
    }
    // A playlist's crossfade, every part of it away from its default.
    add(
        "command_set_crossfade",
        client(ClientMessage::Command {
            id: rid(3),
            command: Box::new(Command::SetCueProperty {
                id: cue_id(12),
                property: CueProperty::Crossfade {
                    value: sample_crossfade(),
                },
            }),
            coalesce: Some("crossfade".into()),
        }),
    );
    // A cue's effects: the whole list, and one edit of every kind.
    let effect_properties = std::iter::once((
        "effects".to_owned(),
        CueProperty::Effects {
            list: Medium::Sound,
            value: sample_effects(),
        },
    ))
    .chain(
        [
            EffectEdit::Add {
                index: 1,
                effect: Effect::new(effect_id(3), EffectKind::Reverb),
            },
            EffectEdit::Remove { id: effect_id(1) },
            EffectEdit::Move {
                id: effect_id(1),
                index: 1,
            },
            EffectEdit::SetOn {
                id: effect_id(1),
                value: false,
            },
            EffectEdit::SetParam {
                id: effect_id(1),
                param: "band_1.freq".into(),
                value: ParamValue::Number(440.0),
            },
        ]
        .map(|edit| {
            (
                format!("edit_effects_{}", tag(&edit)),
                CueProperty::EditEffects {
                    list: Medium::Sound,
                    edit,
                },
            )
        }),
    );
    // A picture's effects and blend mode (VID-10), and a Fade's tick of one of its numbers.
    let picture_properties = [
        (
            "blend_mode".to_owned(),
            CueProperty::BlendMode {
                value: BlendMode::Multiply,
            },
        ),
        (
            "effects_picture".to_owned(),
            CueProperty::Effects {
                list: Medium::Picture,
                value: vec![Effect::new(effect_id(1), EffectKind::Tint)].into(),
            },
        ),
        (
            "edit_effects_set_fade".to_owned(),
            CueProperty::EditEffects {
                list: Medium::Picture,
                edit: EffectEdit::SetFade {
                    id: effect_id(1),
                    param: "brightness".into(),
                    value: true,
                },
            },
        ),
    ];
    for (name, property) in effect_properties.chain(picture_properties) {
        add(
            &format!("command_set_cue_{name}"),
            client(ClientMessage::Command {
                id: rid(3),
                command: Box::new(Command::SetCueProperty {
                    id: cue_id(10),
                    property,
                }),
                coalesce: None,
            }),
        );
    }
    for (name, command) in model_commands() {
        add(
            &format!("command_{name}"),
            client(ClientMessage::Command {
                id: rid(4),
                command: Box::new(command),
                coalesce: None,
            }),
        );
    }
    for (i, (name, action)) in all_actions().into_iter().enumerate() {
        let file = if i == 0 {
            "transport".to_owned()
        } else {
            format!("transport_{name}")
        };
        add(&file, client(transport(10 + i as u64, action)));
    }
    add("undo", client(ClientMessage::Undo { id: rid(3) }));
    add("redo", client(ClientMessage::Redo { id: rid(4) }));
    for (i, (name, req)) in all_requests().into_iter().enumerate() {
        let file = if i == 0 {
            "request".to_owned()
        } else {
            format!("request_{name}")
        };
        add(&file, client(request(40 + i as u64, req)));
    }
    for (i, (name, req)) in request_variants().into_iter().enumerate() {
        add(
            &format!("request_{name}"),
            client(request(60 + i as u64, req)),
        );
    }
    add(
        "close",
        client(ClientMessage::Close {
            id: rid(70),
            doc: None,
            discard_changes: false,
        }),
    );
    add(
        "close_doc",
        client(ClientMessage::Close {
            id: rid(71),
            doc: Some(DocId(3)),
            discard_changes: true,
        }),
    );
    add("panic", client(ClientMessage::Panic { id: rid(72) }));
    add(
        "hotkey",
        client(ClientMessage::Hotkey {
            id: rid(73),
            key: "space".into(),
            modifiers: Modifiers::default(),
            phase: HotkeyPhase::Down,
        }),
    );
    add(
        "hotkey_up",
        client(ClientMessage::Hotkey {
            id: rid(74),
            key: "f5".into(),
            modifiers: Modifiers {
                shift: true,
                control: false,
                alt: false,
                command: true,
            },
            phase: HotkeyPhase::Up,
        }),
    );
    let timing = Timing {
        sent_ms: 86_400_000,
        until_ms: 86_410_000,
    };
    add(
        "transport_go_timed",
        Sample::Timed(
            ClientMessage::Transport {
                id: rid(75),
                action: TransportAction::Go {
                    list: list_id(1),
                    audition: false,
                },
            },
            timing,
        ),
    );
    add(
        "hotkey_timed",
        Sample::Timed(
            ClientMessage::Hotkey {
                id: rid(76),
                key: "f5".into(),
                modifiers: Modifiers::default(),
                phase: HotkeyPhase::Down,
            },
            timing,
        ),
    );
    add("goodbye", client(ClientMessage::Goodbye { shutdown: true }));

    add(
        "welcome",
        server(ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            doc: Some(DocId(3)),
            snapshot: Some(Box::new(snapshot())),
            workspaces: None,
            effects: Some(Box::default()),
        }),
    );
    add(
        "welcome_app",
        server(ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            doc: None,
            snapshot: None,
            workspaces: Some(workspace_list()),
            effects: None,
        }),
    );
    add(
        "workspaces",
        server(ServerMessage::Workspaces {
            workspaces: workspace_list(),
        }),
    );
    add("closed", server(ServerMessage::Closed { doc: DocId(3) }));
    add(
        "media_copy_progress",
        server(ServerMessage::MediaCopyProgress {
            cues: vec![
                CueId(uuid::Uuid::from_u128(1)),
                CueId(uuid::Uuid::from_u128(2)),
            ],
            files_done: 1,
            files_total: 2,
            bytes_done: 1_048_576,
            bytes_total: 3_145_728,
            on_demand: true,
        }),
    );
    add(
        "media_copied",
        server(ServerMessage::MediaCopied {
            report: Box::new(openlab_core::protocol::MediaCopyReport {
                on_demand: true,
                copied: 3,
                reused: 1,
                in_folder: 2,
                failed: vec![openlab_core::protocol::MediaCopyFailure {
                    cue: CueId(uuid::Uuid::from_u128(4)),
                    file: "/Volumes/Library/Thunder.wav".into(),
                    reason: openlab_core::protocol::MediaCopyReason::Missing,
                    message: "could not read the file: No such file or directory".into(),
                }],
                failed_count: 1,
                cancelled: false,
            }),
        }),
    );
    add(
        "video_outputs",
        server(ServerMessage::VideoOutputs {
            displays: vec![openlab_core::stage_link::Display {
                id: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
                name: "Projector".into(),
                width: 1920,
                height: 1080,
                fps: 120,
                main: true,
            }],
            video: Some(true),
            routes: vec![
                RouteEntry {
                    route: RouteId(uuid::Uuid::from_u128(0x90)),
                    guides: true,
                    guide_colour: Some(openlab_core::GuideColour([0, 200, 255])),
                    mapping: None,
                    state: Some(openlab_core::stage_link::RouteState::DisplayMissing {
                        display: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
                    }),
                },
                RouteEntry {
                    route: RouteId(uuid::Uuid::from_u128(0x91)),
                    guides: true,
                    guide_colour: Some(openlab_core::GuideColour([0, 200, 0])),
                    mapping: None,
                    state: Some(openlab_core::stage_link::RouteState::GuidesOnly {
                        display: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
                    }),
                },
            ],
            stages: vec![
                StageEntry {
                    stage: StageId(uuid::Uuid::from_u128(0x80)),
                    panicked: false,
                    monitor: true,
                    audition_window: true,
                    grids: vec![
                        openlab_core::RegionId(uuid::Uuid::from_u128(0xa0)),
                        openlab_core::RegionId(uuid::Uuid::from_u128(0xa1)),
                    ],
                    grid_shade: openlab_core::stage_link::GridShade::Light,
                    grid_blends_off: true,
                    mask_problem: Some("the file is missing".into()),
                    mask_missing: true,
                },
                StageEntry {
                    stage: StageId(uuid::Uuid::from_u128(0x81)),
                    panicked: true,
                    monitor: false,
                    audition_window: false,
                    grids: vec![],
                    grid_shade: openlab_core::stage_link::GridShade::Dark,
                    grid_blends_off: false,
                    mask_problem: None,
                    mask_missing: false,
                },
            ],
        }),
    );
    add(
        "result_ok_opened",
        server(ServerMessage::Result {
            id: rid(41),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Opened { doc: DocId(4) }),
            }),
        }),
    );
    add(
        "snapshot",
        server(ServerMessage::Snapshot {
            snapshot: Box::new(snapshot()),
        }),
    );
    add(
        "model_changed",
        server(ServerMessage::ModelChanged {
            revision: 8,
            upserts: vec![
                Upsert::Cue {
                    list: list(),
                    parent: None,
                    index: 0,
                    cue: Box::new(sample_cue()),
                },
                // Styled notes and a Text cue with a styled part.
                Upsert::Cue {
                    list: list(),
                    parent: None,
                    index: 1,
                    cue: Box::new(Cue {
                        notes: "Slow fade".into(),
                        notes_runs: vec![TextRun {
                            start: 0,
                            length: 4,
                            underline: true,
                            ..TextRun::default()
                        }],
                        ..cue(
                            12,
                            CueKind::Text {
                                picture: Default::default(),
                                stage: None,
                                geometry: Default::default(),
                                style: Box::new(TextStyle {
                                    runs: vec![TextRun {
                                        start: 1,
                                        length: 2,
                                        font_size: Some(96.0),
                                        colour: Some("#00ff00".into()),
                                        ..TextRun::default()
                                    }],
                                    ..TextStyle::default()
                                }),
                            },
                        )
                    }),
                },
                Upsert::CueList {
                    id: list(),
                    name: "Main".into(),
                    number: Some("A".into()),
                    index: 0,
                    timecode: Default::default(),
                    cart: None,
                    settings: Default::default(),
                },
                Upsert::CueList {
                    id: list_id(2),
                    name: "Cue Cart".into(),
                    number: None,
                    index: 1,
                    timecode: Default::default(),
                    cart: Some(CartGrid {
                        rows: 4,
                        columns: 6,
                    }),
                    settings: Box::new(sample_list_settings()),
                },
                Upsert::Patch {
                    index: 0,
                    patch: patch(1, 2),
                },
                Upsert::NetworkPatch {
                    index: 0,
                    patch: workspace(vec![]).network_patches[0].clone(),
                },
                Upsert::Stage {
                    index: 0,
                    stage: sample_stage(),
                },
                Upsert::Route {
                    index: 0,
                    route: sample_route(),
                },
                Upsert::Settings {
                    name: "Hamlet".into(),
                    settings: Box::new(workspace(vec![]).settings),
                },
            ],
            deletes: vec![
                Delete::Cue { id: cue_id(11) },
                Delete::CueList { id: list_id(2) },
                Delete::Patch { id: patch_id(2) },
                Delete::NetworkPatch { id: net_id(2) },
                Delete::Stage {
                    id: StageId(uuid::Uuid::from_u128(0x81)),
                },
                Delete::Route {
                    id: RouteId(uuid::Uuid::from_u128(0x91)),
                },
            ],
        }),
    );
    add(
        "document",
        server(ServerMessage::Document {
            document: DocumentState {
                midi_capture: None,
                path: None,
                dirty: false,
                can_undo: false,
                can_redo: false,
                undo_name: None,
                redo_name: None,
                show_mode: false,
                live_fade_preview: false,
                osc_capture: None,
                always_audition: false,
                network_held_back: Vec::new(),
            },
        }),
    );
    add(
        "document_live_fade_preview",
        server(ServerMessage::Document {
            document: DocumentState {
                midi_capture: None,
                path: None,
                dirty: false,
                can_undo: false,
                can_redo: false,
                undo_name: None,
                redo_name: None,
                show_mode: false,
                live_fade_preview: true,
                osc_capture: None,
                always_audition: false,
                network_held_back: Vec::new(),
            },
        }),
    );
    add(
        "document_always_audition",
        server(ServerMessage::Document {
            document: DocumentState {
                show_mode: true,
                always_audition: true,
                ..DocumentState::default()
            },
        }),
    );
    add(
        "document_network_held_back",
        server(ServerMessage::Document {
            document: DocumentState {
                network_held_back: vec![NetworkPatchId(uuid::Uuid::from_u128(30))],
                ..DocumentState::default()
            },
        }),
    );
    add(
        "document_osc_capture",
        server(ServerMessage::Document {
            document: DocumentState {
                midi_capture: None,
                path: None,
                dirty: false,
                can_undo: false,
                can_redo: false,
                undo_name: None,
                redo_name: None,
                show_mode: false,
                live_fade_preview: false,
                osc_capture: Some(3),
                always_audition: false,
                network_held_back: Vec::new(),
            },
        }),
    );
    add(
        "osc_captured",
        server(ServerMessage::OscCaptured {
            address: "/btn/7".into(),
        }),
    );
    add(
        "collaboration",
        server(ServerMessage::Collaboration {
            state: Box::new(collaboration_sample()),
        }),
    );
    add(
        "selections",
        server(ServerMessage::Selections {
            people: vec![
                PersonSelection {
                    person: 0,
                    name: None,
                    colour: 0,
                    cues: vec![cue_id(2)],
                },
                PersonSelection {
                    person: 3,
                    name: Some("Front of house".into()),
                    colour: 1,
                    cues: vec![cue_id(1), cue_id(2)],
                },
            ],
        }),
    );
    add(
        "join_waiting",
        server(ServerMessage::JoinWaiting {
            join: rid(7),
            host: "Booth".into(),
        }),
    );
    add(
        "result_collaboration",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Collaboration(Box::new(CollaborationState {
                    error: Some("port 53100 is in use".into()),
                    sharing: true,
                    ..Default::default()
                }))),
            }),
        }),
    );
    for (name, link) in [
        ("remote_show", RemoteLink::Connected),
        ("remote_show_lowered", RemoteLink::Connected),
        ("remote_show_retrying", RemoteLink::Retrying),
        (
            "remote_show_show_closed",
            RemoteLink::Ended {
                reason: RemoteEnd::ShowClosed,
            },
        ),
        (
            "remote_show_access_ended",
            RemoteLink::Ended {
                reason: RemoteEnd::AccessEnded,
            },
        ),
        (
            "remote_show_forgotten",
            RemoteLink::Ended {
                reason: RemoteEnd::Forgotten,
            },
        ),
        (
            "remote_show_unreachable",
            RemoteLink::Ended {
                reason: RemoteEnd::Unreachable,
            },
        ),
        (
            "remote_show_host_changed",
            RemoteLink::Ended {
                reason: RemoteEnd::HostChanged,
            },
        ),
        (
            "remote_show_other_version",
            RemoteLink::Ended {
                reason: RemoteEnd::OtherVersion,
            },
        ),
        (
            "remote_show_refused",
            RemoteLink::Ended {
                reason: RemoteEnd::Refused,
            },
        ),
        (
            "remote_show_replaced",
            RemoteLink::Ended {
                reason: RemoteEnd::Replaced,
            },
        ),
    ] {
        add(
            name,
            server(ServerMessage::RemoteShow {
                state: Box::new(RemoteShowState {
                    host: "Booth".into(),
                    key: CollabKey::from_hash([0xf0; 32]),
                    address: "192.0.2.10".into(),
                    rights: NEW_GUEST_RIGHTS,
                    given: (name == "remote_show").then_some(CollabRights::ALL),
                    allowed: (name == "remote_show_lowered").then_some(CollabRights::ALL),
                    link,
                }),
            }),
        );
    }
    add(
        "result_shared_shows",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::SharedShows {
                    shows: vec![SharedShow {
                        workspace_id: workspace_id(7),
                        name: "Hamlet".into(),
                    }],
                }),
            }),
        }),
    );
    add(
        "result_show_files",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::ShowFiles(Box::new(ShowFiles {
                    files: vec!["rain.wav".into(), "act 2/thunder.aif".into()],
                    cut: true,
                }))),
            }),
        }),
    );
    for (name, pixels) in [
        ("result_cue_still", "/wAA/wAAgIA="),
        ("result_cue_still_same", ""),
    ] {
        add(
            name,
            server(ServerMessage::Result {
                id: rid(3),
                outcome: Outcome::Ok(OkBody {
                    revision: None,
                    data: Some(ResultData::CueStill(Box::new(StillPiece {
                        still: "00112233445566778899aabbccddeeff".into(),
                        width: 2,
                        height: 1,
                        from: 0,
                        pixels: pixels.into(),
                    }))),
                }),
            }),
        );
    }
    add(
        "result_hosts",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Hosts {
                    hosts: vec![CollabHost {
                        key: collab_key(2),
                        name: "Booth".into(),
                        address: "192.0.2.10".into(),
                    }],
                }),
            }),
        }),
    );
    add(
        "result_found_shows",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::FoundShows {
                    shows: vec![FoundShow {
                        tag: ShowTag::from_bytes([7; ShowTag::BYTES]),
                        name: "Hamlet".into(),
                        computer: "Booth".into(),
                        address: "192.0.2.10".into(),
                        known: true,
                        other_version: false,
                    }],
                    state: FindState::Looking,
                }),
            }),
        }),
    );
    add(
        "result_outcome_unknown",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Error(ErrorBody::new(
                ErrorCode::OutcomeUnknown,
                "the link to the show computer dropped before it answered",
            )),
        }),
    );
    add(
        "result_other_version",
        server(ServerMessage::Result {
            id: rid(3),
            outcome: Outcome::Error(ErrorBody {
                version: Some("0.2.0".into()),
                ..ErrorBody::new(
                    ErrorCode::OtherVersion,
                    "the show computer has openLab 0.2.0, this one 0.1.0",
                )
            }),
        }),
    );
    add(
        "midi_captured",
        server(ServerMessage::MidiCaptured {
            message: openlab_core::VoiceMessage {
                command: openlab_core::MidiCommand::NoteOn,
                channel: 1,
                data1: 60,
                data2: 127,
            },
        }),
    );
    add(
        "midi_devices",
        server(ServerMessage::MidiDevices {
            inputs: vec!["Keys".into()],
            outputs: vec!["Desk".into(), "IAC Driver Bus 1".into()],
        }),
    );
    add(
        "input_devices",
        server(ServerMessage::InputDevices {
            devices: vec![
                openlab_core::InputDeviceEntry {
                    name: "MacBook Pro Microphone".into(),
                    channels: 1,
                    is_default: true,
                },
                openlab_core::InputDeviceEntry {
                    name: "USB Interface".into(),
                    channels: 8,
                    is_default: false,
                },
            ],
            access: openlab_core::MicrophoneAccess::Undetermined,
        }),
    );
    add(
        "result_input_devices",
        server(ServerMessage::Result {
            id: rid(49),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::InputDevices {
                    devices: Vec::new(),
                    access: openlab_core::MicrophoneAccess::Denied,
                }),
            }),
        }),
    );
    add(
        "result_midi_devices",
        server(ServerMessage::Result {
            id: rid(48),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::MidiDevices {
                    inputs: vec!["Keys".into()],
                    outputs: Vec::new(),
                }),
            }),
        }),
    );
    add(
        "document_show_mode",
        server(ServerMessage::Document {
            document: DocumentState {
                midi_capture: None,
                path: Some("/Users/sam/Shows/Hamlet.openlab".into()),
                dirty: false,
                can_undo: true,
                can_redo: true,
                undo_name: Some(StepName::RenameRoute),
                redo_name: Some(StepName::AddRegion),
                show_mode: true,
                live_fade_preview: false,
                osc_capture: None,
                always_audition: false,
                network_held_back: Vec::new(),
            },
        }),
    );
    add(
        "runtime_state_tailing",
        server(ServerMessage::Runtime {
            seq: 43,
            changes: vec![RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: cue_id(10),
                state: WireCueState::Idle,
                reason: None,
                tailing: true,
            }],
        }),
    );
    add(
        "runtime_state_crossfading_out",
        server(ServerMessage::Runtime {
            seq: 43,
            changes: vec![RuntimeChange::CueState {
                cue: cue_id(10),
                state: WireCueState::Running,
                reason: None,
                tailing: false,
                crossfade: Some(WireCrossfade::Out),
            }],
        }),
    );
    add(
        "runtime",
        server(ServerMessage::Runtime {
            seq: 43,
            changes: vec![
                RuntimeChange::CueState {
                    crossfade: Default::default(),
                    cue: cue_id(10),
                    state: WireCueState::Broken,
                    reason: Some(WireBrokenReason::DeviceLost),
                    tailing: false,
                },
                RuntimeChange::CueState {
                    crossfade: Default::default(),
                    cue: cue_id(11),
                    state: WireCueState::PreWaiting,
                    reason: None,
                    tailing: false,
                },
                RuntimeChange::Problems {
                    cue: cue_id(10),
                    problems: vec![
                        WireProblem::NoTarget,
                        WireProblem::MediaMissing {
                            media: MediaRef::new("audio/storm.wav"),
                        },
                        WireProblem::DeviceUnavailable {
                            patch: patch_id(1),
                            resolution: WireResolution::ChannelsMissing {
                                device: "Scarlett 2i2".into(),
                                needed: 4,
                                available: 2,
                            },
                        },
                    ],
                },
                RuntimeChange::GroupWarning {
                    group: cue_id(12),
                    warning: true,
                },
                RuntimeChange::Playhead {
                    list: list(),
                    cue: None,
                    rev: 9,
                    active: true,
                    by: Some(Mover::You),
                },
                RuntimeChange::Playhead {
                    list: list_id(2),
                    cue: Some(cue_id(10)),
                    rev: 9,
                    active: false,
                    by: Some(Mover::Person(3)),
                },
                RuntimeChange::Preview {
                    cue: cue_id(10),
                    active: true,
                    fading: false,
                },
                RuntimeChange::Played {
                    cue: cue_id(10),
                    played: true,
                },
                RuntimeChange::PlaylistNext {
                    group: cue_id(12),
                    cue: Some(cue_id(13)),
                },
                RuntimeChange::PlaylistNext {
                    group: cue_id(12),
                    cue: None,
                },
                RuntimeChange::GoProtection { active: true },
                RuntimeChange::Warning {
                    warning: WireWarning::TriggerIgnored {
                        cue: cue_id(10),
                        state: WireCueState::Running,
                    },
                },
            ],
        }),
    );
    // A list following timecode: running at a frame with the stream's format, freewheeling,
    // waiting on a missing source, and no longer following.
    add(
        "runtime_timecode_input",
        server(ServerMessage::Runtime {
            seq: 45,
            changes: vec![
                RuntimeChange::TimecodeInput(TimecodeInputStatus {
                    list: list(),
                    state: TimecodeInputState::Running,
                    frame: Some(108_000),
                    freewheel_left: None,
                    format_seen: Some(TimecodeFormat::Fps30Nd),
                    problem: None,
                }),
                RuntimeChange::TimecodeInput(TimecodeInputStatus {
                    list: list(),
                    state: TimecodeInputState::Freewheel,
                    frame: Some(108_030),
                    freewheel_left: Some(0.125),
                    format_seen: Some(TimecodeFormat::Fps25),
                    problem: Some(TimecodeInputProblem::Unreadable),
                }),
                RuntimeChange::TimecodeInput(TimecodeInputStatus {
                    list: list(),
                    state: TimecodeInputState::Waiting,
                    frame: None,
                    freewheel_left: None,
                    format_seen: None,
                    problem: Some(TimecodeInputProblem::SourceMissing),
                }),
                RuntimeChange::TimecodeInput(TimecodeInputStatus {
                    list: list(),
                    state: TimecodeInputState::Off,
                    frame: None,
                    freewheel_left: None,
                    format_seen: None,
                    problem: Some(TimecodeInputProblem::Backwards),
                }),
            ],
        }),
    );
    // A probed cue whose last slice loops for ever (no `duration`), and a cue whose file
    // went missing (every field absent: not known).
    add(
        "runtime_media_duration",
        server(ServerMessage::Runtime {
            seq: 44,
            changes: vec![
                RuntimeChange::MediaDuration(CueMediaDuration {
                    audio_file: Some(openlab_core::protocol::AudioFileFormat {
                        codec: "flac".into(),
                        channels: 6,
                        sample_rate: 48_000,
                    }),
                    cue: cue_id(10),
                    file: Some(62.5),
                    trimmed: Some(60.25),
                    duration: None,
                    channels: Some(6),
                    picture: None,
                    audio_tracks: Vec::new(),
                    audio_track: None,
                }),
                RuntimeChange::MediaDuration(CueMediaDuration {
                    audio_file: None,
                    cue: cue_id(11),
                    file: None,
                    trimmed: None,
                    duration: None,
                    channels: None,
                    picture: None,
                    audio_tracks: Vec::new(),
                    audio_track: None,
                }),
            ],
        }),
    );
    // A group, a playlist's child that is one, a group with no length that is a child, and a cue
    // with nothing to show any more.
    add(
        "runtime_shown_times",
        server(ServerMessage::Runtime {
            seq: 47,
            changes: [
                (12, Some(14.0), None),
                (13, Some(0.0), Some(0.0)),
                (10, None, Some(7.0)),
                (11, None, None),
            ]
            .map(|(cue, length, post_wait)| {
                RuntimeChange::ShownTimes(CueShownTimes {
                    cue: cue_id(cue),
                    length,
                    post_wait,
                })
            })
            .to_vec(),
        }),
    );
    // A Video cue's lengths and format: a video's, and a still's with its typed duration.
    add(
        "runtime_media_duration_video",
        server(ServerMessage::Runtime {
            seq: 45,
            changes: vec![
                RuntimeChange::MediaDuration(CueMediaDuration {
                    audio_file: None,
                    cue: cue_id(15),
                    file: Some(12.5),
                    trimmed: None,
                    duration: Some(12.5),
                    channels: None,
                    picture: Some(openlab_core::video_probe::ProbeReport::Video {
                        codec: openlab_core::video_probe::VideoCodec::ProRes,
                        width: 1920,
                        height: 1080,
                        fps: 25.0,
                        duration: 12.5,
                    }),
                    audio_tracks: Vec::new(),
                    audio_track: None,
                }),
                RuntimeChange::MediaDuration(CueMediaDuration {
                    audio_file: None,
                    cue: cue_id(16),
                    file: None,
                    trimmed: None,
                    duration: Some(5.0),
                    channels: None,
                    picture: Some(openlab_core::video_probe::ProbeReport::Still {
                        format: openlab_core::video_probe::StillFormat::Png,
                        width: 3840,
                        height: 2160,
                    }),
                    audio_tracks: Vec::new(),
                    audio_track: None,
                }),
            ],
        }),
    );
    // A Video cue whose movie has two audio tracks, playing the second: its channels are the
    // rows of the cue's levels.
    add(
        "runtime_media_duration_video_sound",
        server(ServerMessage::Runtime {
            seq: 46,
            changes: vec![RuntimeChange::MediaDuration(CueMediaDuration {
                audio_file: None,
                cue: cue_id(15),
                file: Some(12.5),
                trimmed: Some(12.5),
                duration: Some(12.5),
                channels: Some(6),
                picture: Some(openlab_core::video_probe::ProbeReport::Video {
                    codec: openlab_core::video_probe::VideoCodec::H264,
                    width: 1920,
                    height: 1080,
                    fps: 25.0,
                    duration: 12.5,
                }),
                audio_tracks: vec![
                    openlab_core::protocol::AudioTrackFormat {
                        codec: "mp4a".into(),
                        channels: 2,
                        sample_rate: 44_100,
                    },
                    openlab_core::protocol::AudioTrackFormat {
                        codec: "lpcm".into(),
                        channels: 6,
                        sample_rate: 48_000,
                    },
                ],
                audio_track: Some(1),
            })],
        }),
    );
    add(
        "progress",
        server(ServerMessage::Progress {
            items: vec![
                ProgressItem {
                    cue: cue_id(10),
                    elapsed: 1.5,
                    remaining: Some(58.5),
                    position: Some(31.5),
                },
                ProgressItem {
                    cue: cue_id(11),
                    elapsed: 0.25,
                    remaining: None,
                    position: None,
                },
            ],
            waits: vec![],
            patches: vec![],
        }),
    );
    // Loaded to a time: a Wait cue 4 s into its action, an Audio cue 2.5 s in at its file point.
    add(
        "progress_loaded",
        server(ServerMessage::Progress {
            items: vec![
                ProgressItem {
                    cue: cue_id(10),
                    elapsed: 2.5,
                    remaining: None,
                    position: Some(32.5),
                },
                ProgressItem {
                    cue: cue_id(14),
                    elapsed: 4.0,
                    remaining: None,
                    position: None,
                },
            ],
            waits: vec![],
            patches: vec![],
        }),
    );
    // Pre-wait and post-wait countdowns; cue 12's Wait action runs beside its post-wait.
    add(
        "progress_waits",
        server(ServerMessage::Progress {
            items: vec![ProgressItem {
                cue: cue_id(12),
                elapsed: 1.0,
                remaining: Some(4.0),
                position: None,
            }],
            waits: vec![
                WaitProgress {
                    cue: cue_id(12),
                    wait: WireWait::PostWait,
                    elapsed: 1.0,
                    remaining: 2.0,
                },
                WaitProgress {
                    cue: cue_id(13),
                    wait: WireWait::PreWait,
                    elapsed: 0.5,
                    remaining: 1.5,
                },
            ],
            patches: vec![],
        }),
    );
    // A Fade cue aimed at patch 1 moves its master, an output, a crosspoint and a device output.
    add(
        "progress_patches",
        server(ServerMessage::Progress {
            items: vec![ProgressItem {
                cue: cue_id(15),
                elapsed: 1.0,
                remaining: Some(2.0),
                position: None,
            }],
            waits: vec![],
            patches: vec![PatchLiveLevels {
                patch: patch_id(1),
                levels: vec![
                    PatchLiveLevel::Master { db: -6.0 },
                    PatchLiveLevel::Output {
                        output: 1,
                        db: -3.0,
                    },
                    PatchLiveLevel::Crosspoint {
                        output: 0,
                        device_output: 1,
                        db: -120.0,
                    },
                    PatchLiveLevel::DeviceOutput {
                        device_output: 0,
                        db: 0.0,
                    },
                ],
            }],
        }),
    );
    add(
        "meters",
        server(ServerMessage::Meters {
            outputs: vec![OutputMeter {
                patch: patch_id(1),
                peaks: vec![0.5, 0.25],
                cue_outputs: vec![0.5, 0.125],
            }],
            cues: vec![CueMeter {
                cue: cue_id(10),
                peaks: vec![0.5, 0.0],
            }],
        }),
    );
    add(
        "log",
        server(ServerMessage::Log {
            level: LogLevel::Warn,
            message: "audio device \"Scarlett 2i2\" was unplugged".into(),
        }),
    );
    add(
        "log_entry",
        server(ServerMessage::LogEntry {
            seq: 41,
            entry: log_entry_sample(LogKind::Trigger),
        }),
    );
    add(
        "log_entry_document",
        server(ServerMessage::LogEntry {
            seq: 42,
            entry: log_entry_sample(LogKind::Document),
        }),
    );
    add(
        "log_entry_osc_in",
        server(ServerMessage::LogEntry {
            seq: 43,
            entry: log_entry_sample(LogKind::OscIn),
        }),
    );
    add(
        "log_entry_osc_out",
        server(ServerMessage::LogEntry {
            seq: 44,
            entry: log_entry_sample(LogKind::OscOut),
        }),
    );
    add(
        "status",
        server(ServerMessage::Status {
            status: Box::new(status_sample()),
        }),
    );
    let mut lost = status_sample();
    lost.cpu_percent = None;
    lost.engine_load = None;
    lost.disk.healthy = false;
    lost.network_output_disabled = true;
    lost.network_external_output_disabled = true;
    lost.device = DeviceStatus {
        name: None,
        state: DeviceState::Lost,
        sample_rate: 48_000,
        block_frames: None,
        channels: 2,
        latency_ms: None,
    };
    lost.outputs = [
        OutputState::Lost,
        OutputState::Up,
        OutputState::Closed,
        OutputState::Failed,
    ]
    .into_iter()
    .zip(["Scarlett 2i2", "MOTU 828", "Headphones", "USB Box"])
    .enumerate()
    .map(|(k, (state, name))| OutputStatus {
        name: name.into(),
        state,
        primary: k == 0,
        sample_rate: 48_000,
        channels: 2,
        block_frames: Some(512),
        latency_ms: None,
    })
    .collect();
    add(
        "status_device_lost",
        server(ServerMessage::Status {
            status: Box::new(lost),
        }),
    );
    add(
        "warnings",
        server(ServerMessage::Warnings {
            warnings: vec![
                WireWarning::Notice {
                    patch: None,
                    code: "file_repaired".into(),
                    message: "duplicate cue number 3 was cleared".into(),
                    cue: None,
                    device: None,
                    count: None,
                },
                WireWarning::LateStart {
                    cue: cue_id(10),
                    late_ms: 12,
                },
                WireWarning::Notice {
                    patch: Some(patch_id(1)),
                    code: "patch_routing_beyond_device".into(),
                    message: "patch \"Main\" routes to device output 5, but \"Out\" has 2 here"
                        .into(),
                    cue: None,
                    device: Some("Out".into()),
                    count: None,
                },
            ],
        }),
    );
    add(
        "result",
        server(ServerMessage::Result {
            id: rid(1),
            outcome: Outcome::Ok(OkBody {
                revision: Some(8),
                data: None,
            }),
        }),
    );
    add(
        "result_error",
        server(ServerMessage::Result {
            id: rid(2),
            outcome: Outcome::Error(ErrorBody::new(
                ErrorCode::CommandRefused,
                format!("cue {} does not exist", cue_id(99)),
            )),
        }),
    );
    add(
        "result_preferences",
        server(ServerMessage::Result {
            id: rid(48),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Preferences {
                    autosave_interval: 30,
                    log_level: 0,
                    duplicate_osc_ms: 100,
                }),
            }),
        }),
    );
    add(
        "result_osc",
        server(ServerMessage::Result {
            id: rid(47),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Osc {
                    port: 53000,
                    open: true,
                    error: Some("could not listen on 0.0.0.0:53100: it is already in use".into()),
                    text: Some(openlab_core::protocol::OscTextState {
                        port: 53600,
                        open: true,
                        error: None,
                    }),
                }),
            }),
        }),
    );
    add(
        "result_devices",
        server(ServerMessage::Result {
            id: rid(46),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Devices {
                    devices: vec![
                        DeviceEntry {
                            name: "Scarlett 2i2".into(),
                            output_channels: 2,
                            is_default: true,
                            buffer_frames: 512,
                            state: Some(OutputState::Up),
                            primary: true,
                        },
                        DeviceEntry {
                            name: "MOTU 828".into(),
                            output_channels: 28,
                            is_default: false,
                            buffer_frames: 256,
                            state: Some(OutputState::Reconfiguring),
                            primary: false,
                        },
                        DeviceEntry {
                            name: "Headphones".into(),
                            output_channels: 2,
                            is_default: false,
                            buffer_frames: 512,
                            state: None,
                            primary: false,
                        },
                    ],
                    selected: Some("Scarlett 2i2".into()),
                }),
            }),
        }),
    );
    add(
        "result_log_tail",
        server(ServerMessage::Result {
            id: rid(47),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::LogTail {
                    entries: all_log_kinds().into_iter().map(log_entry_sample).collect(),
                    dropped: 2,
                    seq: 1009,
                }),
            }),
        }),
    );
    add(
        "waveform_partial",
        server(ServerMessage::WaveformPartial {
            id: rid(52),
            cue: cue_id(10),
            duration: 62.5,
            start: 1.5,
            end: 2.0,
            buckets: 6,
            channels: vec![
                WaveformChannel {
                    min: vec![-32767, -120],
                    max: vec![32767, 4000],
                },
                WaveformChannel {
                    min: vec![-16384, -1],
                    max: vec![16384, 1],
                },
            ],
        }),
    );
    add(
        "result_waveform",
        server(ServerMessage::Result {
            id: rid(52),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Waveform(Box::new(WaveformData {
                    cue: cue_id(10),
                    duration: 62.5,
                    start: 1.5,
                    end: 2.0,
                    channels: vec![
                        WaveformChannel {
                            min: vec![-32767, -120, 0],
                            max: vec![32767, 4000, 0],
                        },
                        WaveformChannel {
                            min: vec![-16384, -1, 0],
                            max: vec![16384, 1, 0],
                        },
                    ],
                }))),
            }),
        }),
    );
    add(
        "result_patch_mappings",
        server(ServerMessage::Result {
            id: rid(60),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::PatchMappings {
                    patches: vec![
                        PatchMappingEntry {
                            patch: PatchId(uuid::Uuid::from_u128(0x70)),
                            mapping: Some(PatchMapping {
                                device: "Scarlett 2i2".into(),
                                channels: vec![0, 1],
                                system: false,
                            }),
                            resolution: Some(WireResolution::Mapped {
                                device: "Scarlett 2i2".into(),
                                channels: vec![0, 1],
                            }),
                        },
                        PatchMappingEntry {
                            patch: PatchId(uuid::Uuid::from_u128(0x71)),
                            mapping: None,
                            resolution: Some(WireResolution::Unmapped),
                        },
                        PatchMappingEntry {
                            patch: PatchId(uuid::Uuid::from_u128(0x73)),
                            mapping: Some(PatchMapping::system_output(vec![0, 1])),
                            resolution: Some(WireResolution::Mapped {
                                device: "MacBook Pro Speakers".into(),
                                channels: vec![0, 1],
                            }),
                        },
                        PatchMappingEntry {
                            patch: PatchId(uuid::Uuid::from_u128(0x72)),
                            mapping: Some(PatchMapping {
                                device: "MOTU 828".into(),
                                channels: vec![2, 3],
                                system: false,
                            }),
                            resolution: Some(WireResolution::DeviceMissing {
                                device: "MOTU 828".into(),
                                reason: Some(
                                    "it cannot play at 44100 Hz, the rate of the clock device"
                                        .into(),
                                ),
                            }),
                        },
                    ],
                }),
            }),
        }),
    );
    add(
        "result_displays",
        server(ServerMessage::Result {
            id: rid(61),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Displays {
                    displays: vec![openlab_core::stage_link::Display {
                        id: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
                        name: "Projector".into(),
                        width: 3840,
                        height: 2160,
                        fps: 60,
                        main: false,
                    }],
                    video: Some(true),
                }),
            }),
        }),
    );
    add(
        "result_sequence_span",
        server(ServerMessage::Result {
            id: rid(63),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::SequenceSpan { span: Some(9.5) }),
            }),
        }),
    );
    add(
        "result_transport",
        server(ServerMessage::Result {
            id: rid(65),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Transport { seq: 42 }),
            }),
        }),
    );
    add(
        "result_acted",
        server(ServerMessage::Result {
            id: rid(66),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Acted {
                    docs: vec![
                        DocSeq {
                            doc: DocId(0),
                            seq: 42,
                        },
                        DocSeq {
                            doc: DocId(2),
                            seq: 7,
                        },
                    ],
                }),
            }),
        }),
    );
    add(
        "result_sequence_span_unknown",
        server(ServerMessage::Result {
            id: rid(64),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::SequenceSpan { span: None }),
            }),
        }),
    );
    add(
        "result_route_displays",
        server(ServerMessage::Result {
            id: rid(62),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::RouteDisplays {
                    routes: vec![
                        RouteEntry {
                            route: RouteId(uuid::Uuid::from_u128(0x90)),
                            guides: true,
                            guide_colour: Some(openlab_core::GuideColour([0, 200, 255])),
                            mapping: Some(DisplayChoice {
                                display: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
                                name: "Projector".into(),
                                width: 3840,
                                height: 2160,
                                partial: Some(openlab_core::Partial {
                                    columns: 2,
                                    rows: 1,
                                    index: 1,
                                }),
                            }),
                            state: Some(openlab_core::stage_link::RouteState::Shown {
                                display: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
                            }),
                        },
                        RouteEntry {
                            route: RouteId(uuid::Uuid::from_u128(0x91)),
                            guides: false,
                            guide_colour: Some(openlab_core::GuideColour([0, 200, 0])),
                            mapping: None,
                            state: Some(openlab_core::stage_link::RouteState::NoDisplay),
                        },
                        RouteEntry {
                            route: RouteId(uuid::Uuid::from_u128(0x92)),
                            guides: false,
                            guide_colour: Some(openlab_core::GuideColour([0, 200, 0])),
                            mapping: None,
                            state: Some(openlab_core::stage_link::RouteState::Failed {
                                reason: "the display gave nothing to draw into".into(),
                            }),
                        },
                        RouteEntry {
                            route: RouteId(uuid::Uuid::from_u128(0x93)),
                            guides: false,
                            guide_colour: Some(openlab_core::GuideColour([0, 200, 0])),
                            mapping: None,
                            state: None,
                        },
                    ],
                    stages: vec![StageEntry {
                        grid_blends_off: false,
                        mask_problem: None,
                        mask_missing: false,
                        stage: StageId(uuid::Uuid::from_u128(0x80)),
                        panicked: false,
                        monitor: false,
                        audition_window: false,
                        grids: vec![],
                        grid_shade: openlab_core::stage_link::GridShade::Dark,
                    }],
                }),
            }),
        }),
    );
    add(
        "result_midi_sent",
        server(ServerMessage::Result {
            id: rid(64),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::MidiSent {
                    messages: vec![openlab_core::protocol::MidiSentEntry {
                        device: "Desk".into(),
                        bytes: vec![0x90, 60, 64],
                    }],
                }),
            }),
        }),
    );
    add(
        "result_stage_probe",
        server(ServerMessage::Result {
            id: rid(63),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::StageProbe {
                    frame: Some(4321),
                    colours: vec![[255, 0, 0, 255], [255, 255, 0, 255]],
                }),
            }),
        }),
    );
    add(
        "result_preshow_check",
        server(ServerMessage::Result {
            id: rid(49),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::PreshowCheck(Box::new(preshow_report_sample()))),
            }),
        }),
    );
    add(
        "result_preshow_check_ok",
        server(ServerMessage::Result {
            id: rid(50),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::PreshowCheck(Box::new(PreshowReport {
                    ok: true,
                    summary: PreshowSummary::default(),
                    broken_cues: vec![],
                    media: vec![],
                    patches: vec![],
                    network: vec![],
                    system: vec![],
                }))),
            }),
        }),
    );
    add(
        "result_qlab_report",
        server(ServerMessage::Result {
            id: rid(46),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::QlabReport(Box::new(QlabReport {
                    workspace_name: "Hamlet".into(),
                    qlab_version: "5.6.5".into(),
                    cue_count: 120,
                    unsupported: vec![QlabUnsupported {
                        qlab_id: "2C0A6F55-1D3E-4B8A-9F10-6E7D8C9B0A11".into(),
                        number: "40".into(),
                        name: "House to half".into(),
                        qlab_type: "Light".into(),
                        reason: QlabUnsupportedReason::CueType,
                    }],
                    notes: vec![
                        QlabNote {
                            qlab_id: Some("9D2F4A61-3B5C-4D7E-8F90-1A2B3C4D5E6F".into()),
                            number: "12".into(),
                            name: "Storm".into(),
                            kind: QlabNoteKind::Rate,
                            severity: QlabNoteSeverity::Error,
                            detail: "Its playback rate was not kept.".into(),
                        },
                        QlabNote {
                            qlab_id: None,
                            number: String::new(),
                            name: String::new(),
                            kind: QlabNoteKind::Setting,
                            severity: QlabNoteSeverity::Warning,
                            detail: "OSC access passcodes were not kept.".into(),
                        },
                    ],
                    notes_omitted: 3,
                    audio_patches: vec![QlabAudioPatch {
                        qlab_id: "7E1C0A52-2C3B-4E39-9E57-6A5C1B2D3E4F".into(),
                        name: "Patch 1".into(),
                        outputs: 12,
                        system: true,
                        device_uid: "AppleUSBAudioEngine:Focusrite:Scarlett 18i20:1".into(),
                        device_name: "Scarlett 18i20".into(),
                        device_outputs: 20,
                    }],
                    video_outputs: vec![QlabVideoOutput {
                        qlab_id: "4EEADB84-09F2-4220-943E-EB979E6297DE".into(),
                        name: "Output 1".into(),
                        screen: "Projector".into(),
                        width: 1920,
                        height: 1080,
                    }],
                    stages: vec![QlabStage {
                        qlab_id: "5F6A7B8C-9D0E-4F1A-8B2C-3D4E5F6A7B8C".into(),
                        name: "Main".into(),
                        width: 1920,
                        height: 1080,
                    }],
                }))),
            }),
        }),
    );
    add(
        "result_relink",
        server(ServerMessage::Result {
            id: rid(45),
            outcome: Outcome::Ok(OkBody {
                revision: Some(9),
                data: Some(ResultData::Relink(Box::new(RelinkReport {
                    relinked: 3,
                    ambiguous: vec![AmbiguousMatch {
                        cue: cue_id(10),
                        candidates: vec!["a/storm.wav".into(), "b/storm.wav".into()],
                    }],
                    unmatched: vec![cue_id(11)],
                    truncated: true,
                    skipped: 2,
                    matches: Vec::new(),
                    capped: false,
                    masks: Vec::new(),
                }))),
            }),
        }),
    );
    add(
        "result_relink_preview",
        server(ServerMessage::Result {
            id: rid(46),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Relink(Box::new(RelinkReport {
                    relinked: 0,
                    ambiguous: Vec::new(),
                    unmatched: Vec::new(),
                    truncated: false,
                    skipped: 0,
                    matches: vec![RelinkMatch {
                        cue: cue_id(12),
                        file: "media/rain.wav".into(),
                    }],
                    capped: true,
                    masks: vec![MaskMatch {
                        stage: StageId(uuid::Uuid::from_u128(0x80)),
                        files: vec!["masks/oval.png".into()],
                    }],
                }))),
            }),
        }),
    );
    add(
        "result_recovery_offer",
        server(ServerMessage::Result {
            id: rid(47),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::RecoveryOffer {
                    path: "/Users/sam/Shows/Hamlet.openlab".into(),
                    workspace_name: "Hamlet".into(),
                    modified_ms: 1_700_000_000_000,
                }),
            }),
        }),
    );
    add(
        "result_recovery_entries",
        server(ServerMessage::Result {
            id: rid(48),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::RecoveryEntries {
                    entries: vec![
                        RecoveryEntryInfo {
                            workspace_id: workspace_id(7),
                            path_hash: Some("0123456789abcdef".into()),
                            show_name: Some("Hamlet".into()),
                            modified_ms: Some(1_700_000_000_000),
                            stale: false,
                        },
                        RecoveryEntryInfo {
                            workspace_id: workspace_id(8),
                            path_hash: None,
                            show_name: None,
                            modified_ms: None,
                            stale: true,
                        },
                    ],
                }),
            }),
        }),
    );
    add(
        "result_templates",
        server(ServerMessage::Result {
            id: rid(49),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::Templates(Box::new(TemplateList {
                    templates: vec![
                        TemplateEntry {
                            name: "Panto".into(),
                            valid: true,
                        },
                        TemplateEntry {
                            name: "Tour".into(),
                            valid: false,
                        },
                    ],
                    default: Some("Panto".into()),
                    folder: "/Users/sam/Library/Application Support/openLab/Templates".into(),
                    warning: Some("only the first 200 templates are listed".into()),
                }))),
            }),
        }),
    );
    add(
        "result_already_exists",
        server(ServerMessage::Result {
            id: rid(51),
            outcome: Outcome::Error(ErrorBody::new(
                ErrorCode::AlreadyExists,
                "there is a template called Panto already",
            )),
        }),
    );
    add(
        "result_not_found",
        server(ServerMessage::Result {
            id: rid(50),
            outcome: Outcome::Error(ErrorBody::new(
                ErrorCode::NotFound,
                "cannot open /Users/sam/Shows/Hamlet.openlab: No such file or directory",
            )),
        }),
    );
    add(
        "result_unsaved_changes",
        server(ServerMessage::Result {
            id: rid(49),
            outcome: Outcome::Error(ErrorBody::new(
                ErrorCode::UnsavedChanges,
                "the workspace has unsaved changes",
            )),
        }),
    );
    add(
        "error",
        server(ServerMessage::refusal(
            ErrorCode::ProtocolVersionMismatch,
            "this engine speaks protocol 1; the client sent 2",
        )),
    );
    extra_fixtures(&mut add);
    out
}

/// Two open workspaces, a saved one with unsaved edits and an untitled one.
fn collaboration_sample() -> CollaborationState {
    CollaborationState {
        sharing: true,
        addresses: vec!["192.0.2.10".into(), "booth.local".into()],
        error: None,
        code: Some(JoinCode {
            code: CollabCode::parse("40718926").unwrap(),
            expires_in: 540,
        }),
        guests: vec![
            GuestEntry {
                key: collab_key(1),
                name: "Front of house".into(),
                rights: CollabRights::ALL,
                address: Some("192.0.2.20".into()),
            },
            GuestEntry {
                key: collab_key(3),
                name: "Stage manager".into(),
                rights: NEW_GUEST_RIGHTS,
                address: None,
            },
        ],
        ask_first: true,
        asking: vec![AskingGuest {
            key: collab_key(4),
            name: "Production desk".into(),
            address: "192.0.2.21".into(),
        }],
    }
}

fn workspace_list() -> Vec<WorkspaceInfo> {
    vec![
        WorkspaceInfo {
            doc: DocId(0),
            workspace_id: workspace_id(7),
            name: "Hamlet".into(),
            path: Some("/Users/sam/Shows/Hamlet.openlab".into()),
            dirty: true,
            path_hash: Some("0123456789abcdef".into()),
            from_template: false,
            host: None,
        },
        WorkspaceInfo {
            doc: DocId(3),
            workspace_id: workspace_id(8),
            name: "Untitled".into(),
            path: None,
            dirty: false,
            path_hash: None,
            from_template: true,
            host: None,
        },
        // Another computer's show, joined from here.
        WorkspaceInfo {
            doc: DocId(5),
            workspace_id: workspace_id(9),
            name: "Lear".into(),
            path: None,
            dirty: false,
            path_hash: None,
            from_template: false,
            host: Some("Booth".into()),
        },
    ]
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/protocol")
}

/// Ok if `committed` is what the types produce now; otherwise the message says how to fix it.
fn check_fixture(name: &str, committed: Option<&str>, current: &str) -> Result<(), String> {
    match committed {
        Some(text) if text == current => Ok(()),
        Some(_) => Err(format!(
            "protocol fixture {name}.json has drifted from the Rust types. If the change is \
             intended (and the Swift types and docs/protocol.md follow), regenerate with \
             UPDATE_PROTOCOL_FIXTURES=1 cargo test -p openlab-core --test protocol"
        )),
        None => Err(format!(
            "protocol fixture {name}.json is missing. Generate it with \
             UPDATE_PROTOCOL_FIXTURES=1 cargo test -p openlab-core --test protocol"
        )),
    }
}

fn json_files(dir: &std::path::Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            found.insert(path.file_stem().unwrap().to_string_lossy().into_owned());
        }
    }
    found
}

#[test]
fn golden_fixtures_match_the_types() {
    let update = std::env::var_os("UPDATE_PROTOCOL_FIXTURES").is_some_and(|v| v == "1");
    let root = fixture_dir();
    let all = fixtures();
    let mut failures = Vec::new();
    for (name, sample) in &all {
        let path = root.join(format!("{name}.json"));
        let current = sample.encode();
        if update {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &current).unwrap();
            continue;
        }
        let committed = std::fs::read_to_string(&path).ok();
        if let Err(e) = check_fixture(name, committed.as_deref(), &current) {
            failures.push(e);
        }
    }
    if update {
        // Drop files for messages that no longer exist.
        for dir in ["client", "server"] {
            let wanted: BTreeSet<String> = all
                .iter()
                .filter_map(|(n, _)| n.strip_prefix(&format!("{dir}/")).map(str::to_owned))
                .collect();
            for stale in json_files(&root.join(dir)).difference(&wanted) {
                std::fs::remove_file(root.join(dir).join(format!("{stale}.json"))).unwrap();
            }
        }
        return;
    }
    // A committed file nothing produces any more is drift too.
    for dir in ["client", "server"] {
        let wanted: BTreeSet<String> = all
            .iter()
            .filter_map(|(n, _)| n.strip_prefix(&format!("{dir}/")).map(str::to_owned))
            .collect();
        for stale in json_files(&root.join(dir)).difference(&wanted) {
            failures.push(format!(
                "protocol fixture {dir}/{stale}.json is committed but no longer generated; \
                 regenerate with UPDATE_PROTOCOL_FIXTURES=1 cargo test -p openlab-core --test protocol"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn drift_is_detected_by_comparison() {
    let current = "{\n  \"type\": \"undo\"\n}\n";
    assert!(check_fixture("client/undo", Some(current), current).is_ok());
    let drifted = check_fixture("client/undo", Some("{}\n"), current).unwrap_err();
    assert!(drifted.contains("drifted") && drifted.contains("UPDATE_PROTOCOL_FIXTURES=1"));
    let missing = check_fixture("client/undo", None, current).unwrap_err();
    assert!(missing.contains("missing") && missing.contains("UPDATE_PROTOCOL_FIXTURES=1"));
    // Trailing whitespace counts: the files are compared byte for byte.
    assert!(check_fixture("x", Some("{}"), "{}\n").is_err());
}

/// `revert` is gone; `new` is a bare object, and a `discard_changes` an older client
/// still sends is an unknown field, ignored.
#[test]
fn revert_is_gone_and_new_is_bare() {
    let frame = |request: &str| {
        decode_client(&format!(
            r#"{{"type":"request","id":1,"request":{request}}}"#
        ))
    };
    assert_eq!(frame(r#"{"type":"new"}"#), Ok(request(1, Request::New {})));
    assert_eq!(
        frame(r#"{"type":"new","discard_changes":true}"#),
        Ok(request(1, Request::New {}))
    );
    assert!(matches!(
        frame(r#"{"type":"revert"}"#),
        Err(ProtocolError::Malformed(_))
    ));
    let new = encode_client(&request(1, Request::New {})).unwrap();
    assert!(new.contains(r#""request":{"type":"new"}"#), "{new}");
}

#[test]
fn a_hello_without_a_workspace_is_the_app_connection() {
    let text = format!(
        r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION},"token":"t","client_name":"c"}}"#
    );
    assert!(matches!(
        decode_hello(&text),
        Ok(ClientMessage::Hello {
            workspace: None,
            ..
        })
    ));
    let bound = format!(
        r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION},"token":"t","client_name":"c","workspace":5}}"#
    );
    assert!(matches!(
        decode_hello(&bound),
        Ok(ClientMessage::Hello {
            workspace: Some(DocId(5)),
            ..
        })
    ));
    // A doc is a number, never a string or negative.
    for bad in [r#""5""#, "-1", "1.5"] {
        let text = format!(
            r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION},"token":"t","client_name":"c","workspace":{bad}}}"#
        );
        assert!(decode_hello(&text).is_err(), "{bad}");
    }
}

/// The app says its process id in hello, so the engine can tell a slow reconnect from a
/// crash; a client that does not say it still connects.
#[test]
fn a_hello_may_carry_the_client_pid() {
    let with = format!(
        r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION},"token":"t","client_name":"c","pid":812}}"#
    );
    assert!(matches!(
        decode_hello(&with),
        Ok(ClientMessage::Hello { pid: Some(812), .. })
    ));
    let without = format!(
        r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION},"token":"t","client_name":"c"}}"#
    );
    assert!(matches!(
        decode_hello(&without),
        Ok(ClientMessage::Hello { pid: None, .. })
    ));
    // A pid is a non-negative 32-bit number.
    for bad in [r#""812""#, "-1", "4294967296", "1.5"] {
        let text = format!(
            r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION},"token":"t","client_name":"c","pid":{bad}}}"#
        );
        assert!(decode_hello(&text).is_err(), "{bad}");
    }
}

#[test]
fn a_hotkey_key_is_bounded() {
    let frame = |key: &str| decode_client(&format!(r#"{{"type":"hotkey","id":1,"key":"{key}"}}"#));
    assert_eq!(
        frame("a"),
        Ok(ClientMessage::Hotkey {
            id: RequestId(1),
            key: "a".into(),
            modifiers: Modifiers::default(),
            phase: HotkeyPhase::Down,
        })
    );
    for key in [String::new(), "k".repeat(MAX_HOTKEY_KEY + 1)] {
        assert!(
            matches!(frame(&key), Err(ProtocolError::OutOfRange { .. })),
            "{key:?}"
        );
    }
    assert!(frame(&"k".repeat(MAX_HOTKEY_KEY)).is_ok());
}

#[test]
fn relative_paths_are_refused_for_open_and_save_as() {
    for request in [
        r#"{"type":"open","path":"show.openlab"}"#,
        r#"{"type":"open","path":"../show.openlab"}"#,
        r#"{"type":"save_as","path":"out/show.openlab"}"#,
    ] {
        let text = format!(r#"{{"type":"request","id":1,"request":{request}}}"#);
        assert!(
            matches!(decode_client(&text), Err(ProtocolError::NotAbsolute { .. })),
            "{request}"
        );
    }
    assert!(
        decode_client(r#"{"type":"request","id":1,"request":{"type":"open","path":"/a.openlab"}}"#)
            .is_ok()
    );
}

#[test]
fn bad_workspace_requests_are_errors_not_panics() {
    for text in [
        r#"{"type":"request","id":1,"request":{"type":"open","path":"/a","recovery":"maybe"}}"#,
        r#"{"type":"close","id":1,"doc":"one"}"#,
        r#"{"type":"close","id":1,"discard_changes":"yes"}"#,
        r#"{"type":"hotkey","id":1,"key":"a","phase":"sideways"}"#,
        r#"{"type":"panic"}"#,
        r#"{"type":"request","id":1,"request":{"type":"open_recovery"}}"#,
        r#"{"type":"request","id":1,"request":{"type":"open_recovery","workspace_id":"nope"}}"#,
    ] {
        assert!(decode_client(text).is_err(), "{text}");
    }
}

#[test]
fn every_fixture_decodes_and_re_encodes_byte_for_byte() {
    for (name, sample) in fixtures() {
        let path = fixture_dir().join(format!("{name}.json"));
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("{name}.json missing; regenerate the fixtures"));
        match sample {
            Sample::Client(expected) => {
                let decoded = decode_client(&text).unwrap();
                assert_eq!(decoded, expected, "{name}");
                assert_eq!(encode_client_pretty(&decoded).unwrap(), text, "{name}");
                let wire = encode_client(&decoded).unwrap();
                assert!(!wire.contains('\n'), "{name}: wire frames are compact");
                assert_eq!(decode_client(&wire).unwrap(), expected, "{name}");
            }
            Sample::Timed(message, timing) => {
                let expected = (message, Some(timing));
                assert_eq!(decode_client_timed(&text).unwrap(), expected, "{name}");
                let wire = encode_client_timed(&expected.0, expected.1).unwrap();
                assert!(!wire.contains('\n'), "{name}: wire frames are compact");
                assert_eq!(decode_client_timed(&wire).unwrap(), expected, "{name}");
            }
            Sample::Server(expected) => {
                let decoded = decode_server(&text).unwrap();
                assert_eq!(decoded, *expected, "{name}");
                assert_eq!(encode_server_pretty(&decoded).unwrap(), text, "{name}");
                let wire = encode_server(&decoded).unwrap();
                assert!(!wire.contains('\n'), "{name}: wire frames are compact");
                assert_eq!(decode_server(&wire).unwrap(), *expected, "{name}");
            }
        }
    }
}

/// The largest `f32` comes through as it is; a number past it, which JSON can only write as
/// `null`, is read, written and read again as the same mark instead of ending in an error.
#[test]
fn a_float_argument_reads_back_from_what_it_is_written_as() {
    let read = |number: &str| {
        let text = format!(
            r#"{{"type":"command","id":3,"command":{{"type":"set_cue_property","id":"{}","property":{{"type":"args","value":[{{"type":"float","value":{number}}}]}}}}}}"#,
            cue_id(1).0
        );
        decode_client(&text).unwrap()
    };
    let largest = client_args(vec![
        OscArg::Float { value: f32::MAX },
        OscArg::Float { value: f32::MIN },
    ]);
    assert_eq!(
        decode_client(&encode_client(&largest).unwrap()).unwrap(),
        largest
    );
    for number in ["1e39", "-1e39", "null"] {
        let message = read(number);
        let wire = encode_client(&message).unwrap();
        assert!(wire.contains(r#""value":null"#), "{wire}");
        let back = decode_client(&wire).unwrap();
        assert_eq!(format!("{back:?}"), format!("{message:?}"));
    }
}

fn client_args(value: Vec<OscArg>) -> ClientMessage {
    ClientMessage::Command {
        id: rid(3),
        command: Box::new(Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Args { value },
        }),
        coalesce: None,
    }
}

#[test]
fn every_message_type_and_variant_has_a_fixture() {
    let mut client_types = BTreeSet::new();
    let mut server_types = BTreeSet::new();
    let mut files = BTreeSet::new();
    for (name, sample) in fixtures() {
        // The hand-written `type_name` tables say what serde writes as the frame's "type".
        let (json, type_name) = match &sample {
            Sample::Client(m) | Sample::Timed(m, _) => {
                client_types.insert(m.type_name());
                (serde_json::to_value(m).unwrap(), m.type_name())
            }
            Sample::Server(m) => {
                server_types.insert(m.type_name());
                (serde_json::to_value(m).unwrap(), m.type_name())
            }
        };
        assert_eq!(json["type"], type_name, "{name}");
        files.insert(name);
    }
    let want = |list: &[&'static str]| list.iter().copied().collect::<BTreeSet<_>>();
    assert_eq!(client_types, want(CLIENT_TYPES));
    assert_eq!(server_types, want(SERVER_TYPES));
    // The first fixture of each type is named after it.
    for t in CLIENT_TYPES {
        assert!(files.contains(&format!("client/{t}")), "client/{t}");
    }
    for t in SERVER_TYPES {
        assert!(files.contains(&format!("server/{t}")), "server/{t}");
    }
    // Every transport action and request kind: the "type" in the file is the sub-fixture name.
    for (name, action) in all_actions() {
        let json = serde_json::to_value(&action).unwrap();
        assert_eq!(json["type"], name);
    }
    for (name, req) in all_requests() {
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["type"], name);
    }
    // Exhaustive: adding an action or request without a sample stops compiling here.
    for (_, action) in all_actions() {
        match action {
            TransportAction::Go { .. }
            | TransportAction::Panic { .. }
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::PanicCue { .. }
            | TransportAction::GoFrom { .. }
            | TransportAction::GoSeen { .. }
            | TransportAction::PauseAll
            | TransportAction::ResumeAll
            | TransportAction::ResetAll
            | TransportAction::SetPlayhead { .. }
            | TransportAction::SetPlayheadByNumber { .. }
            | TransportAction::PlayheadNext { .. }
            | TransportAction::PlayheadPrevious { .. }
            | TransportAction::PlayheadNextSequence { .. }
            | TransportAction::PlayheadPreviousSequence { .. }
            | TransportAction::Start { .. }
            | TransportAction::Stop { .. }
            | TransportAction::HardStop { .. }
            | TransportAction::Pause { .. }
            | TransportAction::Resume { .. }
            | TransportAction::Load { .. }
            | TransportAction::Seek { .. }
            | TransportAction::Scrub { .. }
            | TransportAction::Reset { .. }
            | TransportAction::TriggerReleased { .. }
            | TransportAction::StartList { .. }
            | TransportAction::ListTriggerReleased { .. }
            | TransportAction::RevertFade { .. }
            | TransportAction::PlaylistNext { .. }
            | TransportAction::PlaylistPrevious { .. }
            | TransportAction::PlaylistGo { .. }
            | TransportAction::Preview { .. }
            | TransportAction::StopPreview { .. }
            | TransportAction::Batch { .. } => {}
        }
    }
    assert_eq!(all_actions().len(), 35);
    assert_eq!(all_requests().len(), 79);
}

#[test]
fn a_mismatched_hello_decodes_so_the_engine_can_refuse_it() {
    let text = r#"{"type":"hello","protocol_version":999,"token":"t","client_name":"old"}"#;
    match decode_client(text).unwrap() {
        ClientMessage::Hello {
            protocol_version, ..
        } => assert_ne!(protocol_version, PROTOCOL_VERSION),
        other => panic!("{other:?}"),
    }
    let refusal = ServerMessage::refusal(ErrorCode::ProtocolVersionMismatch, "speak 1");
    let wire = encode_server(&refusal).unwrap();
    assert!(wire.contains("\"protocol_version_mismatch\""));
    assert!(wire.contains(&format!("\"protocol_version\":{PROTOCOL_VERSION}")));
}

#[test]
fn unknown_fields_are_ignored_and_unknown_types_refused() {
    let hello =
        r#"{"type":"hello","protocol_version":1,"token":"t","client_name":"c","future":{"x":1}}"#;
    assert!(decode_client(hello).is_ok());
    let action = r#"{"type":"transport","id":1,"action":{"type":"panic","also":true},"extra":1}"#;
    assert!(decode_client(action).is_ok());
    assert_eq!(
        decode_client(r#"{"type":"teleport","id":1}"#),
        Err(ProtocolError::UnknownType("teleport".into()))
    );
    // A server type is not a client type and vice versa.
    assert!(matches!(
        decode_client(r#"{"type":"welcome"}"#),
        Err(ProtocolError::UnknownType(_))
    ));
    assert!(matches!(
        decode_server(r#"{"type":"hello"}"#),
        Err(ProtocolError::UnknownType(_))
    ));
    // An unknown action or request kind is a malformed message.
    assert!(matches!(
        decode_client(r#"{"type":"transport","id":1,"action":{"type":"explode"}}"#),
        Err(ProtocolError::Malformed(_))
    ));
    assert!(matches!(
        decode_client(r#"{"type":"request","id":1,"request":{"type":"format_disk"}}"#),
        Err(ProtocolError::Malformed(_))
    ));
}

/// An app reads every message as it is; one with a value from another version is read without that value
/// alone, which is told; one that is no message, or whose lost part would leave the show wrong, is not.
#[test]
fn an_app_leaves_out_only_what_it_does_not_know() {
    // Each golden message with something unknown beside it is the golden message, taken apart and all.
    for (name, sample) in fixtures() {
        let Sample::Server(expected) = sample else {
            continue;
        };
        let text = encode_server(&expected).unwrap();
        assert_eq!(
            decode_server_known(&text).unwrap(),
            (*expected.clone(), Vec::new()),
            "{name}"
        );
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        for list in ["changes", "warnings", "waits", "items", "displays"] {
            if let Some(all) = value.get_mut(list).and_then(|l| l.as_array_mut()) {
                all.insert(
                    0,
                    serde_json::json!({ "type": "beam", "state": "hovering" }),
                );
                let (read, left) = decode_server_known(&value.to_string()).unwrap();
                assert_eq!(read, *expected, "{name}");
                assert_eq!(left, [r#"type "beam", state "hovering""#], "{name}");
                break;
            }
        }
    }
    let id = "00000000-0000-0000-0000-00000000000a";
    let read = |text: &str| decode_server_known(text).map(|(message, left)| (message, left.len()));
    // A step this version has no name for costs its name; a setting, that setting.
    let document = r#"{"type":"document","document":{"path":null,"dirty":true,"can_undo":true,
        "can_redo":false,"undo_name":"bend_beam"}}"#;
    let Ok((ServerMessage::Document { document }, 1)) = read(document) else {
        panic!("{document}");
    };
    assert!(document.can_undo && document.undo_name.is_none());
    // A cue of an unknown kind and colour in a group of an unknown mode keeps its place, name and wait.
    let made = |n: u128, kind: serde_json::Value| {
        let mut made = serde_json::to_value(cue(n, CueKind::Memo)).unwrap();
        made["kind"] = kind;
        made
    };
    let mut odd = made(11, serde_json::json!({ "type": "hologram" }));
    odd["name"] = "Beam".into();
    odd["pre_wait"] = 2.0.into();
    odd["color"] = "octarine".into();
    let group = made(
        10,
        serde_json::json!({ "type": "group", "mode": { "type": "orbit" }, "children": [odd] }),
    );
    let text = serde_json::json!({ "type": "model_changed", "revision": 2, "deletes": [], "upserts": [
        { "type": "cue", "list": id, "parent": null, "index": 0, "cue": group }
    ]});
    let Ok((ServerMessage::ModelChanged { upserts, .. }, 3)) = read(&text.to_string()) else {
        panic!("{:?}", read(&text.to_string()));
    };
    let Upsert::Cue { cue, .. } = &upserts[0] else {
        panic!("{upserts:?}");
    };
    let CueKind::Group { children, .. } = &cue.kind else {
        panic!("{cue:?}");
    };
    let child = &children[0];
    assert_eq!(
        (child.name.as_str(), child.pre_wait, &child.kind),
        ("Beam", 2.0, &CueKind::Memo)
    );
    for refused in [
        r#"{"type":"model_changed","revision":2,"upserts":[{"type":"beam"}],"deletes":[]}"#,
        r#"{"type":"runtime","seq":"one","changes":[]}"#,
        r#"{"type":"beam"}"#,
        r#"{"type":"runtime""#,
        "[]",
    ] {
        assert!(read(refused).is_err(), "{refused}");
    }
}

/// Protocol 4 has no output delay (QLab 5 has none): the old patch property is refused, and a
/// patch output that still carries `delay_ms` reads as one without it.
#[test]
fn the_removed_output_delay_is_refused_or_ignored() {
    let set = r#"{"type":"command","id":4,"command":{"type":"set_patch_property",
        "id":"00000000-0000-0000-0000-000000000002",
        "property":{"type":"output_delay","output":1,"value":12.5}}}"#;
    assert!(matches!(
        decode_client(set),
        Err(ProtocolError::Malformed(_))
    ));
    let outputs = r#"{"type":"command","id":4,"command":{"type":"set_patch_property",
        "id":"00000000-0000-0000-0000-000000000002","property":{"type":"outputs","value":[
        {"level_db":0.0,"mute":false,"delay_ms":2.5,"polarity_inverted":false}]}}}"#;
    let Ok(ClientMessage::Command { command, .. }) = decode_client(outputs) else {
        panic!("not a command");
    };
    assert!(matches!(
        *command,
        Command::SetPatchProperty {
            property: PatchProperty::Outputs { ref value },
            ..
        } if value == &vec![patch_output()]
    ));
}

#[test]
fn defaults_fill_optional_fields() {
    let goodbye = decode_client(r#"{"type":"goodbye"}"#).unwrap();
    assert_eq!(goodbye, ClientMessage::Goodbye { shutdown: false });
    let stop = decode_client(&format!(
        r#"{{"type":"transport","id":1,"action":{{"type":"stop","cue":"{}"}}}}"#,
        cue_id(1)
    ))
    .unwrap();
    assert_eq!(
        stop,
        transport(
            1,
            TransportAction::Stop {
                cue: cue_id(1),
                fade_out: None
            }
        )
    );
    let all = decode_client(r#"{"type":"transport","id":1,"action":{"type":"stop_preview"}}"#);
    assert_eq!(
        all,
        Ok(transport(1, TransportAction::StopPreview { cue: None }))
    );
}

/// A play count that is none of a number of plays, 0 or "skip" is refused when the message is
/// decoded, on every command that carries a cue (a whole kind, an added cue, a paste): it never
/// reaches the model as some other count.
#[test]
fn a_bad_play_count_is_refused_on_every_command_that_carries_a_cue() {
    for name in [
        "command_set_slice_play_counts",
        "command_add_cue",
        "command_paste_clipboard",
    ] {
        let path = fixture_dir().join(format!("client/{name}.json"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(decode_client(&text).is_ok(), "{name}");
        let (last, _) = text
            .split_once("\"last_slice_play_count\": ")
            .unwrap_or_else(|| panic!("{name} carries no play count"));
        let rest = &text[last.len() + "\"last_slice_play_count\": ".len()..];
        let (_, rest) = rest.split_once(',').unwrap();
        for (value, ok) in [
            ("\"skip\"", true),
            ("0", true),
            ("-1", false),
            ("2.5", false),
            ("4294967296", false),
            ("\"loop\"", false),
            ("null", false),
        ] {
            let edited = format!("{last}\"last_slice_play_count\": {value},{rest}");
            assert_eq!(decode_client(&edited).is_ok(), ok, "{name}: {value}");
        }
    }
}

#[test]
fn malformed_input_is_an_error_never_a_panic() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let deep_obj = format!("{}1{}", "{\"a\":".repeat(5000), "}".repeat(5000));
    let c = cue_id(1);
    let bad: Vec<String> = vec![
        String::new(),
        "   ".into(),
        "null".into(),
        "[]".into(),
        "42".into(),
        "\"hello\"".into(),
        "{".into(),
        "{\"type\":".into(),
        "{}".into(),
        r#"{"type":null}"#.into(),
        r#"{"type":7}"#.into(),
        r#"{"type":["hello"]}"#.into(),
        r#"{"type":"hello"}"#.into(),
        r#"{"type":"hello","protocol_version":"1","token":"t","client_name":"c"}"#.into(),
        r#"{"type":"hello","protocol_version":-1,"token":"t","client_name":"c"}"#.into(),
        r#"{"type":"hello","protocol_version":4294967296,"token":"t","client_name":"c"}"#.into(),
        r#"{"type":"hello","protocol_version":1.5,"token":"t","client_name":"c"}"#.into(),
        r#"{"type":"hello","protocol_version":1,"token":null,"client_name":"c"}"#.into(),
        r#"{"type":"undo"}"#.into(),
        r#"{"type":"undo","id":-1}"#.into(),
        r#"{"type":"undo","id":1.5}"#.into(),
        r#"{"type":"undo","id":"1"}"#.into(),
        r#"{"type":"undo","id":18446744073709551616}"#.into(),
        r#"{"type":"undo","id":1e999}"#.into(),
        r#"{"type":"command","id":1}"#.into(),
        r#"{"type":"command","id":1,"command":{"type":"rm_rf"}}"#.into(),
        r#"{"type":"command","id":1,"command":{"type":"remove_cue","id":"nope"}}"#.into(),
        r#"{"type":"transport","id":1}"#.into(),
        format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"load","cue":"{c}","at":1e999}}}}"#
        ),
        format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"load","cue":"{c}","at":-1e999}}}}"#
        ),
        format!(r#"{{"type":"transport","id":1,"action":{{"type":"load","cue":"{c}","at":NaN}}}}"#),
        format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"load","cue":"{c}","at":null}}}}"#
        ),
        format!(r#"{{"type":"transport","id":1,"action":{{"type":"load","cue":"{c}","at":"1"}}}}"#),
        format!(r#"{{"type":"transport","id":1,"action":{{"type":"load","cue":"{c}"}}}}"#),
        format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"stop","cue":"{c}","fade_out":{{"duration":-1,"curve":"linear"}}}}}}"#
        ),
        format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"stop","cue":"{c}","fade_out":{{"duration":1e400,"curve":"linear"}}}}}}"#
        ),
        r#"{"type":"transport","id":1,"action":{"type":"go","list":"not-a-uuid"}}"#.into(),
        r#"{"type":"request","id":1,"request":{"type":"open"}}"#.into(),
        r#"{"type":"request","id":1,"request":{"type":"open","path":""}}"#.into(),
        r#"{"type":"request","id":1,"request":{"type":"save_as","path":""}}"#.into(),
        r#"{"type":"request","id":1,"request":{"type":"relink","folder":""}}"#.into(),
        r#"{"type":"request","id":1,"request":{"type":"relink","folder":"media/relative"}}"#.into(),
        format!(
            r#"{{"type":"request","id":1,"request":{{"type":"relink","folder":"/{}"}}}}"#,
            "a".repeat(5000)
        ),
        r#"{"type":"request","id":1,"request":{"type":"open","path":5}}"#.into(),
        r#"{"type":"goodbye","shutdown":"yes"}"#.into(),
        "\u{0}\u{1}\u{2}".into(),
        "{\"type\":\"undo\",\"id\":1}garbage".into(),
        deep,
        deep_obj,
    ];
    for text in &bad {
        assert!(
            decode_client(text).is_err(),
            "accepted: {}",
            &text[..text.len().min(120)]
        );
        // A client frame is never a valid server frame either way round, and must not panic.
        let _ = decode_server_known(text);
    }
    // A load time may be negative (back from the end) but never not-a-number or infinite.
    assert!(
        decode_client(
            r#"{"type":"transport","id":1,"action":{"type":"load","cue":"00000000-0000-0000-0000-000000000001","at":-1}}"#
        )
        .is_ok()
    );
    assert_eq!(
        encode_client(&transport(
            1,
            TransportAction::Load {
                cue: cue_id(1),
                at: f64::INFINITY
            }
        ))
        .err(),
        Some(ProtocolError::NonFinite {
            field: "transport.load.at"
        })
    );
    // A seek's file position: before the file is refused, and so is a number that is not one
    // (a JSON number cannot be NaN, but an encoder must not send one either).
    assert_eq!(
        decode_client(
            r#"{"type":"transport","id":1,"action":{"type":"seek","cue":"00000000-0000-0000-0000-000000000001","position":-0.5}}"#
        ),
        Err(ProtocolError::OutOfRange {
            field: "transport.seek.position"
        })
    );
    for position in [f64::NAN, f64::INFINITY] {
        assert!(
            encode_client(&transport(
                1,
                TransportAction::Seek {
                    cue: cue_id(1),
                    position,
                },
            ))
            .is_err()
        );
    }
}

/// The time a running cue is moved to: not before the start, a number, and it says what it counts.
#[test]
fn a_scrub_out_of_range_is_bad_request() {
    let decode = |to: &str, of: &str| {
        decode_client(&format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"scrub","cue":"00000000-0000-0000-0000-000000000001","to":{to}{of}}}}}"#
        ))
    };
    let action = r#","of":"action""#;
    assert!(decode("0", action).is_ok() && decode("1e300", action).is_ok());
    let field = "transport.scrub.to";
    assert_eq!(
        decode("-0.01", action),
        Err(ProtocolError::OutOfRange { field })
    );
    for (to, of) in [
        ("1e999", action),
        ("null", action),
        ("1", ""),
        ("1", r#","of":"file""#),
    ] {
        assert!(decode(to, of).is_err(), "{to} {of}");
    }
    let (cue, to, of) = (cue_id(1), f64::NAN, ScrubOf::Action);
    assert!(encode_client(&transport(1, TransportAction::Scrub { cue, to, of })).is_err());
}

/// A `batch` is refused whole when it is empty, too long, names a cue twice, carries
/// an action that is not per-cue (a nested batch among them) or an item out of range.
/// AUD-14: a `waveform` request needs a finite range that is not empty, and 1 to
/// `MAX_WAVEFORM_BUCKETS` buckets.
#[test]
fn a_waveform_request_out_of_range_is_bad_request() {
    let wave = |start: f64, end: f64, buckets: u32| {
        let r = Request::Waveform {
            cue: cue_id(1),
            start,
            end,
            buckets,
        };
        // Past `encode_client`, which refuses these too: a hostile peer would.
        let text = serde_json::to_string(&ClientMessage::Request {
            id: rid(1),
            request: r,
        })
        .unwrap();
        decode_client(&text)
    };
    let field = |field| Err(ProtocolError::OutOfRange { field });
    assert_eq!(wave(-1.0, 2.0, 10), field("request.start"));
    assert_eq!(wave(2.0, 2.0, 10), field("request.end"));
    assert_eq!(wave(3.0, 2.0, 10), field("request.end"));
    assert_eq!(wave(0.0, 2.0, 0), field("request.buckets"));
    assert_eq!(
        wave(0.0, 2.0, MAX_WAVEFORM_BUCKETS + 1),
        field("request.buckets")
    );
    assert!(wave(0.0, 2.0, MAX_WAVEFORM_BUCKETS).is_ok());
    // JSON has no infinity; a huge number is finite and accepted (the engine clamps to the file).
    assert!(wave(0.0, 1e300, 1).is_ok());
}

/// Both requests that open a show take where at most so many lists stood, and a frame of that many fits.
#[test]
fn an_open_with_more_lists_than_the_limit_is_bad_request() {
    let with = |lists: usize| Standby {
        playheads: (0..lists as u128)
            .map(|n| StandbyHead {
                list: list_id(n),
                cue: Some(cue_id(n)),
            })
            .collect(),
        active_list: None,
        last_heard_ms: None,
    };
    let requests = |lists: usize| {
        [
            Request::Open {
                path: "/Users/sam/Shows/Hamlet.openlab".into(),
                recovery: None,
                standby: Some(Box::new(with(lists))),
            },
            Request::OpenRecovery {
                workspace_id: workspace_id(7),
                path_hash: None,
                modified_ms: None,
                standby: Some(Box::new(with(lists))),
            },
        ]
    };
    for request in requests(MAX_STANDBY_LISTS) {
        let id = rid(1);
        assert!(encode_client(&ClientMessage::Request { id, request }).is_ok());
    }
    for request in requests(MAX_STANDBY_LISTS + 1) {
        // Past `encode_client`, as a hostile peer would write it.
        let id = rid(1);
        let text = serde_json::to_string(&ClientMessage::Request { id, request }).unwrap();
        assert_eq!(
            decode_client(&text),
            Err(ProtocolError::OutOfRange {
                field: "request.standby.playheads"
            })
        );
    }
}

/// Test support: an `advance` beyond `MAX_ADVANCE_FRAMES` is refused at decode (a stepped
/// engine would otherwise render for as long as a hostile peer asks).
#[test]
fn an_advance_beyond_the_limit_is_bad_request() {
    let advance = |frames: u64| {
        // Past `encode_client`, as a hostile peer would write it.
        let text = serde_json::to_string(&ClientMessage::Request {
            id: rid(1),
            request: Request::Advance { frames },
        })
        .unwrap();
        decode_client(&text)
    };
    assert_eq!(
        advance(MAX_ADVANCE_FRAMES + 1),
        Err(ProtocolError::OutOfRange {
            field: "request.frames"
        })
    );
    assert!(advance(MAX_ADVANCE_FRAMES).is_ok());
    assert!(advance(0).is_ok());
}

/// Test support: a `drop_out` of none or of more than `MAX_DROP_OUTS` is refused at decode.
#[test]
fn a_drop_out_count_outside_the_limit_is_bad_request() {
    let drop_out = |count: u32| {
        let text = serde_json::to_string(&ClientMessage::Request {
            id: rid(1),
            request: Request::DropOut {
                device: None,
                count,
            },
        })
        .unwrap();
        decode_client(&text)
    };
    let refused = Err(ProtocolError::OutOfRange {
        field: "request.count",
    });
    assert_eq!(drop_out(0), refused);
    assert_eq!(drop_out(MAX_DROP_OUTS + 1), refused);
    assert!(drop_out(1).is_ok());
    assert!(drop_out(MAX_DROP_OUTS).is_ok());
}

/// Test support: a virtual MIDI request with an empty, over-long or control-character name, or
/// a packet of no bytes or more than `MAX_MIDI_PLAY_BYTES`, is refused at decode.
#[test]
fn a_virtual_midi_request_out_of_range_is_bad_request() {
    let decode = |request: Request| {
        let text = serde_json::to_string(&ClientMessage::Request {
            id: rid(1),
            request,
        })
        .unwrap();
        decode_client(&text)
    };
    let name = Err(ProtocolError::OutOfRange {
        field: "request.name",
    });
    for bad in [String::new(), "x".repeat(256), "a\nb".into()] {
        assert_eq!(
            decode(Request::MidiPlug {
                name: bad.clone(),
                output: true
            }),
            name
        );
        assert_eq!(decode(Request::MidiUnplug { name: bad.clone() }), name);
        assert_eq!(
            decode(Request::MidiPlay {
                device: bad,
                bytes: vec![0x90, 1, 2]
            }),
            Err(ProtocolError::OutOfRange {
                field: "request.device"
            })
        );
    }
    let bytes = Err(ProtocolError::OutOfRange {
        field: "request.bytes",
    });
    let play = |n: usize| {
        decode(Request::MidiPlay {
            device: "Keys".into(),
            bytes: vec![0xF8; n],
        })
    };
    assert_eq!(play(0), bytes);
    assert_eq!(play(MAX_MIDI_PLAY_BYTES + 1), bytes);
    assert!(play(MAX_MIDI_PLAY_BYTES).is_ok());
    assert!(
        decode(Request::MidiPlug {
            name: "x".repeat(255),
            output: false
        })
        .is_ok()
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_virtual_input_needs_a_name_and_one_to_sixty_four_channels() {
    let decode = |request: Request| {
        let text = serde_json::to_string(&ClientMessage::Request {
            id: rid(1),
            request,
        })
        .unwrap();
        decode_client(&text)
    };
    let plug = |name: &str, channels: u16| {
        decode(Request::InputPlug {
            name: name.into(),
            channels,
        })
    };
    let name = Err(ProtocolError::OutOfRange {
        field: "request.name",
    });
    for bad in [String::new(), "x".repeat(256), "a\nb".into()] {
        assert_eq!(plug(&bad, 2), name);
        assert_eq!(decode(Request::InputUnplug { name: bad }), name);
    }
    let channels = Err(ProtocolError::OutOfRange {
        field: "request.channels",
    });
    assert_eq!(plug("Mic", 0), channels);
    assert_eq!(plug("Mic", openlab_core::MAX_INPUT_CHANNEL + 1), channels);
    assert!(plug("Mic", openlab_core::MAX_INPUT_CHANNEL).is_ok());
    assert!(plug(&"x".repeat(255), 1).is_ok());
}

/// `input_ltc` names a virtual input as `input_plug` does, a channel of 1 to 64, and code
/// whose start is a label of its rate and whose level is 0 to 1.
#[cfg(feature = "test-support")]
#[test]
fn virtual_input_ltc_needs_a_channel_a_start_of_its_rate_and_a_level_to_one() {
    use openlab_core::TimecodeRate;
    use openlab_core::protocol::InputLtcCode;
    let decode = |name: &str, channel: u16, code: Option<InputLtcCode>| {
        let text = serde_json::to_string(&ClientMessage::Request {
            id: rid(1),
            request: Request::InputLtc {
                name: name.into(),
                channel,
                code,
            },
        })
        .unwrap();
        decode_client(&text)
    };
    let code = |rate, start_frame, level| {
        Some(InputLtcCode {
            rate,
            start_frame,
            level,
        })
    };
    let ok = code(TimecodeRate::Fps25, TimecodeRate::Fps25.max_frame(), 1.0);
    assert!(decode("In", 1, ok).is_ok());
    assert!(decode("In", openlab_core::MAX_INPUT_CHANNEL, None).is_ok());
    let err = |field| Err(ProtocolError::OutOfRange { field });
    assert_eq!(decode("", 1, None), err("request.name"));
    assert_eq!(decode("In", 0, None), err("request.channel"));
    assert_eq!(
        decode("In", openlab_core::MAX_INPUT_CHANNEL + 1, None),
        err("request.channel")
    );
    let past = TimecodeRate::Fps25.max_frame() + 1;
    assert_eq!(
        decode("In", 1, code(TimecodeRate::Fps25, past, 0.5)),
        err("request.code.start_frame")
    );
    // Past the last label at 25 frames a second is still one at 30.
    assert!(decode("In", 1, code(TimecodeRate::Fps30Nd, past, 0.5)).is_ok());
    for level in [-0.1, 1.01] {
        assert_eq!(
            decode("In", 1, code(TimecodeRate::Fps30Nd, 0, level)),
            err("request.code.level")
        );
    }
    // NaN is not JSON: serde writes null, which is no number.
    assert!(decode("In", 1, code(TimecodeRate::Fps30Nd, 0, f32::NAN)).is_err());
}

#[test]
fn a_panics_own_time_is_checked_and_a_plain_one_says_none() {
    let decode = |over: &str| {
        decode_client(&format!(
            r#"{{"type":"transport","id":1,"action":{{"type":"panic","over":{over}}}}}"#
        ))
    };
    for good in ["0", "1.5", "60"] {
        assert!(decode(good).is_ok(), "{good}");
    }
    let err = Err(ProtocolError::OutOfRange {
        field: "transport.panic.over",
    });
    assert_eq!(decode("60.01"), err);
    assert_eq!(decode("-0.1"), err);
    assert!(decode("\"1\"").is_err() && decode("1e999").is_err());
    let plain = encode_client(&transport(11, TransportAction::PANIC)).unwrap();
    assert_eq!(
        plain,
        r#"{"type":"transport","id":11,"action":{"type":"panic"}}"#
    );
    // Not one a batch carries.
    assert_eq!(TransportAction::Panic { over: Some(1.0) }.batch_cue(), None);
}

#[test]
fn a_batch_is_refused_whole_unless_well_formed() {
    let batch = |actions: Vec<TransportAction>| {
        // Written past `encode_client`, which refuses a bad batch too: a hostile peer would.
        let text =
            serde_json::to_string(&transport(1, TransportAction::Batch { actions })).unwrap();
        decode_client(&text)
    };
    let field = |field| Err(ProtocolError::OutOfRange { field });
    let start = |n| TransportAction::Start {
        cue: cue_id(n),
        audition: false,
    };
    assert_eq!(batch(vec![]), field("transport.batch.actions"));
    assert_eq!(
        batch((0..=MAX_BATCH_ACTIONS as u128).map(start).collect()),
        field("transport.batch.actions")
    );
    assert_eq!(
        batch(vec![start(1), start(2), start(1)]),
        field("transport.batch.actions.cue")
    );
    // One cue paused and resumed in the same breath is a duplicate too.
    assert_eq!(
        batch(vec![
            TransportAction::Pause { cue: cue_id(1) },
            TransportAction::Resume { cue: cue_id(1) }
        ]),
        field("transport.batch.actions.cue")
    );
    for not_per_cue in [
        TransportAction::Go {
            list: list(),
            audition: false,
        },
        TransportAction::PANIC,
        TransportAction::StopAll,
        TransportAction::PauseAll,
        TransportAction::ResetAll,
        TransportAction::TriggerReleased { cue: cue_id(2) },
        TransportAction::StopPreview { cue: None },
        TransportAction::Scrub {
            cue: cue_id(2),
            to: 1.0,
            of: ScrubOf::Action,
        },
        TransportAction::Batch {
            actions: vec![start(2)],
        },
    ] {
        assert_eq!(
            batch(vec![start(1), not_per_cue.clone()]),
            field("transport.batch.actions.type"),
            "{not_per_cue:?}"
        );
    }
    assert!(
        batch(vec![
            start(1),
            TransportAction::Load {
                cue: cue_id(2),
                at: -1.0
            }
        ])
        .is_ok()
    );
    // The largest batch fits a frame and decodes; every per-cue kind is accepted.
    let most: Vec<_> = (0..MAX_BATCH_ACTIONS as u128).map(start).collect();
    assert!(batch(most).is_ok());
    let kinds = vec![
        start(1),
        TransportAction::Stop {
            cue: cue_id(2),
            fade_out: None,
        },
        TransportAction::HardStop { cue: cue_id(3) },
        TransportAction::PanicCue { cue: cue_id(4) },
        TransportAction::Pause { cue: cue_id(5) },
        TransportAction::Resume { cue: cue_id(6) },
        TransportAction::Load {
            cue: cue_id(7),
            at: 0.0,
        },
        TransportAction::Seek {
            cue: cue_id(11),
            position: 1.5,
        },
        TransportAction::Reset { cue: cue_id(8) },
        TransportAction::Preview {
            cue: cue_id(9),
            audition: false,
        },
        TransportAction::StopPreview {
            cue: Some(cue_id(10)),
        },
    ];
    assert_eq!(
        batch(kinds.clone()),
        Ok(transport(1, TransportAction::Batch { actions: kinds }))
    );
}

#[test]
fn oversized_frames_are_refused_before_parsing() {
    // Just over each limit: refused on length alone (the content is not even valid JSON).
    let over = |limit: usize| "x".repeat(limit + 1);
    assert_eq!(
        decode_client(&over(MAX_CLIENT_FRAME_BYTES)),
        Err(ProtocolError::TooLarge {
            len: MAX_CLIENT_FRAME_BYTES + 1,
            limit: MAX_CLIENT_FRAME_BYTES
        })
    );
    assert_eq!(
        decode_hello(&over(MAX_HELLO_FRAME_BYTES)),
        Err(ProtocolError::TooLarge {
            len: MAX_HELLO_FRAME_BYTES + 1,
            limit: MAX_HELLO_FRAME_BYTES
        })
    );
    assert!(matches!(
        decode_server(&over(MAX_SERVER_FRAME_BYTES)),
        Err(ProtocolError::TooLarge { .. })
    ));
    // At the limit, a frame is read (and found to be garbage, not too large).
    assert!(matches!(
        decode_client(&"x".repeat(MAX_CLIENT_FRAME_BYTES)),
        Err(ProtocolError::Malformed(_))
    ));
    const {
        assert!(MAX_HELLO_FRAME_BYTES < MAX_CLIENT_FRAME_BYTES);
        assert!(MAX_CLIENT_FRAME_BYTES < MAX_SERVER_FRAME_BYTES);
    }
    // A valid hello with a long client name is fine until the hello limit.
    let hello = |name: &str| {
        format!(r#"{{"type":"hello","protocol_version":1,"token":"t","client_name":"{name}"}}"#)
    };
    assert!(decode_hello(&hello(&"n".repeat(1000))).is_ok());
    assert!(matches!(
        decode_hello(&hello(&"n".repeat(MAX_HELLO_FRAME_BYTES))),
        Err(ProtocolError::TooLarge { .. })
    ));
    // The first frame must be a hello; a valid command is not.
    assert_eq!(
        decode_hello(r#"{"type":"undo","id":1}"#),
        Err(ProtocolError::UnknownType("undo".into()))
    );
    // The encoder keeps the same limits.
    let big = ClientMessage::Hello {
        protocol_version: 1,
        token: "t".into(),
        client_name: "n".repeat(MAX_CLIENT_FRAME_BYTES),
        workspace: None,
        pid: None,
    };
    assert!(matches!(
        encode_client(&big),
        Err(ProtocolError::TooLarge { .. })
    ));
}

#[test]
fn status_is_sanitised_not_refused() {
    let mut bad = status_sample();
    bad.cpu_percent = Some(f64::NAN);
    bad.engine_load = Some(f64::INFINITY);
    bad.device.latency_ms = Some(-1.0);
    bad.outputs[0].latency_ms = Some(f64::NAN);
    let wire = encode_server(&ServerMessage::Status {
        status: Box::new(bad),
    })
    .unwrap();
    let ServerMessage::Status { status } = decode_server(&wire).unwrap() else {
        panic!("not a status");
    };
    assert_eq!(status.cpu_percent, Some(0.0));
    assert_eq!(status.engine_load, Some(0.0));
    assert_eq!(status.device.latency_ms, Some(0.0));
    assert_eq!(status.outputs[0].latency_ms, Some(0.0));
}

/// A status, device list or patch-mapping answer from an engine that predates the per-device
/// fields still decodes: no outputs, no state, no resolution.
#[test]
fn per_device_fields_are_optional_on_the_wire() {
    let status: SystemStatus = serde_json::from_str(
        r#"{"cpu_percent":null,"engine_load":null,"xruns":0,
            "disk":{"streams":0,"underrun_frames":0,"healthy":true},
            "device":{"name":null,"state":"absent","sample_rate":48000,"channels":2},
            "log_dropped":0}"#,
    )
    .unwrap();
    assert!(status.outputs.is_empty());
    let entry: DeviceEntry =
        serde_json::from_str(r#"{"name":"A","output_channels":2,"buffer_frames":512}"#).unwrap();
    assert_eq!((entry.state, entry.primary), (None, false));
    let mapping: PatchMappingEntry =
        serde_json::from_str(r#"{"patch":"00000000-0000-0000-0000-000000000070"}"#).unwrap();
    assert_eq!(mapping.resolution, None);
    let meter: OutputMeter =
        serde_json::from_str(r#"{"patch":"00000000-0000-0000-0000-000000000070","peaks":[0.5]}"#)
            .unwrap();
    assert!(
        meter.cue_outputs.is_empty(),
        "an older engine's meter has no cue outputs"
    );
}

#[test]
fn a_log_entry_with_a_bad_show_time_is_sent_without_it() {
    let mut entry = log_entry_sample(LogKind::Go);
    entry.show_time = Some(f64::NAN);
    let wire = encode_server(&ServerMessage::LogEntry { seq: 3, entry }).unwrap();
    let ServerMessage::LogEntry { seq, entry } = decode_server(&wire).unwrap() else {
        panic!("not a log_entry");
    };
    assert_eq!((seq, entry.show_time), (3, None));
}

#[test]
fn a_log_tail_result_without_seq_still_decodes() {
    // Additive field: an answer from before reads as seq 0.
    let text =
        r#"{"type":"result","id":1,"ok":{"data":{"type":"log_tail","entries":[],"dropped":0}}}"#;
    let ServerMessage::Result { outcome, .. } = decode_server(text).unwrap() else {
        panic!("not a result");
    };
    let Outcome::Ok(OkBody {
        data: Some(ResultData::LogTail { seq, .. }),
        ..
    }) = outcome
    else {
        panic!("not a log_tail");
    };
    assert_eq!(seq, 0);
}

#[test]
fn a_workspace_list_without_path_hash_still_decodes() {
    // Additive field: a list from an engine before it reads as no hash.
    let mut json = serde_json::to_value(ServerMessage::Workspaces {
        workspaces: workspace_list(),
    })
    .unwrap();
    json["workspaces"][0]
        .as_object_mut()
        .unwrap()
        .remove("path_hash");
    let ServerMessage::Workspaces { workspaces } = decode_server(&json.to_string()).unwrap() else {
        panic!("not a workspaces list");
    };
    assert_eq!(workspaces[0].path_hash, None);
    assert_eq!(workspaces[0].path, workspace_list()[0].path);
}

#[test]
fn a_status_without_log_seq_still_decodes() {
    // Additive field: a status from before it reads as seq 0.
    let mut json = serde_json::to_value(ServerMessage::Status {
        status: Box::new(status_sample()),
    })
    .unwrap();
    json["status"].as_object_mut().unwrap().remove("log_seq");
    let ServerMessage::Status { status } = decode_server(&json.to_string()).unwrap() else {
        panic!("not a status");
    };
    assert_eq!(status.log_seq, 0);
    assert_eq!(status.log_dropped, status_sample().log_dropped);
}

#[test]
fn progress_and_meters_are_sanitised_not_refused() {
    let progress = |elapsed: f64, remaining: Option<f64>| ServerMessage::Progress {
        items: vec![ProgressItem {
            cue: cue_id(1),
            elapsed,
            remaining,
            position: None,
        }],
        waits: vec![WaitProgress {
            cue: cue_id(2),
            wait: WireWait::PreWait,
            elapsed,
            remaining: remaining.unwrap_or(0.0),
        }],
        patches: vec![],
    };
    let reread = |m: &ServerMessage| decode_server(&encode_server(m).unwrap()).unwrap();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.001] {
        assert_eq!(reread(&progress(bad, None)), progress(0.0, None), "{bad}");
        assert_eq!(
            reread(&progress(2.0, Some(bad))),
            progress(2.0, Some(0.0)),
            "{bad}"
        );
    }
    assert_eq!(reread(&progress(1.0, Some(2.0))), progress(1.0, Some(2.0)));
    let meters = |peak: f32| ServerMessage::Meters {
        outputs: vec![OutputMeter {
            patch: patch_id(1),
            peaks: vec![peak, 0.5],
            cue_outputs: vec![peak],
        }],
        cues: vec![CueMeter {
            cue: cue_id(1),
            peaks: vec![peak],
        }],
    };
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
        assert_eq!(
            reread(&meters(bad)),
            ServerMessage::Meters {
                outputs: vec![OutputMeter {
                    patch: patch_id(1),
                    peaks: vec![0.0, 0.5],
                    cue_outputs: vec![0.0],
                }],
                cues: vec![CueMeter {
                    cue: cue_id(1),
                    peaks: vec![0.0]
                }],
            }
        );
    }
    assert_eq!(
        reread(&meters(1.5)),
        meters(1.5),
        "above full scale is a clip"
    );
    // The pretty (fixture) form sanitises too.
    assert!(
        !encode_server_pretty(&meters(f32::NAN))
            .unwrap()
            .contains("null")
    );
    // Client input stays strict.
    assert!(
        encode_client(&transport(
            1,
            TransportAction::Load {
                cue: cue_id(1),
                at: f64::NAN
            }
        ))
        .is_err()
    );
    // A server frame with a null where a number belongs is malformed.
    assert!(decode_server(r#"{"type":"progress","items":[{"cue":"00000000-0000-0000-0000-000000000001","elapsed":null,"remaining":null}]}"#).is_err());
}

#[test]
fn progress_waits_are_optional_and_strict() {
    // An engine before sends no `waits`: it reads as none, and none is not written.
    let bare = r#"{"type":"progress","items":[]}"#;
    assert_eq!(
        decode_server(bare).unwrap(),
        ServerMessage::Progress {
            items: vec![],
            waits: vec![],
            patches: vec![],
        }
    );
    assert_eq!(encode_server(&decode_server(bare).unwrap()).unwrap(), bare);
    let wait = |body: &str| {
        decode_server(&format!(
            r#"{{"type":"progress","items":[],"waits":[{{"cue":"00000000-0000-0000-0000-000000000001",{body}}}]}}"#
        ))
    };
    assert!(wait(r#""wait":"pre_wait","elapsed":1,"remaining":2"#).is_ok());
    // A wait always has an end; an unknown kind is an error, as for any nested enum.
    assert!(wait(r#""wait":"pre_wait","elapsed":1,"remaining":null"#).is_err());
    assert!(wait(r#""wait":"action","elapsed":1,"remaining":2"#).is_err());
}

#[test]
fn a_result_is_ok_or_error_next_to_its_id() {
    let ok = decode_server(r#"{"type":"result","id":5,"ok":{}}"#).unwrap();
    assert_eq!(
        ok,
        ServerMessage::Result {
            id: rid(5),
            outcome: Outcome::Ok(OkBody::default())
        }
    );
    assert!(decode_server(r#"{"type":"result","id":5}"#).is_err());
    assert!(
        decode_server(r#"{"type":"result","id":5,"error":{"code":"nonsense","message":"x"}}"#)
            .is_err()
    );
}

#[test]
fn command_errors_map_to_a_refusal_code() {
    let error = CommandError::CueNotFound(cue_id(5));
    let body = ErrorBody::from(&error);
    assert_eq!(body.code, ErrorCode::CommandRefused);
    assert_eq!(body.message, error.to_string());
}

#[test]
fn engine_actions_map_to_runtime_changes() {
    let engine = CueEngine::new(EngineConfig::new(48_000, 0, 1).unwrap());
    let c = cue_id(10);
    let map = |a: Action| RuntimeChange::from_action(&a, &engine);
    assert_eq!(
        map(Action::StateChanged {
            cue: c,
            state: CueState::PostWaiting,
            at: 5
        }),
        Some(RuntimeChange::CueState {
            crossfade: Default::default(),
            cue: c,
            state: WireCueState::PostWaiting,
            reason: None,
            tailing: false,
        })
    );
    assert_eq!(
        map(Action::PlayheadChanged {
            list: list(),
            cue: None,
            rev: 9,
        }),
        Some(RuntimeChange::Playhead {
            list: list(),
            cue: None,
            rev: 9,
            active: false,
            by: None,
        })
    );
    assert_eq!(
        map(Action::PreviewChanged {
            cue: c,
            active: true,
            at: 0
        }),
        Some(RuntimeChange::Preview {
            cue: c,
            active: true,
            fading: false,
        })
    );
    assert_eq!(
        map(Action::PreviewFading { cue: c, at: 0 }),
        Some(RuntimeChange::Preview {
            cue: c,
            active: true,
            fading: true,
        })
    );
    assert_eq!(
        map(Action::PlayedChanged {
            cue: c,
            played: false
        }),
        Some(RuntimeChange::Played {
            cue: c,
            played: false
        })
    );
    assert_eq!(
        map(Action::PlaylistNextChanged {
            group: c,
            next: None
        }),
        Some(RuntimeChange::PlaylistNext {
            group: c,
            cue: None
        })
    );
    // The state goes with it, as the clients keep one entry a cue.
    assert_eq!(
        map(Action::TailChanged {
            cue: c,
            tailing: true,
            at: 0
        }),
        Some(RuntimeChange::CueState {
            crossfade: Default::default(),
            cue: c,
            state: engine.state(c).into(),
            reason: None,
            tailing: true,
        })
    );
    // So does whether it falls in a crossfade, which is the engine's to say: it does not.
    assert_eq!(
        map(Action::CrossfadeChanged {
            cue: c,
            out: false,
            at: 0
        }),
        Some(RuntimeChange::CueState {
            crossfade: None,
            cue: c,
            state: engine.state(c).into(),
            reason: None,
            tailing: false,
        })
    );
    assert_eq!(
        map(Action::GoProtection { active: true }),
        Some(RuntimeChange::GoProtection { active: true })
    );
    assert_eq!(
        map(Action::GroupWarningChanged {
            group: c,
            warning: true
        }),
        Some(RuntimeChange::GroupWarning {
            group: c,
            warning: true
        })
    );
    assert_eq!(
        map(Action::ProblemsChanged {
            cue: c,
            problems: vec![
                CueProblem::TargetSelf,
                CueProblem::DeviceUnavailable {
                    patch: patch_id(1),
                    resolution: PatchResolution::OutputCountMismatch {
                        mapped: 2,
                        outputs: 4
                    }
                }
            ]
        }),
        Some(RuntimeChange::Problems {
            cue: c,
            problems: vec![
                WireProblem::TargetSelf,
                WireProblem::DeviceUnavailable {
                    patch: patch_id(1),
                    resolution: WireResolution::OutputCountMismatch {
                        mapped: 2,
                        outputs: 4
                    }
                }
            ]
        })
    );
    // 2400 samples at 48 kHz = 50 ms.
    assert_eq!(
        map(Action::Warning(EngineWarning::LateStart {
            cue: c,
            late_by: 2400
        })),
        Some(RuntimeChange::Warning {
            warning: WireWarning::LateStart {
                cue: c,
                late_ms: 50
            }
        })
    );
    assert_eq!(
        map(Action::GoIgnored {
            list: list(),
            reason: GoIgnoredReason::DoubleGo
        }),
        Some(RuntimeChange::Warning {
            warning: WireWarning::GoIgnored {
                list: list(),
                reason: WireGoIgnored::DoubleGo
            }
        })
    );
    // A sample count near u64::MAX must not overflow the conversion.
    assert_eq!(
        WireWarning::from_engine(
            &EngineWarning::LateStart {
                cue: c,
                late_by: u64::MAX
            },
            NonZeroU32::new(1).unwrap()
        ),
        WireWarning::LateStart {
            cue: c,
            late_ms: u64::MAX
        }
    );
    // Mixer and model actions are not the UI's business.
    assert_eq!(
        map(Action::StartVoice {
            cue: c,
            run: RunId(1),
            at: 0,
            offset: 0
        }),
        None
    );
    assert_eq!(
        map(Action::SetArmed {
            cue: c,
            armed: false
        }),
        None
    );
}

// ---- Nested enums: fixtures, coverage and engine mappings ----

/// The `type` tag of a tagged enum value, or the string of a unit enum value.
fn tag<T: serde::Serialize>(value: &T) -> String {
    let json = serde_json::to_value(value).unwrap();
    json.get("type")
        .unwrap_or(&json)
        .as_str()
        .unwrap()
        .to_owned()
}

/// Every index in `0..count` is in `seen`.
fn assert_covered(what: &str, seen: impl Iterator<Item = usize>, count: usize) {
    let seen: BTreeSet<usize> = seen.collect();
    let want: BTreeSet<usize> = (0..count).collect();
    assert_eq!(seen, want, "{what}: a variant has no sample");
}

// Each `*_idx` is an exhaustive match: a new variant stops compiling here until it is given
// the next index and bumped in its `*_COUNT`, and the coverage tests then want a sample for it.

const ENGINE_WARNING_COUNT: usize = 20;
fn engine_warning_idx(w: &EngineWarning) -> usize {
    match w {
        EngineWarning::UnknownList { .. } => 0,
        EngineWarning::UnknownCue { .. } => 1,
        EngineWarning::NotInList { .. } => 2,
        EngineWarning::NumberNotFound { .. } => 3,
        EngineWarning::CueBroken { .. } => 4,
        EngineWarning::TriggerIgnored { .. } => 5,
        EngineWarning::LoadIgnored { .. } => 6,
        EngineWarning::LateStart { .. } => 7,
        EngineWarning::ChainLimit { .. } => 8,
        EngineWarning::NoTarget { .. } => 9,
        EngineWarning::TargetMissing { .. } => 10,
        EngineWarning::TargetWrongKind { .. } => 11,
        EngineWarning::TargetNotRunning { .. } => 12,
        EngineWarning::PreviewIgnored { .. } => 13,
        EngineWarning::PreviewFailed { .. } => 14,
        EngineWarning::DevampIgnored { .. } => 15,
        EngineWarning::AuditionInShow { .. } => 16,
        EngineWarning::AuditionOutputUnusable { .. } => 17,
        EngineWarning::AuditionFailed { .. } => 18,
        EngineWarning::AuditionRefused { .. } => 19,
    }
}

const WIRE_WARNING_COUNT: usize = 18;
fn wire_warning_idx(w: &WireWarning) -> usize {
    match w {
        WireWarning::UnknownList { .. } => 0,
        WireWarning::UnknownCue { .. } => 1,
        WireWarning::NotInList { .. } => 2,
        WireWarning::NumberNotFound { .. } => 3,
        WireWarning::CueBroken { .. } => 4,
        WireWarning::TriggerIgnored { .. } => 5,
        WireWarning::LoadIgnored { .. } => 6,
        WireWarning::LateStart { .. } => 7,
        WireWarning::ChainLimit { .. } => 8,
        WireWarning::NoTarget { .. } => 9,
        WireWarning::TargetMissing { .. } => 10,
        WireWarning::TargetWrongKind { .. } => 11,
        WireWarning::TargetNotRunning { .. } => 12,
        WireWarning::PreviewIgnored { .. } => 13,
        WireWarning::PreviewFailed { .. } => 14,
        WireWarning::DevampIgnored { .. } => 15,
        WireWarning::GoIgnored { .. } => 16,
        WireWarning::Notice { .. } => 17,
    }
}

const ENGINE_PROBLEM_COUNT: usize = 40;
fn engine_problem_idx(p: &CueProblem) -> usize {
    match p {
        CueProblem::NoTarget => 0,
        CueProblem::TargetMissing { .. } => 1,
        CueProblem::TargetSelf => 2,
        CueProblem::TargetWrongKind { .. } => 3,
        CueProblem::NoMedia => 4,
        CueProblem::MediaMissing { .. } => 5,
        CueProblem::MediaUnsupported { .. } => 6,
        CueProblem::PatchMissing { .. } => 7,
        CueProblem::DeviceUnavailable { .. } => 8,
        CueProblem::NetworkPatchMissing { .. } => 9,
        CueProblem::NetworkHostInvalid { .. } => 10,
        CueProblem::NetworkMessageInvalid { .. } => 11,
        CueProblem::StartedBroken => 12,
        CueProblem::NothingToFade => 13,
        CueProblem::SlicesUnplayable { .. } => 14,
        CueProblem::NoStage => 15,
        CueProblem::StageMissing { .. } => 16,
        CueProblem::NoPatch => 17,
        CueProblem::NothingPlays => 18,
        CueProblem::NoNewTarget => 19,
        CueProblem::NewTargetMissing { .. } => 20,
        CueProblem::NewTargetWrongKind { .. } => 21,
        CueProblem::NewTargetUnnumbered { .. } => 22,
        CueProblem::PathTooShort => 23,
        CueProblem::MissingFont { .. } => 24,
        CueProblem::InvalidSize => 25,
        CueProblem::NoChannel => 26,
        CueProblem::ChannelMissing { .. } => 27,
        CueProblem::MidiPatchUnset => 28,
        CueProblem::MidiPatchMissing { .. } => 29,
        CueProblem::MidiDeviceMissing { .. } => 30,
        CueProblem::MidiSysexInvalid { .. } => 31,
        CueProblem::NoInputPatch => 32,
        CueProblem::InputPatchMissing { .. } => 33,
        CueProblem::InputUnavailable { .. } => 34,
        CueProblem::InputChannelsMissing { .. } => 35,
        CueProblem::EffectMissing { .. } => 36,
        CueProblem::ContinueInTimeline => 37,
        CueProblem::NetworkTextInvalid { .. } => 38,
        CueProblem::ShorterThanCrossfade => 39,
    }
}

fn wire_problem_idx(p: &WireProblem) -> usize {
    match p {
        WireProblem::NoTarget => 0,
        WireProblem::TargetMissing { .. } => 1,
        WireProblem::TargetSelf => 2,
        WireProblem::TargetWrongKind { .. } => 3,
        WireProblem::NoMedia => 4,
        WireProblem::MediaMissing { .. } => 5,
        WireProblem::MediaUnsupported { .. } => 6,
        WireProblem::PatchMissing { .. } => 7,
        WireProblem::DeviceUnavailable { .. } => 8,
        WireProblem::NetworkPatchMissing { .. } => 9,
        WireProblem::NetworkHostInvalid { .. } => 10,
        WireProblem::NetworkMessageInvalid { .. } => 11,
        WireProblem::StartedBroken => 12,
        WireProblem::NothingToFade => 13,
        WireProblem::SlicesUnplayable { .. } => 14,
        WireProblem::NoStage => 15,
        WireProblem::StageMissing { .. } => 16,
        WireProblem::NoPatch => 17,
        WireProblem::NothingPlays => 18,
        WireProblem::NoNewTarget => 19,
        WireProblem::NewTargetMissing { .. } => 20,
        WireProblem::NewTargetWrongKind { .. } => 21,
        WireProblem::NewTargetUnnumbered { .. } => 22,
        WireProblem::PathTooShort => 23,
        WireProblem::MissingFont { .. } => 24,
        WireProblem::InvalidSize => 25,
        WireProblem::NoChannel => 26,
        WireProblem::ChannelMissing { .. } => 27,
        WireProblem::MidiPatchUnset => 28,
        WireProblem::MidiPatchMissing { .. } => 29,
        WireProblem::MidiDeviceMissing { .. } => 30,
        WireProblem::MidiSysexInvalid { .. } => 31,
        WireProblem::NoInputPatch => 32,
        WireProblem::InputPatchMissing { .. } => 33,
        WireProblem::InputUnavailable { .. } => 34,
        WireProblem::InputChannelsMissing { .. } => 35,
        WireProblem::EffectMissing { .. } => 36,
        WireProblem::ContinueInTimeline => 37,
        WireProblem::NetworkTextInvalid { .. } => 38,
        WireProblem::ShorterThanCrossfade => 39,
    }
}

const RESOLUTION_COUNT: usize = 5;
fn engine_resolution_idx(r: &PatchResolution) -> usize {
    match r {
        PatchResolution::Mapped { .. } => 0,
        PatchResolution::Unmapped => 1,
        PatchResolution::DeviceMissing { .. } => 2,
        PatchResolution::ChannelsMissing { .. } => 3,
        PatchResolution::OutputCountMismatch { .. } => 4,
    }
}

fn wire_resolution_idx(r: &WireResolution) -> usize {
    match r {
        WireResolution::Mapped { .. } => 0,
        WireResolution::Unmapped => 1,
        WireResolution::DeviceMissing { .. } => 2,
        WireResolution::ChannelsMissing { .. } => 3,
        WireResolution::OutputCountMismatch { .. } => 4,
    }
}

const STATE_COUNT: usize = 9;
fn engine_state_idx(s: CueState) -> usize {
    match s {
        CueState::Idle => 0,
        CueState::Loaded => 1,
        CueState::PreWaiting => 2,
        CueState::Running => 3,
        CueState::Paused => 4,
        CueState::PostWaiting => 5,
        CueState::Fading => 6,
        CueState::Stopping => 7,
        CueState::Broken => 8,
    }
}

const REASON_COUNT: usize = 4;
fn engine_reason_idx(r: BrokenReason) -> usize {
    match r {
        BrokenReason::VoiceRejected => 0,
        BrokenReason::StreamFailed => 1,
        BrokenReason::DeviceLost => 2,
        BrokenReason::DecodeFailed => 3,
    }
}

const GO_IGNORED_COUNT: usize = 4;
fn engine_go_idx(r: GoIgnoredReason) -> usize {
    match r {
        GoIgnoredReason::DoubleGo => 0,
        GoIgnoredReason::NoCue => 1,
        GoIgnoredReason::UnknownList => 2,
        GoIgnoredReason::ChainLimit => 3,
    }
}

const PREVIEW_IGNORED_COUNT: usize = 4;
fn engine_preview_idx(r: PreviewIgnoredReason) -> usize {
    match r {
        PreviewIgnoredReason::NotAudio => 0,
        PreviewIgnoredReason::AlreadyPreviewing => 1,
        PreviewIgnoredReason::Disarmed => 2,
        PreviewIgnoredReason::NothingToPreview => 3,
    }
}

const ERROR_CODE_COUNT: usize = 38;
fn error_code_idx(c: ErrorCode) -> usize {
    match c {
        ErrorCode::ProtocolVersionMismatch => 0,
        ErrorCode::BadToken => 1,
        ErrorCode::BadRequest => 2,
        ErrorCode::UnknownMessage => 3,
        ErrorCode::CommandRefused => 4,
        ErrorCode::NotFound => 5,
        ErrorCode::NoWorkspace => 6,
        ErrorCode::UnsavedChanges => 7,
        ErrorCode::Io => 8,
        ErrorCode::BadShowFile => 9,
        ErrorCode::Unsupported => 10,
        ErrorCode::Internal => 11,
        ErrorCode::AlreadyOpen => 12,
        ErrorCode::NotQlabWorkspace => 13,
        ErrorCode::QlabTooOld => 14,
        ErrorCode::QlabTooNew => 15,
        ErrorCode::ShowFileTooNew => 16,
        ErrorCode::AlreadyExists => 17,
        ErrorCode::HostOnly => 18,
        ErrorCode::NoAccess => 19,
        ErrorCode::NeedsEdit => 20,
        ErrorCode::NeedsControl => 21,
        ErrorCode::ShowModeViewOnly => 22,
        ErrorCode::TooLate => 23,
        ErrorCode::FileOutsideShow => 24,
        ErrorCode::HostUnreachable => 25,
        ErrorCode::WrongCode => 26,
        ErrorCode::CodeNeeded => 27,
        ErrorCode::JoinLocked => 28,
        ErrorCode::HostChanged => 29,
        ErrorCode::OtherVersion => 30,
        ErrorCode::OutcomeUnknown => 31,
        ErrorCode::NotLetIn => 32,
        ErrorCode::NobodyAnswered => 33,
        ErrorCode::Cancelled => 34,
        ErrorCode::AlreadyStarted => 35,
        ErrorCode::GoOutdated => 36,
        ErrorCode::Overdue => 37,
    }
}

const LOG_LEVEL_COUNT: usize = 4;
fn log_level_idx(l: LogLevel) -> usize {
    match l {
        LogLevel::Error => 0,
        LogLevel::Warn => 1,
        LogLevel::Info => 2,
        LogLevel::Debug => 3,
    }
}

fn ids() -> (CueId, CueId, CueListId) {
    (cue_id(1), cue_id(2), list_id(3))
}

fn warning_table() -> Vec<(EngineWarning, WireWarning)> {
    let (c, t, l) = ids();
    vec![
        (
            EngineWarning::UnknownList { list: l },
            WireWarning::UnknownList { list: l },
        ),
        (
            EngineWarning::UnknownCue { cue: c },
            WireWarning::UnknownCue { cue: c },
        ),
        (
            EngineWarning::NotInList { list: l, cue: c },
            WireWarning::NotInList { list: l, cue: c },
        ),
        (
            EngineWarning::NumberNotFound {
                list: l,
                number: "7".into(),
            },
            WireWarning::NumberNotFound {
                list: l,
                number: "7".into(),
            },
        ),
        (
            EngineWarning::CueBroken { cue: c },
            WireWarning::CueBroken { cue: c },
        ),
        (
            EngineWarning::TriggerIgnored {
                cue: c,
                state: CueState::Paused,
            },
            WireWarning::TriggerIgnored {
                cue: c,
                state: WireCueState::Paused,
            },
        ),
        (
            EngineWarning::LoadIgnored { cue: c },
            WireWarning::LoadIgnored { cue: c },
        ),
        // 4800 samples at 48 kHz.
        (
            EngineWarning::LateStart {
                cue: c,
                late_by: 4800,
            },
            WireWarning::LateStart {
                cue: c,
                late_ms: 100,
            },
        ),
        (
            EngineWarning::ChainLimit { cue: c, limit: 64 },
            WireWarning::ChainLimit { cue: c, limit: 64 },
        ),
        (
            EngineWarning::NoTarget { cue: c },
            WireWarning::NoTarget { cue: c },
        ),
        (
            EngineWarning::TargetMissing { cue: c, target: t },
            WireWarning::TargetMissing { cue: c, target: t },
        ),
        (
            EngineWarning::TargetWrongKind { cue: c, target: t },
            WireWarning::TargetWrongKind { cue: c, target: t },
        ),
        (
            EngineWarning::TargetNotRunning { cue: c, target: t },
            WireWarning::TargetNotRunning { cue: c, target: t },
        ),
        (
            EngineWarning::PreviewIgnored {
                cue: c,
                reason: PreviewIgnoredReason::AlreadyPreviewing,
            },
            WireWarning::PreviewIgnored {
                cue: c,
                reason: WirePreviewIgnored::AlreadyPreviewing,
            },
        ),
        (
            EngineWarning::PreviewFailed {
                cue: c,
                reason: BrokenReason::StreamFailed,
            },
            WireWarning::PreviewFailed {
                cue: c,
                reason: WireBrokenReason::StreamFailed,
            },
        ),
        (
            EngineWarning::DevampIgnored { cue: c },
            WireWarning::DevampIgnored { cue: c },
        ),
    ]
}

/// The engine's warnings about auditions, which go as notices: a client that does not know their
/// codes shows their text.
fn audition_notices() -> Vec<(EngineWarning, WireWarning)> {
    let (c, t, _) = ids();
    let notice = |code: &str, message: &str, patch| WireWarning::Notice {
        code: code.into(),
        message: message.into(),
        cue: Some(c),
        device: None,
        patch,
        count: None,
    };
    let patch = patch_id(1);
    let missing = CueProblem::DeviceUnavailable {
        patch,
        resolution: PatchResolution::DeviceMissing {
            device: "Phones".into(),
        },
    };
    let unusable = format!("not auditioned, and not sent to the show's output: {missing}");
    vec![
        (
            EngineWarning::AuditionInShow { cue: c, by: None },
            notice(
                "audition_in_show",
                "not auditioned: it is playing in the show",
                None,
            ),
        ),
        (
            EngineWarning::AuditionInShow {
                cue: c,
                by: Some(t),
            },
            notice(
                "audition_in_show",
                "an auditioned cue left it as it is: it is playing in the show",
                None,
            ),
        ),
        (
            EngineWarning::AuditionOutputUnusable {
                cue: c,
                problem: missing,
            },
            notice("audition_output_unusable", &unusable, Some(patch)),
        ),
        (
            EngineWarning::AuditionFailed {
                cue: c,
                reason: BrokenReason::DeviceLost,
            },
            notice(
                "audition_failed",
                "its audition ended: its audio device was lost",
                None,
            ),
        ),
        (
            EngineWarning::AuditionRefused {
                cue: c,
                why: AuditionLimit::Room,
            },
            notice(
                "audition_failed",
                "not auditioned: too many cues are being auditioned at once",
                None,
            ),
        ),
        (
            EngineWarning::AuditionRefused {
                cue: c,
                why: AuditionLimit::Card,
            },
            notice(
                "audition_overloaded",
                "its audition was ended: the graphics card cannot keep up with the show and its \
                 picture beside it",
                None,
            ),
        ),
    ]
}

/// One of every wire warning (reasons vary in the dedicated fixtures).
fn all_warnings() -> Vec<WireWarning> {
    let (c, _, l) = ids();
    let mut all: Vec<WireWarning> = warning_table().into_iter().map(|(_, w)| w).collect();
    all.push(WireWarning::GoIgnored {
        list: l,
        reason: WireGoIgnored::DoubleGo,
    });
    all.push(WireWarning::Notice {
        patch: None,
        code: "media_damaged".into(),
        message: "intro.wav has a damaged tail".into(),
        cue: Some(c),
        device: None,
        count: None,
    });
    all
}

fn resolution_table() -> Vec<(PatchResolution, WireResolution)> {
    vec![
        (
            PatchResolution::Mapped {
                device: "Scarlett 2i2".into(),
                channels: vec![0, 1],
            },
            WireResolution::Mapped {
                device: "Scarlett 2i2".into(),
                channels: vec![0, 1],
            },
        ),
        (PatchResolution::Unmapped, WireResolution::Unmapped),
        (
            PatchResolution::DeviceMissing {
                device: "Scarlett 2i2".into(),
            },
            WireResolution::DeviceMissing {
                device: "Scarlett 2i2".into(),
                reason: None,
            },
        ),
        (
            PatchResolution::ChannelsMissing {
                device: "Scarlett 2i2".into(),
                needed: 4,
                available: 2,
            },
            WireResolution::ChannelsMissing {
                device: "Scarlett 2i2".into(),
                needed: 4,
                available: 2,
            },
        ),
        (
            PatchResolution::OutputCountMismatch {
                mapped: 2,
                outputs: 4,
            },
            WireResolution::OutputCountMismatch {
                mapped: 2,
                outputs: 4,
            },
        ),
    ]
}

fn problem_table() -> Vec<(CueProblem, WireProblem)> {
    let (_, t, _) = ids();
    let effect = EffectId(uuid::Uuid::from_u128(7));
    let media = || MediaRef::new("audio/storm.wav");
    let resolution = PatchResolution::OutputCountMismatch {
        mapped: 2,
        outputs: 4,
    };
    vec![
        (CueProblem::NoTarget, WireProblem::NoTarget),
        (
            CueProblem::TargetMissing { target: t },
            WireProblem::TargetMissing { target: t },
        ),
        (CueProblem::TargetSelf, WireProblem::TargetSelf),
        (
            CueProblem::TargetWrongKind { target: t },
            WireProblem::TargetWrongKind { target: t },
        ),
        (CueProblem::NothingToFade, WireProblem::NothingToFade),
        (
            CueProblem::EffectMissing {
                list: Medium::Sound,
                effect,
            },
            WireProblem::EffectMissing {
                list: Medium::Sound,
                effect,
            },
        ),
        (CueProblem::PathTooShort, WireProblem::PathTooShort),
        (
            CueProblem::MissingFont {
                font: "Zapfino".into(),
            },
            WireProblem::MissingFont {
                font: "Zapfino".into(),
            },
        ),
        (CueProblem::InvalidSize, WireProblem::InvalidSize),
        (CueProblem::MidiPatchUnset, WireProblem::MidiPatchUnset),
        (CueProblem::NoInputPatch, WireProblem::NoInputPatch),
        (
            CueProblem::InputPatchMissing {
                patch: openlab_core::InputPatchId(uuid::Uuid::from_u128(9)),
            },
            WireProblem::InputPatchMissing {
                patch: openlab_core::InputPatchId(uuid::Uuid::from_u128(9)),
            },
        ),
        (
            CueProblem::InputUnavailable {
                patch: openlab_core::InputPatchId(uuid::Uuid::from_u128(9)),
                resolution: openlab_core::InputResolution::PermissionDenied {
                    device: "Built-in Microphone".into(),
                },
            },
            WireProblem::InputUnavailable {
                patch: openlab_core::InputPatchId(uuid::Uuid::from_u128(9)),
                resolution: openlab_core::InputResolution::PermissionDenied {
                    device: "Built-in Microphone".into(),
                },
            },
        ),
        (
            CueProblem::InputChannelsMissing {
                patch: openlab_core::InputPatchId(uuid::Uuid::from_u128(9)),
                needed: 4,
                available: 2,
            },
            WireProblem::InputChannelsMissing {
                patch: openlab_core::InputPatchId(uuid::Uuid::from_u128(9)),
                needed: 4,
                available: 2,
            },
        ),
        (
            CueProblem::MidiPatchMissing {
                patch: openlab_core::MidiPatchId(uuid::Uuid::from_u128(9)),
            },
            WireProblem::MidiPatchMissing {
                patch: openlab_core::MidiPatchId(uuid::Uuid::from_u128(9)),
            },
        ),
        (
            CueProblem::MidiDeviceMissing {
                patch: openlab_core::MidiPatchId(uuid::Uuid::from_u128(9)),
                device: Some("Desk".into()),
            },
            WireProblem::MidiDeviceMissing {
                patch: openlab_core::MidiPatchId(uuid::Uuid::from_u128(9)),
                device: Some("Desk".into()),
            },
        ),
        (
            CueProblem::MidiSysexInvalid {
                problem: openlab_core::SysExProblem::OddDigits,
            },
            WireProblem::MidiSysexInvalid {
                problem: openlab_core::SysExProblem::OddDigits,
            },
        ),
        (
            CueProblem::NetworkTextInvalid {
                problem: openlab_core::NetworkTextProblem::OddDigits,
            },
            WireProblem::NetworkTextInvalid {
                problem: openlab_core::NetworkTextProblem::OddDigits,
            },
        ),
        (CueProblem::NoChannel, WireProblem::NoChannel),
        (
            CueProblem::ChannelMissing {
                patch: patch_id(5),
                channel: 3,
            },
            WireProblem::ChannelMissing {
                patch: patch_id(5),
                channel: 3,
            },
        ),
        (CueProblem::NoNewTarget, WireProblem::NoNewTarget),
        (
            CueProblem::NewTargetMissing { target: t },
            WireProblem::NewTargetMissing { target: t },
        ),
        (
            CueProblem::NewTargetWrongKind { target: t },
            WireProblem::NewTargetWrongKind { target: t },
        ),
        (
            CueProblem::NewTargetUnnumbered { target: t },
            WireProblem::NewTargetUnnumbered { target: t },
        ),
        (CueProblem::NoMedia, WireProblem::NoMedia),
        (
            CueProblem::MediaMissing { media: media() },
            WireProblem::MediaMissing { media: media() },
        ),
        (
            CueProblem::MediaUnsupported {
                media: media(),
                reason: "no decoder".into(),
            },
            WireProblem::MediaUnsupported {
                media: media(),
                reason: "no decoder".into(),
            },
        ),
        (
            CueProblem::PatchMissing { patch: patch_id(5) },
            WireProblem::PatchMissing { patch: patch_id(5) },
        ),
        (
            CueProblem::DeviceUnavailable {
                patch: patch_id(5),
                resolution,
            },
            WireProblem::DeviceUnavailable {
                patch: patch_id(5),
                resolution: WireResolution::OutputCountMismatch {
                    mapped: 2,
                    outputs: 4,
                },
            },
        ),
        (
            CueProblem::NetworkPatchMissing { patch: net_id(6) },
            WireProblem::NetworkPatchMissing { patch: net_id(6) },
        ),
        (
            CueProblem::NetworkHostInvalid {
                patch: net_id(6),
                reason: "the port must be 1 to 65535".into(),
            },
            WireProblem::NetworkHostInvalid {
                patch: net_id(6),
                reason: "the port must be 1 to 65535".into(),
            },
        ),
        (
            CueProblem::NetworkMessageInvalid {
                reason: "the OSC address must start with /".into(),
            },
            WireProblem::NetworkMessageInvalid {
                reason: "the OSC address must start with /".into(),
            },
        ),
        (
            CueProblem::SlicesUnplayable {
                reason: "a looping slice is too short".into(),
            },
            WireProblem::SlicesUnplayable {
                reason: "a looping slice is too short".into(),
            },
        ),
        (CueProblem::StartedBroken, WireProblem::StartedBroken),
        (CueProblem::NothingPlays, WireProblem::NothingPlays),
        (
            CueProblem::ContinueInTimeline,
            WireProblem::ContinueInTimeline,
        ),
        (
            CueProblem::ShorterThanCrossfade,
            WireProblem::ShorterThanCrossfade,
        ),
        (CueProblem::NoStage, WireProblem::NoStage),
        (CueProblem::NoPatch, WireProblem::NoPatch),
        (
            CueProblem::StageMissing {
                stage: openlab_core::StageId(uuid::Uuid::from_u128(7)),
            },
            WireProblem::StageMissing {
                stage: openlab_core::StageId(uuid::Uuid::from_u128(7)),
            },
        ),
    ]
}

fn state_table() -> Vec<(CueState, WireCueState)> {
    vec![
        (CueState::Idle, WireCueState::Idle),
        (CueState::Loaded, WireCueState::Loaded),
        (CueState::PreWaiting, WireCueState::PreWaiting),
        (CueState::Running, WireCueState::Running),
        (CueState::Paused, WireCueState::Paused),
        (CueState::PostWaiting, WireCueState::PostWaiting),
        (CueState::Fading, WireCueState::Fading),
        (CueState::Stopping, WireCueState::Stopping),
        (CueState::Broken, WireCueState::Broken),
    ]
}

fn reason_table() -> Vec<(BrokenReason, WireBrokenReason)> {
    vec![
        (BrokenReason::VoiceRejected, WireBrokenReason::VoiceRejected),
        (BrokenReason::StreamFailed, WireBrokenReason::StreamFailed),
        (BrokenReason::DeviceLost, WireBrokenReason::DeviceLost),
        (BrokenReason::DecodeFailed, WireBrokenReason::DecodeFailed),
    ]
}

fn go_table() -> Vec<(GoIgnoredReason, WireGoIgnored)> {
    vec![
        (GoIgnoredReason::DoubleGo, WireGoIgnored::DoubleGo),
        (GoIgnoredReason::NoCue, WireGoIgnored::NoCue),
        (GoIgnoredReason::UnknownList, WireGoIgnored::UnknownList),
        (GoIgnoredReason::ChainLimit, WireGoIgnored::ChainLimit),
    ]
}

fn preview_table() -> Vec<(PreviewIgnoredReason, WirePreviewIgnored)> {
    vec![
        (PreviewIgnoredReason::NotAudio, WirePreviewIgnored::NotAudio),
        (
            PreviewIgnoredReason::AlreadyPreviewing,
            WirePreviewIgnored::AlreadyPreviewing,
        ),
        (PreviewIgnoredReason::Disarmed, WirePreviewIgnored::Disarmed),
        (
            PreviewIgnoredReason::NothingToPreview,
            WirePreviewIgnored::NothingToPreview,
        ),
    ]
}

fn all_error_codes() -> Vec<ErrorCode> {
    vec![
        ErrorCode::ProtocolVersionMismatch,
        ErrorCode::BadToken,
        ErrorCode::BadRequest,
        ErrorCode::UnknownMessage,
        ErrorCode::CommandRefused,
        ErrorCode::NotFound,
        ErrorCode::NoWorkspace,
        ErrorCode::UnsavedChanges,
        ErrorCode::Io,
        ErrorCode::BadShowFile,
        ErrorCode::Unsupported,
        ErrorCode::Internal,
        ErrorCode::AlreadyOpen,
        ErrorCode::NotQlabWorkspace,
        ErrorCode::QlabTooOld,
        ErrorCode::QlabTooNew,
        ErrorCode::ShowFileTooNew,
        ErrorCode::AlreadyExists,
        ErrorCode::HostOnly,
        ErrorCode::NoAccess,
        ErrorCode::NeedsEdit,
        ErrorCode::NeedsControl,
        ErrorCode::ShowModeViewOnly,
        ErrorCode::TooLate,
        ErrorCode::FileOutsideShow,
        ErrorCode::HostUnreachable,
        ErrorCode::WrongCode,
        ErrorCode::CodeNeeded,
        ErrorCode::JoinLocked,
        ErrorCode::HostChanged,
        ErrorCode::OtherVersion,
        ErrorCode::OutcomeUnknown,
        ErrorCode::NotLetIn,
        ErrorCode::NobodyAnswered,
        ErrorCode::Cancelled,
        ErrorCode::AlreadyStarted,
        ErrorCode::GoOutdated,
        ErrorCode::Overdue,
    ]
}

fn all_log_kinds() -> [LogKind; 13] {
    [
        LogKind::MidiIn,
        LogKind::MidiOut,
        LogKind::Go,
        LogKind::Transport,
        LogKind::Trigger,
        LogKind::CueStart,
        LogKind::CueStop,
        LogKind::CueFail,
        LogKind::OscIn,
        LogKind::OscOut,
        LogKind::Device,
        LogKind::Document,
        LogKind::Engine,
    ]
}

const LOG_KIND_COUNT: usize = 13;
fn log_kind_idx(k: LogKind) -> usize {
    match k {
        LogKind::Go => 0,
        LogKind::Transport => 1,
        LogKind::Trigger => 2,
        LogKind::CueStart => 3,
        LogKind::CueStop => 4,
        LogKind::CueFail => 5,
        LogKind::Device => 6,
        LogKind::Document => 7,
        LogKind::Engine => 8,
        LogKind::OscIn => 9,
        LogKind::OscOut => 10,
        LogKind::MidiIn => 11,
        LogKind::MidiOut => 12,
    }
}

/// Every shape of the pre-show report: both media and destination statuses, a patch the
/// workspace has and one it lacks, a number-less cue, a system notice.
fn preshow_report_sample() -> PreshowReport {
    // Exhaustive: a new status without a sample stops compiling here.
    for status in [PreshowMediaStatus::Missing, PreshowMediaStatus::Unsupported] {
        match status {
            PreshowMediaStatus::Missing | PreshowMediaStatus::Unsupported => {}
        }
    }
    for status in [
        PreshowTargetStatus::Missing,
        PreshowTargetStatus::NotChecked,
    ] {
        match status {
            PreshowTargetStatus::Missing | PreshowTargetStatus::NotChecked => {}
        }
    }
    PreshowReport {
        ok: false,
        summary: PreshowSummary {
            broken_cues: 2,
            media: 2,
            patches: 2,
            network: 1,
            network_unchecked: 1,
            system: 1,
            total: 3,
        },
        broken_cues: vec![
            PreshowCue {
                cue: cue_id(10),
                list: list_id(1),
                number: Some("3".into()),
                name: "Storm".into(),
                problems: vec![WireProblem::MediaMissing {
                    media: MediaRef::new("/Shows/storm.wav"),
                }],
            },
            PreshowCue {
                cue: cue_id(11),
                list: list_id(1),
                number: None,
                name: String::new(),
                problems: vec![
                    WireProblem::MediaUnsupported {
                        media: MediaRef::new("/Shows/rain.mp3"),
                        reason: "unsupported codec".into(),
                    },
                    WireProblem::PatchMissing { patch: patch_id(9) },
                ],
            },
        ],
        media: vec![
            PreshowMedia {
                path: "/Shows/rain.mp3".into(),
                status: PreshowMediaStatus::Unsupported,
                reason: Some("unsupported codec".into()),
                cues: vec![cue_id(11)],
            },
            PreshowMedia {
                path: "/Shows/storm.wav".into(),
                status: PreshowMediaStatus::Missing,
                reason: None,
                cues: vec![cue_id(10)],
            },
        ],
        patches: vec![
            PreshowPatch {
                patch: patch_id(1),
                name: Some("Main".into()),
                device: Some("Scarlett 2i2".into()),
                mapped: true,
                resolution: Some(WireResolution::DeviceMissing {
                    device: "Scarlett 2i2".into(),
                    reason: None,
                }),
                cues: vec![cue_id(10)],
            },
            PreshowPatch {
                patch: patch_id(9),
                name: None,
                device: None,
                mapped: false,
                resolution: None,
                cues: vec![cue_id(11)],
            },
        ],
        network: vec![
            PreshowTarget {
                patch: net_id(1),
                name: Some("Lighting".into()),
                host: Some("10.0.0.5".into()),
                port: Some(8000),
                protocol: Some(NetworkProtocol::Udp),
                status: PreshowTargetStatus::NotChecked,
                cues: vec![cue_id(12)],
            },
            PreshowTarget {
                patch: net_id(2),
                name: None,
                host: None,
                port: None,
                protocol: None,
                status: PreshowTargetStatus::Missing,
                cues: vec![cue_id(13)],
            },
        ],
        system: vec![WireWarning::Notice {
            patch: None,
            code: "device_lost".into(),
            message: "audio device \"Scarlett 2i2\" is lost".into(),
            cue: None,
            device: Some("Scarlett 2i2".into()),
            count: None,
        }],
    }
}

fn log_entry_sample(kind: LogKind) -> LogEntry {
    let with_cue = matches!(
        kind,
        LogKind::Go | LogKind::CueStart | LogKind::CueStop | LogKind::CueFail
    );
    LogEntry {
        time_ms: 1_700_000_000_123,
        show_time: (kind != LogKind::Document).then_some(12.5),
        level: if kind == LogKind::CueFail {
            LogLevel::Error
        } else {
            LogLevel::Info
        },
        kind,
        message: "message".into(),
        cue: with_cue.then(|| cue_id(10)),
        source: match kind {
            LogKind::Trigger | LogKind::OscIn => Some("osc 192.0.2.7".to_owned()),
            LogKind::OscOut => Some("network: Desk".to_owned()),
            LogKind::MidiIn => Some("midi Keys".to_owned()),
            LogKind::MidiOut => Some("midi: Desk".to_owned()),
            _ => None,
        },
    }
}

fn status_sample() -> SystemStatus {
    SystemStatus {
        midi_overrides: openlab_core::MidiOverrides {
            sysex_output_disabled: true,
            ..Default::default()
        },
        cpu_percent: Some(7.5),
        engine_load: Some(0.12),
        xruns: 1,
        disk: DiskStatus {
            streams: 3,
            underrun_frames: 0,
            healthy: true,
        },
        device: DeviceStatus {
            name: Some("Scarlett 2i2".into()),
            state: DeviceState::Ok,
            sample_rate: 48_000,
            block_frames: Some(256),
            channels: 2,
            latency_ms: Some(11.5),
        },
        outputs: vec![
            OutputStatus {
                name: "Scarlett 2i2".into(),
                state: OutputState::Up,
                primary: true,
                sample_rate: 48_000,
                channels: 2,
                block_frames: Some(256),
                latency_ms: Some(11.5),
            },
            OutputStatus {
                name: "MOTU 828".into(),
                state: OutputState::Opening,
                primary: false,
                sample_rate: 48_000,
                channels: 2,
                block_frames: None,
                latency_ms: None,
            },
        ],
        log_dropped: 0,
        log_seq: 42,
        network_output_disabled: false,
        network_external_output_disabled: false,
        network_local_output_disabled: true,
        timecode_output_disabled: false,
        timecode_input_disabled: false,
        network_external_input_disabled: true,
        network_local_input_disabled: false,
    }
}

fn all_log_levels() -> [LogLevel; 4] {
    [
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
    ]
}

fn runtime(changes: Vec<RuntimeChange>) -> Sample {
    server(ServerMessage::Runtime { seq: 1, changes })
}

/// One fixture per variant (and per reason) of the nested enums Swift must decode.
fn extra_fixtures(add: &mut dyn FnMut(&str, Sample)) {
    let (c, _, l) = ids();
    let every = Request::SetAuditionWindows {
        open: true,
        every: true,
    };
    add(
        "request_set_audition_windows_every",
        client(request(310, every)),
    );
    let by_kind = Request::SetOutputOverrides {
        midi: Default::default(),
        network_disabled: false,
        network: Some(NetworkOutputOverrides {
            external_disabled: true,
            local_disabled: false,
        }),
        timecode_disabled: false,
    };
    add(
        "request_set_output_overrides_by_kind",
        client(request(312, by_kind)),
    );
    let over = TransportAction::Panic { over: Some(1.5) };
    add("transport_panic_over", client(transport(311, over)));
    for (id, name, to, of) in [
        (313, "pass", 1.25, ScrubOf::Pass),
        (314, "post_wait", 0.0, ScrubOf::PostWait),
    ] {
        let action = TransportAction::Scrub { cue: c, to, of };
        add(
            &format!("transport_scrub_{name}"),
            client(transport(id, action)),
        );
    }
    for (n, (name, action)) in audition_actions().into_iter().enumerate() {
        let name = format!("transport_{name}_audition");
        add(&name, client(transport(300 + n as u64, action)));
    }
    add(
        "runtime_auditioning",
        runtime(vec![
            RuntimeChange::Auditioning {
                cue: c,
                active: true,
            },
            RuntimeChange::Auditioning {
                cue: cue_id(11),
                active: false,
            },
        ]),
    );
    add(
        "runtime_preview_fading",
        runtime(vec![RuntimeChange::Preview {
            cue: cue_id(10),
            active: true,
            fading: true,
        }]),
    );
    let mut auditioning = snapshot();
    auditioning.auditioning = vec![c];
    auditioning.previews_fading = vec![cue_id(10)];
    auditioning.workspace.settings.audition = AuditionOutputs {
        audio: AuditionOutput::Patch(patch_id(1)),
        video: AuditionVideo::Window,
        network: AuditionOutput::Unchanged,
        ..AuditionOutputs::default()
    };
    add(
        "snapshot_auditioning",
        server(ServerMessage::Snapshot {
            snapshot: Box::new(auditioning),
        }),
    );
    let warnings = |w: WireWarning| server(ServerMessage::Warnings { warnings: vec![w] });
    for w in all_warnings() {
        if !matches!(
            w,
            WireWarning::GoIgnored { .. }
                | WireWarning::PreviewIgnored { .. }
                | WireWarning::PreviewFailed { .. }
        ) {
            add(&format!("warnings_{}", tag(&w)), warnings(w));
        }
    }
    // A device notice names its device, so a client can list one entry per device.
    add(
        "warnings_notice_device_lost",
        warnings(WireWarning::Notice {
            patch: None,
            code: "device_lost".into(),
            message: "audio device \"Scarlett 2i2\" is lost".into(),
            cue: None,
            device: Some("Scarlett 2i2".into()),
            count: None,
        }),
    );
    // A repeating notice says how often (an output device's dropouts so far).
    add(
        "warnings_notice_audio_dropouts",
        warnings(WireWarning::Notice {
            patch: None,
            code: "audio_dropouts".into(),
            message: "audio device \"Scarlett 2i2\" dropped out 3 time(s): gaps in its sound"
                .into(),
            cue: None,
            device: Some("Scarlett 2i2".into()),
            count: Some(3),
        }),
    );
    for (_, r) in go_table() {
        let name = format!("warnings_go_ignored_{}", tag(&r));
        add(
            &name,
            warnings(WireWarning::GoIgnored { list: l, reason: r }),
        );
    }
    for (_, r) in preview_table() {
        let name = format!("warnings_preview_ignored_{}", tag(&r));
        add(
            &name,
            warnings(WireWarning::PreviewIgnored { cue: c, reason: r }),
        );
    }
    for (_, r) in reason_table() {
        let name = format!("warnings_preview_failed_{}", tag(&r));
        add(
            &name,
            warnings(WireWarning::PreviewFailed { cue: c, reason: r }),
        );
    }
    for (_, p) in problem_table() {
        if !matches!(p, WireProblem::DeviceUnavailable { .. }) {
            let name = format!("runtime_problem_{}", tag(&p));
            add(
                &name,
                runtime(vec![RuntimeChange::Problems {
                    cue: c,
                    problems: vec![p],
                }]),
            );
        }
    }
    add(
        "runtime_problem_effect_missing_picture",
        runtime(vec![RuntimeChange::Problems {
            cue: c,
            problems: vec![WireProblem::EffectMissing {
                list: Medium::Picture,
                effect: EffectId(uuid::Uuid::from_u128(7)),
            }],
        }]),
    );
    for (_, resolution) in resolution_table() {
        let name = format!("runtime_problem_device_unavailable_{}", tag(&resolution));
        let problem = WireProblem::DeviceUnavailable {
            patch: patch_id(5),
            resolution,
        };
        add(
            &name,
            runtime(vec![RuntimeChange::Problems {
                cue: c,
                problems: vec![problem],
            }]),
        );
    }
    for (_, state) in state_table() {
        let name = format!("runtime_state_{}", tag(&state));
        add(
            &name,
            runtime(vec![RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: c,
                state,
                reason: None,
                tailing: false,
            }]),
        );
    }
    for (_, reason) in reason_table() {
        let name = format!("runtime_state_broken_{}", tag(&reason));
        let change = RuntimeChange::CueState {
            crossfade: Default::default(),
            cue: c,
            state: WireCueState::Broken,
            reason: Some(reason),
            tailing: false,
        };
        add(&name, runtime(vec![change]));
    }
    // A cue its lost device left paused (the only reason a paused state carries).
    add(
        "runtime_state_paused_device_lost",
        runtime(vec![RuntimeChange::CueState {
            crossfade: Default::default(),
            cue: c,
            state: WireCueState::Paused,
            reason: Some(WireBrokenReason::DeviceLost),
            tailing: false,
        }]),
    );
    for code in all_error_codes() {
        add(
            &format!("error_{}", tag(&code)),
            server(ServerMessage::refusal(code, "message")),
        );
    }
    for level in all_log_levels() {
        add(
            &format!("log_{}", tag(&level)),
            server(ServerMessage::Log {
                level,
                message: "message".into(),
            }),
        );
    }
}

/// One sample of every command that edits more than the cue tree, named for its
/// fixture.
/// A stage as the samples use it.
fn sample_stage() -> Stage {
    let mut stage = Stage::new(StageId(uuid::Uuid::from_u128(0x80)), "Stage 1", 1920, 1080);
    stage.keep_black = true;
    stage.layer = 10;
    stage.regions = vec![sample_region()];
    stage
}

fn sample_route() -> OutputRoute {
    let mut route = OutputRoute::new(RouteId(uuid::Uuid::from_u128(0x90)), "Output 1", 1920, 1080);
    route.rotation = 90;
    route.scaling = RouteScaling::Fit;
    route.rear_projection = true;
    route
}

fn sample_region() -> Region {
    Region {
        id: RegionId(uuid::Uuid::from_u128(0xa0)),
        route: Some(sample_route().id),
        x: 0,
        y: 0,
        width: 960,
        height: 1080,
        blend: Default::default(),
        warp: None,
    }
}

fn model_commands() -> Vec<(String, Command)> {
    let net = NetworkPatch {
        id: net_id(4),
        name: "Lights".into(),
        host: "10.0.0.7".into(),
        port: 8000,
        protocol: NetworkProtocol::Udp,
        interface: Some("en0".into()),
        message: Default::default(),
    };
    vec![
        (
            "add_patch",
            Command::AddPatch {
                index: 1,
                patch: patch(2, 4),
            },
        ),
        (
            "remove_patch",
            Command::RemovePatch {
                id: patch_id(2),
                even_if_used: false,
            },
        ),
        (
            "remove_patch_even_if_used",
            Command::RemovePatch {
                id: patch_id(2),
                even_if_used: true,
            },
        ),
        (
            "move_patch",
            Command::MovePatch {
                id: patch_id(2),
                index: 0,
            },
        ),
        (
            "add_network_patch",
            Command::AddNetworkPatch {
                index: 0,
                patch: net,
            },
        ),
        (
            "remove_network_patch",
            Command::RemoveNetworkPatch {
                id: net_id(4),
                even_if_used: false,
            },
        ),
        (
            "move_network_patch",
            Command::MoveNetworkPatch {
                id: net_id(4),
                index: 0,
            },
        ),
        (
            "add_cue_list",
            Command::AddCueList {
                index: 1,
                id: list_id(5),
                name: "Understudy".into(),
            },
        ),
        ("remove_cue_list", Command::RemoveCueList { id: list_id(5) }),
        (
            "move_cue_list",
            Command::MoveCueList {
                id: list_id(5),
                index: 0,
            },
        ),
        (
            "rename_cue_list",
            Command::RenameCueList {
                id: list_id(5),
                name: "Act 2".into(),
            },
        ),
        (
            "set_cue_list_number",
            Command::SetCueListNumber {
                id: list_id(5),
                number: Some("A".into()),
            },
        ),
        (
            "add_cart",
            Command::AddCart {
                index: 1,
                id: list_id(6),
                name: "Cue Cart".into(),
                grid: CartGrid {
                    rows: 4,
                    columns: 4,
                },
            },
        ),
        (
            "set_cart_grid",
            Command::SetCartGrid {
                id: list_id(6),
                grid: CartGrid {
                    rows: 15,
                    columns: 2,
                },
            },
        ),
        (
            "set_cue_list_timecode",
            Command::SetCueListTimecode {
                id: list_id(5),
                timecode: TimecodeSync {
                    sync: true,
                    kind: TimecodeKind::Ltc,
                    format: TimecodeFormat::Fps25,
                    input_patch: Some(input_id(1)),
                    channel: 2,
                    midi_device: Some("Timecode In".into()),
                    on_start: TimecodeStart::Lookback,
                    lookback: 5.0,
                    on_stop: TimecodeStop::Stop,
                    freewheel: 0.5,
                },
            },
        ),
        (
            "set_cue_template",
            Command::SetCueTemplate {
                kind: "wait".into(),
                template: Some(Box::new({
                    let mut template = cue(40, CueKind::Wait { duration: 8.0 });
                    template.triggers.hotkey_enabled = false;
                    template
                })),
            },
        ),
        (
            "set_cue_template_reset",
            Command::SetCueTemplate {
                kind: "audio".into(),
                template: None,
            },
        ),
        (
            "set_cue_template_property",
            Command::SetCueTemplateProperty {
                kind: "wait".into(),
                property: CueProperty::PreWait { value: 2.0 },
            },
        ),
        (
            "rename_workspace",
            Command::RenameWorkspace {
                name: "Hamlet".into(),
            },
        ),
        (
            "add_osc_passcode",
            Command::AddOscPasscode {
                index: 1,
                passcode: "4821".into(),
                rights: OscRights {
                    view: true,
                    edit: true,
                    control: false,
                },
            },
        ),
        (
            "remove_osc_passcode",
            Command::RemoveOscPasscode {
                passcode: "4821".into(),
            },
        ),
        (
            "set_osc_rights_passcode",
            Command::SetOscRights {
                target: OscRightsTarget::Passcode {
                    passcode: "4821".into(),
                },
                rights: OscRights::ALL,
            },
        ),
        (
            "set_osc_rights_no_passcode",
            Command::SetOscRights {
                target: OscRightsTarget::NoPasscode,
                rights: OscRights::NONE,
            },
        ),
        (
            "set_cue_list_property",
            Command::SetCueListProperty {
                id: list_id(5),
                property: CueProperty::Triggers {
                    value: sample_list_settings().triggers,
                },
            },
        ),
    ]
    .into_iter()
    .map(|(name, command)| (name.to_owned(), command))
    .chain(property_commands())
    .collect()
}

fn effect_id(n: u128) -> EffectId {
    EffectId(uuid::Uuid::from_u128(n))
}

/// A crossfade with a point on one curve and both sides' ends moved.
fn sample_crossfade() -> PlaylistCrossfade {
    PlaylistCrossfade {
        on: true,
        duration: 5.0,
        fade_out: CrossfadeSide {
            shape: CurveShape {
                kind: CurveType::Linear,
                parameter: 1.0,
                points: Vec::new(),
            },
            start: 0.25,
            end: 1.0,
        },
        fade_in: CrossfadeSide {
            shape: CurveShape {
                kind: CurveType::Custom,
                parameter: 1.0,
                points: vec![CurvePoint { t: 0.5, v: 0.75 }],
            },
            start: 0.0,
            end: 0.75,
        },
    }
}

/// One of openLab's own and a plug-in, which it does not have.
fn sample_effects() -> Effects {
    let plugin = serde_json::json!({
        "id": effect_id(2), "on": false, "kind": "plugin",
        "params": {
            "format": "vst3", "identifier": "ABCDEF", "name": "Room", "state": "c3RhdGU=",
        },
    });
    let mut effects = vec![Effect::new(effect_id(1), EffectKind::Eq)];
    effects.push(serde_json::from_value(plugin).unwrap());
    effects.into()
}

/// Every row of the audition outputs, with each shape its value has.
fn audition_rows() -> Vec<AuditionRow> {
    vec![
        AuditionRow::Audio {
            value: AuditionOutput::Patch(patch_id(1)),
        },
        AuditionRow::Video {
            value: AuditionVideo::Stage(sample_stage().id),
        },
        AuditionRow::Midi {
            value: AuditionOutput::None,
        },
        AuditionRow::Timecode {
            value: AuditionOutput::Unchanged,
        },
        AuditionRow::Network {
            value: AuditionOutput::Patch(net_id(1)),
        },
        AuditionRow::PatchCues {
            value: AuditionPatchCues::Unchanged,
        },
    ]
}

/// One sample of every tagged variant of the setting and property enums, named by its tag.
fn property_commands() -> Vec<(String, Command)> {
    let settings = [
        WorkspaceSetting::MinGoInterval { value: 2.0 },
        WorkspaceSetting::PanicDuration { value: 1.5 },
        WorkspaceSetting::Autosave { value: true },
        WorkspaceSetting::BackupAutomatically { value: true },
        WorkspaceSetting::BackupBeforeSaving { value: false },
        WorkspaceSetting::RotateBackups { value: true },
        WorkspaceSetting::OscPort { value: 53010 },
        WorkspaceSetting::OscTextPort { value: 53600 },
        WorkspaceSetting::OscControl {
            action: OscControlAction::PanicAll,
            address: Some("/btn/7".into()),
        },
        WorkspaceSetting::ActiveCuesNewestTop { value: true },
        WorkspaceSetting::OutputMaxDb { value: 0.0 },
        WorkspaceSetting::OutputMinDb { value: -80.0 },
        WorkspaceSetting::Hotkey {
            key: TransportKey::PauseAll,
            value: Some(Hotkey {
                key: "f1".into(),
                modifiers: Modifiers::default(),
            }),
        },
        WorkspaceSetting::Hotkeys {
            value: Box::new(TransportHotkeys {
                load_selected: Some(Hotkey {
                    key: "f2".into(),
                    modifiers: Modifiers::default(),
                }),
                ..TransportHotkeys::default()
            }),
        },
        WorkspaceSetting::AutoNumberIncrement { value: 0.5 },
        WorkspaceSetting::NewCuesAutoLoad { value: true },
        WorkspaceSetting::CueListRowSize {
            value: RowSize::Large,
        },
        WorkspaceSetting::CartTileSize {
            value: RowSize::Small,
        },
        WorkspaceSetting::ToolboxOrder {
            value: vec!["video".into(), "audio".into()],
        },
        WorkspaceSetting::OpenCue {
            on: true,
            cue: Some(cue_id(5)),
        },
        WorkspaceSetting::CloseCue {
            on: false,
            cue: None,
        },
        WorkspaceSetting::MidiControls {
            value: Box::new(openlab_core::MidiControls {
                channel: Some(3),
                musical: true,
                controls: vec![openlab_core::MidiControl {
                    action: OscControlAction::Go,
                    command: openlab_core::MidiCommand::NoteOn,
                    byte1: openlab_core::ByteMatch::Is(60),
                    byte2: openlab_core::ByteMatch::Above(0),
                }],
                msc: true,
                msc_device_id: 5,
            }),
        },
        WorkspaceSetting::LogMidiIn { value: true },
        WorkspaceSetting::LogMidiOut { value: true },
    ];
    let properties = [
        PatchProperty::Name {
            value: "FOH".into(),
        },
        PatchProperty::MasterDb { value: -3.0 },
        PatchProperty::OutputLevel {
            output: 1,
            value: -3.0,
        },
        PatchProperty::OutputMute {
            output: 0,
            value: true,
        },
        PatchProperty::OutputPolarity {
            output: 0,
            value: true,
        },
        PatchProperty::OutputName {
            output: 1,
            value: "Sub".into(),
        },
        PatchProperty::ChannelCount { value: 6 },
        PatchProperty::Outputs {
            value: vec![patch_output(); 2],
        },
        PatchProperty::Crosspoint {
            output: 0,
            device_output: 3,
            value: Some(-6.0),
        },
        PatchProperty::Crosspoints {
            value: vec![
                PatchCrosspoint {
                    output: 0,
                    device_output: 2,
                    db: -6.0,
                },
                PatchCrosspoint {
                    output: 1,
                    device_output: 0,
                    db: -120.0,
                },
            ],
        },
        PatchProperty::DeviceOutputLevel {
            device_output: 2,
            value: -10.0,
        },
        PatchProperty::DeviceOutputMute {
            device_output: 3,
            value: true,
        },
        PatchProperty::DeviceOutputSolo {
            device_output: 3,
            value: true,
        },
        PatchProperty::DeviceOutputs {
            value: vec![DeviceOutputLevel {
                device_output: 1,
                level_db: -3.0,
                mute: true,
                solo: true,
                chain: Default::default(),
            }],
        },
        PatchProperty::Effects {
            at: PatchPlace::Output { output: 1 },
            value: sample_effects(),
        },
        PatchProperty::EditEffects {
            at: PatchPlace::DeviceOutput { device_output: 3 },
            edit: EffectEdit::Remove { id: effect_id(1) },
        },
        PatchProperty::Channels {
            at: PatchPlace::Output { output: 0 },
            value: 2,
        },
    ];
    let network = [
        NetworkPatchProperty::Name {
            value: "Lights".into(),
        },
        NetworkPatchProperty::Host {
            value: "192.168.1.9".into(),
        },
        NetworkPatchProperty::Port { value: 65535 },
        NetworkPatchProperty::Protocol {
            value: NetworkProtocol::Tcp,
        },
        NetworkPatchProperty::Interface {
            value: Some("en0".into()),
        },
        NetworkPatchProperty::Message {
            value: openlab_core::NetworkMessageType::Text,
        },
    ];
    let mut out = Vec::new();
    out.extend(audition_rows().into_iter().map(|row| {
        let setting = WorkspaceSetting::Audition { row };
        let name = format!("set_workspace_setting_audition_{}", row.name());
        (name, Command::SetWorkspaceSetting { setting })
    }));
    for setting in settings {
        out.push((
            format!("set_workspace_setting_{}", tag(&setting)),
            Command::SetWorkspaceSetting { setting },
        ));
    }
    for property in properties {
        out.push((
            format!("set_patch_property_{}", tag(&property)),
            Command::SetPatchProperty {
                id: patch_id(2),
                property,
            },
        ));
    }
    for property in network {
        out.push((
            format!("set_network_patch_property_{}", tag(&property)),
            Command::SetNetworkPatchProperty {
                id: net_id(4),
                property,
            },
        ));
    }
    let midi_patch = openlab_core::MidiPatch {
        id: openlab_core::MidiPatchId(uuid::Uuid::from_u128(0x51)),
        name: "Desk".into(),
        device: Some("IAC Driver Bus 1".into()),
    };
    out.push((
        "add_midi_patch".into(),
        Command::AddMidiPatch {
            index: 0,
            patch: midi_patch.clone(),
        },
    ));
    out.push((
        "remove_midi_patch".into(),
        Command::RemoveMidiPatch {
            id: midi_patch.id,
            even_if_used: false,
        },
    ));
    out.push((
        "move_midi_patch".into(),
        Command::MoveMidiPatch {
            id: midi_patch.id,
            index: 1,
        },
    ));
    for property in [
        openlab_core::MidiPatchProperty::Name {
            value: "Desk 2".into(),
        },
        openlab_core::MidiPatchProperty::Device { value: None },
    ] {
        out.push((
            format!("set_midi_patch_property_{}", tag(&property)),
            Command::SetMidiPatchProperty {
                id: midi_patch.id,
                property,
            },
        ));
    }
    let input_patch = openlab_core::InputPatch {
        id: openlab_core::InputPatchId(uuid::Uuid::from_u128(0x61)),
        name: "Band".into(),
        device: openlab_core::InputDevice::Named {
            name: "USB Interface".into(),
        },
    };
    out.push((
        "add_input_patch".into(),
        Command::AddInputPatch {
            index: 0,
            patch: input_patch.clone(),
        },
    ));
    out.push((
        "remove_input_patch".into(),
        Command::RemoveInputPatch {
            id: input_patch.id,
            even_if_used: false,
        },
    ));
    out.push((
        "move_input_patch".into(),
        Command::MoveInputPatch {
            id: input_patch.id,
            index: 1,
        },
    ));
    for property in [
        openlab_core::InputPatchProperty::Name {
            value: "Band 2".into(),
        },
        openlab_core::InputPatchProperty::Device {
            value: openlab_core::InputDevice::System,
        },
    ] {
        out.push((
            format!("set_input_patch_property_{}", tag(&property)),
            Command::SetInputPatchProperty {
                id: input_patch.id,
                property,
            },
        ));
    }
    out.push((
        "add_stage".into(),
        Command::AddStage {
            index: 0,
            stage: sample_stage(),
        },
    ));
    out.push((
        "remove_stage".into(),
        Command::RemoveStage {
            id: sample_stage().id,
        },
    ));
    out.push((
        "move_stage".into(),
        Command::MoveStage {
            id: sample_stage().id,
            index: 1,
        },
    ));
    for property in [
        StageProperty::Name {
            value: "Cyc".into(),
        },
        StageProperty::Size {
            width: 3840,
            height: 2160,
            regions: None,
        },
        StageProperty::KeepBlack { value: true },
        StageProperty::Layer { value: 100 },
    ] {
        out.push((
            format!("set_stage_property_{}", tag(&property)),
            Command::SetStageProperty {
                id: sample_stage().id,
                property,
            },
        ));
    }
    out.push((
        "set_stage_property_size_with_regions".into(),
        Command::SetStageProperty {
            id: sample_stage().id,
            property: StageProperty::Size {
                width: 3840,
                height: 1080,
                regions: Some(vec![sample_region()]),
            },
        },
    ));
    out.push((
        "add_route".into(),
        Command::AddRoute {
            index: 0,
            route: sample_route(),
            regions: vec![sample_region().id],
        },
    ));
    out.push((
        "remove_route".into(),
        Command::RemoveRoute {
            id: sample_route().id,
        },
    ));
    out.push((
        "move_route".into(),
        Command::MoveRoute {
            id: sample_route().id,
            index: 1,
        },
    ));
    for property in [
        RouteProperty::Name {
            value: "Projector".into(),
        },
        RouteProperty::Size {
            width: 1280,
            height: 1024,
        },
        RouteProperty::Rotation { value: 270 },
        RouteProperty::Scaling {
            value: RouteScaling::Centre,
        },
        RouteProperty::RearProjection { value: true },
        RouteProperty::GuideColour {
            value: Some(openlab_core::GuideColour([0xff, 0x82, 0x00])),
        },
        RouteProperty::WarpKind {
            value: WarpKind::Bezier,
        },
    ] {
        out.push((
            format!("set_route_property_{}", tag(&property)),
            Command::SetRouteProperty {
                id: sample_route().id,
                property,
            },
        ));
    }
    out.push((
        "add_region".into(),
        Command::AddRegion {
            stage: sample_stage().id,
            index: 1,
            region: sample_region(),
        },
    ));
    out.push((
        "remove_region".into(),
        Command::RemoveRegion {
            stage: sample_stage().id,
            id: sample_region().id,
        },
    ));
    for property in [
        RegionProperty::Bounds {
            x: 960,
            y: 0,
            width: 960,
            height: 540,
            blend: None,
        },
        RegionProperty::Route { value: None },
        RegionProperty::Warp {
            value: Some({
                let mut w = Warp::identity(1, 1);
                w.points[3] = [800_000, 150_000];
                w.straighten();
                w
            }),
        },
        RegionProperty::MeshSplits {
            columns: 4,
            rows: 2,
        },
    ] {
        out.push((
            format!("set_region_property_{}", tag(&property)),
            Command::SetRegionProperty {
                stage: sample_stage().id,
                id: sample_region().id,
                property,
            },
        ));
    }
    out
}

const MODEL_COMMAND_COUNT: usize = 43;
/// Index of a model command; `None` for the cue-tree commands. Exhaustive, so a new command
/// stops compiling here until it has an index and a sample in [`model_commands`].
fn model_command_idx(c: &Command) -> Option<usize> {
    Some(match c {
        Command::AddCue { .. }
        | Command::Paste { .. }
        | Command::PasteClipboard { .. }
        | Command::RemoveCue { .. }
        | Command::MoveCue { .. }
        | Command::ReparentCue { .. }
        | Command::SetCueProperty { .. }
        | Command::BatchSet { .. }
        | Command::SetCueNumbers { .. }
        | Command::Renumber { .. }
        | Command::MoveCartCue { .. }
        | Command::SwapCartCues { .. }
        | Command::Transaction { .. } => return None,
        Command::SetWorkspaceSetting { .. } => 0,
        Command::AddPatch { .. } => 1,
        Command::RemovePatch { .. } => 2,
        Command::MovePatch { .. } => 3,
        Command::SetPatchProperty { .. } => 4,
        Command::AddNetworkPatch { .. } => 5,
        Command::RemoveNetworkPatch { .. } => 6,
        Command::MoveNetworkPatch { .. } => 7,
        Command::SetNetworkPatchProperty { .. } => 8,
        Command::AddCueList { .. } => 9,
        Command::RemoveCueList { .. } => 10,
        Command::MoveCueList { .. } => 11,
        Command::RenameCueList { .. } => 12,
        Command::AddOscPasscode { .. } => 13,
        Command::RemoveOscPasscode { .. } => 14,
        Command::SetOscRights { .. } => 15,
        Command::RenameWorkspace { .. } => 16,
        Command::AddStage { .. } => 17,
        Command::RemoveStage { .. } => 18,
        Command::MoveStage { .. } => 19,
        Command::SetStageProperty { .. } => 20,
        Command::AddRoute { .. } => 21,
        Command::RemoveRoute { .. } => 22,
        Command::MoveRoute { .. } => 23,
        Command::SetRouteProperty { .. } => 24,
        Command::AddRegion { .. } => 25,
        Command::RemoveRegion { .. } => 26,
        Command::SetRegionProperty { .. } => 27,
        Command::SetCueListNumber { .. } => 28,
        Command::SetCueTemplate { .. } => 29,
        Command::SetCueTemplateProperty { .. } => 30,
        Command::AddMidiPatch { .. } => 31,
        Command::RemoveMidiPatch { .. } => 32,
        Command::MoveMidiPatch { .. } => 33,
        Command::SetMidiPatchProperty { .. } => 34,
        Command::AddInputPatch { .. } => 35,
        Command::RemoveInputPatch { .. } => 36,
        Command::MoveInputPatch { .. } => 37,
        Command::SetInputPatchProperty { .. } => 38,
        Command::SetCueListTimecode { .. } => 39,
        Command::AddCart { .. } => 40,
        Command::SetCartGrid { .. } => 41,
        Command::SetCueListProperty { .. } => 42,
    })
}

#[test]
fn every_model_command_and_nested_shape_has_a_fixture_sample() {
    assert_covered(
        "model commands",
        model_commands()
            .iter()
            .filter_map(|(_, c)| model_command_idx(c)),
        MODEL_COMMAND_COUNT,
    );
    let tags: BTreeSet<String> = model_commands().iter().map(|(_, c)| tag(c)).collect();
    assert_eq!(tags.len(), MODEL_COMMAND_COUNT);
}

#[test]
fn the_default_even_if_used_is_left_out_and_read_back() {
    let json = serde_json::to_value(Command::RemovePatch {
        id: patch_id(2),
        even_if_used: false,
    })
    .unwrap();
    assert!(json.get("even_if_used").is_none());
    let back: Command = serde_json::from_value(json).unwrap();
    assert_eq!(
        back,
        Command::RemovePatch {
            id: patch_id(2),
            even_if_used: false
        }
    );
}

#[test]
fn a_coalesce_key_round_trips_and_is_optional() {
    let msg = ClientMessage::Command {
        id: rid(9),
        command: Box::new(Command::RenameCueList {
            id: list_id(5),
            name: "x".into(),
        }),
        coalesce: Some("rename:1".into()),
    };
    let text = encode_client(&msg).unwrap();
    assert_eq!(decode_client(&text).unwrap(), msg);
    let no_key = text.replace(r#","coalesce":"rename:1""#, "");
    assert!(!no_key.contains("coalesce"));
    match decode_client(&no_key).unwrap() {
        ClientMessage::Command { coalesce, .. } => assert_eq!(coalesce, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_nested_enum_variant_has_a_fixture_sample() {
    assert_covered(
        "WireWarning",
        all_warnings().iter().map(wire_warning_idx),
        WIRE_WARNING_COUNT,
    );
    assert_covered(
        "WireProblem",
        problem_table().iter().map(|(_, w)| wire_problem_idx(w)),
        ENGINE_PROBLEM_COUNT,
    );
    assert_covered(
        "WireResolution",
        resolution_table()
            .iter()
            .map(|(_, w)| wire_resolution_idx(w)),
        RESOLUTION_COUNT,
    );
    assert_covered(
        "ErrorCode",
        all_error_codes().into_iter().map(error_code_idx),
        ERROR_CODE_COUNT,
    );
    assert_covered(
        "LogKind",
        all_log_kinds().into_iter().map(log_kind_idx),
        LOG_KIND_COUNT,
    );
    assert_covered(
        "LogLevel",
        all_log_levels().into_iter().map(log_level_idx),
        LOG_LEVEL_COUNT,
    );
    // And each sample is in the committed fixture set.
    let names: BTreeSet<String> = fixtures().into_iter().map(|(n, _)| n).collect();
    for w in all_warnings() {
        let t = tag(&w);
        assert!(
            names
                .iter()
                .any(|n| n.starts_with(&format!("server/warnings_{t}"))),
            "{t}"
        );
    }
    for (_, p) in problem_table() {
        let t = tag(&p);
        assert!(
            names
                .iter()
                .any(|n| n.starts_with(&format!("server/runtime_problem_{t}"))),
            "{t}"
        );
    }
    for (_, r) in resolution_table() {
        assert!(names.contains(&format!(
            "server/runtime_problem_device_unavailable_{}",
            tag(&r)
        )));
    }
    // 9 states + 3 broken reasons, 11 error codes, 4 log levels.
    for (_, s) in state_table() {
        assert!(names.contains(&format!("server/runtime_state_{}", tag(&s))));
    }
    for code in all_error_codes() {
        assert!(names.contains(&format!("server/error_{}", tag(&code))));
    }
}

#[test]
fn every_engine_warning_maps_to_its_wire_form() {
    let rate = NonZeroU32::new(48_000).unwrap();
    let table = warning_table();
    assert_covered(
        "EngineWarning",
        table
            .iter()
            .chain(&audition_notices())
            .map(|(e, _)| engine_warning_idx(e)),
        ENGINE_WARNING_COUNT,
    );
    for (engine, wire) in audition_notices() {
        assert_eq!(WireWarning::from_engine(&engine, rate), wire, "{engine:?}");
    }
    for (engine, wire) in &table {
        assert_eq!(&WireWarning::from_engine(engine, rate), wire, "{engine:?}");
        // The wire form keeps the engine's variant name as its tag (snake case).
        assert_eq!(wire_warning_idx(wire), engine_warning_idx(engine));
    }
}

#[test]
fn every_problem_resolution_state_and_reason_maps_to_its_wire_form() {
    let problems = problem_table();
    assert_covered(
        "CueProblem",
        problems.iter().map(|(e, _)| engine_problem_idx(e)),
        ENGINE_PROBLEM_COUNT,
    );
    for (engine, wire) in &problems {
        assert_eq!(&WireProblem::from(engine), wire, "{engine:?}");
        assert_eq!(wire_problem_idx(wire), engine_problem_idx(engine));
    }
    let resolutions = resolution_table();
    assert_covered(
        "PatchResolution",
        resolutions.iter().map(|(e, _)| engine_resolution_idx(e)),
        RESOLUTION_COUNT,
    );
    for (engine, wire) in &resolutions {
        assert_eq!(&WireResolution::from(engine), wire, "{engine:?}");
    }
    assert_covered(
        "CueState",
        state_table().iter().map(|(e, _)| engine_state_idx(*e)),
        STATE_COUNT,
    );
    for (engine, wire) in state_table() {
        assert_eq!(WireCueState::from(engine), wire);
    }
    assert_covered(
        "BrokenReason",
        reason_table().iter().map(|(e, _)| engine_reason_idx(*e)),
        REASON_COUNT,
    );
    for (engine, wire) in reason_table() {
        assert_eq!(WireBrokenReason::from(engine), wire);
    }
    assert_covered(
        "GoIgnoredReason",
        go_table().iter().map(|(e, _)| engine_go_idx(*e)),
        GO_IGNORED_COUNT,
    );
    for (engine, wire) in go_table() {
        assert_eq!(WireGoIgnored::from(engine), wire);
    }
    assert_covered(
        "PreviewIgnoredReason",
        preview_table().iter().map(|(e, _)| engine_preview_idx(*e)),
        PREVIEW_IGNORED_COUNT,
    );
    for (engine, wire) in preview_table() {
        assert_eq!(WirePreviewIgnored::from(engine), wire);
    }
}

#[test]
fn a_broken_state_change_carries_the_engines_reason() {
    let c = cue_id(1);
    let ws = workspace(vec![cue(1, audio())]);
    // A playing cue its lost device stopped shows paused, with the device as its reason.
    for (reason, state, wire) in [
        (
            BrokenReason::StreamFailed,
            WireCueState::Broken,
            WireBrokenReason::StreamFailed,
        ),
        (
            BrokenReason::DeviceLost,
            WireCueState::Paused,
            WireBrokenReason::DeviceLost,
        ),
    ] {
        let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
        let mut last = None;
        handle_as_binary(&mut engine, &ws, &mut last, Input::Start { cue: c }, 0);
        let run = engine.run_of(c).unwrap();
        let actions = handle_as_binary(
            &mut engine,
            &ws,
            &mut last,
            Input::ActionFailed {
                cue: c,
                run,
                reason,
            },
            10,
        );
        let changes: Vec<_> = actions
            .iter()
            .filter_map(|a| RuntimeChange::from_action(a, &engine))
            .collect();
        assert!(
            changes.contains(&RuntimeChange::CueState {
                crossfade: Default::default(),
                cue: c,
                state,
                reason: Some(wire),
                tailing: false,
            }),
            "{changes:?}"
        );
        // An ordinary pause carries no reason.
        if state == WireCueState::Paused {
            handle_as_binary(&mut engine, &ws, &mut last, Input::Resume { cue: c }, 20);
            handle_as_binary(&mut engine, &ws, &mut last, Input::Start { cue: c }, 30);
            let actions =
                handle_as_binary(&mut engine, &ws, &mut last, Input::Pause { cue: c }, 40);
            let changes: Vec<_> = actions
                .iter()
                .filter_map(|a| RuntimeChange::from_action(a, &engine))
                .collect();
            assert!(
                changes.contains(&RuntimeChange::CueState {
                    crossfade: Default::default(),
                    cue: c,
                    state: WireCueState::Paused,
                    reason: None,
                    tailing: false,
                }),
                "{changes:?}"
            );
        }
    }
    // A cue broken only by static problems has no run-time reason.
    let ws = workspace(vec![cue(1, fade(99))]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    let mut last = None;
    let actions = handle_as_binary(&mut engine, &ws, &mut last, Input::Tick, 0);
    let broken: Vec<_> = actions
        .iter()
        .filter_map(|a| RuntimeChange::from_action(a, &engine))
        .filter(|c| {
            matches!(
                c,
                RuntimeChange::CueState {
                    state: WireCueState::Broken,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(
        broken,
        vec![RuntimeChange::CueState {
            crossfade: Default::default(),
            cue: c,
            state: WireCueState::Broken,
            reason: None,
            tailing: false,
        }]
    );
    // A reason is only ever attached to a broken state.
    let running = Action::StateChanged {
        cue: c,
        state: CueState::Running,
        at: 0,
    };
    assert_eq!(
        RuntimeChange::from_action(&running, &engine),
        Some(RuntimeChange::CueState {
            crossfade: Default::default(),
            cue: c,
            state: WireCueState::Running,
            reason: None,
            tailing: false,
        })
    );
}

// ---- Property: decode(encode(x)) == x for generated client messages ----

fn arb_cue() -> impl Strategy<Value = CueId> {
    any::<u128>().prop_map(cue_id)
}

fn arb_list() -> impl Strategy<Value = CueListId> {
    any::<u128>().prop_map(list_id)
}

fn arb_time() -> impl Strategy<Value = f64> {
    prop_oneof![
        Just(0.0),
        0.0f64..1e7,
        any::<f64>()
            .prop_map(f64::abs)
            .prop_filter("finite", |v| v.is_finite())
    ]
}

fn arb_text() -> impl Strategy<Value = String> {
    prop_oneof!["[a-z0-9 ]{0,12}", "\\PC{0,12}"]
}

/// A path `open`, `save_as` and `relink` accept.
fn arb_abs_path() -> impl Strategy<Value = String> {
    "/\\PC{0,40}"
}

fn arb_action() -> impl Strategy<Value = TransportAction> {
    prop_oneof![
        (arb_list(), any::<bool>())
            .prop_map(|(list, audition)| TransportAction::Go { list, audition }),
        Just(TransportAction::PANIC),
        Just(TransportAction::PauseAll),
        Just(TransportAction::ResumeAll),
        Just(TransportAction::ResetAll),
        (arb_list(), proptest::option::of(arb_cue()))
            .prop_map(|(list, cue)| TransportAction::SetPlayhead { list, cue }),
        (arb_list(), arb_text())
            .prop_map(|(list, number)| TransportAction::SetPlayheadByNumber { list, number }),
        arb_list().prop_map(|list| TransportAction::PlayheadNext { list }),
        arb_list().prop_map(|list| TransportAction::PlayheadNextSequence { list }),
        arb_list().prop_map(|list| TransportAction::PlayheadPreviousSequence { list }),
        arb_list().prop_map(|list| TransportAction::PlayheadPrevious { list }),
        arb_list().prop_map(|list| TransportAction::StartList { list }),
        arb_list().prop_map(|list| TransportAction::ListTriggerReleased { list }),
        (arb_cue(), any::<bool>())
            .prop_map(|(cue, audition)| TransportAction::Start { cue, audition }),
        (arb_cue(), proptest::option::of(arb_time())).prop_map(|(cue, d)| TransportAction::Stop {
            cue,
            fade_out: d.map(|duration| FadeSpec {
                duration,
                curve: FadeCurve::Linear
            })
        }),
        arb_cue().prop_map(|cue| TransportAction::HardStop { cue }),
        arb_cue().prop_map(|cue| TransportAction::PanicCue { cue }),
        (arb_list(), arb_cue(), any::<bool>()).prop_map(|(list, cue, audition)| {
            TransportAction::GoFrom {
                list,
                cue,
                audition,
            }
        }),
        (arb_list(), arb_cue(), any::<u64>(), any::<bool>()).prop_map(|(list, cue, rev, on)| {
            TransportAction::GoSeen {
                list,
                cue: on.then_some(cue),
                rev,
                pending: u32::from(on),
                audition: !on,
            }
        }),
        Just(TransportAction::StopAll),
        Just(TransportAction::HardStopAll),
        arb_cue().prop_map(|cue| TransportAction::Pause { cue }),
        arb_cue().prop_map(|cue| TransportAction::Resume { cue }),
        (arb_cue(), arb_time()).prop_map(|(cue, at)| TransportAction::Load { cue, at }),
        (arb_cue(), arb_time()).prop_map(|(cue, position)| TransportAction::Seek { cue, position }),
        (
            arb_cue(),
            arb_time(),
            prop::sample::select(vec![ScrubOf::Action, ScrubOf::Pass, ScrubOf::PostWait])
        )
            .prop_map(|(cue, to, of)| TransportAction::Scrub { cue, to, of }),
        arb_cue().prop_map(|cue| TransportAction::Reset { cue }),
        arb_cue().prop_map(|cue| TransportAction::TriggerReleased { cue }),
        arb_cue().prop_map(|cue| TransportAction::RevertFade { cue }),
        (arb_cue(), any::<bool>())
            .prop_map(|(cue, audition)| TransportAction::Preview { cue, audition }),
        proptest::option::of(arb_cue()).prop_map(|cue| TransportAction::StopPreview { cue }),
        // Distinct cues: a batch naming one twice is refused by design.
        (
            proptest::collection::btree_set(any::<u128>(), 1..8),
            arb_time()
        )
            .prop_map(|(cues, at)| TransportAction::Batch {
                actions: cues
                    .into_iter()
                    .map(|n| match n % 3 {
                        0 => TransportAction::Start {
                            cue: cue_id(n),
                            audition: false
                        },
                        1 => TransportAction::Load { cue: cue_id(n), at },
                        _ => TransportAction::HardStop { cue: cue_id(n) },
                    })
                    .collect(),
            }),
    ]
}

fn arb_standby() -> impl Strategy<Value = Standby> {
    (
        prop::collection::vec((any::<u128>(), proptest::option::of(any::<u128>())), 0..4),
        proptest::option::of(any::<u128>()),
        proptest::option::of(any::<i64>()),
    )
        .prop_map(|(heads, active, last_heard_ms)| Standby {
            playheads: heads
                .into_iter()
                .map(|(list, cue)| StandbyHead {
                    list: list_id(list),
                    cue: cue.map(cue_id),
                })
                .collect(),
            active_list: active.map(list_id),
            last_heard_ms,
        })
}

fn arb_request() -> impl Strategy<Value = Request> {
    prop_oneof![
        Just(Request::New {}),
        (
            arb_abs_path(),
            proptest::option::of(prop_oneof![
                Just(RecoveryChoice::Restore),
                Just(RecoveryChoice::Ignore)
            ]),
            proptest::option::of(arb_standby())
        )
            .prop_map(|(path, recovery, standby)| Request::Open {
                path,
                recovery,
                standby: standby.map(Box::new)
            }),
        (
            any::<u128>(),
            proptest::option::of("[0-9a-f]{16}"),
            proptest::option::of(any::<i64>()),
            proptest::option::of(arb_standby()),
        )
            .prop_map(|(id, path_hash, modified_ms, standby)| {
                Request::OpenRecovery {
                    workspace_id: workspace_id(id),
                    path_hash,
                    modified_ms,
                    standby: standby.map(Box::new),
                }
            }),
        Just(Request::ScanRecovery),
        Just(Request::ListTemplates),
        (".{0,12}", any::<bool>())
            .prop_map(|(name, replace)| Request::SaveTemplate { name, replace }),
        proptest::option::of(".{0,12}").prop_map(|name| Request::NewFromTemplate { name }),
        (".{0,12}", ".{0,12}")
            .prop_map(|(name, new_name)| Request::RenameTemplate { name, new_name }),
        ".{0,12}".prop_map(|name| Request::DeleteTemplate { name }),
        proptest::option::of(".{0,12}").prop_map(|name| Request::SetDefaultTemplate { name }),
        (
            any::<u128>(),
            proptest::option::of("[0-9a-f]{16}"),
            proptest::option::of(any::<i64>()),
        )
            .prop_map(|(id, path_hash, modified_ms)| {
                Request::DiscardRecovery {
                    workspace_id: workspace_id(id),
                    path_hash,
                    modified_ms,
                }
            }),
        Just(Request::Save),
        arb_abs_path().prop_map(|path| Request::SaveAs { path }),
        arb_abs_path().prop_map(|folder| Request::Relink {
            folder,
            preview: false
        }),
        Just(Request::ListDevices),
        Just(Request::ListMidiDevices),
        Just(Request::ListInputDevices),
        any::<bool>().prop_map(|on| Request::SetMidiCapture { on }),
        any::<bool>().prop_map(|disabled| Request::SetTimecodeInputOverride { disabled }),
        any::<[bool; 2]>().prop_map(|[external_disabled, local_disabled]| {
            Request::SetNetworkInputOverrides {
                external_disabled,
                local_disabled,
            }
        }),
        any::<[bool; 4]>().prop_map(
            |[network_disabled, by_kind, external_disabled, local_disabled]| {
                Request::SetOutputOverrides {
                    midi: Default::default(),
                    network_disabled,
                    network: by_kind.then_some(NetworkOutputOverrides {
                        external_disabled,
                        local_disabled,
                    }),
                    timecode_disabled: !network_disabled,
                }
            },
        ),
        Just(Request::PreshowCheck),
        Just(Request::CopyMedia),
        Just(Request::ListPatchMappings),
        Just(Request::Preferences),
        (
            proptest::option::of(any::<u32>()),
            proptest::option::of(any::<u8>()),
            proptest::option::of(any::<u32>())
        )
            .prop_map(|(autosave_interval, log_level, duplicate_osc_ms)| {
                Request::SetPreferences {
                    autosave_interval,
                    log_level,
                    duplicate_osc_ms,
                }
            }),
        Just(Request::OscState),
        any::<bool>().prop_map(|on| Request::SetStandBack { on }),
        Just(Request::Collaboration),
        Just(Request::ListHosts),
        any::<bool>().prop_map(|again| Request::FindShows { again }),
        prop_oneof![Just(ShowFileKind::Audio), Just(ShowFileKind::Video)]
            .prop_map(|kind| Request::ListShowFiles { kind }),
        (
            any::<u128>(),
            proptest::option::of("[0-9a-f]{32}"),
            0..34u32
        )
            .prop_map(|(cue, have, piece)| Request::CueStill {
                cue: CueId(uuid::Uuid::from_u128(cue)),
                have,
                from: piece * 12_000,
            }),
        any::<bool>().prop_map(|on| Request::SetSharing { on }),
        (
            any::<u8>(),
            proptest::option::of(Just(true)),
            any::<bool>(),
            proptest::option::of(any::<bool>()),
        )
            .prop_map(|(k, view, edit, control)| Request::SetGuestRights {
                key: collab_key(k),
                rights: RightsChange {
                    view,
                    edit: Some(edit),
                    control,
                },
            }),
        any::<u8>().prop_map(|k| Request::ForgetGuest { key: collab_key(k) }),
        any::<u8>().prop_map(|k| Request::ForgetHost { key: collab_key(k) }),
        any::<bool>().prop_map(|on| Request::SetAskFirst { on }),
        (any::<bool>(), any::<bool>()).prop_map(|(edit, control)| Request::SetRemoteRights {
            rights: CollabRights {
                view: true,
                edit,
                control,
            },
        }),
        proptest::collection::btree_set(any::<u128>(), 0..5).prop_map(|ids| {
            Request::SetSelection {
                cues: ids
                    .into_iter()
                    .map(|c| CueId(uuid::Uuid::from_u128(c)))
                    .collect(),
            }
        }),
        any::<u64>().prop_map(|join| Request::CancelJoin {
            join: RequestId(join)
        }),
        (any::<u8>(), proptest::option::of(any::<(bool, bool)>())).prop_map(|(k, rights)| {
            Request::AnswerGuest {
                key: collab_key(k),
                rights: rights.map(|(edit, control)| CollabRights {
                    view: true,
                    edit,
                    control,
                }),
            }
        }),
        (
            "[a-z0-9.-]{1,20}(:[1-9][0-9]{0,3})?",
            proptest::option::of(0..100_000_000_u64),
            proptest::option::of(any::<u128>()),
            proptest::option::of(any::<[u8; ShowTag::BYTES]>()),
        )
            .prop_map(|(address, code, id, tag)| Request::JoinShow {
                address,
                code: code.and_then(CollabCode::from_random),
                workspace: id.map(workspace_id),
                found: tag.map(ShowTag::from_bytes),
            }),
        Just(Request::ListDisplays),
        Just(Request::ListRouteDisplays),
        any::<u128>().prop_map(|c| Request::SequenceSpan {
            cue: CueId(uuid::Uuid::from_u128(c))
        }),
        (
            any::<u128>(),
            proptest::option::of("[!-~]{1,40}"),
            proptest::option::of((any::<u8>(), any::<u8>(), any::<u8>())),
        )
            .prop_map(|(route, display, partial)| Request::SetRouteDisplay {
                route: RouteId(uuid::Uuid::from_u128(route)),
                display,
                partial: partial.map(|(columns, rows, index)| openlab_core::Partial {
                    columns,
                    rows,
                    index,
                }),
            }),
        proptest::option::of("[ -~]{1,20}").prop_map(|device| Request::SetOutputDevice { device }),
        ("[ -~]{1,20}", any::<u32>())
            .prop_map(|(device, frames)| Request::SetBufferSize { device, frames }),
        any::<bool>().prop_map(|on| Request::SetShowMode { on }),
        any::<bool>().prop_map(|on| Request::SetLiveFadePreview { on }),
        any::<bool>().prop_map(|on| Request::SetAlwaysAudition { on }),
        any::<(bool, bool)>().prop_map(|(open, every)| Request::SetAuditionWindows { open, every }),
        any::<bool>().prop_map(|on| Request::SetOscCapture { on }),
        (
            any::<u128>(),
            proptest::option::of(("[ -~]{1,20}", proptest::collection::vec(0u32..64, 0..8))),
        )
            .prop_map(|(patch, mapping)| Request::SetPatchMapping {
                patch: PatchId(uuid::Uuid::from_u128(patch)),
                mapping: mapping.map(|(device, channels)| PatchMapping {
                    device,
                    channels,
                    system: false,
                }),
            }),
        proptest::option::of(0u32..2000).prop_map(|max| Request::LogTail { max }),
        Just(Request::Snapshot),
        (
            any::<u128>(),
            0.0f64..1e5,
            0.001f64..1e5,
            1u32..=MAX_WAVEFORM_BUCKETS
        )
            .prop_map(|(cue, start, len, buckets)| Request::Waveform {
                cue: CueId(uuid::Uuid::from_u128(cue)),
                start,
                end: start + len,
                buckets,
            }),
        (0..=MAX_ADVANCE_FRAMES).prop_map(|frames| Request::Advance { frames }),
        proptest::option::of(arb_text()).prop_map(|device| Request::LoseDevice { device }),
        proptest::option::of(arb_text()).prop_map(|device| Request::RestoreDevice { device }),
        (proptest::option::of(arb_text()), 1..=MAX_DROP_OUTS)
            .prop_map(|(device, count)| Request::DropOut { device, count }),
        arb_text().prop_map(|device| Request::SetDefaultDevice { device }),
    ]
}

fn arb_command() -> impl Strategy<Value = Command> {
    prop_oneof![
        (arb_text(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(passcode, view, edit, control)| Command::AddOscPasscode {
                index: 0,
                passcode,
                rights: OscRights {
                    view,
                    edit,
                    control
                },
            }
        ),
        (arb_text(), any::<bool>()).prop_map(|(passcode, none)| Command::SetOscRights {
            target: if none {
                OscRightsTarget::NoPasscode
            } else {
                OscRightsTarget::Passcode { passcode }
            },
            rights: OscRights::ALL,
        }),
        arb_text().prop_map(|passcode| Command::RemoveOscPasscode { passcode }),
        (arb_text(), 0usize..9).prop_map(|(name, index)| Command::AddCueList {
            index,
            id: list_id(7),
            name
        }),
        (0usize..70, arb_time()).prop_map(|(output, value)| Command::SetPatchProperty {
            id: patch_id(1),
            property: PatchProperty::OutputLevel { output, value }
        }),
        arb_cue().prop_map(|id| Command::RemoveCue { id }),
        (arb_cue(), arb_text()).prop_map(|(id, value)| Command::SetCueProperty {
            id,
            property: CueProperty::Name { value }
        }),
        (arb_cue(), 0usize..100).prop_map(|(id, index)| Command::MoveCue { id, index }),
        (
            proptest::collection::vec(arb_cue(), 0..4),
            arb_time(),
            arb_time(),
            arb_text(),
            arb_text()
        )
            .prop_map(
                |(ids, start, increment, prefix, suffix)| Command::Renumber {
                    ids,
                    start,
                    increment,
                    prefix,
                    suffix,
                }
            ),
    ]
}

fn arb_client() -> impl Strategy<Value = ClientMessage> {
    prop_oneof![
        (
            any::<u32>(),
            arb_text(),
            arb_text(),
            proptest::option::of(any::<u64>()),
            proptest::option::of(any::<u32>())
        )
            .prop_map(|(protocol_version, token, client_name, workspace, pid)| {
                ClientMessage::Hello {
                    protocol_version,
                    token,
                    client_name,
                    workspace: workspace.map(DocId),
                    pid,
                }
            }),
        (
            any::<u64>(),
            arb_command(),
            proptest::option::of(arb_text())
        )
            .prop_map(|(id, command, coalesce)| ClientMessage::Command {
                id: rid(id),
                command: Box::new(command),
                coalesce
            }),
        (any::<u64>(), arb_action()).prop_map(|(id, action)| transport(id, action)),
        any::<u64>().prop_map(|id| ClientMessage::Undo { id: rid(id) }),
        any::<u64>().prop_map(|id| ClientMessage::Redo { id: rid(id) }),
        (any::<u64>(), arb_request()).prop_map(|(id, r)| request(id, r)),
        (
            any::<u64>(),
            proptest::option::of(any::<u64>()),
            any::<bool>()
        )
            .prop_map(|(id, doc, discard_changes)| ClientMessage::Close {
                id: rid(id),
                doc: doc.map(DocId),
                discard_changes
            }),
        any::<u64>().prop_map(|id| ClientMessage::Panic { id: rid(id) }),
        (any::<u64>(), "[a-z0-9]{1,8}", any::<bool>(), any::<bool>()).prop_map(
            |(id, key, shift, up)| ClientMessage::Hotkey {
                id: rid(id),
                key,
                modifiers: Modifiers {
                    shift,
                    ..Modifiers::default()
                },
                phase: if up {
                    HotkeyPhase::Up
                } else {
                    HotkeyPhase::Down
                },
            }
        ),
        any::<bool>().prop_map(|shutdown| ClientMessage::Goodbye { shutdown }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn client_messages_round_trip(message in arb_client()) {
        let wire = encode_client(&message).unwrap();
        prop_assert_eq!(decode_client(&wire).unwrap(), message.clone());
        let pretty = encode_client_pretty(&message).unwrap();
        prop_assert_eq!(decode_client(&pretty).unwrap(), message);
    }

    /// Any text at all is an error or a message, never a panic.
    #[test]
    fn decoding_arbitrary_text_is_total(text in "\\PC{0,200}") {
        let _ = decode_client(&text);
        let _ = decode_server(&text);
    }

    /// Mutating a valid frame (cut off, byte flipped) never panics.
    #[test]
    fn decoding_damaged_frames_is_total(message in arb_client(), cut in 0usize..400, flip in 0usize..400) {
        let wire = encode_client(&message).unwrap();
        let mut bytes = wire.clone().into_bytes();
        if !bytes.is_empty() {
            let i = flip % bytes.len();
            bytes[i] = bytes[i].wrapping_add(1);
        }
        let _ = decode_client(&String::from_utf8_lossy(&bytes));
        let mut end = cut.min(wire.len());
        while !wire.is_char_boundary(end) {
            end -= 1;
        }
        let _ = decode_client(&wire[..end]);
    }
}

#[test]
fn a_snapshot_without_media_durations_reads_as_none_known() {
    // The field is optional, so a snapshot with none known leaves it out and decodes.
    let mut snap = snapshot();
    snap.media_durations.clear();
    let text = encode_server(&ServerMessage::Snapshot {
        snapshot: Box::new(snap),
    })
    .unwrap();
    assert!(!text.contains("media_durations"));
    let ServerMessage::Snapshot { snapshot } = decode_server(&text).unwrap() else {
        panic!("not a snapshot");
    };
    assert!(snapshot.media_durations.is_empty());
}

/// A key map that leaves a key out, or misspells one, used to be read as "clear that key".
#[test]
fn a_partial_or_misspelt_key_map_is_bad_request() {
    let frame = |value: &str| {
        decode_client(&format!(
            r#"{{"type":"command","id":1,"command":{{"type":"set_workspace_setting","setting":{{"type":"hotkeys","value":{value}}}}}}}"#
        ))
    };
    let keys = [
        "go",
        "pause_all",
        "resume_all",
        "load_selected",
        "pause_resume_selected",
        "preview_selected",
        "panic_selected",
        "edit_number",
        "edit_name",
        "edit_notes",
        "edit_target",
        "edit_pre_wait",
        "edit_duration",
        "edit_post_wait",
        "cycle_continue",
        "toggle_flag",
        "cycle_target_type",
        "audition_go",
        "audition_preview",
    ];
    let all = |extra: &str| {
        let body: Vec<String> = keys.iter().map(|k| format!(r#""{k}":null"#)).collect();
        format!("{{{}{extra}}}", body.join(","))
    };
    assert!(frame(&all("")).is_ok());
    assert!(frame(r#"{"go":null,"pause_all":null}"#).is_err(), "missing");
    // Each key is required on its own: leaving out any one is refused.
    for left_out in keys {
        let body: Vec<String> = keys
            .iter()
            .filter(|k| **k != left_out)
            .map(|k| format!(r#""{k}":null"#))
            .collect();
        assert!(
            frame(&format!("{{{}}}", body.join(","))).is_err(),
            "{left_out} left out"
        );
    }
    assert!(frame(&all(r#","load_selcted":null"#)).is_err(), "unknown");
    assert!(frame("{}").is_err());
    // The four key actions QLab 5 lacks are unknown over the wire, whole map or single key.
    for removed in [
        "stop_all",
        "start_selected",
        "stop_selected",
        "reset_selected",
    ] {
        assert!(
            frame(&all(&format!(r#","{removed}":null"#))).is_err(),
            "{removed} in the map"
        );
        let one = format!(
            r#"{{"type":"command","id":1,"command":{{"type":"set_workspace_setting","setting":{{"type":"hotkey","key":"{removed}","value":null}}}}}}"#
        );
        assert!(decode_client(&one).is_err(), "{removed} as a single key");
    }
}

/// Text at its worst for its length as JSON: every character escaped as `\u0001`.
fn worst_text(bytes: usize) -> String {
    "\u{1}".repeat(bytes)
}

/// The longest a JSON number of these fields can be written.
const WORST_SECONDS: f64 = -1.234_567_890_123_456_7e-300;

/// The problem sets one cue of `kind` can have at once (the cue engine's `combine`), each at
/// its longest: every variant appears in one of them.
fn worst_problems(kind: &CueKind, media: &MediaRef) -> Vec<Vec<CueProblem>> {
    let reason = worst_text(4096);
    let device = worst_text(512);
    let channels_missing = |patch| CueProblem::DeviceUnavailable {
        patch,
        resolution: PatchResolution::ChannelsMissing {
            device: device.clone(),
            needed: u32::MAX,
            available: u32::MAX,
        },
    };
    let device_missing = |patch| CueProblem::DeviceUnavailable {
        patch,
        resolution: PatchResolution::DeviceMissing {
            device: device.clone(),
        },
    };
    let count_mismatch = |patch| CueProblem::DeviceUnavailable {
        patch,
        resolution: PatchResolution::OutputCountMismatch {
            mapped: usize::MAX,
            outputs: usize::MAX,
        },
    };
    let unmapped = |patch| CueProblem::DeviceUnavailable {
        patch,
        resolution: PatchResolution::Unmapped,
    };
    let target = cue_id(u128::MAX);
    let patch = patch_id(u128::MAX);
    let started = vec![CueProblem::StartedBroken];
    let unsupported = CueProblem::MediaUnsupported {
        media: media.clone(),
        reason: reason.clone(),
    };
    let slices = CueProblem::SlicesUnplayable {
        reason: reason.clone(),
    };
    let missing = CueProblem::MediaMissing {
        media: media.clone(),
    };
    match kind {
        CueKind::Audio { .. } => vec![
            vec![unsupported, channels_missing(patch)],
            vec![slices, device_missing(patch)],
            vec![missing, CueProblem::PatchMissing { patch }],
            vec![CueProblem::NoMedia, count_mismatch(patch)],
            vec![CueProblem::NothingPlays, unmapped(patch)],
            started,
        ],
        CueKind::Video { .. } => vec![
            vec![
                unsupported,
                channels_missing(patch),
                CueProblem::StageMissing {
                    stage: stage_id(u128::MAX),
                },
            ],
            vec![slices, device_missing(patch), CueProblem::NoStage],
            vec![missing, CueProblem::NoPatch, CueProblem::NoStage],
            vec![CueProblem::NoMedia, CueProblem::PatchMissing { patch }],
            started,
        ],
        CueKind::Fade { .. } => vec![
            vec![
                CueProblem::TargetWrongKind { target },
                CueProblem::NothingToFade,
                CueProblem::PathTooShort,
            ],
            vec![
                CueProblem::EffectMissing {
                    list: Medium::Picture,
                    effect: EffectId(uuid::Uuid::from_u128(u128::MAX)),
                },
                CueProblem::PathTooShort,
            ],
            vec![
                channels_missing(patch),
                CueProblem::NothingToFade,
                CueProblem::PathTooShort,
            ],
            vec![
                CueProblem::TargetMissing { target },
                CueProblem::NothingToFade,
            ],
            vec![CueProblem::TargetSelf, CueProblem::PathTooShort],
            vec![CueProblem::NoTarget, CueProblem::NothingToFade],
            vec![CueProblem::PatchMissing { patch }],
            started,
        ],
        CueKind::Target { .. } => vec![
            vec![
                CueProblem::TargetWrongKind { target },
                CueProblem::NewTargetWrongKind { target },
            ],
            vec![
                CueProblem::TargetMissing { target },
                CueProblem::NewTargetUnnumbered { target },
            ],
            vec![CueProblem::NoTarget, CueProblem::NoNewTarget],
            vec![
                CueProblem::TargetSelf,
                CueProblem::NewTargetMissing { target },
            ],
            started,
        ],
        CueKind::Timecode { .. } => vec![
            vec![
                channels_missing(patch),
                CueProblem::ChannelMissing {
                    patch,
                    channel: u16::MAX,
                },
            ],
            vec![CueProblem::PatchMissing { patch }, CueProblem::NoChannel],
            started,
        ],
        CueKind::Network { .. } => vec![
            vec![
                CueProblem::NetworkHostInvalid {
                    patch: net_id(u128::MAX),
                    reason: reason.clone(),
                },
                CueProblem::NetworkMessageInvalid {
                    reason: reason.clone(),
                },
            ],
            vec![
                CueProblem::NetworkHostInvalid {
                    patch: net_id(u128::MAX),
                    reason: reason.clone(),
                },
                CueProblem::NetworkTextInvalid {
                    problem: openlab_core::NetworkTextProblem::NotAscii,
                },
            ],
            vec![CueProblem::NetworkPatchMissing {
                patch: net_id(u128::MAX),
            }],
            started,
        ],
        CueKind::Midi { .. } => {
            let midi = MidiPatchId(uuid::Uuid::from_u128(u128::MAX));
            let sysex = CueProblem::MidiSysexInvalid {
                problem: SysExProblem::InvalidCharacters,
            };
            vec![
                vec![
                    CueProblem::MidiDeviceMissing {
                        patch: midi,
                        device: Some(device.clone()),
                    },
                    sysex.clone(),
                ],
                vec![CueProblem::MidiPatchMissing { patch: midi }, sysex.clone()],
                vec![CueProblem::MidiPatchUnset, sysex],
                vec![CueProblem::MidiDeviceMissing {
                    patch: midi,
                    device: None,
                }],
                started,
            ]
        }
        CueKind::Mic { .. } => {
            let input = openlab_core::InputPatchId(uuid::Uuid::from_u128(u128::MAX));
            vec![
                vec![
                    CueProblem::InputUnavailable {
                        patch: input,
                        resolution: openlab_core::InputResolution::Unusable {
                            device: device.clone(),
                            reason: reason.clone(),
                        },
                    },
                    channels_missing(patch),
                ],
                vec![
                    CueProblem::InputChannelsMissing {
                        patch: input,
                        needed: u16::MAX,
                        available: u16::MAX,
                    },
                    CueProblem::PatchMissing { patch },
                ],
                vec![
                    CueProblem::InputPatchMissing { patch: input },
                    CueProblem::NoPatch,
                ],
                vec![CueProblem::NoInputPatch, device_missing(patch)],
                started,
            ]
        }
        CueKind::Text { .. } => vec![
            vec![
                CueProblem::MissingFont {
                    font: reason.clone(),
                },
                CueProblem::InvalidSize,
                CueProblem::StageMissing {
                    stage: stage_id(u128::MAX),
                },
            ],
            vec![CueProblem::InvalidSize, CueProblem::NoStage],
            started,
        ],
        CueKind::Start { .. }
        | CueKind::Stop { .. }
        | CueKind::Pause { .. }
        | CueKind::Load { .. }
        | CueKind::Reset { .. }
        | CueKind::Devamp { .. }
        | CueKind::GoTo { .. }
        | CueKind::Arm { .. }
        | CueKind::Disarm { .. } => vec![
            vec![CueProblem::TargetWrongKind { target }],
            vec![CueProblem::TargetMissing { target }],
            vec![CueProblem::TargetSelf],
            vec![CueProblem::NoTarget],
            started,
        ],
        CueKind::Group { .. } | CueKind::Wait { .. } | CueKind::Memo => vec![started],
    }
}

/// A cue's media lengths at their longest, for the kinds that have them.
fn worst_lengths(cue: &Cue) -> Option<CueMediaDuration> {
    let mut lengths = CueMediaDuration {
        cue: cue.id,
        file: Some(WORST_SECONDS),
        trimmed: Some(WORST_SECONDS),
        duration: Some(WORST_SECONDS),
        channels: Some(u16::MAX),
        picture: None,
        audio_file: None,
        audio_tracks: Vec::new(),
        audio_track: None,
    };
    match cue.kind {
        CueKind::Audio { .. } => {
            lengths.audio_file = Some(AudioFileFormat {
                codec: "pcm_float".into(),
                channels: u16::MAX,
                sample_rate: u32::MAX,
            });
        }
        CueKind::Video { .. } => {
            // A probe line's reason is at most 512 bytes and has no control characters.
            lengths.picture = Some(video_probe::ProbeReport::Unsupported {
                reason: "\"".repeat(512),
            });
            lengths.audio_tracks = vec![
                AudioTrackFormat {
                    codec: "\"\\\"\\".into(),
                    channels: u16::MAX,
                    sample_rate: u32::MAX,
                };
                16
            ];
            lengths.audio_track = Some(u32::MAX);
        }
        _ => return None,
    }
    Some(lengths)
}

/// The snapshot of `ws` with each of its cues in every runtime table at once, at its longest.
fn worst_snapshot(ws: &Workspace, media: &MediaRef) -> Snapshot {
    let cues: Vec<&Cue> = ws.cues().collect();
    let ids: Vec<CueId> = cues.iter().map(|c| c.id).collect();
    let groups: Vec<CueId> = cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Group { .. }))
        .map(|c| c.id)
        .collect();
    Snapshot {
        cue_states: ids
            .iter()
            .map(|&cue| CueStateEntry {
                crossfade: Some(WireCrossfade::Out),
                cue,
                state: WireCueState::PostWaiting,
                reason: Some(WireBrokenReason::VoiceRejected),
                tailing: true,
            })
            .collect(),
        problems: cues
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let mut sets = worst_problems(&c.kind, media);
                // Any cue right inside a Timeline group can have this one beside its others.
                (sets.iter_mut())
                    .filter(|set| !set.contains(&CueProblem::StartedBroken))
                    .for_each(|set| set.push(CueProblem::ContinueInTimeline));
                sets.push(vec![CueProblem::ContinueInTimeline]);
                CueProblems {
                    cue: c.id,
                    problems: sets[n % sets.len()].iter().map(WireProblem::from).collect(),
                }
            })
            .collect(),
        group_warnings: groups.clone(),
        playheads: ws
            .cue_lists
            .iter()
            .map(|l| PlayheadEntry {
                list: l.id,
                cue: Some(cue_id(u128::MAX)),
                rev: 7,
            })
            .collect(),
        active_list: Some(list()),
        previewing: ids.clone(),
        previews_fading: Vec::new(),
        auditioning: ids.clone(),
        played: ids.clone(),
        playlist_next: groups
            .iter()
            .map(|&group| PlaylistNextEntry {
                group,
                cue: cue_id(u128::MAX),
            })
            .collect(),
        media_durations: (cues.iter())
            .filter_map(|c| worst_lengths(c).map(Into::into))
            .collect(),
        shown_times: (ids.iter())
            .map(|&cue| CueShownTimes {
                cue,
                length: Some(WORST_SECONDS),
                post_wait: Some(WORST_SECONDS),
            })
            .collect(),
        warnings: cues
            .iter()
            .filter(|c| matches!(c.kind, CueKind::Video { .. }))
            .map(|c| WireWarning::Notice {
                code: "audio_track_missing".into(),
                message: format!(
                    "a Video cue's file has no audio track {}; its first track plays",
                    u32::MAX
                ),
                cue: Some(c.id),
                device: None,
                patch: None,
                count: None,
            })
            .collect(),
        workspace: ws.clone(),
        ..snapshot()
    }
}

fn snapshot_len(snapshot: Snapshot) -> usize {
    encode_server(&ServerMessage::Snapshot {
        snapshot: Box::new(snapshot),
    })
    .unwrap()
    .len()
}

/// A snapshot of a workspace at its worst for its weight, kind by kind (every kind of cue the
/// current show file has): every cue in every runtime table at once at its longest, with each
/// problem set its kind can have (every problem variant, reasons, device and font names far
/// longer than sent, its media reference copied in), its longest media lengths (a movie with
/// 16 sound tracks), and a Video cue's missing-track notice. What those cues add to the
/// snapshot is no more than what they add to the workspace's weight, so a workspace the engine
/// accepts ([`MAX_WORKSPACE_WEIGHT`]) always has a snapshot that fits one frame.
#[test]
fn a_snapshot_with_every_cue_in_every_runtime_table_is_within_the_workspace_weight() {
    let example = load_show(include_str!("../../../fixtures/show/v9-example.openlab"))
        .unwrap()
        .workspace;
    let media = MediaRef::new(format!("media/{}.wav", "\"long name\" ".repeat(40)));
    let mut kinds: Vec<Cue> = Vec::new();
    for c in example.cues() {
        if kinds
            .iter()
            .all(|k| k.kind.type_name() != c.kind.type_name())
        {
            kinds.push(c.clone());
        }
    }
    assert_eq!(kinds.len(), 21, "every kind of cue");
    let mut over = Vec::new();
    for template in kinds {
        let mut base = example.clone();
        base.cue_lists.iter_mut().for_each(|l| l.cues.clear());
        let mut full = base.clone();
        full.cue_lists[0].cues = (0..24)
            .map(|n| {
                let mut c = Cue {
                    id: cue_id(1000 + n),
                    ..template.clone()
                };
                match &mut c.kind {
                    CueKind::Audio { media: m, .. } | CueKind::Video { media: m, .. } => {
                        *m = Some(media.clone());
                    }
                    CueKind::Group { children, .. } => children.clear(),
                    _ => {}
                }
                c
            })
            .collect();
        let sent = snapshot_len(worst_snapshot(&full, &media))
            .saturating_sub(snapshot_len(worst_snapshot(&base, &media)));
        let weight = workspace_weight(&full, usize::MAX).unwrap()
            - workspace_weight(&base, usize::MAX).unwrap();
        if sent > weight {
            over.push(format!(
                "{}: the snapshot grew {} bytes a cue, the weight {}",
                template.kind.type_name(),
                sent / 24,
                weight / 24
            ));
        }
    }
    assert!(over.is_empty(), "{over:#?}");
}

/// A notice built as the engine builds it, at its longest: message and device name far longer
/// than sent, about a patch and with a count.
fn worst_notice(code: &str, patch: Option<PatchId>, device: bool) -> WireWarning {
    let long = worst_text(8192);
    let mut notice = if device {
        WireWarning::device_notice(code, long.clone(), &long)
    } else {
        WireWarning::notice(code, long, Some(cue_id(u128::MAX)))
    };
    if let WireWarning::Notice {
        patch: p, count, ..
    } = &mut notice
    {
        *p = patch;
        *count = Some(u64::MAX);
    }
    notice
}

/// An output patch's notices at their longest (its device unusable, its routing past the
/// device, no mixer patch left) add no more to a snapshot than the patch adds to the weight.
/// The notices about the workspace as a whole, as many as there can be (every kind about media
/// files and repairs at its limit and one more, a machine of 16 output devices each with every
/// device notice and fault, 16 stalled volumes) at their longest, with a 32 KiB document path,
/// fit the snapshot's reserve.
#[test]
fn notices_at_their_longest_are_within_the_weight_and_its_reserve() {
    let base = workspace(Vec::new());
    let mut full = base.clone();
    full.patches.extend((0..24).map(|n| patch(5000 + n, 1)));
    let with_notices = |ws: &Workspace| Snapshot {
        warnings: ws
            .patches
            .iter()
            .flat_map(|p| {
                [
                    "patch_device_unusable",
                    "patch_routing_beyond_device",
                    "mixer_patches_exhausted",
                ]
                .map(|code| worst_notice(code, Some(p.id), true))
            })
            .collect(),
        workspace: ws.clone(),
        ..snapshot()
    };
    let sent = snapshot_len(with_notices(&full)) - snapshot_len(with_notices(&base));
    let weight =
        workspace_weight(&full, usize::MAX).unwrap() - workspace_weight(&base, usize::MAX).unwrap();
    assert!(
        sent <= weight,
        "patches' notices {sent} bytes, weight {weight}"
    );

    let listed = MAX_NOTICES_OF_A_KIND + 1;
    let mut warnings = Vec::new();
    for code in [
        "load_repair",
        "damaged_media",
        "preload_over_budget",
        "preload_failed",
    ] {
        warnings.extend((0..listed).map(|_| worst_notice(code, None, false)));
    }
    for _ in 0..16 {
        for code in [
            "device_unrecoverable",
            "device_lost",
            "device_stalled",
            "audio_dropouts",
            "outputs_dropped",
        ] {
            warnings.push(worst_notice(code, None, true));
        }
        warnings
            .extend((0..MAX_DEVICE_OUTPUTS + 2).map(|_| worst_notice("audio_fault", None, false)));
        warnings.push(worst_notice("media_volume_not_responding", None, false));
    }
    for code in [
        "device_list_stuck",
        "media_watch_stopped",
        "disk_behind",
        "realtime_allocation",
        "recovery_untitled",
    ] {
        warnings.push(worst_notice(code, None, false));
    }
    let mut empty = snapshot();
    empty.workspace = workspace(Vec::new());
    empty.document.path = Some("p".repeat(32 * 1024));
    empty.warnings = warnings;
    let sent = snapshot_len(empty);
    assert!(
        sent <= SNAPSHOT_RESERVE,
        "the workspace's notices {sent} bytes, the reserve {SNAPSHOT_RESERVE}"
    );
}

/// Text sent within its limit is whole; longer, it is cut at a character, ends with an
/// ellipsis and, written as JSON, still takes at most the limit (escapes counted).
#[test]
fn text_past_its_limit_is_cut_to_it_as_json() {
    assert_eq!(cut_text("Interface", 9), "Interface");
    for text in [
        "a".repeat(300),
        "é".repeat(300),
        "\"".repeat(300),
        worst_text(300),
    ] {
        let cut = cut_text(&text, 100);
        assert!(cut.ends_with('\u{2026}'), "{cut:?}");
        let json = serde_json::to_string(&cut).unwrap().len() - 2;
        assert!((95..=100).contains(&json), "{json} bytes: {cut:?}");
        assert!(text.starts_with(cut.trim_end_matches('\u{2026}')));
    }
}

/// A join code or key that is not one, an address that names no computer, and rights that name none
/// or give Edit as they take View away are refused as the frame is read, and the refusal does not repeat the code.
#[test]
fn a_bad_collaboration_request_is_refused_as_it_is_read() {
    let key = collab_key(1);
    for bad in [
        r#"{"type":"join_show","address":""}"#.to_owned(),
        r#"{"type":"join_show","address":"http://booth/x"}"#.to_owned(),
        r#"{"type":"join_show","address":"booth","code":"SECRETCODE!"}"#.to_owned(),
        r#"{"type":"forget_guest","key":"00"}"#.to_owned(),
        r#"{"type":"join_show","address":"booth","found":"../x"}"#.to_owned(),
        format!(
            r#"{{"type":"set_guest_rights","key":"{}","rights":{{"view":false,"edit":true}}}}"#,
            key.as_str()
        ),
        r#"{"type":"set_remote_rights","rights":{"view":false,"edit":false,"control":false}}"#
            .to_owned(),
        format!(
            r#"{{"type":"set_guest_rights","key":"{}","rights":{{}}}}"#,
            key.as_str()
        ),
    ] {
        let error =
            decode_client(&format!(r#"{{"type":"request","id":1,"request":{bad}}}"#)).unwrap_err();
        assert!(!error.to_string().contains("SECRET"), "{error}");
    }
    let join = request(
        1,
        Request::JoinShow {
            address: "booth".into(),
            code: CollabCode::parse("40718926"),
            workspace: None,
            found: None,
        },
    );
    assert!(!format!("{join:?}").contains("7KQ2"), "{join:?}");
}

/// NET-06: what a guest may send is this list and nothing else. Every message, request, action,
/// command, cue property and setting the protocol has a sample of is looked up, so one given a class by
/// mistake shows here (one with no class does not compile).
#[test]
fn a_guest_may_send_only_what_is_listed_here() {
    use GuestClass::*;
    let allowed: std::collections::BTreeMap<&str, GuestClass> = [
        ("goodbye", Watch),
        ("undo", Edit),
        ("redo", Edit),
        ("request snapshot", Watch),
        ("request sequence_span", Watch),
        ("request waveform", Watch),
        ("request cue_still", Watch),
        ("request set_selection", Watch),
        ("request list_patch_mappings", Watch),
        ("request list_route_displays", Watch),
        ("request save", Edit),
        ("request list_show_files", Edit),
        ("transport go", Run),
        ("transport go_from", Run),
        ("transport go_seen", Run),
        ("transport resume_all", Run),
        ("transport reset_all", Run),
        ("transport set_playhead", Run),
        ("transport set_playhead_by_number", Run),
        ("transport playhead_next", Run),
        ("transport playhead_previous", Run),
        ("transport playhead_next_sequence", Run),
        ("transport playhead_previous_sequence", Run),
        ("transport start", Run),
        ("transport start_list", Run),
        ("transport list_trigger_released", Stop),
        ("transport resume", Run),
        ("transport load", Run),
        ("transport seek", Run),
        ("transport scrub", Run),
        ("transport reset", Run),
        ("transport revert_fade", Run),
        ("transport playlist_next", Run),
        ("transport playlist_previous", Run),
        ("transport playlist_go", Run),
        ("transport trigger_released", Stop),
        ("transport preview", Run),
        ("transport batch", Run),
        ("transport panic", Stop),
        ("transport stop_all", Stop),
        ("transport hard_stop_all", Stop),
        ("transport panic_cue", Stop),
        ("transport pause_all", Stop),
        ("transport stop", Stop),
        ("transport hard_stop", Stop),
        ("transport pause", Stop),
        ("transport stop_preview", Stop),
        ("command add_cue", Edit),
        ("command paste", Edit),
        ("command paste_clipboard", Edit),
        ("command remove_cue", Edit),
        ("command move_cue", Edit),
        ("command reparent_cue", Edit),
        ("command set_cue_numbers", Edit),
        ("command renumber", Edit),
        ("command add_cue_list", Edit),
        ("command remove_cue_list", Edit),
        ("command move_cue_list", Edit),
        ("command rename_cue_list", Edit),
        ("command set_cue_list_number", Edit),
        ("command set_cue_list_timecode", Edit),
        ("command set_cue_list_property", Edit),
        ("command add_cart", Edit),
        ("command set_cart_grid", Edit),
        ("command move_cart_cue", Edit),
        ("command swap_cart_cues", Edit),
        ("command rename_workspace", Edit),
        ("command set_cue_template", Edit),
        ("command set_cue_template_property", Edit),
        ("command add_patch", Edit),
        ("command remove_patch", Edit),
        ("command move_patch", Edit),
        ("command set_patch_property", Edit),
        ("command add_network_patch", Edit),
        ("command remove_network_patch", Edit),
        ("command move_network_patch", Edit),
        ("command add_midi_patch", Edit),
        ("command remove_midi_patch", Edit),
        ("command move_midi_patch", Edit),
        ("command add_input_patch", Edit),
        ("command remove_input_patch", Edit),
        ("command move_input_patch", Edit),
        ("command add_stage", Edit),
        ("command remove_stage", Edit),
        ("command move_stage", Edit),
        ("command add_route", Edit),
        ("command remove_route", Edit),
        ("command move_route", Edit),
        ("command set_route_property", Edit),
        ("command add_region", Edit),
        ("command remove_region", Edit),
        ("command set_region_property", Edit),
        // Of these, by what they set: the rest is the show computer's.
        ("command set_workspace_setting min_go_interval", Edit),
        ("command set_workspace_setting panic_duration", Edit),
        ("command set_workspace_setting output_max_db", Edit),
        ("command set_workspace_setting output_min_db", Edit),
        ("command set_workspace_setting hotkey", Edit),
        ("command set_workspace_setting hotkeys", Edit),
        ("command set_workspace_setting osc_control", Edit),
        ("command set_workspace_setting midi_controls", Edit),
        ("command set_workspace_setting auto_number_increment", Edit),
        ("command set_workspace_setting new_cues_auto_load", Edit),
        ("command set_workspace_setting auto_number_new_cues", Edit),
        ("command set_workspace_setting lock_playhead", Edit),
        ("command set_workspace_setting go_needs_key_up", Edit),
        ("command set_workspace_setting active_cues_newest_top", Edit),
        ("command set_workspace_setting cue_list_row_size", Edit),
        ("command set_workspace_setting cart_tile_size", Edit),
        ("command set_workspace_setting toolbox_order", Edit),
        ("command set_workspace_setting open_cue", Edit),
        ("command set_workspace_setting close_cue", Edit),
        ("command set_workspace_setting audition", Edit),
        ("command set_network_patch_property name", Edit),
        ("command set_network_patch_property host", Edit),
        ("command set_network_patch_property port", Edit),
        ("command set_network_patch_property protocol", Edit),
        ("command set_network_patch_property message", Edit),
        ("command set_midi_patch_property name", Edit),
        ("command set_input_patch_property name", Edit),
        ("command set_stage_property name", Edit),
        ("command set_stage_property size", Edit),
        ("command set_stage_property keep_black", Edit),
        ("command set_stage_property layer", Edit),
        ("command set_stage_property blend_gamma", Edit),
        ("property flagged", Annotate),
        ("property notes", Annotate),
        ("property name", Edit),
        ("property color", Edit),
        ("property second_color", Edit),
        ("property armed", Edit),
        ("property auto_load", Edit),
        ("property skip_if_disarmed", Edit),
        ("property crossfade", Edit),
        ("property triggers", Edit),
        ("property fade_and_stop_others", Edit),
        ("property duck_others", Edit),
        ("property group_mode", Edit),
        ("property kind", Edit),
        ("property kind_fields", Edit),
        ("property media", Edit),
        ("property stage", Edit),
        ("property effects", Edit),
        ("property edit_effects", Edit),
        ("property blend_mode", Edit),
        ("property destination", Edit),
        ("property address", Edit),
        ("property args", Edit),
        ("property duration", Edit),
        ("property load_to_time", Edit),
        ("property pre_wait", Edit),
        ("property post_wait", Edit),
        ("property continue_mode", Edit),
        ("property second_trigger", Edit),
        ("property second_trigger_on_release", Edit),
        ("property target", Edit),
    ]
    .into();
    let command = |command: Command| ClientMessage::Command {
        id: rid(1),
        command: Box::new(command),
        coalesce: None,
    };
    let set = |property| {
        command(Command::SetCueProperty {
            id: cue_id(10),
            property,
        })
    };
    let at = Position {
        list: list(),
        parent: None,
        index: 0,
    };
    let mut messages: Vec<ClientMessage> = fixtures()
        .into_iter()
        .filter_map(|(_, sample)| match sample {
            Sample::Client(message) | Sample::Timed(message, _) => Some(message),
            Sample::Server(_) => None,
        })
        .collect();
    // Those the fixtures leave out.
    messages.extend([
        ClientMessage::Goodbye { shutdown: false },
        ClientMessage::Goodbye { shutdown: true },
        command(Command::Paste {
            at: at.clone(),
            cues: vec![sample_cue()],
        }),
        command(Command::RemoveCue { id: cue_id(10) }),
        command(Command::MoveCue {
            id: cue_id(10),
            index: 1,
        }),
        command(Command::ReparentCue {
            id: cue_id(10),
            to: at,
        }),
        command(Command::SetCueNumbers { numbers: vec![] }),
        set(CueProperty::Flagged { value: true }),
        set(CueProperty::Color {
            value: CueColor::Red,
        }),
        set(CueProperty::Armed { value: true }),
        set(CueProperty::PreWait { value: 1.0 }),
        set(CueProperty::PostWait { value: 1.0 }),
        set(CueProperty::ContinueMode {
            value: ContinueMode::AutoFollow,
        }),
        set(CueProperty::SecondTrigger {
            value: SecondTrigger::Stop,
        }),
        set(CueProperty::SecondTriggerOnRelease { value: true }),
        set(CueProperty::Target { value: None }),
    ]);
    let id = uuid::Uuid::from_u128(9);
    messages.extend(
        [
            serde_json::json!({ "type": "set_workspace_setting",
                "setting": { "type": "auto_number_new_cues", "value": true } }),
            serde_json::json!({ "type": "set_workspace_setting",
                "setting": { "type": "lock_playhead", "value": true } }),
            serde_json::json!({ "type": "set_workspace_setting",
                "setting": { "type": "go_needs_key_up", "value": true } }),
            serde_json::json!({ "type": "set_workspace_setting",
                "setting": { "type": "osc_enabled", "value": true } }),
            serde_json::json!({ "type": "set_workspace_setting",
                "setting": { "type": "copy_media_on_add", "value": true } }),
            serde_json::json!({ "type": "set_stage_property", "id": id,
                "property": { "type": "blend_gamma", "value": 2.0 } }),
            serde_json::json!({ "type": "set_stage_property", "id": id,
                "property": { "type": "mask", "value": "mask.png" } }),
            serde_json::json!({ "type": "add_network_patch", "index": 0, "patch": { "id": id,
                "name": "Desk", "host": "10.0.0.2", "port": 53000, "protocol": "udp" } }),
            serde_json::json!({ "type": "add_midi_patch", "index": 0,
                "patch": { "id": id, "name": "Desk" } }),
            serde_json::json!({ "type": "add_input_patch", "index": 0,
                "patch": { "id": id, "name": "Mic", "device": { "type": "none" } } }),
        ]
        .into_iter()
        .map(|json| command(serde_json::from_value(json).unwrap())),
    );
    let ws = snapshot().workspace;
    let mut seen = BTreeSet::new();
    for message in messages {
        let json = serde_json::to_value(&message).unwrap();
        let kind = |v: &serde_json::Value| v["type"].as_str().unwrap().to_owned();
        let name = match kind(&json).as_str() {
            "request" => format!("request {}", kind(&json["request"])),
            "transport" => format!("transport {}", kind(&json["action"])),
            "command" => match kind(&json["command"]).as_str() {
                "set_cue_property" => format!("property {}", kind(&json["command"]["property"])),
                // Judged by the commands in it: core's own tests.
                "transaction" => continue,
                other => {
                    let command = &json["command"];
                    let sets = ["setting", "property"]
                        .iter()
                        .find_map(|field| command[field]["type"].as_str());
                    let whole = format!("command {other}");
                    match sets {
                        Some(sets) if !allowed.contains_key(whole.as_str()) => {
                            format!("{whole} {sets}")
                        }
                        _ => whole,
                    }
                }
            },
            other => other.to_owned(),
        };
        let class = message_class(&message, &ws);
        // A new patch with one of the show computer's devices chosen, as their samples have.
        let chosen = &json["command"]["patch"];
        if ["device", "interface"]
            .iter()
            .any(|f| !chosen[f].is_null() && chosen[f]["type"] != "none")
        {
            assert_eq!(class, HostOnly, "{name}");
            continue;
        }
        if message == (ClientMessage::Goodbye { shutdown: true }) {
            assert_eq!(class, HostOnly);
            continue;
        }
        assert_eq!(
            class,
            allowed.get(name.as_str()).copied().unwrap_or(HostOnly),
            "{name}"
        );
        if class != HostOnly {
            seen.insert(name);
        }
    }
    let listed: BTreeSet<String> = allowed.keys().map(|k| (*k).to_owned()).collect();
    assert_eq!(seen, listed, "every line of the list has a sample");
}

#[test]
fn a_press_says_until_when_it_is_waited_for() {
    let go = r#"{"type":"transport","id":1,"action":{"type":"panic"}"#;
    let timed = |rest: &str| decode_client_timed(&format!("{go}{rest}}}"));
    assert_eq!(timed("").unwrap().1, None);
    assert_eq!(timed(r#","timing":null"#).unwrap().1, None);
    let timing = Timing {
        sent_ms: 5,
        until_ms: u64::MAX,
    };
    let given = format!(r#","timing":{{"sent_ms":5,"until_ms":{}}}"#, u64::MAX);
    assert_eq!(timed(&given).unwrap().1, Some(timing));
    // One that cannot be read is no press without an end.
    for bad in ["7", r#"{"sent_ms":5}"#, r#"{"sent_ms":-5,"until_ms":1}"#] {
        let refused = timed(&format!(r#","timing":{bad}"#));
        assert!(matches!(refused, Err(ProtocolError::Malformed(_))), "{bad}");
    }
    // Only a press has one.
    let undo = r#"{"type":"undo","id":1,"timing":7}"#;
    assert_eq!(decode_client_timed(undo).unwrap().1, None);
    let undo = decode_client(undo).unwrap();
    let wire = encode_client_timed(&undo, Some(timing)).unwrap();
    assert_eq!(wire, encode_client(&undo).unwrap());
}

/// What starts or moves something on is not done late; what ends something always is.
#[test]
fn what_a_late_press_may_still_do() {
    let (list, cue) = (list_id(1), cue_id(1));
    let mut held = memo(1);
    held.second_trigger_on_release = true;
    let mut ws = workspace(vec![held]);
    use TransportAction as T;
    let audition = false;
    let go = T::Go { list, audition };
    for action in [
        go.clone(),
        T::Start { cue, audition },
        T::Load { cue, at: 0.0 },
        T::Resume { cue },
        T::ResumeAll,
        T::Batch {
            actions: vec![T::PANIC, go],
        },
    ] {
        assert!(expires(&action, &ws), "{action:?}");
    }
    for action in [
        T::PANIC,
        T::Stop {
            cue,
            fade_out: None,
        },
        T::Pause { cue },
        T::PauseAll,
        T::Reset { cue },
        T::ResetAll,
        T::Batch {
            actions: vec![T::PANIC, T::ResetAll],
        },
    ] {
        assert!(!expires(&action, &ws), "{action:?}");
    }
    // Letting go of a key: by what the cue does then.
    let release = T::TriggerReleased { cue };
    for (action, late) in [
        (SecondTrigger::Stop, false),
        (SecondTrigger::Panic, false),
        (SecondTrigger::HardStopAndRestart, true),
    ] {
        ws.cue_lists[0].cues[0].second_trigger = action;
        assert_eq!(expires(&release, &ws), late, "{action:?}");
    }
}
