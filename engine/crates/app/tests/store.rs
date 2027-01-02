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
use openlab_app::paste;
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
    PatchId, PlaylistCrossfade, Position, Workspace, WorkspaceId, model_changes,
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
    Store::new(snapshot(workspace))
}

fn snapshot(workspace: &Workspace) -> Snapshot {
    Snapshot {
        revision: 1,
        runtime_seq: 0,
        document: DocumentState::default(),
        workspace: workspace.clone(),
        cue_states: Vec::new(),
        problems: Vec::new(),
        group_warnings: Vec::new(),
        playheads: Vec::new(),
        active_list: None,
        previewing: Vec::new(),
        previews_fading: Vec::new(),
        played: Vec::new(),
        playlist_next: Vec::new(),
        warnings: Vec::new(),
        media_durations: Vec::new(),
        shown_times: Vec::new(),
        auditioning: Vec::new(),
    }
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

/// What the list shows for groups and playlist children: taken from the snapshot and each
/// change, gone with a change that says neither and with the engine.
#[test]
fn shown_times_are_kept_until_their_cue_or_the_engine_goes() {
    use openlab_core::protocol::CueShownTimes;
    let times = |n, length, post_wait| CueShownTimes {
        cue: cue_id(n),
        length,
        post_wait,
    };
    let mut first = snapshot(&workspace());
    first.shown_times = vec![times(10, Some(15.0), None), times(11, None, Some(0.0))];
    let mut held = Store::new(first);
    assert_eq!(held.shown_length(cue_id(10)), Some(15.0));
    assert_eq!(held.join(cue_id(11)), Some(0.0));
    let before = held.durations_changed;
    let changed = times(10, Some(0.0), Some(4.0));
    runtime(&mut held, vec![RuntimeChange::ShownTimes(changed)]);
    assert_eq!(held.shown_length(cue_id(10)), Some(0.0));
    assert_eq!(held.join(cue_id(10)), Some(4.0));
    assert!(
        held.durations_changed > before,
        "the columns are fitted again"
    );
    let gone = times(11, None, None);
    runtime(&mut held, vec![RuntimeChange::ShownTimes(gone)]);
    assert_eq!(held.join(cue_id(11)), None);
    held.clear_runtime();
    assert_eq!(held.shown_length(cue_id(10)), None);
    assert_eq!(held.join(cue_id(10)), None);
}

/// An hour gone widens the time columns only for a cell that reads the time gone.
#[test]
fn a_group_past_its_length_does_not_read_its_time_gone() {
    use openlab_app::ui::cue_list::reads_time_gone;
    use openlab_core::protocol::{CueShownTimes, ProgressItem};
    let mut engine = workspace();
    let list = engine.cue_lists[0].id;
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: Vec::new(),
    };
    engine.apply(add(list, None, 0, 10, group)).unwrap();
    engine.apply(add(list, None, 1, 11, CueKind::Memo)).unwrap();
    let mut first = snapshot(&engine);
    first.shown_times = vec![CueShownTimes {
        cue: cue_id(10),
        length: Some(10.0),
        post_wait: None,
    }];
    let held = Store::new(first);
    let item = |n, remaining| ProgressItem {
        cue: cue_id(n),
        elapsed: 3700.0,
        remaining,
        position: None,
    };
    assert!(!reads_time_gone(&held, cue_id(10), &item(10, None)));
    assert!(reads_time_gone(&held, cue_id(10), &item(10, Some(1.0))));
    assert!(reads_time_gone(&held, cue_id(11), &item(11, None)));
}

#[test]
fn edits_keep_the_store_equal_to_the_engine_and_a_cue_edit_is_made_in_place() {
    let mut engine = workspace();
    let mut held = store(&engine);
    let list = engine.cue_lists[0].id;
    let group = CueKind::Group {
        crossfade: Default::default(),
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
                crossfade: Default::default(),
                cue: c,
                state: WireCueState::Running,
                reason: None,
                tailing: false,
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
        crossfade: Default::default(),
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
        rev: 1,
        active: true,
        by: None,
    };
    runtime(&mut held, vec![playhead(1)]);
    let by =
        |held: &Store, next| transport::playhead_by_sequence(held, list, held.playhead(list), next);
    assert_eq!(by(&held, true), Some(cue_id(5)));
    runtime(&mut held, vec![playhead(5)]);
    assert_eq!(by(&held, true), None);
    assert_eq!(by(&held, false), Some(cue_id(1)));

    // By row it enters an open group, and passes a closed one.
    let mut rows = Rows::default();
    rows.update(&held, list);
    runtime(&mut held, vec![playhead(2)]);
    let down = |held: &Store, rows: &Rows| {
        transport::playhead_by_row(held, held.playhead(list), rows, true)
    };
    assert_eq!(down(&held, &rows), Some(cue_id(3)));
    rows.set_open(cue_id(2), false);
    rows.update(&held, list);
    assert_eq!(down(&held, &rows), Some(cue_id(5)));
}

