// SPDX-License-Identifier: GPL-3.0-or-later

use openlab_core::{Cue, MAX_GROUP_DEPTH};

use super::super::testing::{group, id, list, memo, show};
use super::*;

fn snapshot(cues: Vec<Cue>) -> Snapshot {
    Snapshot {
        revision: 7,
        runtime_seq: 3,
        document: DocumentState::default(),
        workspace: show(cues),
        cue_states: vec![],
        problems: vec![],
        group_warnings: vec![],
        playheads: vec![],
        active_list: None,
        auditioning: Vec::new(),
        previewing: vec![],
        previews_fading: Vec::new(),
        played: vec![],
        playlist_next: vec![],
        warnings: vec![],
        media_durations: vec![],
        shown_times: Vec::new(),
    }
}

fn copy(cues: Vec<Cue>) -> Copy {
    Copy::new(snapshot(cues), None).unwrap()
}

fn put(parent: Option<u128>, index: u64, cue: Cue) -> Upsert {
    Upsert::Cue {
        list: list(),
        parent: parent.map(id),
        index,
        cue: Box::new(cue),
    }
}

fn change(copy: &mut Copy, upserts: Vec<Upsert>) -> Applied {
    let next = copy.host_revision + 1;
    copy.model_changed(next, upserts, vec![], 1).unwrap()
}

/// The copy numbers on, whatever the show computer's numbers do, so no window takes a newer show
/// for an older one; and an answer's number is the copy's.
#[test]
fn a_show_computer_that_begins_its_numbers_anew_is_followed() {
    let mut first = copy(vec![memo(1)]);
    assert!(matches!(
        change(
            &mut first,
            vec![put(
                None,
                0,
                Cue {
                    armed: false,
                    ..memo(1)
                }
            )]
        ),
        Applied::News(ServerMessage::ModelChanged { revision: 2, .. })
    ));
    assert_eq!((first.revision_of(8), first.revision_of(9)), (2, 3));
    assert_eq!(first.revision_of(1), 2, "long past");
    assert!(!first.workspace().cue_lists[0].cues[0].armed);
    let runtime = first.runtime(4, vec![], 1);
    assert!(matches!(
        runtime,
        Ok(Applied::News(ServerMessage::Runtime { seq: 2, .. }))
    ));
    assert_eq!(first.runtime(4, vec![], 1), Ok(Applied::Stale));
    assert_eq!(first.runtime(6, vec![], 1), Ok(Applied::Gap));

    let mut anew = snapshot(vec![memo(1)]);
    (anew.revision, anew.runtime_seq) = (1, 0);
    let second = Copy::new(anew, Some(&first)).unwrap().snapshot();
    assert_eq!((second.revision, second.runtime_seq), (3, 3));
    // Another show in its place is not this one.
    let mut other = snapshot(vec![]);
    other.workspace.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(5));
    assert_eq!(Copy::new(other, Some(&first)).err(), Some(Unusable));
}

/// What no engine sends never reaches a window, nor harms this engine: ids given twice (an app's
/// walk up the groups would never end), groups nested without end in one message or in many,
/// numbers out of range, more changes than can be carried out in a reasonable time.
#[test]
fn what_no_engine_sends_is_refused_and_changes_nothing() {
    let twice = snapshot(vec![group(1, vec![memo(1)])]);
    assert_eq!(Copy::new(twice, None).err(), Some(Unusable));

    let mut it = copy(vec![memo(1), group(2, vec![memo(3)])]);
    let before = it.snapshot();
    let nest: Vec<Upsert> = (0..100_000)
        .map(|n| put((n > 0).then_some(99 + n), 0, group(100 + n, vec![])))
        .collect();
    for bad in [
        vec![put(None, 0, group(4, vec![memo(3)]))],
        vec![put(None, 0, group(4, vec![memo(5), memo(5)]))],
        vec![put(Some(77), 0, memo(4))],
        vec![put(None, 9, memo(4))],
        vec![put(
            None,
            0,
            Cue {
                pre_wait: -5.0,
                ..memo(1)
            },
        )],
        vec![put(
            None,
            0,
            Cue {
                pre_wait: 1e300,
                ..memo(4)
            },
        )],
        nest[..=MAX_GROUP_DEPTH].to_vec(),
        nest,
    ] {
        assert_eq!(change(&mut it, bad), Applied::Gap);
        assert_eq!(it.snapshot(), before);
    }
    // One level a message.
    for n in 0..200 {
        let next = put((n > 0).then_some(99 + n), 0, group(100 + n, vec![]));
        let applied = change(&mut it, vec![next]);
        assert_eq!(applied == Applied::Gap, n >= MAX_GROUP_DEPTH as u128);
        if applied == Applied::Gap {
            break;
        }
    }
}

/// A show computer that never stops adding reaches the limit every engine keeps, and no further.
#[test]
fn a_copy_never_grows_past_what_one_snapshot_carries() {
    let mut it = copy(vec![memo(1)]);
    let mut added = 0;
    let over = (0..100u128).find(|n| {
        let notes = "x".repeat(1024 * 1024);
        let length = notes.len();
        let cue = Cue {
            notes,
            ..memo(100 + n)
        };
        let next = it.host_revision + 1;
        added += length;
        it.model_changed(next, vec![put(None, 0, cue)], vec![], length)
            .is_err()
    });
    assert!(over.is_some());
    assert!(added <= MAX_SERVER_FRAME_BYTES + 2 * GROWTH, "{added}");
}

/// The copy keeps which list the operator there is on and which cues audition, and says so in its
/// snapshots; a list that is gone is not named.
#[test]
fn the_copy_follows_the_active_list_and_the_auditions() {
    let mut it = copy(vec![memo(1), memo(2)]);
    let playhead = |active| RuntimeChange::Playhead {
        list: list(),
        cue: Some(id(2)),
        rev: 4,
        active,
        by: None,
    };
    let audition = |active| RuntimeChange::Auditioning { cue: id(1), active };
    let told = |it: &mut Copy, change| {
        let next = it.host_seq + 1;
        assert!(it.runtime(next, vec![change], 1).is_ok());
        let s = it.snapshot();
        (s.active_list, s.auditioning)
    };
    assert_eq!(told(&mut it, playhead(false)), (None, vec![]));
    assert_eq!(told(&mut it, playhead(true)), (Some(list()), vec![]));
    let both = (Some(list()), vec![id(1)]);
    assert_eq!(told(&mut it, audition(true)), both);
    assert_eq!(told(&mut it, audition(false)), (Some(list()), vec![]));
    it.workspace.cue_lists.clear();
    assert_eq!(it.snapshot().active_list, None);
}
