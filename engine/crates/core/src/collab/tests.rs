// SPDX-License-Identifier: GPL-3.0-or-later

use uuid::Uuid;

use super::*;
use crate::model::{CueListId, NetworkPatchId, PatchId, WorkspaceId};
use crate::protocol::{RequestId, ServerMessage, Snapshot, decode_server};
use crate::{Position, WorkspaceSetting, resolve};

/// Where the show's files are on the show computer; no part of it may reach a guest.
const SECRET: &str = "/Users/sam/Private";

fn id(n: u128) -> CueId {
    CueId(Uuid::from_u128(n))
}

/// The protocol's snapshot fixture: cue 10 is an Audio cue.
fn snapshot() -> Snapshot {
    let text = include_str!("../../../../fixtures/protocol/server/snapshot.json");
    match decode_server(text).unwrap() {
        ServerMessage::Snapshot { snapshot } => *snapshot,
        other => panic!("{other:?}"),
    }
}

fn audio(n: u128, media: &str) -> Cue {
    let mut cue = snapshot().workspace.cue_lists[0].cues[0].clone();
    cue.id = id(n);
    *media_mut(&mut cue.kind).unwrap() = MediaRef::new(media);
    cue
}

/// Cue 1 plays a file in the show folder, cue 2 one outside it.
fn workspace() -> Workspace {
    let mut ws = Workspace::new_empty(
        WorkspaceId(Uuid::from_u128(1)),
        CueListId(Uuid::from_u128(2)),
        PatchId(Uuid::from_u128(3)),
        NetworkPatchId(Uuid::from_u128(4)),
    );
    ws.cue_lists[0].cues = vec![
        audio(1, "audio/in.wav"),
        audio(2, &format!("{SECRET}/out.wav")),
    ];
    ws
}

fn cx(workspace: &Workspace, rights: CollabRights) -> GuestCx<'_> {
    GuestCx {
        rights,
        show_mode: false,
        age_ms: 0,
        saved: true,
        held: &NOTHING_HELD,
        workspace,
    }
}

static NOTHING_HELD: BTreeSet<CueId> = BTreeSet::new();

fn command(command: Command) -> ClientMessage {
    ClientMessage::Command {
        id: RequestId(1),
        command: Box::new(command),
        coalesce: None,
    }
}

fn set(cue: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: id(cue),
        property,
    }
}

fn media(cue: u128, path: &str) -> Command {
    set(
        cue,
        CueProperty::Media {
            value: Some(MediaRef::new(path)),
        },
    )
}

fn transport(action: TransportAction) -> ClientMessage {
    ClientMessage::Transport {
        id: RequestId(1),
        action,
    }
}

const EDIT: CollabRights = CollabRights {
    view: true,
    edit: true,
    control: false,
};
const CONTROL: CollabRights = CollabRights {
    view: true,
    edit: false,
    control: true,
};

