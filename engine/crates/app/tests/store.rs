// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The store fed the engine's own messages: every golden message, and edits made by the core's
//! commands and sent as the engine sends them.

mod common;

use common::{cue, cue_id};
use openlab_app::cues;
use openlab_app::rows::Rows;
use openlab_app::store::{Applied, Store};
use openlab_app::ui::actions::Action;
use openlab_app::ui::transport;
use openlab_core::protocol::{
    DocumentState, RuntimeChange, ServerMessage, Snapshot, TransportAction, WireCueState,
    WireGoIgnored, WireProblem, WireWarning, decode_server,
};
use openlab_core::{
    Command, ContinueMode, CueIndex, CueKind, CueListId, CueProperty, GroupMode, NetworkPatchId,
    PatchId, Position, Workspace, WorkspaceId, model_changes,
};
use uuid::Uuid;

fn workspace() -> Workspace {
    let id = Uuid::from_u128;
    Workspace::new_empty(
        WorkspaceId(id(1)),
        CueListId(id(2)),
        PatchId(id(3)),
        NetworkPatchId(id(4)),
    )
}

fn store(workspace: &Workspace) -> Store {
    Store::new(Snapshot {
        revision: 1,
        runtime_seq: 0,
        document: DocumentState::default(),
        workspace: workspace.clone(),
        cue_states: Vec::new(),
        problems: Vec::new(),
        group_warnings: Vec::new(),
        playheads: Vec::new(),
        previewing: Vec::new(),
        played: Vec::new(),
        playlist_next: Vec::new(),
        warnings: Vec::new(),
        media_durations: Vec::new(),
    })
}

/// Applies `command` as the engine does and gives the store the message the engine would send.
fn edit(store: &mut Store, engine: &mut Workspace, command: Command) -> Applied {
    let footprint = command.footprint();
    engine.apply(command).unwrap();
    let (upserts, deletes) = model_changes(engine, &footprint);
    let applied = store.apply(ServerMessage::ModelChanged {
        revision: store.revision() + 1,
        upserts,
        deletes,
    });
    assert_eq!(store.workspace(), engine);
    assert_eq!(store.index(), &CueIndex::build(engine));
    applied
}

fn add(list: CueListId, parent: Option<u128>, index: usize, n: u128, kind: CueKind) -> Command {
    Command::AddCue {
        at: Position {
            list,
            parent: parent.map(cue_id),
            index,
        },
        cue: cue(n, kind),
        auto_number: false,
    }
}

fn runtime(store: &mut Store, changes: Vec<RuntimeChange>) -> Applied {
    let seq = store.runtime_seq() + 1;
    store.apply(ServerMessage::Runtime { seq, changes })
}

#[test]
fn every_golden_message_is_taken_without_a_fault() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/protocol/server");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let mut store = store(&workspace());
        store.apply(decode_server(&text).unwrap());
        seen += 1;
    }
    assert!(seen > 50);
}

#[test]
fn edits_keep_the_store_equal_to_the_engine_and_a_cue_edit_is_made_in_place() {
    let mut engine = workspace();
    let mut held = store(&engine);
    let list = engine.cue_lists[0].id;
    let group = CueKind::Group {
        mode: GroupMode::Timeline,
        children: Vec::new(),
    };
    edit(
        &mut held,
        &mut engine,
        add(list, None, 0, 10, CueKind::Memo),
    );
    edit(&mut held, &mut engine, add(list, None, 1, 11, group));
    edit(
        &mut held,
        &mut engine,
        add(list, Some(11), 0, 12, CueKind::Memo),
    );
    let structure = held.structure();
    edit(
        &mut held,
        &mut engine,
        Command::SetCueProperty {
            id: cue_id(12),
            property: CueProperty::Name {
                value: "renamed".into(),
            },
        },
    );
    assert_eq!(held.structure(), structure);
    assert_eq!(held.cue(cue_id(12)).unwrap().name, "renamed");
    assert!(held.document.dirty);

    edit(
        &mut held,
        &mut engine,
        Command::ReparentCue {
            id: cue_id(12),
            to: Position {
                list,
                parent: None,
                index: 0,
            },
        },
    );
    assert!(held.structure() > structure);
    edit(
        &mut held,
        &mut engine,
        Command::RemoveCue { id: cue_id(11) },
    );
    assert!(held.cue(cue_id(11)).is_none());
}

#[test]
fn a_missed_change_is_a_gap_and_an_old_one_is_ignored() {
    let engine = workspace();
    let mut held = store(&engine);
    let change = |revision| ServerMessage::ModelChanged {
        revision,
        upserts: Vec::new(),
        deletes: Vec::new(),
    };
    assert_eq!(held.apply(change(1)), Applied::Ignored);
    assert_eq!(held.apply(change(3)), Applied::Gap);
    assert_eq!(held.apply(change(2)), Applied::Yes);
    let seq = |seq| ServerMessage::Runtime {
        seq,
        changes: Vec::new(),
    };
    assert_eq!(held.apply(seq(0)), Applied::Ignored);
    assert_eq!(held.apply(seq(2)), Applied::Gap);
}

