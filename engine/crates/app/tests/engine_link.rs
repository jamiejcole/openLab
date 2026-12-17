// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The client, session and supervisor on the real engine.

mod common;

use common::{Rig, cue, cue_id};
use openlab_app::client::{ClientEvent, Failure};
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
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

    rig.client
        .transport(doc, TransportAction::Start { cue: cue_id(1) });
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
    rig.client
        .transport(doc, TransportAction::Start { cue: cue_id(1) });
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
    for _ in 0..50 {
        if rig
            .events
            .iter()
            .any(|e| matches!(e, ClientEvent::Reattached(_)))
        {
            break;
        }
        rig.advance(0.0);
    }
    rig.until("the window is bound", |r| {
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