#[test]
fn each_right_allows_its_own_and_nothing_else() {
    let ws = workspace();
    let flag = command(set(1, CueProperty::Flagged { value: true }));
    let rename = command(set(
        1,
        CueProperty::Name {
            value: "Storm".into(),
        },
    ));
    let stop = transport(TransportAction::StopAll);
    let go = transport(TransportAction::Go {
        list: ws.cue_lists[0].id,
        audition: false,
    });
    let result = |message: &ClientMessage, cx: &GuestCx<'_>| {
        admit(message.clone(), cx).map(|admitted| assert_eq!(admitted.message, *message))
    };
    use GuestRefusal::*;
    for (rights, expected) in [
        (
            CollabRights::NONE,
            [Err(NoAccess), Err(NoAccess), Err(NoAccess), Err(NoAccess)],
        ),
        (
            NEW_GUEST_RIGHTS,
            [Ok(()), Err(NeedsEdit), Err(NeedsControl), Err(NeedsControl)],
        ),
        (EDIT, [Ok(()), Ok(()), Err(NeedsControl), Err(NeedsControl)]),
        (CONTROL, [Ok(()), Err(NeedsEdit), Ok(()), Ok(())]),
        // Edit and Control without View, as no table should say: nothing.
        (
            CollabRights {
                view: false,
                ..CollabRights::ALL
            },
            [Err(NoAccess), Err(NoAccess), Err(NoAccess), Err(NoAccess)],
        ),
    ] {
        let cx = cx(&ws, rights);
        let got = [&flag, &rename, &stop, &go].map(|m| result(m, &cx));
        assert_eq!(got, expected, "{rights:?}");
    }

    // Show Mode: everyone watches, whatever they were given, and the refusal says why.
    let show = GuestCx {
        show_mode: true,
        ..cx(&ws, CollabRights::ALL)
    };
    assert_eq!(result(&flag, &show), Ok(()));
    for message in [&rename, &stop, &go] {
        assert_eq!(result(message, &show), Err(ShowModeViewOnly));
    }
    let watching = GuestCx {
        show_mode: true,
        ..cx(&ws, NEW_GUEST_RIGHTS)
    };
    assert_eq!(result(&go, &watching), Err(NeedsControl));

    // Late: a start is refused, one mixed with stops too, of which the stops are left; a stop is not.
    let late = |age_ms| GuestCx {
        age_ms,
        ..cx(&ws, CollabRights::ALL)
    };
    let batch = transport(TransportAction::Batch {
        actions: vec![
            TransportAction::Stop {
                cue: id(1),
                fade_out: None,
            },
            TransportAction::Start {
                cue: id(2),
                audition: false,
            },
        ],
    });
    let left = |message: &ClientMessage| match message {
        ClientMessage::Transport { action, .. } => stops_of_batch(action),
        _ => None,
    };
    let stops = TransportAction::Batch {
        actions: vec![TransportAction::Stop {
            cue: id(1),
            fade_out: None,
        }],
    };
    assert_eq!(left(&batch), Some(stops));
    assert_eq!(left(&go), None);
    assert_eq!(result(&go, &late(MAX_GUEST_START_AGE_MS)), Ok(()));
    for age in [MAX_GUEST_START_AGE_MS + 1, u64::MAX] {
        assert_eq!(result(&go, &late(age)), Err(TooLate));
        assert_eq!(result(&batch, &late(age)), Err(TooLate));
        assert_eq!(result(&stop, &late(age)), Ok(()));
        assert_eq!(result(&rename, &late(age)), Ok(()));
    }
}

/// Letting go of a trigger: one that can only end the cue is a stop, and passes whatever changed
/// since the press for the guest whose press it was, and only for that one.
#[test]
fn the_release_of_a_held_cue_always_passes_and_no_other_release_does_more_than_a_stop() {
    use GuestRefusal::*;
    let release = transport(TransportAction::TriggerReleased { cue: id(1) });
    let with = |second, on_release| {
        let mut ws = workspace();
        ws.cue_lists[0].cues[0].second_trigger = second;
        ws.cue_lists[0].cues[0].second_trigger_on_release = on_release;
        ws
    };
    for (second, on_release, class) in [
        (SecondTrigger::Stop, true, GuestClass::Stop),
        (SecondTrigger::HardStop, true, GuestClass::Stop),
        (SecondTrigger::Panic, true, GuestClass::Stop),
        (SecondTrigger::Devamp, true, GuestClass::Stop),
        (SecondTrigger::HardStopAndRestart, true, GuestClass::Run),
        (SecondTrigger::HardStopAndRestart, false, GuestClass::Stop),
    ] {
        let ws = with(second, on_release);
        assert_eq!(message_class(&release, &ws), class, "{second:?}");
    }
    let held = BTreeSet::from([id(1)]);
    let ws = with(SecondTrigger::Stop, true);
    let after = |held, rights| GuestCx {
        held,
        show_mode: true,
        age_ms: u64::MAX,
        ..cx(&ws, rights)
    };
    for rights in [CollabRights::ALL, NEW_GUEST_RIGHTS, CollabRights::NONE] {
        assert!(admit(release.clone(), &after(&held, rights)).is_ok());
    }
    let others = admit(release.clone(), &after(&NOTHING_HELD, CollabRights::ALL));
    assert_eq!(others, Err(ShowModeViewOnly));
    let others = admit(release.clone(), &after(&NOTHING_HELD, NEW_GUEST_RIGHTS));
    assert_eq!(others, Err(NeedsControl));
    // A release that starts the cue again is a start.
    let ws = with(SecondTrigger::HardStopAndRestart, true);
    let late = GuestCx {
        held: &held,
        age_ms: u64::MAX,
        ..cx(&ws, CollabRights::ALL)
    };
    assert_eq!(admit(release, &late), Err(TooLate));
}

