// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The client, session and supervisor on the real engine.

mod common;

use std::sync::{Arc, Mutex, mpsc};

use common::{Rig, cue, cue_id};
use openlab_app::client::{Client, ClientEvent, Failure};
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_app::session::Session;
use openlab_app::supervisor::Alarm;
use openlab_core::protocol::{ErrorCode, Request, TransportAction, WireCueState};
use openlab_core::{Command, CueKind, Position};

fn add(rig: &Rig, doc: openlab_app::client::DocKey, n: u128, kind: CueKind) -> Command {
    let list = rig.list(doc);
    Command::AddCue {
        at: Position {
            list,
            parent: None,
            index: rig.store(doc).workspace().cue_lists[0].cues.len(),
        },
        cue: cue(n, kind),
        auto_number: true,
    }
}

#[test]
fn a_workspace_is_made_edited_played_saved_and_closed() {
    let mut rig = Rig::new();
    rig.until("it is told ready", |r| {
        r.events
            == [ClientEvent::Ready {
                offer_recovery: false,
            }]
    });
    let doc = rig.new_workspace();
    let command = add(&rig, doc, 1, CueKind::Wait { duration: 5.0 });
    let call = rig.client.edit_call(doc, command);
    rig.answer(&call).unwrap();
    // The change comes before the answer that names it.
    let wait = rig.store(doc).cue(cue_id(1)).unwrap().clone();
    assert_eq!(wait.number.as_deref(), Some("1"));

    rig.client.transport(
        doc,
        TransportAction::Start {
            cue: cue_id(1),
            audition: false,
        },
    );
    rig.advance(1.0);
    rig.until("the cue runs", |r| {
        r.store(doc).state(cue_id(1)).state == WireCueState::Running
            && r.store(doc).progress.contains_key(&cue_id(1))
    });

    // A refusal nobody waits for is told in the window.
    rig.client
        .edit(doc, Command::RemoveCue { id: cue_id(99) }, None);
    rig.until("the footer", |r| {
        !r.client.doc(doc).unwrap().notices.is_empty()
    });

    let path = rig.dir.path().join("Zauberflöte 魔笛.openlab");
    let call = rig.client.request(
        doc,
        Request::SaveAs {
            path: path.to_str().unwrap().to_owned(),
        },
    );
    rig.worked(&call).unwrap();
    rig.until("it is saved", |r| !r.store(doc).document.dirty);
    assert_eq!(rig.client.doc(doc).unwrap().name(), "Zauberflöte 魔笛");

    rig.client.undo(doc);
    rig.until("the cue is gone", |r| r.store(doc).cue(cue_id(1)).is_none());
    let call = rig.client.close(doc, false);
    let refused = rig.worked(&call).unwrap_err();
    assert_eq!(refused.code(), Some(ErrorCode::UnsavedChanges));
    let call = rig.client.close(doc, true);
    rig.worked(&call).unwrap();
    rig.until("it is closed", |r| r.client.docs().is_empty());
}

/// The app may draw between any two things the session tells it. Told one at a time, no workspace is
/// ever there with its connection not up: its window would refuse the first edit or GO as if the
/// engine were gone.
#[test]
fn a_workspace_is_never_there_before_its_connection_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let _ended = common::EngineEnded(dir.path().to_owned());
    let (told, news) = mpsc::channel();
    let (go_on, taken_in) = mpsc::channel::<()>();
    let turn = Mutex::new((told, taken_in));
    // The session waits, after each thing it tells, until the app has taken it in.
    let wake = Arc::new(move || {
        let turn = turn.lock().unwrap();
        if turn.0.send(()).is_ok() {
            let _ = turn.1.recv();
        }
    });
    let session = Session::start(common::launch(dir.path()), wake).unwrap();
    let mut client = Client::new(session);
    let mut asked = false;
    for _ in 0..200 {
        // An engine that does not come is told of again and again, so this ends too.
        news.recv().expect("the session says more");
        client.pump(0.0);
        for doc in client.docs() {
            assert!(client.is_bound(doc.key), "there, and not reachable");
        }
        if !client.docs().is_empty() {
            break;
        }
        if client.is_connected() && !asked {
            asked = true;
            client.new_workspace();
        }
        go_on.send(()).unwrap();
    }
    assert_eq!(client.docs().len(), 1);
    drop((go_on, news));
    client.end(true);
}