/// A missed time of day of a list has our words, then the engine's, which name the list; a cue's is
/// under the cue's title. Both say when it was due.
#[test]
fn a_missed_time_of_day_of_a_list_names_the_list() {
    use openlab_app::ui::warnings::rows;
    let (mut held, ..) = small_show();
    let first = held.workspace().cue_lists[0].cues[0].id;
    let missed = |cue| RuntimeChange::Warning {
        warning: WireWarning::Notice {
            code: "wall_clock_missed".to_owned(),
            message: "due at 19:30:00 on Monday, list \"Doors\" was not started: its time passed"
                .to_owned(),
            cue,
            device: None,
            patch: None,
            count: None,
        },
    };
    runtime(&mut held, vec![missed(None), missed(Some(first))]);
    let all = rows(&held);
    let list = all.iter().find(|r| r.cue.is_none()).unwrap();
    assert!(list.title.contains("a cue list or cart"), "{list:?}");
    assert!(list.detail.contains("\u{201c}Doors\u{201d}"), "{list:?}");
    let cue = all.iter().find(|r| r.cue == Some(first)).unwrap();
    assert!(!cue.title.contains("list or cart"), "{cue:?}");
    for row in [list, cue] {
        assert!(row.detail.contains("Due at 19:30:00 on Monday"), "{row:?}");
    }
}

/// The Warnings list says each thing once (WarningRows): refusals count on their cue's row, a late
/// start is one row whatever its lateness, a device's notices are one row per device, and a
/// warning that comes again carries its count.
#[test]
fn the_warnings_list_coalesces_repeats_and_devices() {
    use openlab_app::ui::warnings::rows;
    let (mut held, ..) = small_show();
    let first = held.workspace().cue_lists[0].cues[0].id;
    let notice = |code: &str, device: Option<&str>, count: Option<u64>| RuntimeChange::Warning {
        warning: WireWarning::Notice {
            code: code.to_owned(),
            message: String::new(),
            cue: None,
            device: device.map(str::to_owned),
            patch: None,
            count,
        },
    };
    let late = |late_ms| RuntimeChange::Warning {
        warning: WireWarning::LateStart {
            cue: first,
            late_ms,
        },
    };
    runtime(
        &mut held,
        vec![
            RuntimeChange::Problems {
                cue: first,
                problems: vec![WireProblem::NoMedia],
            },
            RuntimeChange::Warning {
                warning: WireWarning::CueBroken { cue: first },
            },
            RuntimeChange::Warning {
                warning: WireWarning::CueBroken { cue: first },
            },
            late(30),
            late(80),
            notice("device_stalled", Some("Desk"), None),
            notice("audio_dropouts", Some("Desk"), Some(4)),
            notice("audio_dropouts", Some("Desk"), Some(7)),
            notice("underrun", None, None),
            notice("underrun", None, Some(2)),
        ],
    );
    let all = rows(&held);
    let titles: Vec<&str> = all.iter().map(|r| r.title.as_str()).collect();
    // The broken cue's own row first: its problem, then how often it was refused.
    assert!(all[0].broken && all[0].cue == Some(first), "{all:?}");
    assert_eq!(
        all[0].detail,
        format!(
            "{}\n{}",
            "No file is chosen yet. Choose one on the Basics tab.",
            "It was asked to start 2 times while it had a problem, so it did not play. Fix the problem first."
        )
    );
    // One late-start row with the latest lateness, never one per warning.
    let lates: Vec<_> = all
        .iter()
        .filter(|r| r.detail.contains("ms late"))
        .collect();
    assert_eq!(lates.len(), 1, "{all:?}");
    assert!(
        lates[0].detail.starts_with("Started 80 ms late."),
        "{lates:?}"
    );
    assert!(lates[0].detail.ends_with("(2 times)"), "{lates:?}");
    // One row per device and problem: a stall, and the dropouts with the latest count.
    let device: Vec<_> = all
        .iter()
        .filter(|r| r.title.starts_with("Audio device"))
        .collect();
    assert_eq!(device.len(), 2, "{titles:?}");
    assert_eq!(device[0].title, "Audio device \u{201c}Desk\u{201d}");
    assert!(
        device[0].detail.starts_with("Has stopped responding."),
        "{device:?}"
    );
    assert!(
        device[1].detail.contains("7 short gaps so far"),
        "{device:?}"
    );
    // The disk notice: three underruns' worth in one row, its title the words, with a count.
    let under: Vec<_> = all
        .iter()
        .filter(|r| r.title.contains("disk could not keep up"))
        .collect();
    assert_eq!(under.len(), 1, "{titles:?}");
    assert!(under[0].title.ends_with("(3 times)"), "{under:?}");
    assert_eq!(all.len(), 5, "{titles:?}");
}