/// A list's trigger as a cue's: a start of the list is no stop and never late; letting go is a stop,
/// unless it makes the list's GO again. It needs Control like any stop, who ever pressed: what
/// it stops is all that runs in the list, other people's cues too.
#[test]
fn a_list_is_started_with_control_and_in_time_and_let_go_as_a_stop() {
    use GuestRefusal::*;
    let list = workspace().cue_lists[0].id;
    let start = transport(TransportAction::StartList { list });
    let release = transport(TransportAction::ListTriggerReleased { list });
    let with = |second, on_release| {
        let mut ws = workspace();
        ws.cue_lists[0].settings.second_trigger = second;
        ws.cue_lists[0].settings.second_trigger_on_release = on_release;
        ws
    };
    for (second, on_release, class) in [
        (SecondTrigger::Stop, true, GuestClass::Stop),
        (SecondTrigger::Devamp, true, GuestClass::Stop),
        (SecondTrigger::HardStopAndRestart, true, GuestClass::Run),
        (SecondTrigger::HardStopAndRestart, false, GuestClass::Stop),
    ] {
        let ws = with(second, on_release);
        assert_eq!(message_class(&release, &ws), class, "{second:?}");
        assert_eq!(message_class(&start, &ws), GuestClass::Run);
    }
    let ws = with(SecondTrigger::Stop, true);
    let late = GuestCx {
        age_ms: u64::MAX,
        ..cx(&ws, CollabRights::ALL)
    };
    assert_eq!(admit(start.clone(), &late), Err(TooLate));
    assert!(admit(release.clone(), &late).is_ok());
    for message in [start, release] {
        assert_eq!(admit(message.clone(), &cx(&ws, EDIT)), Err(NeedsControl));
        let show_mode = GuestCx {
            show_mode: true,
            ..cx(&ws, CollabRights::ALL)
        };
        assert_eq!(admit(message, &show_mode), Err(ShowModeViewOnly));
    }
}

/// What a command only the show computer may give is, it is inside a transaction too.
#[test]
fn a_transaction_needs_what_its_strictest_command_needs() {
    let ws = workspace();
    let flag = || set(1, CueProperty::Flagged { value: true });
    let class = |commands| message_class(&command(Command::Transaction { commands }), &ws);
    assert_eq!(class(vec![flag(), flag()]), GuestClass::Annotate);
    assert_eq!(class(vec![flag(), media(1, "a.wav")]), GuestClass::Edit);
    assert_eq!(class(vec![]), GuestClass::Edit);
    let setting = Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::OscEnabled { value: true },
    };
    assert_eq!(class(vec![flag(), setting]), GuestClass::HostOnly);
    let nested = Command::Transaction {
        commands: vec![flag()],
    };
    assert_eq!(class(vec![nested]), GuestClass::HostOnly);
    let all = cx(&ws, CollabRights::ALL);
    let message = command(Command::Transaction {
        commands: vec![flag(), media(1, "../a.wav")],
    });
    assert_eq!(admit(message, &all), Err(GuestRefusal::FileOutsideShow));
}

#[test]
fn a_path_is_in_the_show_folder_only_when_no_system_reads_it_as_a_way_out() {
    for inside in [
        "a.wav",
        "audio/Act 1/kick 2.wav",
        ".hidden/a.wav",
        "a..b/c...d.wav",
        "Cafe\u{301}/\u{d55c}.wav",
        "\u{1f469}\u{200d}\u{1f680}.wav",
        "console.wav",
        "com10.wav",
        "What?.wav",
    ] {
        assert!(is_in_show_folder(inside), "{inside:?}");
    }
    for outside in [
        "",
        // Up, and what may be read as up.
        "..",
        "../a.wav",
        "audio/../../a.wav",
        "audio/./a.wav",
        "audio/... /a.wav",
        ".. /a.wav",
        ".\u{200d}./a.wav",
        "\u{feff}../a.wav",
        "\u{a0}/a.wav",
        "audio/..",
        // Absolute, and a folder.
        "/a.wav",
        "//server/share/a.wav",
        "audio//a.wav",
        "audio/",
        // Windows: drives, shares, devices, streams, names it trims.
        "C:/a.wav",
        "C:a.wav",
        r"C:\a.wav",
        r"\a.wav",
        r"\\server\share\a.wav",
        r"\\?\C:\a.wav",
        r"audio\..\..\a.wav",
        "a.wav:hidden",
        "NUL",
        "audio/nul.wav",
        "aux .wav",
        "COM1.wav",
        "lpt\u{b9}",
        "conin$",
        "audio /a.wav",
        "a.wav.",
        // What no name has.
        "a\0.wav",
        "a\n.wav",
        ":/a.wav",
    ] {
        assert!(!is_in_show_folder(outside), "{outside:?}");
    }
    assert!(!is_in_show_folder(&"a/".repeat(3000)));
    assert!(!is_in_show_folder(&"a".repeat(MAX_GUEST_PATH_BYTES + 1)));
}