#[test]
fn run_states_problems_and_refusals_show_as_they_are() {
    let mut held = store(&workspace());
    let c = cue_id(7);
    runtime(
        &mut held,
        vec![
            RuntimeChange::Problems {
                cue: c,
                problems: vec![WireProblem::NoMedia],
            },
            RuntimeChange::Warning {
                warning: WireWarning::CueBroken { cue: c },
            },
            RuntimeChange::Warning {
                warning: WireWarning::GoIgnored {
                    list: CueListId(Uuid::from_u128(2)),
                    reason: WireGoIgnored::DoubleGo,
                },
            },
        ],
    );
    assert_eq!(held.state(c).state, WireCueState::Broken);
    assert_eq!(held.runtime_warnings.len(), 1);
    assert_eq!(held.go_blocked, 1);

    runtime(
        &mut held,
        vec![
            RuntimeChange::Problems {
                cue: c,
                problems: Vec::new(),
            },
            RuntimeChange::CueState {
                cue: c,
                state: WireCueState::Running,
                reason: None,
            },
        ],
    );
    assert!(held.is_playing());
    assert!(held.runtime_warnings.is_empty());
    held.clear_runtime();
    assert!(!held.is_playing());
    assert_eq!(held.state(c).state, WireCueState::Idle);
}

/// Five cues, the second a group of two: 1, 2 [3, 4], 5.
fn small_show() -> (Store, Workspace, CueListId) {
    let mut engine = workspace();
    let mut held = store(&engine);
    let list = engine.cue_lists[0].id;
    let group = CueKind::Group {
        mode: GroupMode::StartFirstAndEnter,
        children: Vec::new(),
    };
    for command in [
        add(list, None, 0, 1, CueKind::Wait { duration: 1.0 }),
        add(list, None, 1, 2, group),
        add(list, Some(2), 0, 3, CueKind::Wait { duration: 1.0 }),
        add(list, Some(2), 1, 4, CueKind::Wait { duration: 1.0 }),
        add(list, None, 2, 5, CueKind::Wait { duration: 1.0 }),
    ] {
        edit(&mut held, &mut engine, command);
    }
    (held, engine, list)
}

#[test]
fn cues_move_together_and_never_into_themselves() {
    let (mut held, mut engine, list) = small_show();
    let order = |held: &Store| -> Vec<u128> {
        let order = held.index().list_order(list);
        order.into_iter().map(|id| id.0.as_u128()).collect()
    };
    let into = Position {
        list,
        parent: Some(cue_id(2)),
        index: 0,
    };
    assert_eq!(cues::moves(&held, &[cue_id(2)], into.clone()), None);
    let command = cues::moves(&held, &[cue_id(1), cue_id(5)], into).unwrap();
    edit(&mut held, &mut engine, command);
    assert_eq!(order(&held), [2, 1, 5, 3, 4]);
    // One place up, the first stays and holds the one behind it.
    assert_eq!(cues::nudge(&held, &[cue_id(1), cue_id(5)], false), None);
    let command = cues::nudge(&held, &[cue_id(1), cue_id(5)], true).unwrap();
    edit(&mut held, &mut engine, command);
    assert_eq!(order(&held), [2, 3, 1, 5, 4]);

    // Deleted with one of its own: once. The last of a group leaves the choice on the group.
    let (_, next) = cues::delete(&held, &[cue_id(1), cue_id(5)]).unwrap();
    assert_eq!(next, Some(cue_id(4)));
    let all = [cue_id(3), cue_id(1), cue_id(5), cue_id(4)];
    let (command, next) = cues::delete(&held, &all).unwrap();
    assert_eq!(next, Some(cue_id(2)));
    edit(&mut held, &mut engine, command);
    let (command, next) = cues::delete(&held, &[cue_id(2)]).unwrap();
    assert_eq!(next, None);
    edit(&mut held, &mut engine, command);
    assert_eq!(order(&held), []);
}

#[test]
fn a_selected_groups_own_cues_are_not_panicked_twice_and_the_playhead_steps_by_sequence() {
    let (mut held, mut engine, list) = small_show();
    let chosen = [cue_id(2), cue_id(3), cue_id(5)];
    assert_eq!(
        transport::messages(&held, list, &chosen, Action::PanicSelected),
        [
            TransportAction::PanicCue { cue: cue_id(2) },
            TransportAction::PanicCue { cue: cue_id(5) }
        ]
    );

    // 1 goes on into the group, so the next sequence starts at 5.
    let value = ContinueMode::AutoFollow;
    let follow = cues::set(cue_id(1), CueProperty::ContinueMode { value });
    edit(&mut held, &mut engine, follow);
    let playhead = |cue| RuntimeChange::Playhead {
        list,
        cue: Some(cue_id(cue)),
    };
    runtime(&mut held, vec![playhead(1)]);
    let by = |held: &Store, next| transport::playhead_by_sequence(held, list, next);
    assert_eq!(by(&held, true), Some(cue_id(5)));
    runtime(&mut held, vec![playhead(5)]);
    assert_eq!(by(&held, true), None);
    assert_eq!(by(&held, false), Some(cue_id(1)));

    // By row it enters an open group, and passes a closed one.
    let mut rows = Rows::default();
    rows.update(&held, list);
    runtime(&mut held, vec![playhead(2)]);
    let down = |held: &Store, rows: &Rows| transport::playhead_by_row(held, list, rows, true);
    assert_eq!(down(&held, &rows), Some(cue_id(3)));
    rows.set_open(cue_id(2), false);
    rows.update(&held, list);
    assert_eq!(down(&held, &rows), Some(cue_id(5)));
}