/// The engine is killed while a show plays: an alarm, a new engine, and both windows back, the
/// saved one from its file and the never-saved one, unchanged, as a new one.
#[test]
fn a_killed_engine_is_replaced_and_its_workspaces_taken_up_again() {
    let mut rig = Rig::new();
    let doc = rig.new_workspace();
    let command = add(&rig, doc, 1, CueKind::Wait { duration: 5.0 });
    rig.client.edit(doc, command, None);
    let path = rig.dir.path().join("show.openlab");
    let call = rig.client.request(
        doc,
        Request::SaveAs {
            path: path.to_str().unwrap().to_owned(),
        },
    );
    rig.worked(&call).unwrap();
    rig.client.tell(doc, Request::SetShowMode { on: true });
    rig.client.transport(
        doc,
        TransportAction::Start {
            cue: cue_id(1),
            audition: false,
        },
    );
    rig.until("it plays in Show Mode", |r| {
        r.store(doc).is_playing() && r.client.doc(doc).unwrap().show_mode()
    });

    let launch = common::launch(rig.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    rig.events.clear();
    SystemProcesses::new(launch).end(info.pid);
    rig.until("the alarm", |r| {
        r.events
            .contains(&ClientEvent::Alarm(Alarm::EngineStopped { crashed: true }))
    });
    assert!(!rig.store(doc).is_playing());
    // A request now goes nowhere, and says so. The supervisor's alarm can come before the
    // connection's end is read: sent in that gap, it fails as the connection ends instead of at
    // once. The operator is told the same either way.
    let call = rig.client.request(doc, Request::Save);
    let answer = rig.answer(&call);
    assert!(
        matches!(answer, Err(Failure::NotConnected | Failure::Disconnected)),
        "{answer:?}"
    );

    rig.until("a new engine", |r| r.client.is_connected());
    rig.until_worked("the window is bound", |r| {
        r.events
            .iter()
            .any(|e| matches!(e, ClientEvent::Reattached(report) if report.failed.is_empty()))
            && r.client.is_bound(doc)
    });
    // It is in Show Mode as it was, so no edit is sent.
    let command = add(&rig, doc, 2, CueKind::Memo);
    let call = rig.client.edit_call(doc, command.clone());
    assert_eq!(rig.answer(&call), Err(Failure::ShowMode));
    rig.client.tell(doc, Request::SetShowMode { on: false });
    rig.until("Edit Mode", |r| !r.client.doc(doc).unwrap().show_mode());
    let call = rig.client.edit_call(doc, command);
    rig.answer(&call).unwrap();
    assert_eq!(rig.client.docs().len(), 1);
    assert!(rig.store(doc).cue(cue_id(1)).is_some());
}

fn template_show(id: u128) -> openlab_core::Workspace {
    let id = uuid::Uuid::from_u128(id);
    openlab_core::Workspace::new_empty(
        openlab_core::WorkspaceId(id),
        openlab_core::CueListId(id),
        openlab_core::PatchId(id),
        openlab_core::NetworkPatchId(id),
    )
}

/// The engine is killed with three untouched windows open: a copy of a template, a copy of the
/// default and a blank one. The template is deleted and the default changed before the new engine
/// opens them again: each window has what it had, and nothing is said to be lost.
#[test]
fn untouched_copies_of_templates_and_a_blank_one_come_back_as_they_were_after_a_kill() {
    let mut rig = Rig::new();
    let support = openlab_engine::persist::AppDirs::new(rig.dir.path());
    let templates = support.templates_dir();
    std::fs::create_dir_all(&templates).unwrap();
    let template = |name: &str, cues: u128| {
        let mut ws = template_show(900 + cues);
        ws.cue_lists[0].cues = (1..=cues).map(|n| common::cue(n, CueKind::Memo)).collect();
        std::fs::write(
            templates.join(format!("{name}.openlab")),
            openlab_core::save_show(&ws).unwrap(),
        )
        .unwrap();
    };
    template("Tour", 6);
    template("House", 2);
    template("Other", 4);
    let default = |rig: &mut Rig, name: &str| {
        let call = rig.client.app_request(Request::SetDefaultTemplate {
            name: Some(name.into()),
        });
        rig.answer(&call).unwrap();
    };
    default(&mut rig, "House");
    let open = |rig: &mut Rig, request: Request| {
        let open = rig.client.docs().len() + 1;
        let call = rig.client.document_request(request);
        rig.opened(&call);
        rig.until("its window", |r| {
            r.client.docs().len() == open
                && r.client.docs().iter().all(|d| r.client.is_bound(d.key))
        });
        rig.client.docs().last().unwrap().key
    };
    let named = |name: Option<&str>| Request::NewFromTemplate {
        name: name.map(str::to_owned),
    };
    let tour = open(&mut rig, named(Some("Tour")));
    let blank = open(&mut rig, named(None));
    let house = open(&mut rig, Request::New {});
    let count = |r: &Rig, doc| r.store(doc).workspace().cues().count();
    let counts = |r: &Rig| [tour, blank, house].map(|d| count(r, d));
    assert_eq!(counts(&rig), [6, 0, 2]);
    let recovery = support.recovery_dir();
    rig.until("the copies are on disk", |_| {
        std::fs::read_dir(&recovery).is_ok_and(|d| {
            d.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "openlab"))
                .count()
                == 2
        })
    });

    default(&mut rig, "Other");
    std::fs::remove_file(templates.join("Tour.openlab")).unwrap();
    template("House", 5);
    let launch = common::launch(rig.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    rig.events.clear();
    SystemProcesses::new(launch).end(info.pid);
    rig.until("they are taken up again", |r| {
        r.events
            .iter()
            .any(|e| matches!(e, ClientEvent::Reattached(_)))
    });
    let report = rig
        .events
        .iter()
        .find_map(|e| match e {
            ClientEvent::Reattached(report) => Some(report.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(report, Default::default());
    rig.until("the windows are bound", |r| {
        [tour, blank, house].iter().all(|d| r.client.is_bound(*d))
    });
    assert_eq!(counts(&rig), [6, 0, 2]);
}

/// The engine dies as a copy of a template opens, before the app has its window: the new engine
/// opens the copy again and its window comes, with what the template held.
#[test]
fn a_copy_whose_window_had_not_come_yet_is_opened_again_after_a_kill() {
    let mut rig = Rig::new();
    let support = openlab_engine::persist::AppDirs::new(rig.dir.path());
    std::fs::create_dir_all(support.templates_dir()).unwrap();
    let mut ws = template_show(9);
    ws.cue_lists[0].cues = vec![common::cue(1, CueKind::Memo)];
    let file = support.templates_dir().join("Tour.openlab");
    std::fs::write(&file, openlab_core::save_show(&ws).unwrap()).unwrap();
    rig.client.document_request(Request::NewFromTemplate {
        name: Some("Tour".into()),
    });
    let recovery = support.recovery_dir();
    rig.until_unseen("the copy is on disk", || {
        std::fs::read_dir(&recovery).is_ok_and(|d| {
            d.flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "openlab"))
        })
    });
    assert!(rig.client.docs().is_empty(), "no window yet");
    std::fs::remove_file(file).unwrap();
    let launch = common::launch(rig.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    rig.events.clear();
    SystemProcesses::new(launch).end(info.pid);
    rig.until("it is taken up again", |r| {
        let told = |e: &ClientEvent| matches!(e, ClientEvent::Reattached(_));
        r.events.iter().any(told) && r.client.docs().len() == 1
    });
    let told = rig.events.iter().find_map(|e| match e {
        ClientEvent::Reattached(report) => Some(report.clone()),
        _ => None,
    });
    assert_eq!(told, Some(Default::default()), "nothing is lost");
    let doc = rig.client.docs()[0].key;
    assert!(rig.store(doc).cue(cue_id(1)).is_some());
}

/// The disk refused the recovery file, so an untouched copy of a template is gone with its engine:
/// its window closes and the operator is told, never given a blank one in its place.
#[test]
fn an_untouched_copy_with_no_recovery_file_is_reported_lost_not_reopened_blank() {
    let mut rig = Rig::new();
    let support = openlab_engine::persist::AppDirs::new(rig.dir.path());
    std::fs::create_dir_all(support.templates_dir()).unwrap();
    std::fs::create_dir_all(support.recovery_dir().parent().unwrap()).unwrap();
    std::fs::write(support.recovery_dir(), "in the way").unwrap();
    let ws = template_show(9);
    std::fs::write(
        support.templates_dir().join("Tour.openlab"),
        openlab_core::save_show(&ws).unwrap(),
    )
    .unwrap();
    let call = rig.client.document_request(Request::NewFromTemplate {
        name: Some("Tour".into()),
    });
    rig.opened(&call);
    let launch = common::launch(rig.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    rig.events.clear();
    SystemProcesses::new(launch).end(info.pid);
    rig.until("the loss is told", |r| {
        r.events.iter().any(|e| {
            matches!(e, ClientEvent::Reattached(report)
                if report.failed.len() == 1
                    && report.failed[0].1 == openlab_app::strings::REATTACH_NO_AUTOSAVE)
        })
    });
    assert!(rig.client.docs().is_empty());
}

/// A second app starts while a show plays and another local program holds every one of the
/// engine's handshake places with idle sockets, so the engine closes the new app's connections
/// at once: the new app says the engine is not answering and keeps trying, and the engine plays
/// on and is reached once the places are free.
#[test]
fn a_second_app_never_ends_an_engine_that_closes_its_connections() {
    let mut first = Rig::new();
    let doc = first.new_workspace();
    let command = add(&first, doc, 1, CueKind::Wait { duration: 600.0 });
    first.client.edit(doc, command, None);
    first.client.transport(
        doc,
        TransportAction::Start {
            cue: cue_id(1),
            audition: false,
        },
    );
    first.advance(1.0);
    first.until("the cue runs", |r| {
        r.store(doc).state(cue_id(1)).state == WireCueState::Running
    });

    let launch = common::launch(first.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    // The engine's handshake places (8) and more.
    let held: Vec<std::net::TcpStream> = (0..12)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", info.port)).unwrap())
        .collect();
    let mut second = Rig::starting(launch.clone(), tempfile::tempdir().unwrap());
    second.until("the operator is told", |r| {
        r.events.contains(&ClientEvent::Alarm(Alarm::NotResponding))
    });
    assert!(SystemProcesses::new(launch.clone()).is_engine(info.pid));
    first.pump();
    assert!(
        first
            .events
            .iter()
            .all(|e| !matches!(e, ClientEvent::Alarm(_))),
        "{:?}",
        first.events
    );

    drop(held);
    second.until("the second app reaches the engine", |r| {
        r.events.contains(&ClientEvent::Ready {
            offer_recovery: false,
        })
    });
    first.advance(1.0);
    assert_eq!(
        first.store(doc).state(cue_id(1)).state,
        WireCueState::Running
    );
    assert_eq!(read_info(&launch.info_path()).unwrap().pid, info.pid);
    second.client.end(false);
}

/// An engine as the wire has it: it lists the golden show to the app connection, and to the show's
/// says `welcome`, then `then`.
fn stub_engine(dir: &std::path::Path, welcome: serde_json::Value, then: Vec<String>) {
    use tokio_tungstenite::tungstenite;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let file = dir.join("openLab").join("engine.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let info = serde_json::json!({
        "pid": 1, "port": listener.local_addr().unwrap().port(), "token": "t", "stopping": false
    });
    std::fs::write(file, info.to_string()).unwrap();
    let app = serde_json::json!({
        "type": "welcome", "protocol_version": openlab_core::protocol::PROTOCOL_VERSION,
        "workspaces": [{
            "doc": 3, "workspace_id": uuid::Uuid::from_u128(7), "name": "Hamlet", "path": null,
            "dirty": false
        }]
    });
    std::thread::spawn(move || {
        // Kept to the end: a socket dropped is a connection lost.
        let mut open = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut socket) = tungstenite::accept(stream.unwrap()) else {
                continue;
            };
            let Ok(hello) = socket.read() else { continue };
            if hello.to_text().unwrap().contains("\"workspace\"") {
                for text in std::iter::once(&welcome.to_string()).chain(&then) {
                    let _ = socket.send(tungstenite::Message::text(text.clone()));
                }
            } else {
                let _ = socket.send(tungstenite::Message::text(app.to_string()));
            }
            open.push(socket);
        }
    });
}

/// Messages with a value this version has not: a cue state, why a cue broke, a kind of change, of
/// problem and of cue. Only that part is left out, once told in the log each: the show's window
/// comes, and every other row, playhead and time in the same message goes on.
#[test]
fn a_value_from_another_version_costs_that_part_alone() {
    let dir = tempfile::tempdir().unwrap();
    let golden = include_str!("../../../fixtures/protocol/server/welcome.json");
    let mut welcome: serde_json::Value = serde_json::from_str(golden).unwrap();
    let cue = |n: u128| uuid::Uuid::from_u128(n);
    let shown = &mut welcome["snapshot"];
    let list = shown["workspace"]["cue_lists"][0]["id"].clone();
    shown["cue_states"] = serde_json::json!([
        { "cue": cue(10), "state": "running" },
        { "cue": cue(11), "state": "hovering" }
    ]);
    shown["workspace"]["cue_lists"][0]["cues"][1]["kind"] =
        serde_json::json!({ "type": "hologram", "beams": 3 });
    shown["warnings"] = serde_json::json!([{ "type": "beam_lost", "beam": 1 }]);
    let runtime = serde_json::json!({ "type": "runtime", "seq": 43, "changes": [
        { "type": "cue_state", "cue": cue(11), "state": "hovering" },
        { "type": "beam", "cue": cue(11), "on": true },
        { "type": "problems", "cue": cue(11), "problems": [{ "type": "beam_missing" }] },
        { "type": "playhead", "list": list, "cue": cue(10), "rev": 7 },
        { "type": "cue_state", "cue": cue(10), "state": "broken", "reason": "beam_lost" }
    ]});
    let progress = serde_json::json!({ "type": "progress", "items": [], "waits": [
        { "cue": cue(11), "wait": "beam_wait", "elapsed": 1.0, "remaining": 2.0 },
        { "cue": cue(10), "wait": "post_wait", "elapsed": 1.0, "remaining": 2.0 }
    ]});
    stub_engine(
        dir.path(),
        welcome,
        vec![runtime.to_string(), progress.to_string()],
    );
    let launch = openlab_app::processes::EngineLaunch {
        program: dir.path().join("no engine"),
        ..common::launch(dir.path())
    };
    let mut rig = Rig::starting(launch, dir);
    rig.until("the show comes and its times move", |r| {
        let store = r.client.docs().first().map(|d| &d.store);
        store.is_some_and(|s| s.waits.contains_key(&cue_id(10)))
    });
    let store = &rig.client.docs()[0].store;
    assert_eq!(store.runtime_seq(), 43, "the message was taken, not missed");
    let state = |n| store.state(cue_id(n)).state;
    assert_eq!(
        (state(10), state(11)),
        (WireCueState::Broken, WireCueState::Broken)
    );
    assert_eq!(
        store.playhead(openlab_core::CueListId(cue(1))),
        Some(cue_id(10))
    );
    let unknown = store.cue(cue_id(11)).expect("the row keeps its place");
    assert_eq!(unknown.kind, openlab_core::CueKind::Memo);
    assert_eq!(store.problems(cue_id(11)).len(), 1, "it still reads broken");
}