/// The paths a link leads to: the real path decides, byte for byte.
#[test]
fn a_link_out_of_the_show_folder_is_outside_it() {
    let posix = |file, folder| real_path_inside(file, folder, PathStyle::Posix);
    assert!(posix("/Show/audio/a.wav", "/Show"));
    assert!(posix("/Show/a.wav", "/Show/"));
    assert!(posix("/a.wav", "/"));
    for outside in [
        "/Private/a.wav",
        "/Show2/a.wav",
        "/show/a.wav",
        "/Show",
        "/Show/",
        "/Show/../a.wav",
        "Show/a.wav",
        "",
    ] {
        assert!(!posix(outside, "/Show"), "{outside}");
    }
    assert!(!posix("/a.wav", "") && !posix("Show/a.wav", "Show"));
    let windows = |file, folder| real_path_inside(file, folder, PathStyle::Windows);
    assert!(windows(r"\\?\C:\Show\audio\a.wav", r"\\?\C:\Show"));
    assert!(!windows(r"\\?\UNC\nas\x\a.wav", r"\\?\C:\Show"));
    assert!(!windows(r"\\?\C:\Shows\a.wav", r"\\?\C:\Show"));
}

/// Every way an edit names a file goes by the path rule, and what passes is listed for the
/// engine to follow its links.
#[test]
fn a_guest_names_files_only_inside_the_show_folder_in_every_command() {
    let ws = workspace();
    let edit = cx(&ws, EDIT);
    let at = || Position {
        list: ws.cue_lists[0].id,
        parent: None,
        index: 0,
    };
    let group = |child: Cue| {
        let mut group = audio(20, "x.wav");
        group.kind = CueKind::Group {
            crossfade: Default::default(),
            mode: crate::GroupMode::Timeline,
            children: vec![child],
        };
        group
    };
    let all_with = |path: &str| {
        let cue = || audio(9, path);
        vec![
            media(1, path),
            set(
                1,
                CueProperty::Kind {
                    value: cue().kind.clone(),
                },
            ),
            set(
                1,
                CueProperty::Kind {
                    value: group(cue()).kind,
                },
            ),
            Command::BatchSet {
                ids: vec![id(1), id(2)],
                property: CueProperty::Media {
                    value: Some(MediaRef::new(path)),
                },
            },
            Command::AddCue {
                at: at(),
                cue: group(cue()),
                auto_number: false,
            },
            Command::Paste {
                at: at(),
                cues: vec![cue()],
            },
            Command::PasteClipboard {
                at: at(),
                cues: vec![group(cue())],
                source_dir: None,
            },
        ]
    };
    for (n, given) in all_with("video/new.wav").into_iter().enumerate() {
        let admitted = admit(command(given.clone()), &edit).unwrap();
        assert_eq!(admitted.message, command(given), "{n}");
        assert_eq!(admitted.new_files, [MediaRef::new("video/new.wav")], "{n}");
    }
    // A file of another cue, as the guest was told it, names nothing either.
    for path in ["../new.wav", "/etc/passwd", "//evil/x/a.wav", ":/out.wav"] {
        for given in all_with(path) {
            let refused = admit(command(given), &edit);
            assert_eq!(refused, Err(GuestRefusal::FileOutsideShow), "{path}");
        }
    }
    let fields = serde_json::json!({"media": "a.wav"});
    let kind_fields = set(
        1,
        CueProperty::KindFields {
            value: fields.as_object().unwrap().clone(),
        },
    );
    assert!(admit(command(kind_fields), &edit).is_err());
    // A show with no file has no folder.
    let unsaved = GuestCx {
        saved: false,
        ..edit
    };
    assert!(admit(command(media(1, "new.wav")), &unsaved).is_err());
    // No file: always.
    let clear = set(1, CueProperty::Media { value: None });
    assert!(admit(command(clear), &unsaved).is_ok());
}