/// Effects not drawn for a cue, and its audition ended for the graphics card, are that cue's rows, one for each reason however often it comes. The
/// words are the app's, never the engine's.
#[test]
fn video_effects_not_drawn_are_rows_of_their_cue() {
    use openlab_app::ui::warnings::rows;
    let (mut held, ..) = small_show();
    let first = held.workspace().cue_lists[0].cues[0].id;
    let notice = |code: &str, cue| RuntimeChange::Warning {
        warning: WireWarning::notice(code, "engine words".to_owned(), cue),
    };
    let own = [
        ("video_effects_unavailable", "on this computer cannot draw"),
        (
            "video_effects_off",
            "are off because the video output failed",
        ),
        ("video_effects_failed", "are not all drawn"),
        (
            "video_effects_overloaded",
            "The graphics card cannot keep up",
        ),
        ("audition_overloaded", "Its audition was ended"),
    ];
    let mut changes: Vec<_> = own.iter().map(|(c, _)| notice(c, Some(first))).collect();
    changes.push(notice("video_effects_overloaded", Some(first)));
    runtime(&mut held, changes);
    let all = rows(&held);
    let of = |words: &str| -> Vec<Option<openlab_core::CueId>> {
        (all.iter())
            .filter(|r| format!("{} {}", r.title, r.detail).contains(words))
            .map(|r| r.cue)
            .collect()
    };
    for (code, words) in own {
        assert_eq!(of(words), [Some(first)], "{code}: {all:?}");
    }
    assert!(of("engine words").is_empty(), "{all:?}");
}

/// Effects on a patch's output that are not heard are one row while the engine lists them, in words
/// about the output, which the engine's sentence names; the same code on a cue keeps the cue's.
#[test]
fn effects_of_a_patchs_output_not_heard_are_one_row_while_they_are_listed() {
    use openlab_app::ui::warnings::rows;
    let (mut held, ..) = small_show();
    let first = held.workspace().cue_lists[0].cues[0].id;
    let said = "too many effects at once: cue output 2 of patch \"Main\" plays without its effects";
    let mut warning = WireWarning::notice("effects_over_budget", said.to_owned(), None);
    if let WireWarning::Notice { patch, .. } = &mut warning {
        *patch = Some(openlab_core::PatchId(Uuid::from_u128(0xf0)));
    }
    let before = rows(&held).len();
    let told = RuntimeChange::Warning {
        warning: warning.clone(),
    };
    runtime(&mut held, vec![told]);
    held.warnings = vec![warning];
    let all = rows(&held);
    assert_eq!(all.len(), before + 1, "{all:?}");
    let row = all.last().unwrap();
    assert_eq!(row.cue, None);
    assert!(
        row.title.contains("effects on the outputs of patch"),
        "{row:?}"
    );
    assert!(
        row.detail
            .contains("cue output 2 of patch \u{201c}Main\u{201d}"),
        "{row:?}"
    );
    held.warnings.clear();
    assert_eq!(rows(&held).len(), before, "heard again");
    let warning = WireWarning::notice("effects_failed", "m".to_owned(), Some(first));
    runtime(&mut held, vec![RuntimeChange::Warning { warning }]);
    let all = rows(&held);
    assert!(
        (all.iter()).any(|r| r.cue == Some(first) && r.detail.contains("Start it again")),
        "{all:?}"
    );
}