/// The guest edits, copies and pastes a cue whose file is outside the show folder without ever
/// being told where that is, and the cue keeps its file.
#[test]
fn a_cue_keeps_a_file_the_guest_was_only_told_the_name_of() {
    let ws = workspace();
    let edit = cx(&ws, EDIT);
    let told = guest_media(ws.cue_lists[0].cues[1].kind.media().unwrap());
    assert_eq!(told.as_str(), ":/out.wav");
    let paste = |n, source_dir: Option<&str>| {
        command(Command::PasteClipboard {
            at: Position {
                list: ws.cue_lists[0].id,
                parent: None,
                index: 0,
            },
            cues: vec![audio(n, told.as_str())],
            source_dir: source_dir.map(str::to_owned),
        })
    };
    let kind = command(set(
        2,
        CueProperty::Kind {
            value: audio(2, told.as_str()).kind,
        },
    ));
    for message in [kind, paste(2, None), paste(2, Some(WITHHELD_FOLDER))] {
        let admitted = admit(message, &edit).unwrap();
        assert_eq!(admitted.new_files, []);
        let text = format!("{:?}", admitted.message);
        assert!(text.contains(&format!("{SECRET}/out.wav")), "{text}");
    }
    // Cue 1 does not hold that file, and files of the guest's own computer are not here.
    for message in [paste(1, None), paste(2, Some("/Users/kim/Show"))] {
        assert_eq!(admit(message, &edit), Err(GuestRefusal::FileOutsideShow));
    }
}

#[test]
fn a_guest_is_told_only_the_name_of_a_file_outside_the_show_folder() {
    for (path, told) in [
        ("audio/a.wav", "audio/a.wav"),
        ("", ""),
        ("/Users/sam/a.wav", ":/a.wav"),
        ("../Audio/a.wav", ":/a.wav"),
        ("//nas/share/a.wav", ":/a.wav"),
        ("C:/Users/sam/a.wav", ":/a.wav"),
        // A Windows path a Mac takes for one long name.
        (r"Users\sam\a.wav", ":/a.wav"),
        ("C:a.wav", ":/a.wav"),
        ("/Users/sam/", ":/"),
        (":/a.wav", ":/a.wav"),
    ] {
        assert_eq!(guest_path(path), told, "{path}");
    }
}

/// Nothing sent to a guest says where the show or its files are, or an OSC passcode.
#[test]
fn no_message_tells_a_guest_a_path_or_a_passcode() {
    use crate::protocol::*;
    let mut snapshot = snapshot();
    let file = MediaRef::new(format!("{SECRET}/x.wav"));
    let words = format!("cannot open {SECRET}/x.wav");
    let ws = &mut snapshot.workspace;
    ws.settings.osc_access = crate::OscAccess::new_workspace(7777);
    ws.settings
        .cue_templates
        .insert("audio".into(), audio(30, file.as_str()));
    let mut group = audio(31, "x.wav");
    group.kind = CueKind::Group {
        crossfade: Default::default(),
        mode: crate::GroupMode::Timeline,
        children: vec![audio(32, file.as_str())],
    };
    ws.cue_lists[0].cues.push(group.clone());
    let mut stage: crate::Stage = serde_json::from_value(serde_json::json!({
        "id": Uuid::from_u128(5), "name": "S", "width": 10, "height": 10, "keep_black": false
    }))
    .unwrap();
    stage.mask = Some(file.clone());
    ws.stages.push(stage.clone());
    let settings = Box::new(ws.settings.clone());
    snapshot.document.path = Some(format!("{SECRET}/Hamlet.openlab"));
    let problems = vec![
        WireProblem::MediaMissing {
            media: file.clone(),
        },
        WireProblem::MediaUnsupported {
            media: file.clone(),
            reason: words.clone(),
        },
    ];
    let warning = WireWarning::notice("media_damaged", words.clone(), None);
    snapshot.problems = vec![CueProblems {
        cue: id(10),
        problems: problems.clone(),
    }];
    snapshot.warnings = vec![warning.clone()];
    let document = snapshot.document.clone();
    let snapshot = Box::new(snapshot);
    let list = CueListId(Uuid::from_u128(2));
    let result = |outcome| ServerMessage::Result {
        id: RequestId(1),
        outcome,
    };
    let sent = [
        ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            doc: Some(DocId(1)),
            snapshot: Some(snapshot.clone()),
            workspaces: None,
            effects: None,
        },
        ServerMessage::Snapshot { snapshot },
        ServerMessage::ModelChanged {
            revision: 2,
            upserts: vec![
                Upsert::Cue {
                    list,
                    parent: None,
                    index: 0,
                    cue: Box::new(group),
                },
                Upsert::Stage { index: 0, stage },
                Upsert::Settings {
                    name: "Hamlet".into(),
                    settings,
                },
            ],
            deletes: vec![],
        },
        ServerMessage::Document { document },
        ServerMessage::Runtime {
            seq: 1,
            changes: vec![
                RuntimeChange::Problems {
                    cue: id(10),
                    problems,
                },
                RuntimeChange::Warning {
                    warning: warning.clone(),
                },
            ],
        },
        ServerMessage::Warnings {
            warnings: vec![warning],
        },
        ServerMessage::MediaCopied {
            report: Box::new(MediaCopyReport {
                on_demand: false,
                copied: 0,
                reused: 0,
                in_folder: 0,
                failed: vec![MediaCopyFailure {
                    cue: id(10),
                    file: file.as_str().into(),
                    reason: MediaCopyReason::Other,
                    message: words.clone(),
                }],
                failed_count: 1,
                cancelled: false,
            }),
        },
        result(Outcome::Error(ErrorBody::new(ErrorCode::Io, words.clone()))),
        ServerMessage::refusal(ErrorCode::Io, words.clone()),
        // An answer to what a guest is refused, should one get this far.
        result(Outcome::Ok(OkBody {
            revision: None,
            data: Some(ResultData::RecoveryOffer {
                path: words.clone(),
                workspace_name: "Hamlet".into(),
                modified_ms: 0,
            }),
        })),
    ];
    for message in sent {
        let name = message.type_name();
        let before = encode_server(&message).unwrap();
        assert!(before.contains("Private"), "{name}: the test means it");
        let after = encode_server(&guest_message(message).unwrap()).unwrap();
        for secret in ["Private", "sam", "7777"] {
            assert!(!after.contains(secret), "{name}: {after}");
        }
    }
    // Not sent at all: the show log, other shows, and this computer's own lists.
    for message in [
        ServerMessage::Log {
            level: LogLevel::Info,
            message: words,
        },
        ServerMessage::Workspaces { workspaces: vec![] },
        ServerMessage::Collaboration {
            state: Box::default(),
        },
    ] {
        assert_eq!(guest_message(message), None);
    }
}

/// The status names every output device the engine opened, for its other shows too.
#[test]
fn a_guest_is_told_the_engines_health_but_no_output_device() {
    let text = include_str!("../../../../fixtures/protocol/server/status.json");
    let message = decode_server(text).unwrap();
    let ServerMessage::Status { status } = &message else {
        panic!("{message:?}");
    };
    assert!(status.device.name.is_some() && !status.outputs.is_empty());
    let mut expected = status.clone();
    // That incoming timecode or network input is off is told: lists and remotes then start nothing.
    let mut message = message.clone();
    if let ServerMessage::Status { status } = &mut message {
        status.timecode_input_disabled = true;
        status.network_external_input_disabled = true;
        status.network_local_input_disabled = true;
    }
    expected.timecode_input_disabled = true;
    expected.network_external_input_disabled = true;
    expected.network_local_input_disabled = true;
    expected.device.name = None;
    expected.outputs.clear();
    let expected = ServerMessage::Status { status: expected };
    assert_eq!(guest_message(message), Some(expected));
}

#[test]
fn a_join_code_is_read_as_people_type_it() {
    let code = CollabCode::from_random(7_300_420_189).unwrap();
    assert_eq!(code.as_str(), "00420189");
    // A number past the last whole round of codes would make the first ones likelier.
    assert_eq!(CollabCode::from_random(u64::MAX), None);
    for typed in ["00420189", "0042-0189", " 00 42 - 01 89 "] {
        assert_eq!(CollabCode::parse(typed).as_ref(), Some(&code), "{typed}");
    }
    for bad in [
        "",
        "0042018",
        "004201890",
        "0042018O",
        "０0420189",
        "7KQ2M-9XTB4",
    ] {
        assert_eq!(CollabCode::parse(bad), None, "{bad}");
    }
    assert!(!format!("{code:?}").contains("AJZ"));
}