#[test]
fn a_lists_timecode_status_is_kept_with_the_order_its_code_began_in() {
    use openlab_core::protocol::{TimecodeInputState as S, TimecodeInputStatus};
    let mut held = store(&workspace());
    let (a, b) = (
        CueListId(Uuid::from_u128(11)),
        CueListId(Uuid::from_u128(12)),
    );
    let status = |list, state| {
        RuntimeChange::TimecodeInput(TimecodeInputStatus {
            list,
            state,
            frame: None,
            freewheel_left: None,
            format_seen: None,
            problem: None,
        })
    };
    runtime(
        &mut held,
        vec![status(a, S::Running), status(b, S::Waiting)],
    );
    let first = held.timecode_run_since[&a];
    assert!(!held.timecode_run_since.contains_key(&b));
    // A freewheel and its return keep the stream's place; a new start comes after the others.
    runtime(
        &mut held,
        vec![status(a, S::Freewheel), status(b, S::Running)],
    );
    runtime(&mut held, vec![status(a, S::Running)]);
    assert_eq!(held.timecode_run_since[&a], first);
    assert!(held.timecode_run_since[&b] > first);
    // Off: the list follows nothing, and has no status.
    runtime(&mut held, vec![status(a, S::Off)]);
    assert!(!held.timecode_inputs.contains_key(&a));
    assert!(!held.timecode_run_since.contains_key(&a));
    assert_eq!(held.timecode_inputs[&b].state, S::Running);
}

#[test]
fn a_snapshot_keeps_the_status_of_a_list_still_followed_and_drops_one_no_longer() {
    use openlab_core::protocol::{TimecodeInputState as S, TimecodeInputStatus};
    use openlab_core::{TimecodeKind, TimecodeSync};
    let mut synced = workspace();
    let list = synced.cue_lists[0].id;
    synced.cue_lists[0].timecode = TimecodeSync {
        sync: true,
        kind: TimecodeKind::Mtc,
        midi_device: Some("TC In".into()),
        ..TimecodeSync::default()
    };
    let mut held = store(&synced);
    let running = TimecodeInputStatus {
        list,
        state: S::Running,
        frame: Some(108_000),
        freewheel_left: None,
        format_seen: None,
        problem: None,
    };
    runtime(&mut held, vec![RuntimeChange::TimecodeInput(running)]);
    let since = held.timecode_run_since[&list];
    // A resync: the engine follows the list still and says so again; until it does, the status
    // and the stream's place stay.
    held.apply(ServerMessage::Snapshot {
        snapshot: Box::new(snapshot(&synced)),
    });
    assert_eq!(held.timecode_inputs[&list].state, S::Running);
    assert_eq!(held.timecode_run_since[&list], since);
    // Its sync was turned off while the connection was away: the engine sends no Off for it, so
    // the snapshot drops the status it left.
    held.apply(ServerMessage::Snapshot {
        snapshot: Box::new(snapshot(&workspace())),
    });
    assert!(!held.timecode_inputs.contains_key(&list));
    assert!(!held.timecode_run_since.contains_key(&list));
}

// The timecode rules the Triggers and Timecode tabs and the status window draw from.

mod timecode_rules {
    use openlab_app::timecode::{
        capture_frame, parse_seconds, parse_trigger, rewrite, seconds_text, take, trigger_text,
    };
    use openlab_app::ui::timecode_status::{Rows, Section, Shared};
    use openlab_core::protocol::{TimecodeInputState, TimecodeInputStatus};
    use openlab_core::{
        CueListId, TimecodeFormat, TimecodeKind, TimecodeStop, TimecodeSync, TimecodeTrigger,
        TriggerTimeFormat,
    };

    const NDF: TimecodeFormat = TimecodeFormat::Fps30Nd;