#[test]
fn an_address_is_a_name_or_number_with_a_port_or_without() {
    for (typed, host, port) in [
        ("booth.local", "booth.local", COLLAB_PORT),
        (" 192.0.2.7:53101 ", "192.0.2.7", 53101),
        ("fe80::1%en0", "fe80::1%en0", COLLAB_PORT),
        ("[2001:db8::1]:80", "2001:db8::1", 80),
        ("[::1]", "::1", COLLAB_PORT),
    ] {
        let expected = CollabAddress {
            host: host.into(),
            port,
        };
        assert_eq!(CollabAddress::parse(typed), Some(expected), "{typed}");
    }
    for bad in [
        "",
        ":80",
        "booth:",
        "booth:0",
        "booth:65536",
        "booth:+80",
        "booth:80:81",
        "http://booth",
        "booth/x",
        "a b",
        "b\u{f6}\u{f6}th",
        "[booth]:80",
        "[::1]80",
        "[::1",
        "fe80::1%",
    ] {
        assert_eq!(CollabAddress::parse(bad), None, "{bad}");
    }
    assert_eq!(CollabAddress::parse(&"a".repeat(254)), None);
}

proptest::proptest! {
    /// Whatever passes the path rule stays in the show folder when the engine stores and reads
    /// it, on either system.
    #[test]
    fn what_passes_the_path_rule_resolves_inside_the_show_folder(
        path in "([a-zC:/\\\\. \u{301}\u{200d}\u{ff0e}]|\\.\\.|\\PC){0,12}"
    ) {
        if is_in_show_folder(&path) {
            for (style, folder) in [(PathStyle::Posix, "/Show"), (PathStyle::Windows, r"C:\Show")] {
                let stored = crate::portable_ref(&path, Some(folder), style);
                proptest::prop_assert_eq!(stored.as_str(), &path);
                let real = resolve(stored.as_str(), &to_portable(folder, style));
                proptest::prop_assert!(real_path_inside(&real, folder, style), "{}", real);
            }
        }
        // And what a guest is told is either that path or no path it may send.
        let told = guest_path(&path);
        proptest::prop_assert!(told == path || !is_in_show_folder(&told));
        proptest::prop_assert!(guest_path(&told) == told);
    }
}

/// What names a device, a port or a file of the show computer is refused in every way it could
/// come: chosen in a new patch, or beside something allowed.
#[test]
fn a_guest_never_chooses_a_device_of_the_show_computer() {
    let ws = workspace();
    let decode = |json: serde_json::Value| -> Command { serde_json::from_value(json).unwrap() };
    let uuid = Uuid::from_u128(9);
    let patch = |device: serde_json::Value| {
        decode(serde_json::json!({ "type": "add_midi_patch", "index": 0,
            "patch": { "id": uuid, "name": "Desk", "device": device } }))
    };
    let input = |device: &str| {
        decode(serde_json::json!({ "type": "add_input_patch", "index": 0,
            "patch": { "id": uuid, "name": "Mic", "device": { "type": device } } }))
    };
    let network = |interface: serde_json::Value| {
        decode(
            serde_json::json!({ "type": "add_network_patch", "index": 0, "patch": {
            "id": uuid, "name": "Desk", "host": "10.0.0.2", "port": 53000, "protocol": "udp",
            "interface": interface } }),
        )
    };
    let stage = |mask: serde_json::Value| {
        decode(
            serde_json::json!({ "type": "add_stage", "index": 0, "stage": {
            "id": uuid, "name": "S", "width": 10, "height": 10, "mask": mask } }),
        )
    };
    let null = || serde_json::Value::Null;
    for allowed in [patch(null()), input("none"), network(null()), stage(null())] {
        assert!(admit(command(allowed), &cx(&ws, EDIT)).is_ok());
    }
    let panic = |value| Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::PanicDuration { value },
    };
    for refused in [
        patch("IAC".into()),
        // The system's input is a microphone all the same.
        input("system"),
        network("en0".into()),
        stage("mask.png".into()),
        Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::OscPort { value: 53000 },
        },
    ] {
        let beside = Command::Transaction {
            commands: vec![panic(1.0), refused.clone()],
        };
        for refused in [refused, beside] {
            let answer = admit(command(refused), &cx(&ws, CollabRights::ALL));
            assert_eq!(answer.unwrap_err(), GuestRefusal::HostOnly);
        }
    }
    let answer = admit(command(panic(1.0)), &cx(&ws, NEW_GUEST_RIGHTS));
    assert_eq!(answer.unwrap_err(), GuestRefusal::NeedsEdit);
    let mut show_mode = cx(&ws, CollabRights::ALL);
    show_mode.show_mode = true;
    let answer = admit(command(panic(1.0)), &show_mode);
    assert_eq!(answer.unwrap_err(), GuestRefusal::ShowModeViewOnly);
}