    #[test]
    fn a_trigger_time_is_read_from_the_right_and_refused_out_of_range() {
        assert_eq!(parse_trigger("1000500", false, NDF), Some([1, 0, 5, 0]));
        assert_eq!(parse_trigger("5", false, NDF), Some([0, 0, 0, 5]));
        assert_eq!(parse_trigger("10:00", false, NDF), Some([0, 0, 10, 0]));
        assert_eq!(parse_trigger("1:02:03;04", false, NDF), Some([1, 2, 3, 4]));
        assert_eq!(parse_trigger("1:00:00.99", true, NDF), Some([1, 0, 0, 99]));
        // Real time reads a decimal point as the other time fields do: half a second, not five
        // hundredths; digits alone still fill from the right, and frames take a point as a mark.
        assert_eq!(parse_trigger("1:00:00.5", true, NDF), Some([1, 0, 0, 50]));
        assert_eq!(parse_trigger("1:00:00.05", true, NDF), Some([1, 0, 0, 5]));
        assert_eq!(parse_trigger("10.25", true, NDF), Some([0, 0, 10, 25]));
        assert_eq!(parse_trigger(".5", true, NDF), Some([0, 0, 0, 50]));
        assert_eq!(parse_trigger("59.999", true, NDF), Some([0, 1, 0, 0]));
        assert_eq!(parse_trigger("1000050", true, NDF), Some([1, 0, 0, 50]));
        assert_eq!(parse_trigger("1:00:00.05", false, NDF), Some([1, 0, 0, 5]));
        for bad in [
            "23:59:59.999",
            "1:60:00.5",
            "1:00:00.",
            "1:00:00.5x",
            "1:00:00:00.5",
            "1:00:00.-5",
        ] {
            assert_eq!(parse_trigger(bad, true, NDF), None, "{bad:?}");
        }
        // Frames below the list's rate; hundredths below 100.
        assert_eq!(parse_trigger("1:00:00:30", false, NDF), None);
        assert_eq!(
            parse_trigger("1:00:00:24", false, TimecodeFormat::Fps24),
            None
        );
        for bad in [
            "",
            "24:00:00:00",
            "0:60:00:00",
            "1:2:3:4:5",
            "123456789",
            "a",
            "1::2",
            "-1",
        ] {
            assert_eq!(parse_trigger(bad, false, NDF), None, "{bad:?}");
        }
    }

    #[test]
    fn a_trigger_written_the_other_way_names_the_same_moment() {
        let mut t = TimecodeTrigger {
            enabled: true,
            hours: 1,
            minutes: 0,
            seconds: 5,
            fraction: 15,
            ..TimecodeTrigger::default()
        };
        rewrite(&mut t, TriggerTimeFormat::RealTime, NDF);
        assert_eq!(trigger_text(&t, NDF), "1:00:05.50");
        rewrite(&mut t, TriggerTimeFormat::Timecode, NDF);
        assert_eq!(trigger_text(&t, NDF), "1:00:05:15");
        // A captured frame is taken as its label.
        let frame = NDF.labels().parse("1:00:31:00").unwrap();
        take(&mut t, frame, NDF);
        assert_eq!(trigger_text(&t, NDF), "1:00:31:00");
    }

    fn status(state: TimecodeInputState, frame: Option<u32>) -> TimecodeInputStatus {
        TimecodeInputStatus {
            list: CueListId(uuid::Uuid::from_u128(1)),
            state,
            frame,
            freewheel_left: None,
            format_seen: None,
            problem: None,
        }
    }

    #[test]
    fn capture_takes_the_code_arriving_or_says_why_not() {
        let off = TimecodeSync::default();
        assert!(
            capture_frame(&off, None, "Main")
                .unwrap_err()
                .contains("Main")
        );
        let on = TimecodeSync {
            sync: true,
            kind: TimecodeKind::Mtc,
            midi_device: Some("In".into()),
            ..TimecodeSync::default()
        };
        let waiting = status(TimecodeInputState::Waiting, None);
        assert!(capture_frame(&on, Some(&waiting), "Main").is_err());
        let running = status(TimecodeInputState::Running, Some(42));
        assert_eq!(capture_frame(&on, Some(&running), "Main"), Ok(42));
        let freewheel = status(TimecodeInputState::Freewheel, Some(43));
        assert_eq!(capture_frame(&on, Some(&freewheel), "Main"), Ok(43));
    }

    #[test]
    fn seconds_are_shown_short_and_refused_past_the_most() {
        assert_eq!(seconds_text(0.25), "0.25");
        assert_eq!(seconds_text(5.0), "5");
        assert_eq!(seconds_text(0.0), "0");
        assert_eq!(parse_seconds(" 0.5 ", 2.0), Some(0.5));
        for bad in ["2.01", "-0.1", "NaN", "inf", "x", ""] {
            assert_eq!(parse_seconds(bad, 2.0), None, "{bad:?}");
        }
    }

    #[test]
    fn the_monitor_shows_the_stream_that_started_last() {
        use openlab_app::timecode::{Incoming, Outgoing};
        let row = |title: &str, order: u64| Incoming {
            list: CueListId(uuid::Uuid::from_u128(u128::from(order) + 1)),
            title: title.into(),
            name: title.into(),
            source: String::new(),
            state: Some(TimecodeInputState::Running),
            problem: false,
            code: format!("{title} code"),
            detail: String::new(),
            mismatch: false,
            freewheel_left: None,
            on_stop: TimecodeStop::Pause,
            order,
        };
        let key = openlab_app::client::DocKey(1);
        let rows = Rows {
            incoming: vec![(key, row("A", 5)), (key, row("B", 9)), (key, row("C", 0))],
            outgoing: vec![],
        };
        let mut shared = Shared::default();
        shared.monitor = Some(Section::Incoming);
        assert_eq!(shared.monitor_text(&rows).0, "B");
        // Nothing sending: the dashed label.
        shared.monitor = Some(Section::Outgoing);
        let (title, code) = shared.monitor_text(&rows);
        assert!(title.is_empty());
        assert!(code.contains("--"));
        let sending = Rows {
            incoming: vec![],
            outgoing: vec![(
                key,
                Outgoing {
                    cue: openlab_core::CueId(uuid::Uuid::from_u128(7)),
                    title: "4 · Sender".into(),
                    workspace: "W".into(),
                    code: "1:00:00:00".into(),
                },
            )],
        };
        assert_eq!(shared.monitor_text(&sending).0, "4 · Sender");
    }
}

/// Always audition shows as the operator switched it before the engine answers, whatever an earlier
/// `document` or whole state says, and a refused switch goes back to what the engine holds.
#[test]
fn always_audition_is_shown_as_switched_and_put_back_when_refused() {
    let told = |on| ServerMessage::Document {
        document: DocumentState {
            always_audition: on,
            ..DocumentState::default()
        },
    };
    for on in [true, false] {
        let mut s = store(&workspace());
        s.apply(told(!on));
        s.switch_always_audition(on);
        assert_eq!(s.always_audition(), on);
        s.apply(told(!on));
        assert_eq!(s.always_audition(), on, "sent before the switch came");
        let snapshot = Box::new(Snapshot {
            document: s.document.clone(),
            ..snapshot(&workspace())
        });
        s.apply(ServerMessage::Snapshot { snapshot });
        assert_eq!(s.always_audition(), on, "a whole state too");
        s.always_audition_answered(false);
        assert_eq!(s.always_audition(), !on, "refused");

        s.switch_always_audition(on);
        s.always_audition_answered(true);
        assert_eq!(s.always_audition(), on, "taken");
        s.apply(told(!on));
        assert_eq!(s.always_audition(), !on, "the engine's word again");
    }
}

/// Records missed while the log was being read are asked for again; what the records of a new
/// connection hold (perhaps a new engine's, counted from 1) never stands behind the old one's.
#[test]
fn the_log_asks_again_for_what_a_read_missed_and_starts_anew_with_a_new_connection() {
    use openlab_core::protocol::{LogEntry, LogKind, LogLevel};
    let entry = |n: u64| LogEntry {
        time_ms: 0,
        show_time: None,
        level: LogLevel::Info,
        kind: LogKind::Engine,
        source: None,
        cue: None,
        message: format!("record {n}"),
    };
    let mut store = store(&workspace());
    let push = |store: &mut Store, seq: u64| {
        store.apply(ServerMessage::LogEntry {
            seq,
            entry: entry(seq),
        });
    };
    let newest = |store: &Store| store.log.back().map(|(_, e)| e.message.clone());
    push(&mut store, 1);
    push(&mut store, 4);
    assert!(store.log_gap);
    // 6 is missed after the answer was made; 5 came.
    push(&mut store, 5);
    push(&mut store, 7);
    store.set_log((1..=4).map(entry).collect(), 4);
    assert!(store.log_gap, "6 is still missing");
    store.set_log((1..=7).map(entry).collect(), 7);
    assert!(!store.log_gap);
    assert_eq!(store.log.len(), 7);

    let run = store.log_run;
    store.apply(ServerMessage::Welcome {
        protocol_version: 0,
        doc: None,
        workspaces: None,
        snapshot: Some(Box::new(snapshot(&workspace()))),
        effects: None,
    });
    assert_ne!(store.log_run, run);
    store.set_log((1..=2).map(entry).collect(), 2);
    assert_eq!(newest(&store).as_deref(), Some("record 2"));
}