/// A cue template's file is judged as a cue's: kept if the template holds it, else inside the
/// show folder.
#[test]
fn a_templates_file_keeps_to_the_show_folder() {
    let mut ws = workspace();
    let held = format!("{SECRET}/bed.wav");
    ws.settings
        .cue_templates
        .insert("audio".into(), audio(30, &held));
    let template = |path: &str| Command::SetCueTemplate {
        kind: "audio".into(),
        template: Some(Box::new(audio(30, path))),
    };
    let property = |path: &str| Command::SetCueTemplateProperty {
        kind: "audio".into(),
        property: CueProperty::Media {
            value: Some(MediaRef::new(path)),
        },
    };
    let cx = cx(&ws, EDIT);
    for (told, stored) in [
        (template(":/bed.wav"), template(&held)),
        (property(":/bed.wav"), property(&held)),
    ] {
        let admitted = admit(command(told), &cx).unwrap();
        assert_eq!(admitted.message, command(stored));
        assert_eq!(admitted.new_files, []);
    }
    for outside in [
        template("/etc/x.wav"),
        property("../x.wav"),
        property(":/y.wav"),
    ] {
        let answer = admit(command(outside), &cx);
        assert_eq!(answer.unwrap_err(), GuestRefusal::FileOutsideShow);
    }
    let admitted = admit(command(property("audio/x.wav")), &cx).unwrap();
    assert_eq!(admitted.new_files, [MediaRef::new("audio/x.wav")]);
}

/// Where the patches play and the routes are shown is told by name, and nothing more of the
/// computer: no path in a reason, no id of a display.
#[test]
fn a_guest_is_told_the_names_of_the_devices_a_show_uses() {
    use crate::protocol::{OkBody, Outcome, ResultData, encode_server};
    let id = Uuid::from_u128(9);
    let ok = |data: serde_json::Value| {
        let data: ResultData = serde_json::from_value(data).unwrap();
        let outcome = Outcome::Ok(OkBody {
            revision: None,
            data: Some(data),
        });
        let sent = guest_message(ServerMessage::Result {
            id: RequestId(1),
            outcome,
        });
        encode_server(&sent.unwrap()).unwrap()
    };
    let reason = format!("cannot open {SECRET}/x");
    let told = ok(serde_json::json!({ "type": "patch_mappings", "patches": [{
        "patch": id,
        "mapping": { "device": "Main Desk", "channels": [0, 1] },
        "resolution": { "type": "device_missing", "device": "Main Desk", "reason": reason },
    }] }));
    assert!(
        told.contains("Main Desk") && !told.contains("Private"),
        "{told}"
    );
    let told = ok(serde_json::json!({ "type": "route_displays",
        "routes": [{
            "route": id,
            "mapping": { "display": "UUID-77", "name": "Projector", "width": 800, "height": 600 },
            "state": { "state": "shown", "display": "UUID-77" },
        }],
        "stages": [{ "stage": id, "mask_problem": reason }],
    }));
    assert!(told.contains("Projector"), "{told}");
    assert!(
        !told.contains("UUID-77") && !told.contains("Private"),
        "{told}"
    );
}

/// A piece of a picture is passed on whole or not at all, by either computer.
#[test]
fn a_piece_of_a_picture_that_is_none_is_not_passed_on() {
    use crate::protocol::{OkBody, Outcome, ResultData, ServerMessage};
    let piece = crate::StillPiece {
        still: "0123456789abcdef".repeat(2),
        width: 2,
        height: 1,
        from: 0,
        pixels: "/wAA/wAAgIA=".into(),
    };
    let told = |piece: &crate::StillPiece| {
        let data = Some(ResultData::CueStill(Box::new(piece.clone())));
        let outcome = Outcome::Ok(OkBody {
            revision: None,
            data,
        });
        let id = RequestId(1);
        match guest_message(ServerMessage::Result { id, outcome }) {
            Some(ServerMessage::Result { outcome, .. }) => outcome,
            other => panic!("{other:?}"),
        }
    };
    assert!(matches!(told(&piece), Outcome::Ok(_)));
    let huge = crate::StillPiece {
        width: 40_000,
        ..piece
    };
    assert!(matches!(told(&huge), Outcome::Error(e) if e.code == ErrorCode::OutcomeUnknown));
}