/// Told that a cue's file is there again, the refusals to start it are past, though it is still marked
/// for a continue nothing comes of: that never kept it from playing.
#[test]
fn a_refusal_is_past_once_what_is_wrong_lets_the_cue_play() {
    let (mut held, ..) = small_show();
    let cue = held.workspace().cue_lists[0].cues[0].id;
    let problems = |problems| RuntimeChange::Problems { cue, problems };
    let both = vec![WireProblem::NoMedia, WireProblem::ContinueInTimeline];
    let warning = WireWarning::CueBroken { cue };
    runtime(
        &mut held,
        vec![problems(both), RuntimeChange::Warning { warning }],
    );
    let plays = |held: &Store| !held.cannot_play(held.cue(cue).unwrap());
    let rows = |held: &Store| openlab_app::ui::warnings::rows(held)[0].detail.clone();
    assert!(!plays(&held));
    assert_eq!(rows(&held).lines().count(), 3, "both, and the refusal");
    runtime(
        &mut held,
        vec![problems(vec![WireProblem::ContinueInTimeline])],
    );
    assert!(plays(&held));
    assert_eq!(held.state(cue).state, WireCueState::Broken);
    assert!(rows(&held).contains("Timeline group"));
    assert_eq!(rows(&held).lines().count(), 1);
}

#[test]
fn a_pasted_group_mode_takes_the_crossfade_with_it() {
    let crossfade = PlaylistCrossfade {
        on: true,
        duration: 5.0,
        ..PlaylistCrossfade::default()
    };
    let group = |n: u128, mode, crossfade: &PlaylistCrossfade| {
        cue(
            n,
            CueKind::Group {
                mode,
                crossfade: Box::new(crossfade.clone()),
                children: Vec::new(),
            },
        )
    };
    let mode = GroupMode::Playlist {
        loop_: true,
        shuffle: false,
    };
    let source = group(10, mode, &crossfade);
    let target = group(11, GroupMode::Timeline, &PlaylistCrossfade::default());
    let store = store(&workspace());
    let set = |property| Command::SetCueProperty {
        id: cue_id(11),
        property,
    };
    assert_eq!(
        paste::command(&store, &[paste::Prop::GroupMode], &source, &[&target]),
        Some(Command::Transaction {
            commands: vec![
                set(CueProperty::GroupMode { value: mode }),
                set(CueProperty::Crossfade { value: crossfade }),
            ],
        })
    );
}

/// A previewed cue's Active Cues row keeps its place when the cue then runs, and when its run ends
/// under the preview.
#[test]
fn a_previewed_cue_has_a_row_that_keeps_its_place_as_it_runs() {
    let (mut held, _, _) = small_show();
    let state = |cue, state| RuntimeChange::CueState {
        crossfade: Default::default(),
        cue,
        state,
        reason: None,
        tailing: false,
    };
    let preview = |cue, active| RuntimeChange::Preview {
        cue,
        active,
        fading: false,
    };
    let [first, second] = [cue_id(1), cue_id(2)];
    runtime(&mut held, vec![preview(second, true)]);
    runtime(&mut held, vec![state(first, WireCueState::Running)]);
    runtime(&mut held, vec![state(second, WireCueState::Running)]);
    assert!(held.started(second) < held.started(first));
    runtime(&mut held, vec![state(second, WireCueState::Idle)]);
    assert!(held.started(second) > 0, "the preview has its row yet");
    assert!(held.started(second) < held.started(first));
    runtime(&mut held, vec![preview(second, false)]);
    assert_eq!(held.started(second), 0);
}
