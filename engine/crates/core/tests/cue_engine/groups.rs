// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Group cues (CT-22) and the playhead inside groups.
//! Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

use ContinueMode::{AutoContinue as AC, AutoFollow as AF, DoNotContinue as DNC};

fn grp(n: u128, mode: GroupMode, children: Vec<Cue>) -> Cue {
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )
}

const TIMELINE: GroupMode = GroupMode::Timeline;
const ENTER: GroupMode = GroupMode::StartFirstAndEnter;
const GO_NEXT: GroupMode = GroupMode::StartFirstAndGoToNext;
const RANDOM: GroupMode = GroupMode::StartRandom;

fn playlist(loop_: bool, shuffle: bool) -> GroupMode {
    GroupMode::Playlist { loop_, shuffle }
}

fn children_mut(c: &mut Cue) -> &mut Vec<Cue> {
    match &mut c.kind {
        CueKind::Group { children, .. } => children,
        _ => panic!("not a group"),
    }
}

fn running_at(actions: &[Action], n: u128) -> Option<SampleTime> {
    changes(actions, n)
        .into_iter()
        .find(|(s, _)| *s == CueState::Running)
        .map(|(_, at)| at)
}

fn voice_starts(actions: &[Action]) -> Vec<(CueId, SampleTime, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StartVoice {
                cue, at, offset, ..
            } => Some((*cue, *at, *offset)),
            _ => None,
        })
        .collect()
}

fn stopped_voices(actions: &[Action]) -> Vec<CueId> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StopVoice { cue, .. } => Some(*cue),
            _ => None,
        })
        .collect()
}

fn moved(actions: &[Action]) -> Option<Option<CueId>> {
    actions.iter().find_map(|a| match a {
        Action::PlayheadChanged { cue, .. } => Some(*cue),
        _ => None,
    })
}

// ----- timeline -----

#[test]
fn timeline_starts_every_child_on_the_group_action_sample() {
    let g = timed(
        grp(
            1,
            TIMELINE,
            vec![
                sound(10),
                timed(wait(11, 2.0), 0.5, 0.0, DNC),
                timed(memo(12), 0.25, 0.0, DNC),
            ],
        ),
        1.0,
        0.0,
        DNC,
    );
    let mut rig = Rig::new(vec![g]);
    let go = rig.go(100);
    assert_eq!(changes(&go, 1), vec![(CueState::PreWaiting, 100)]);
    assert_eq!(rig.state(10), CueState::Idle);

    let tick = rig.tick(1100);
    assert_eq!(running_at(&tick, 1), Some(1100));
    assert_eq!(
        starts(&tick),
        vec![(id(10), 1100), (id(11), 1100), (id(12), 1100)]
    );
    assert_eq!(voice_starts(&tick), vec![(id(10), 1100, 0)]);
    // Each child runs its own pre-wait.
    assert_eq!(running_at(&rig.tick(1350), 12), Some(1350));
    assert_eq!(running_at(&rig.tick(1600), 11), Some(1600));
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn timeline_ignores_the_children_continue_modes() {
    let g = grp(
        1,
        TIMELINE,
        vec![
            timed(wait(10, 1.0), 0.0, 0.0, AC),
            timed(wait(11, 1.0), 0.0, 0.0, AF),
            memo(12),
        ],
    );
    let mut rig = Rig::new(vec![g]);
    let go = rig.go(0);
    assert_eq!(starts(&go).len(), 4);
    // Had 10's auto-continue fired, 11 would have warned TriggerIgnored.
    assert!(warnings(&go).is_empty());
    let tick = rig.tick(1000);
    assert!(starts(&tick).is_empty());
    // Over, it shows the mark of its children that continue.
    assert_eq!(changes(&tick, 1), vec![(CueState::Broken, 1000)]);
}

#[test]
fn group_completes_with_its_last_child_and_then_auto_follows() {
    let g = timed(
        grp(1, TIMELINE, vec![wait(10, 1.0), wait(11, 3.0)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    let go = rig.go(0);
    assert_eq!(running_at(&go, 1), Some(0));
    // GO skips the group's continue chain.
    assert_eq!(rig.playhead(), None);
    let tick = rig.tick(1000);
    assert_eq!(changes(&tick, 10), vec![(CueState::Idle, 1000)]);
    assert!(changes(&tick, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    let tick = rig.tick(3000);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 3000)]);
    assert_eq!(running_at(&tick, 2), Some(3000));
}

#[test]
fn group_auto_continue_counts_its_post_wait_from_its_action_start() {
    let g = timed(grp(1, TIMELINE, vec![wait(10, 2.0)]), 0.5, 1.0, AC);
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    let tick = rig.tick(1500);
    assert_eq!(running_at(&tick, 2), Some(1500));
    assert_eq!(rig.state(1), CueState::Running);
    let tick = rig.tick(2500);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 2500)]);
}

#[test]
fn group_post_waits_after_its_children_when_its_post_wait_is_longer() {
    let g = timed(grp(1, TIMELINE, vec![wait(10, 1.0)]), 0.0, 3.0, AC);
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    assert_eq!(
        changes(&rig.tick(1000), 1),
        vec![(CueState::PostWaiting, 1000)]
    );
    let tick = rig.tick(3000);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 3000)]);
    assert_eq!(running_at(&tick, 2), Some(3000));
}

#[test]
fn empty_and_disarmed_groups_complete_at_once() {
    let empty = timed(grp(1, TIMELINE, vec![]), 0.0, 0.0, AF);
    let mut disarmed = timed(grp(2, TIMELINE, vec![sound(20)]), 0.0, 0.0, AF);
    disarmed.armed = false;
    let mut rig = Rig::new(vec![empty, disarmed, memo(3)]);
    let go = rig.go(0);
    assert_eq!(running_at(&go, 3), Some(0));
    assert_eq!(rig.state(20), CueState::Idle);
    assert!(warnings(&go).is_empty());
}

// ----- start first and go to next -----

#[test]
fn start_first_and_go_to_next_chains_children_and_skips_the_group() {
    let g = grp(
        1,
        GO_NEXT,
        vec![timed(wait(10, 1.0), 0.0, 0.0, AF), wait(11, 1.0), memo(12)],
    );
    let mut rig = Rig::new(vec![g, memo(3)]);
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(1), 0), (id(10), 0)]);
    assert_eq!(rig.playhead(), Some(id(3)));
    let tick = rig.tick(1000);
    assert_eq!(running_at(&tick, 11), Some(1000));
    let tick = rig.tick(2000);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 2000)]);
    // 11 does not continue, so 12 never starts.
    assert_eq!(rig.state(12), CueState::Idle);
    assert_eq!(rig.state(3), CueState::Idle);
}

// ----- start first and enter -----

#[test]
fn start_first_and_enter_moves_the_playhead_into_the_group() {
    let g = grp(
        1,
        ENTER,
        vec![
            timed(memo(10), 0.0, 0.0, AC),
            wait(11, 1.0),
            memo(12),
            memo(13),
        ],
    );
    let mut rig = Rig::new(vec![g, memo(3)]);
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(1), 0), (id(10), 0), (id(11), 0)]);
    // The first child's continue chain (10 → 11) is skipped.
    assert_eq!(rig.playhead(), Some(id(12)));

    let go = rig.go(100);
    assert_eq!(running_at(&go, 12), Some(100));
    assert_eq!(rig.playhead(), Some(id(13)));
    // Past the group's last child the playhead leaves the group.
    rig.go(200);
    assert_eq!(rig.playhead(), Some(id(3)));
    assert_eq!(rig.state(1), CueState::Running);
    let tick = rig.tick(1000);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 1000)]);
    assert_eq!(rig.state(3), CueState::Idle);
}

#[test]
fn leaving_an_entered_group_skips_the_group_continue_chain() {
    let g = timed(grp(1, ENTER, vec![memo(10), memo(11)]), 0.0, 0.0, AC);
    let mut rig = Rig::new(vec![g, memo(2), memo(3)]);
    rig.go(0);
    assert_eq!(rig.playhead(), Some(id(11)));
    rig.go(100);
    // 2 is the group's auto-continue target.
    assert_eq!(rig.playhead(), Some(id(3)));
}

#[test]
fn go_inside_an_idle_entered_group_starts_the_child_alone() {
    let g = timed(grp(1, ENTER, vec![memo(10), wait(11, 1.0)]), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![g, memo(3)]);
    let go = rig.go(0);
    // 10 is instant and does not continue: the group completes at once and auto-follows.
    assert_eq!(changes(&go, 1).last(), Some(&(CueState::Idle, 0)));
    assert_eq!(running_at(&go, 3), Some(0));
    assert_eq!(rig.playhead(), Some(id(11)));

    let go = rig.go(100);
    assert_eq!(running_at(&go, 11), Some(100));
    // The group does not run (QLab check G4), so it fires no continue either.
    assert!(changes(&go, 1).is_empty());
    let tick = rig.tick(1100);
    assert_eq!(changes(&tick, 11), vec![(CueState::Idle, 1100)]);
    assert!(changes(&tick, 1).is_empty());
    assert!(changes(&tick, 3).is_empty());
    // Leaving the group skipped its continue chain (3 is its auto-follow target).
    assert_eq!(rig.playhead(), None);
}

#[test]
fn starting_a_child_leaves_the_idle_groups_around_it_idle() {
    // QLab check G4: a child started on its own does not make its groups run.
    let inner = grp(2, TIMELINE, vec![wait(20, 1.0)]);
    let outer = timed(grp(1, TIMELINE, vec![inner]), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![outer, memo(3)]);
    let start = rig.start(0, 20);
    assert_eq!(
        changes(&start, 20),
        vec![(CueState::PreWaiting, 0), (CueState::Running, 0)]
    );
    assert!(changes(&start, 2).is_empty());
    assert!(changes(&start, 1).is_empty());
    let tick = rig.tick(1000);
    assert_eq!(changes(&tick, 20), vec![(CueState::Idle, 1000)]);
    assert!(changes(&tick, 2).is_empty());
    assert!(changes(&tick, 1).is_empty());
    assert_eq!(rig.state(3), CueState::Idle);
}

#[test]
fn a_child_started_while_its_group_post_waits_leaves_it_post_waiting() {
    let g = timed(
        grp(1, TIMELINE, vec![memo(10), wait(11, 1.0)]),
        0.0,
        5.0,
        AC,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.start(0, 1);
    rig.tick(1000);
    assert_eq!(rig.state(1), CueState::PostWaiting);
    let start = rig.start(2000, 11);
    assert_eq!(running_at(&start, 11), Some(2000));
    assert!(changes(&start, 1).is_empty());
    let end = rig.tick(3000);
    assert_eq!(changes(&end, 11), vec![(CueState::Idle, 3000)]);
    assert!(changes(&end, 1).is_empty());
    // Its own post-wait still triggers the next cue on schedule.
    assert_eq!(running_at(&rig.tick(5000), 2), Some(5000));
}

// ----- playhead navigation in and out of groups (PB-05) -----

fn nav_rig() -> Rig {
    let numbered_group = |n: u128, number: &str, mode, children| {
        let mut g = grp(n, mode, children);
        g.number = Some(number.into());
        g
    };
    Rig::new(vec![
        numbered(1, "1", CueKind::Memo),
        numbered_group(
            2,
            "2",
            ENTER,
            vec![
                numbered(20, "2.1", CueKind::Memo),
                numbered(21, "2.2", CueKind::Memo),
            ],
        ),
        numbered(3, "3", CueKind::Memo),
        numbered_group(
            4,
            "4",
            TIMELINE,
            vec![
                numbered(40, "4.1", CueKind::Memo),
                numbered(41, "4.2", CueKind::Memo),
            ],
        ),
        numbered_group(5, "5", GO_NEXT, vec![memo(50)]),
        numbered_group(6, "6", playlist(true, false), vec![memo(60)]),
        numbered_group(7, "7", RANDOM, vec![memo(70)]),
        numbered(8, "8", CueKind::Memo),
    ])
}

fn ids(ns: &[u128]) -> Vec<Option<CueId>> {
    ns.iter().map(|n| Some(id(*n))).collect()
}

#[test]
fn next_and_previous_enter_only_start_first_and_enter_groups() {
    // QLab 5: only "start first and enter" groups are stepped into; a group of any other mode
    // is passed over as a unit, both ways.
    let mut rig = nav_rig();
    let next = Input::PlayheadNext { list: list() };
    let previous = Input::PlayheadPrevious { list: list() };
    let mut seen = vec![rig.playhead()];
    for _ in 0..11 {
        rig.at(0, next.clone());
        seen.push(rig.playhead());
    }
    let mut expected = ids(&[1, 2, 20, 21, 3, 4, 5, 6, 7, 8]);
    expected.extend([None, None]);
    assert_eq!(seen, expected);

    let mut back = Vec::new();
    for _ in 0..11 {
        rig.at(0, previous.clone());
        back.push(rig.playhead());
    }
    assert_eq!(back, ids(&[8, 7, 6, 5, 4, 3, 21, 20, 2, 1, 1]));
    // Every cue is still a position (explicit navigation reaches them all).
    assert_eq!(
        CueEngine::playhead_positions(&rig.ws, list()),
        [1, 2, 20, 21, 3, 4, 40, 41, 5, 50, 6, 60, 7, 70, 8]
            .iter()
            .map(|n| id(*n))
            .collect::<Vec<_>>()
    );
}

#[test]
fn stepping_from_a_child_of_a_group_not_entered_goes_on_among_its_siblings() {
    // Put on a child explicitly, the playhead steps among the siblings and then leaves the
    // group, as GO from that child does.
    let mut rig = nav_rig();
    let next = Input::PlayheadNext { list: list() };
    let previous = Input::PlayheadPrevious { list: list() };
    let set = |cue| Input::SetPlayhead {
        list: list(),
        cue: Some(id(cue)),
    };
    rig.at(0, set(40));
    rig.at(0, next.clone());
    assert_eq!(rig.playhead(), Some(id(41)));
    rig.at(0, next.clone());
    assert_eq!(rig.playhead(), Some(id(5)));
    rig.at(0, set(41));
    rig.at(0, previous.clone());
    assert_eq!(rig.playhead(), Some(id(40)));
    rig.at(0, previous.clone());
    assert_eq!(rig.playhead(), Some(id(4)));
    // Back on the group itself, it is a unit again.
    rig.at(0, next.clone());
    assert_eq!(rig.playhead(), Some(id(5)));
    // The same for GO: from a child to the next sibling, past the last one out of the group.
    rig.at(0, set(40));
    rig.go(0);
    assert_eq!(rig.playhead(), Some(id(41)));
    rig.at(10, set(70));
    rig.go(10);
    assert_eq!(rig.playhead(), Some(id(8)));
}

#[test]
fn an_enter_group_inside_a_group_not_entered_is_entered_once_the_playhead_is_inside() {
    let inner = grp(20, ENTER, vec![memo(200), memo(201)]);
    let mut rig = Rig::new(vec![grp(2, TIMELINE, vec![inner, memo(21)]), memo(3)]);
    let next = Input::PlayheadNext { list: list() };
    let previous = Input::PlayheadPrevious { list: list() };
    rig.at(0, next.clone());
    assert_eq!(rig.playhead(), Some(id(3)));
    rig.at(0, previous.clone());
    assert_eq!(rig.playhead(), Some(id(2)));
    rig.at(
        0,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(20)),
        },
    );
    let mut seen = Vec::new();
    for _ in 0..4 {
        rig.at(0, next.clone());
        seen.push(rig.playhead());
    }
    assert_eq!(seen, ids(&[200, 201, 21, 3]));
}

#[test]
fn go_and_next_both_pass_over_groups_not_entered() {
    for mode in [TIMELINE, GO_NEXT, playlist(false, false), RANDOM] {
        let make = || Rig::new(vec![memo(1), grp(2, mode, vec![memo(20)]), memo(3)]);
        let mut by_go = make();
        by_go.go(0);
        assert_eq!(by_go.playhead(), Some(id(2)), "{mode:?}");
        by_go.go(10);
        assert_eq!(by_go.playhead(), Some(id(3)), "{mode:?}");
        let mut by_next = make();
        by_next.at(0, Input::PlayheadNext { list: list() });
        by_next.at(0, Input::PlayheadNext { list: list() });
        assert_eq!(by_next.playhead(), Some(id(3)), "{mode:?}");
    }
    // An enter group is entered by both.
    let make = || Rig::new(vec![memo(1), grp(2, ENTER, vec![memo(20), memo(21)])]);
    let mut by_go = make();
    by_go.go(0);
    by_go.go(10);
    assert_eq!(by_go.playhead(), Some(id(21)));
    let mut by_next = make();
    by_next.at(0, Input::PlayheadNext { list: list() });
    by_next.at(0, Input::PlayheadNext { list: list() });
    assert_eq!(by_next.playhead(), Some(id(20)));
}

#[test]
fn jumps_reach_cues_inside_groups_of_every_mode() {
    let mut rig = nav_rig();
    let jump = rig.at(
        0,
        Input::SetPlayheadByNumber {
            list: list(),
            number: "2.2".into(),
        },
    );
    assert_eq!(moved(&jump), Some(Some(id(21))));
    assert_eq!(
        rig.engine.standing_by(&rig.ws, list()).map(|c| c.id),
        Some(id(21))
    );
    let jump = rig.at(
        0,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(20)),
        },
    );
    assert_eq!(moved(&jump), Some(Some(id(20))));
    // Inside a timeline group too (QLab 5: any child can stand by).
    let jump = rig.at(
        0,
        Input::SetPlayheadByNumber {
            list: list(),
            number: "4.1".into(),
        },
    );
    assert_eq!(moved(&jump), Some(Some(id(40))));
    // A cue of no list warns and leaves the playhead.
    let jump = rig.at(
        0,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(999)),
        },
    );
    assert_eq!(
        warnings(&jump),
        vec![EngineWarning::NotInList {
            list: list(),
            cue: id(999)
        }]
    );
    assert_eq!(rig.playhead(), Some(id(40)));
}

fn set_playhead(rig: &mut Rig, n: u128) {
    rig.at(
        0,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(n)),
        },
    );
}

#[test]
fn go_on_a_timeline_child_starts_only_that_child_and_moves_to_its_sibling() {
    let g = timed(
        grp(
            1,
            TIMELINE,
            vec![timed(wait(10, 1.0), 0.0, 0.0, AC), wait(11, 1.0), memo(12)],
        ),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![g, memo(2), memo(3)]);
    set_playhead(&mut rig, 10);
    let go = rig.go(0);
    // Children's continue modes are ignored in a timeline: 10's auto-continue starts nothing.
    assert_eq!(starts(&go), vec![(id(10), 0)]);
    // The group does not run (QLab check G4).
    assert!(changes(&go, 1).is_empty());
    assert_eq!(rig.playhead(), Some(id(11)));
    rig.go(100);
    rig.go(200);
    // Past the last child: out of the group. It never ran, so its auto-follow (2) never fires:
    // the playhead stands on 2 rather than passing over it.
    assert_eq!(rig.playhead(), Some(id(2)));
    let tick = rig.tick(1200);
    // It never ran, so it does not auto-follow.
    assert!(changes(&tick, 1).is_empty());
    // (10's continue is why it is marked.)
    assert_eq!(rig.state(1), CueState::Broken);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn go_on_a_playlist_child_plays_on_through_the_rest_without_the_group_running() {
    // QLab checks G4.
    let g = grp(
        1,
        playlist(false, false),
        vec![wait(10, 1.0), wait(11, 1.0)],
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    set_playhead(&mut rig, 10);
    rig.go(0);
    assert_eq!(rig.playhead(), Some(id(2)));
    let tick = rig.tick(1000);
    assert_eq!(starts(&tick), vec![(id(11), 1000)]);
    assert!(changes(&tick, 1).is_empty());
    let end = rig.tick(2000);
    assert!(starts(&end).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_child_of_an_idle_playlist_follows_through_past_children_that_cannot_start() {
    // A child broken at run time (not reset) is passed over; one with static problems is
    // skipped as any broken cue, keeping its timing; the chain stops after the last child
    // (without loop: a looping one wraps, `cue_engine_qlab_checks.rs` Q4).
    let g = grp(
        1,
        playlist(false, false),
        vec![
            wait(10, 1.0),
            sound(11),
            cue(12, CueKind::Start { target: None }),
            wait(13, 1.0),
        ],
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.start(0, 11);
    rig.failed(100, 11);
    assert_eq!(rig.state(11), CueState::Broken);
    rig.start(200, 10);
    let next = rig.tick(1200);
    assert!(warnings(&next).contains(&EngineWarning::CueBroken { cue: id(11) }));
    assert!(warnings(&next).contains(&EngineWarning::CueBroken { cue: id(12) }));
    assert_eq!(starts(&next), vec![(id(13), 1200)]);
    // Without loop the last child does not wrap.
    assert!(starts(&rig.tick(2200)).is_empty());
    assert!(rig.engine.next_deadline().is_none());
    assert_eq!(rig.state(1), CueState::Broken);
}

#[test]
fn go_on_a_go_to_next_child_chains_within_the_group() {
    let g = grp(
        1,
        GO_NEXT,
        vec![memo(10), timed(memo(11), 0.0, 0.0, AF), memo(12), memo(13)],
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    set_playhead(&mut rig, 11);
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(11), 0), (id(12), 0)]);
    assert_eq!(rig.playhead(), Some(id(13)));
}

#[test]
fn go_on_a_cue_inside_an_entered_group_starts_only_that_cue() {
    let mut rig = nav_rig();
    rig.at(
        0,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(20)),
        },
    );
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(20), 0)]);
    assert!(changes(&go, 2).is_empty());
    assert_eq!(rig.playhead(), Some(id(21)));
    rig.go(10);
    assert_eq!(rig.playhead(), Some(id(3)));
}

#[test]
fn playhead_inside_a_group_follows_edits() {
    let set = |rig: &mut Rig, n: u128| {
        rig.at(
            0,
            Input::SetPlayhead {
                list: list(),
                cue: Some(id(n)),
            },
        );
    };
    // The playhead cue is deleted: the next position.
    let mut rig = nav_rig();
    set(&mut rig, 21);
    children_mut(&mut rig.cues_mut()[1]).remove(1);
    assert_eq!(moved(&rig.tick(0)), Some(Some(id(3))));

    // Its group is deleted: the first position after it that still exists.
    let mut rig = nav_rig();
    set(&mut rig, 20);
    rig.cues_mut().remove(1);
    assert_eq!(moved(&rig.tick(0)), Some(Some(id(3))));

    // Moved out of the group: still a position, so it stays.
    let mut rig = nav_rig();
    set(&mut rig, 20);
    let c = children_mut(&mut rig.cues_mut()[1]).remove(0);
    rig.cues_mut().push(c);
    assert_eq!(moved(&rig.tick(0)), None);
    assert_eq!(rig.playhead(), Some(id(20)));

    // Its group changes mode: still a position.
    let mut rig = nav_rig();
    set(&mut rig, 20);
    if let CueKind::Group { mode, .. } = &mut rig.cues_mut()[1].kind {
        *mode = TIMELINE;
    }
    assert_eq!(moved(&rig.tick(0)), None);
    assert_eq!(rig.playhead(), Some(id(20)));
}

// ----- playlist -----

#[test]
fn playlist_plays_children_one_after_another() {
    let p = timed(
        grp(
            1,
            playlist(false, false),
            vec![
                timed(wait(10, 1.0), 0.0, 5.0, AC),
                timed(wait(11, 0.5), 0.25, 0.0, AF),
                memo(12),
            ],
        ),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![p, memo(2)]);
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(1), 0), (id(10), 0)]);
    let tick = rig.tick(1000);
    assert_eq!(starts(&tick), vec![(id(11), 1000)]);
    // Child continue modes are ignored: no post-wait keeps 10 busy.
    assert_eq!(changes(&tick, 10), vec![(CueState::Idle, 1000)]);
    assert_eq!(running_at(&rig.tick(1250), 11), Some(1250));
    let tick = rig.tick(1750);
    assert_eq!(starts(&tick), vec![(id(12), 1750), (id(2), 1750)]);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 1750)]);
}

#[test]
fn a_playlist_does_not_wait_out_a_disarmed_childs_pre_wait() {
    let mut off = timed(wait(11, 1.0), 4.0, 0.0, DNC);
    off.armed = false;
    let children = vec![wait(10, 2.0), off, wait(12, 2.0)];
    let mut rig = Rig::new(vec![grp(1, playlist(false, false), children)]);
    rig.go(0);
    let tick = rig.tick(2000);
    assert_eq!(starts(&tick), [(id(12), 2000)]);
    assert_eq!(changes(&tick, 11), []);
    assert_eq!(changes(&rig.tick(4000), 1), [(CueState::Idle, 4000)]);
}

#[test]
fn the_shown_length_does_not_time_the_follow_on() {
    // A looping playlist in a timeline is shown with one pass; the timeline still never ends.
    // A start-first group is shown with no length; what follows it waits for its chain.
    let endless = grp(2, playlist(true, false), vec![wait(20, 1.0)]);
    let timeline = timed(grp(1, TIMELINE, vec![endless]), 0.0, 0.0, AF);
    let chain = vec![timed(wait(30, 1.0), 0.0, 0.0, AF), wait(31, 1.0)];
    let first = timed(grp(3, ENTER, chain), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![timeline, memo(4), first, memo(5)]);
    let shown: Vec<_> = (rig.engine.take_shown_times(&rig.ws).into_iter())
        .filter_map(|t| Some((t.cue, t.length?)))
        .collect();
    assert_eq!(shown, [(id(1), 1.0), (id(2), 1.0)]);
    rig.go(0);
    let later = rig.tick(5000);
    assert!(starts(&later).iter().all(|(c, _)| *c != id(4)), "{later:?}");
    assert!(rig.state(1).is_active());
    rig.start(5000, 3);
    rig.tick(6000);
    assert!(starts(&rig.tick(7000)).contains(&(id(5), 7000)));
}

#[test]
fn looping_playlist_wraps_until_it_is_stopped() {
    let p = timed(
        grp(1, playlist(true, false), vec![wait(10, 1.0), wait(11, 1.0)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![p, memo(2)]);
    let mut all = rig.go(0);
    for t in [1000, 2000, 3000, 4000] {
        all.extend(rig.tick(t));
    }
    let child_starts: Vec<_> = starts(&all)
        .into_iter()
        .filter(|(c, _)| *c != id(1))
        .collect();
    assert_eq!(
        child_starts,
        vec![
            (id(10), 0),
            (id(11), 1000),
            (id(10), 2000),
            (id(11), 3000),
            (id(10), 4000)
        ]
    );
    assert_eq!(rig.state(1), CueState::Running);
    let stop = rig.stop(4500, 1);
    assert_eq!(changes(&stop, 1), vec![(CueState::Idle, 4500)]);
    assert_eq!(rig.state(10), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Idle);
    assert!(rig.tick(10_000).is_empty());
}

fn shuffle_order(seed: u64, passes: usize) -> Vec<CueId> {
    let kids = (10..15).map(|n| wait(n, 1.0)).collect();
    let mut rig = Rig::seeded(vec![grp(1, playlist(true, true), kids)], seed);
    let mut all = rig.go(0);
    for pass in 1..(passes * 5) as u64 {
        all.extend(rig.tick(pass * 1000));
    }
    starts(&all)
        .into_iter()
        .map(|(c, _)| c)
        .filter(|c| *c != id(1))
        .collect()
}

#[test]
fn shuffled_playlist_plays_every_child_once_per_pass_in_a_fresh_order() {
    let order = shuffle_order(1, 4);
    assert_eq!(order.len(), 20);
    let passes: Vec<Vec<CueId>> = order.chunks(5).map(<[CueId]>::to_vec).collect();
    for pass in &passes {
        let mut sorted = pass.clone();
        sorted.sort();
        let mut all: Vec<CueId> = (10..15).map(id).collect();
        all.sort();
        assert_eq!(sorted, all, "every child exactly once per pass");
    }
    assert!(
        passes.windows(2).any(|w| w[0] != w[1]),
        "passes reshuffle: {passes:?}"
    );
    assert_ne!(passes[0], (10..15).map(id).collect::<Vec<_>>());
    // Deterministic for a seed.
    assert_eq!(shuffle_order(1, 4), order);
    assert_ne!(shuffle_order(2, 4), order);
}

#[test]
fn a_playlist_child_that_breaks_with_no_known_end_ends_the_playlist_without_a_follow() {
    // QLab check Q2: the playlist halts (no further child). Nothing tells the engine how long
    // the broken child would have played, so the group ends now and cannot time its follow.
    let p = timed(
        grp(1, playlist(false, false), vec![sound(10), wait(11, 1.0)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![p, memo(2)]);
    rig.go(0);
    let failed = rig.failed(500, 10);
    assert_eq!(changes(&failed, 10), vec![(CueState::Broken, 500)]);
    assert!(starts(&failed).is_empty());
    assert_eq!(changes(&failed, 1), vec![(CueState::Idle, 500)]);
    assert!(rig.engine.next_deadline().is_none());
    rig.tick(1500);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(11), CueState::Idle);

    // Next time the broken child cannot start: it is skipped at once.
    let go = rig.start(2000, 1);
    assert!(warnings(&go).contains(&EngineWarning::CueBroken { cue: id(10) }));
    assert_eq!(starts(&go), vec![(id(1), 2000), (id(11), 2000)]);
}

#[test]
fn reordering_a_playlist_while_it_plays_applies_to_the_next_child() {
    let p = grp(
        1,
        playlist(false, false),
        vec![wait(10, 1.0), wait(11, 1.0), wait(12, 1.0)],
    );
    let mut rig = Rig::new(vec![p]);
    rig.go(0);
    children_mut(&mut rig.cues_mut()[0]).swap(1, 2);
    rig.tick(500);
    assert_eq!(starts(&rig.tick(1000)), vec![(id(12), 1000)]);
    assert_eq!(starts(&rig.tick(2000)), vec![(id(11), 2000)]);
    // A child removed from the group ahead of time is simply not played.
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![wait(10, 1.0), wait(11, 1.0), wait(12, 1.0)],
    )]);
    rig.go(0);
    let c = children_mut(&mut rig.cues_mut()[0]).remove(1);
    rig.cues_mut().push(c);
    assert_eq!(starts(&rig.tick(1000)), vec![(id(12), 1000)]);
}

// ----- the playlist's next child (the cue list's mark) -----

fn marks(actions: &[Action]) -> Vec<(CueId, Option<CueId>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::PlaylistNextChanged { group, next } => Some((*group, *next)),
            _ => None,
        })
        .collect()
}

fn three_waits(loop_: bool) -> Rig {
    Rig::new(vec![grp(
        1,
        playlist(loop_, false),
        vec![wait(10, 1.0), wait(11, 1.0), wait(12, 1.0)],
    )])
}

#[test]
fn a_playlist_marks_its_first_child_then_the_one_after_the_playing_child_and_the_first_after_a_reset()
 {
    let mut rig = three_waits(false);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    assert_eq!(
        rig.engine.playlist_marks().collect::<Vec<_>>(),
        vec![(id(1), id(10))]
    );
    assert_eq!(marks(&rig.go(0)), vec![(id(1), Some(id(11)))]);
    assert_eq!(marks(&rig.tick(1000)), vec![(id(1), Some(id(12)))]);
    // The last child plays: nothing comes after it.
    assert_eq!(marks(&rig.tick(2000)), vec![(id(1), None)]);
    assert_eq!(rig.engine.playlist_marks().count(), 0);
    let reset = rig.at(2500, Input::Reset { cue: id(1) });
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(marks(&reset), vec![(id(1), Some(id(10)))]);
    // Nothing changed: nothing reported.
    assert!(marks(&rig.tick(3000)).is_empty());
}

#[test]
fn a_looping_playlist_marks_its_first_child_while_the_last_plays() {
    let mut rig = three_waits(true);
    rig.go(0);
    rig.tick(1000);
    assert_eq!(marks(&rig.tick(2000)), vec![(id(1), Some(id(10)))]);
    assert_eq!(marks(&rig.tick(3000)), vec![(id(1), Some(id(11)))]);
}

#[test]
fn the_mark_passes_over_a_skipped_child_and_one_broken_at_run_time() {
    let mut skipped = wait(10, 1.0);
    skipped.armed = false;
    skipped.skip_if_disarmed = true;
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![skipped, wait(11, 1.0), wait(12, 1.0)],
    )]);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    // A child that broke while it played is passed over until it is reset.
    rig.ws.cue_lists[0].cues.push(grp(
        2,
        playlist(false, false),
        vec![cue(20, audio()), wait(21, 1.0)],
    ));
    rig.start(0, 20);
    rig.failed(10, 20);
    assert_eq!(rig.state(20), CueState::Broken);
    assert_eq!(rig.engine.next_in_playlist(id(2)), Some(id(21)));
    assert_eq!(
        marks(&rig.at(20, Input::Reset { cue: id(20) })),
        vec![(id(2), Some(id(20)))]
    );
}

#[test]
fn a_child_running_on_its_own_stays_marked_unless_its_second_trigger_stops_it() {
    // A start of the playlist gives that child its second trigger: one that stops it leaves the
    // playlist to play the next child, any other keeps it as the one playing.
    for (option, next) in [(SecondTrigger::Stop, 11), (SecondTrigger::Nothing, 10)] {
        let mut sound = timed(cue(10, audio()), 1.0, 0.0, DNC);
        sound.second_trigger = option;
        let mut rig = Rig::new(vec![grp(
            1,
            playlist(false, false),
            vec![sound, wait(11, 1.0)],
        )]);
        rig.start(0, 10);
        assert_eq!(rig.state(10), CueState::PreWaiting);
        assert_eq!(
            rig.engine.next_in_playlist(id(1)),
            Some(id(next)),
            "{option:?}"
        );
        let go = rig.start(10, 1);
        let wait_started = changes(&go, 11).iter().any(|(s, _)| *s != CueState::Idle);
        assert_eq!(
            wait_started,
            next == 11,
            "{option:?}: the start plays the marked child"
        );
    }
}

#[test]
fn the_mark_passes_over_a_child_with_static_problems_as_the_start_does() {
    let mut broken = cue(10, audio());
    if let CueKind::Audio { patch, .. } = &mut broken.kind {
        *patch = patch_id(99);
    }
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![broken, wait(11, 1.0)],
    )]);
    assert!(!rig.problems(10).is_empty());
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let go = rig.go(0);
    assert_eq!(
        running_at(&go, 11),
        Some(0),
        "the start plays the marked child"
    );
}

/// Playlist 1 [audio 10 (pre-wait 2 s, second trigger `option`), wait 11 (5 s), wait 12].
fn sound_then_waits(option: SecondTrigger) -> Rig {
    let mut sound = timed(sound(10), 2.0, 0.0, DNC);
    sound.second_trigger = option;
    Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![sound, wait(11, 5.0), wait(12, 5.0)],
    )])
}

/// Checks that 10 is marked and that a start of group 1 at `now` takes 10's own run as the child
/// playing: 11 is not started, and the playlist reaches it only when 10's pre-wait ends at `end`
/// (11's trigger ignored if it is already running).
fn start_keeps_child_10(rig: &mut Rig, now: SampleTime, end: SampleTime) {
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    let go = rig.start(now, 1);
    assert!(starts(&go).iter().all(|(c, _)| *c != id(11)), "{go:?}");
    assert!(rig.tick(end - 1).is_empty());
    let on = rig.tick(end);
    let reached = starts(&on).contains(&(id(11), end))
        || warnings(&on)
            .iter()
            .any(|w| matches!(w, EngineWarning::TriggerIgnored { cue, .. } if *cue == id(11)));
    assert!(reached, "the playlist moves on from 10 at its end: {on:?}");
}

#[test]
fn the_mark_keeps_a_child_that_broke_in_its_pre_wait_as_the_start_takes_it() {
    let mut rig = sound_then_waits(SecondTrigger::Nothing);
    rig.start(0, 10);
    rig.failed(500, 10);
    assert_eq!(rig.state(10), CueState::Broken);
    assert_eq!(rig.state(11), CueState::Running, "the follow-through");
    start_keeps_child_10(&mut rig, 1000, 2000);
}

#[test]
fn the_mark_keeps_a_child_started_broken_whose_problems_cleared_in_its_pre_wait() {
    let mut rig = sound_then_waits(SecondTrigger::Nothing);
    let patches = std::mem::take(&mut rig.ws.patches);
    rig.tick(100);
    assert!(!rig.problems(10).is_empty());
    rig.start(200, 10);
    rig.ws.patches = patches;
    rig.tick(300);
    assert_eq!(rig.state(10), CueState::Broken, "started broken");
    start_keeps_child_10(&mut rig, 1000, 2200);
}

#[test]
fn the_mark_keeps_a_running_child_whose_patch_went_missing_as_the_start_takes_it() {
    let mut rig = sound_then_waits(SecondTrigger::Nothing);
    rig.start(0, 10);
    rig.ws.patches.clear();
    rig.tick(100);
    assert!(!rig.problems(10).is_empty());
    assert_eq!(rig.state(10), CueState::PreWaiting);
    start_keeps_child_10(&mut rig, 1000, 2000);
}

#[test]
fn the_mark_keeps_a_paused_child_whose_patch_went_missing_as_the_start_resumes_it() {
    let mut rig = sound_then_waits(SecondTrigger::Nothing);
    rig.start(0, 10);
    rig.pause(500, 10);
    rig.ws.patches.clear();
    rig.tick(600);
    assert!(!rig.problems(10).is_empty());
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    let go = rig.start(1000, 1);
    assert!(
        rig.state(10).is_active() && !rig.engine.is_paused(id(10)),
        "{go:?}"
    );
    assert!(starts(&go).iter().all(|(c, _)| *c != id(11)), "{go:?}");
}

#[test]
fn the_mark_passes_over_a_child_whose_panic_trigger_stops_it_with_no_panic_time() {
    let mut rig = sound_then_waits(SecondTrigger::Panic);
    rig.ws.settings.panic_duration = 0.0;
    rig.tick(10);
    rig.start(100, 10);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let go = rig.start(1000, 1);
    assert_eq!(
        rig.state(10),
        CueState::Idle,
        "the panic stopped it at once"
    );
    assert_eq!(
        running_at(&go, 11),
        Some(1000),
        "the start plays the marked child"
    );
}

/// Checks that 11 is marked and that a start of group 1 at `now` stops 10 at once and plays 11.
fn start_stops_child_10_and_plays_11(rig: &mut Rig, now: SampleTime) {
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let go = rig.start(now, 1);
    assert_eq!(
        rig.state(10),
        CueState::Idle,
        "the panic stopped it at once"
    );
    assert_eq!(
        running_at(&go, 11),
        Some(now),
        "the start plays the marked child"
    );
}

#[test]
fn the_mark_passes_over_a_child_in_its_pre_wait_whose_panic_trigger_stops_it_at_once() {
    let mut rig = sound_then_waits(SecondTrigger::Panic);
    assert!(rig.ws.settings.panic_duration > 0.0);
    rig.start(100, 10);
    assert_eq!(rig.state(10), CueState::PreWaiting);
    start_stops_child_10_and_plays_11(&mut rig, 1000);
}

#[test]
fn the_mark_passes_over_a_wait_child_whose_panic_trigger_stops_it_at_once() {
    let mut first = wait(10, 5.0);
    first.second_trigger = SecondTrigger::Panic;
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![first, wait(11, 5.0)],
    )]);
    rig.start(100, 10);
    assert_eq!(rig.state(10), CueState::Running);
    start_stops_child_10_and_plays_11(&mut rig, 1000);
}

#[test]
fn the_mark_passes_over_a_group_child_with_nothing_to_fade_whose_panic_trigger_stops_it() {
    // Group 10's only child is in its pre-wait: the panic stops that child at once, so the
    // group has no child left fading out and stops at once too.
    let inner = timed(sound(100), 2.0, 0.0, DNC);
    let mut group = grp(10, TIMELINE, vec![inner]);
    group.second_trigger = SecondTrigger::Panic;
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![group, wait(11, 5.0)],
    )]);
    rig.start(100, 10);
    assert_eq!(rig.state(10), CueState::Running);
    assert_eq!(rig.state(100), CueState::PreWaiting);
    start_stops_child_10_and_plays_11(&mut rig, 1000);
    assert_eq!(rig.state(100), CueState::Idle);
}

#[test]
fn the_mark_keeps_a_playing_child_whose_panic_trigger_fades_it_out() {
    let mut rig = sound_then_waits(SecondTrigger::Panic);
    rig.start(100, 10);
    rig.tick(2100);
    assert_eq!(rig.state(10), CueState::Running);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    let go = rig.start(2500, 1);
    assert!(rig.state(10).is_active(), "fading out in the panic: {go:?}");
    assert!(starts(&go).iter().all(|(c, _)| *c != id(11)), "{go:?}");
}

#[test]
fn the_mark_follows_a_panic_trigger_child_whose_voice_starts_after_its_panic_would_end() {
    // A 0.1 s panic and a 0.5 s lookahead: 10's voice is set to start at 2100 from 1700 on.
    let mut sound = timed(sound(10), 2.0, 0.0, DNC);
    sound.second_trigger = SecondTrigger::Panic;
    let mut rig = Rig::with_lookahead(
        vec![grp(1, playlist(false, false), vec![sound, wait(11, 5.0)])],
        500,
    );
    rig.ws.settings.panic_duration = 0.1;
    rig.start(100, 10);
    rig.tick(1700);
    assert_eq!(
        rig.engine.next_in_playlist(id(1)),
        Some(id(11)),
        "a panic now would end before the voice starts: it stops 10 at once"
    );
    rig.tick(2050);
    assert_eq!(
        rig.engine.next_in_playlist(id(1)),
        Some(id(10)),
        "a panic now fades the voice out"
    );
    let go = rig.start(3000, 1);
    let faded = go.iter().any(|a| {
        matches!(a, Action::StopVoice { cue, fade: Some(f), .. } if *cue == id(10) && f.frames == 100)
    });
    assert!(faded, "fading out in the panic: {go:?}");
    assert!(starts(&go).iter().all(|(c, _)| *c != id(11)), "{go:?}");
}

/// Playlist 1 holds Timeline group 10 (a Panic second trigger) with sound 100 playing, and
/// wait 11.
fn group_playing_then_wait() -> Rig {
    let mut group = grp(10, TIMELINE, vec![sound(100)]);
    group.second_trigger = SecondTrigger::Panic;
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![group, wait(11, 5.0)],
    )]);
    rig.start(100, 10);
    assert_eq!(rig.state(100), CueState::Running);
    rig
}

#[test]
fn the_mark_keeps_a_group_child_whose_panic_trigger_fades_out_its_playing_child() {
    let mut rig = group_playing_then_wait();
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    let go = rig.start(1000, 1);
    assert!(rig.state(10).is_active(), "waiting on 100's fade: {go:?}");
    assert!(rig.state(100).is_active(), "fading out: {go:?}");
    assert!(starts(&go).iter().all(|(c, _)| *c != id(11)), "{go:?}");
}

#[test]
fn the_mark_passes_over_a_group_child_whose_playing_child_was_moved_out_of_it() {
    let mut rig = group_playing_then_wait();
    let moved = children_mut(&mut rig.ws.cue_lists[0].cues[0])[0].clone();
    children_mut(&mut children_mut(&mut rig.ws.cue_lists[0].cues[0])[0]).clear();
    rig.ws.cue_lists[0].cues.push(moved);
    rig.tick(500);
    assert!(rig.state(10).is_active(), "the group still runs");
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let go = rig.start(1000, 1);
    assert_eq!(
        rig.state(10),
        CueState::Idle,
        "nothing of its own to fade: {go:?}"
    );
    assert!(
        rig.state(100).is_active(),
        "outside the group, the panic leaves it"
    );
    assert_eq!(running_at(&go, 11), Some(1000), "{go:?}");
}

#[test]
fn the_mark_passes_over_a_group_child_whose_inner_group_lost_its_playing_child() {
    // 100 started in group 20 and was then moved out of 20 into 10 itself: a panic of 10 lets
    // 100 fade, stops 20 at once (it no longer waits on 100) and so stops 10 at once (100 did
    // not start in it).
    let inner = grp(20, TIMELINE, vec![sound(100)]);
    let mut group = grp(10, TIMELINE, vec![inner]);
    group.second_trigger = SecondTrigger::Panic;
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![group, wait(11, 5.0)],
    )]);
    rig.start(100, 10);
    assert_eq!(rig.state(100), CueState::Running);
    let ten = &mut children_mut(&mut rig.ws.cue_lists[0].cues[0])[0];
    let moved = children_mut(&mut children_mut(ten)[0]).remove(0);
    children_mut(ten).push(moved);
    rig.tick(500);
    assert!(rig.state(10).is_active() && rig.state(20).is_active());
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let go = rig.start(1000, 1);
    assert_eq!(rig.state(10), CueState::Idle, "{go:?}");
    assert!(
        rig.state(100).is_active(),
        "fading out in the panic: {go:?}"
    );
    assert_eq!(running_at(&go, 11), Some(1000), "{go:?}");
}

#[test]
fn the_mark_names_a_child_a_looping_playlist_plays_fresh_after_going_round() {
    // 3 has static problems (its target is missing) and ends at once; 4's second trigger
    // stops its run of its own, so the start goes round and plays 4 afresh.
    let mut stop_trigger = timed(sound(4), 2.0, 0.0, DNC);
    stop_trigger.second_trigger = SecondTrigger::Stop;
    let broken = cue(
        3,
        CueKind::Start {
            target: Some(id(99)),
        },
    );
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(true, false),
        vec![broken, stop_trigger],
    )]);
    assert!(!rig.problems(3).is_empty());
    rig.start(100, 4);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(4)));
    let go = rig.start(1000, 1);
    assert_eq!(rig.state(4), CueState::PreWaiting, "a new run: {go:?}");
    assert!(
        rig.tick(2999)
            .iter()
            .all(|a| !matches!(a, Action::StartVoice { .. }))
    );
    assert!(
        voice_starts(&rig.tick(3000))
            .iter()
            .any(|(c, at, _)| *c == id(4) && *at == 3000),
        "its pre-wait runs from the start"
    );
}

#[test]
fn a_looping_playlists_mark_follows_every_round_its_move_on_takes() {
    // [10: 10 s wait, a Stop second trigger; 11: Start cue with a missing target; 12: 1 s wait].
    // As 12 ends the playlist goes round: it stops 10's run of its own and passes 11, whose run
    // keeps only its timing and ends at once; that end moves it on round again, past 12 (now
    // skipped), to 10 afresh.
    let mut first = wait(10, 10.0);
    first.second_trigger = SecondTrigger::Stop;
    let broken = cue(
        11,
        CueKind::Start {
            target: Some(id(99)),
        },
    );
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(true, false),
        vec![first, broken, wait(12, 1.0)],
    )]);
    rig.go(0);
    rig.tick(10000);
    assert_eq!(rig.state(12), CueState::Running);
    rig.start(10500, 10);
    let own = rig.run(10);
    let last = &mut children_mut(&mut rig.ws.cue_lists[0].cues[0])[2];
    last.armed = false;
    last.skip_if_disarmed = true;
    rig.tick(10600);
    assert_eq!(
        rig.state(12),
        CueState::Running,
        "disarming leaves it playing"
    );
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    let end = rig.tick(11000);
    assert_eq!(running_at(&end, 10), Some(11000), "{end:?}");
    assert_ne!(rig.run(10), own, "a new run of 10");
}

#[test]
fn a_disarmed_playlist_marks_no_child_and_its_start_plays_none() {
    let mut rig = three_waits(false);
    rig.find_mut(1).armed = false;
    assert_eq!(marks(&rig.tick(10)), vec![(id(1), None)]);
    let go = rig.start(100, 1);
    assert!(starts(&go).iter().all(|(c, _)| *c == id(1)), "{go:?}");
    rig.find_mut(1).armed = true;
    assert_eq!(marks(&rig.tick(300)), vec![(id(1), Some(id(10)))]);
}

#[test]
fn a_voice_committed_ahead_of_now_flips_the_mark_as_now_reaches_it() {
    // A 0.1 s panic and a 0.5 s lookahead. Fade 2's action at 1400 commits a ramp on sound
    // 10's voice from 1000 on: until a panic could begin fading it there (from 1300), a panic
    // stops 10 at once, so the playlist would play 11. Nothing changes state as that moment
    // passes.
    let mut first = sound(10);
    first.second_trigger = SecondTrigger::Panic;
    let mut rig = Rig::with_lookahead(
        vec![
            grp(1, playlist(false, false), vec![first, wait(11, 5.0)]),
            timed(cue(2, crate::common::fade(10)), 0.4, 0.0, DNC),
        ],
        500,
    );
    rig.ws.settings.panic_duration = 0.1;
    rig.start(100, 10);
    rig.tick(900);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    rig.start(1000, 2);
    assert_eq!(
        rig.engine.next_in_playlist(id(1)),
        Some(id(11)),
        "a panic now stops 10 at once"
    );
    let on = rig.tick(1350);
    assert!(
        on.iter().all(|a| !matches!(a, Action::StateChanged { .. })),
        "{on:?}"
    );
    assert_eq!(
        marks(&on),
        vec![(id(1), Some(id(10)))],
        "a panic now fades 10 out"
    );
    let go = rig.start(1360, 1);
    let faded = go
        .iter()
        .any(|a| matches!(a, Action::StopVoice { cue, fade: Some(_), .. } if *cue == id(10)));
    assert!(faded, "fading out in the panic: {go:?}");
    assert!(starts(&go).iter().all(|(c, _)| *c != id(11)), "{go:?}");
}

#[test]
fn a_length_arriving_after_a_load_to_time_moves_the_mark() {
    // Sound 10 is not probed yet: the playlist's span is unknown, so a load to 3 s clamps
    // nothing and the mark names 10.
    let mut rig = Rig::new(vec![grp(1, playlist(false, false), vec![sound(10)])]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 3.0,
        },
    );
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
    let lengths = |frames| Input::CueLengths {
        lengths: vec![(id(10), Some(frames))],
    };
    let probed = rig.at(100, lengths(1000));
    assert_eq!(
        marks(&probed),
        vec![(id(1), None)],
        "loaded past its 1 s span"
    );
    // An end-trim edit that lengthens it past the load point: the binary sends the new length.
    let trimmed = rig.at(200, lengths(5000));
    assert_eq!(marks(&trimmed), vec![(id(1), Some(id(10)))]);
    let shortened = rig.at(300, lengths(1000));
    assert_eq!(marks(&shortened), vec![(id(1), None)]);
    let go = rig.start(400, 1);
    assert!(
        voice_starts(&go).is_empty(),
        "the start plays nothing: {go:?}"
    );
    assert_ne!(rig.state(10), CueState::Running);
}

/// Playlist 1 (no loop) [Timeline 5 [sound 10, 5 s]] and `more` after it, loaded to 3 s: its
/// span is 10's length, so the mark names 5.
fn nested_sound_loaded_to_3_s(more: Vec<Cue>) -> Rig {
    let mut cues = vec![grp(
        1,
        playlist(false, false),
        vec![grp(5, TIMELINE, vec![sound(10)])],
    )];
    cues.extend(more);
    let mut rig = Rig::new(cues);
    rig.at(
        0,
        Input::CueLengths {
            lengths: vec![(id(10), Some(5000))],
        },
    );
    rig.at(
        10,
        Input::Load {
            cue: id(1),
            time: 3.0,
        },
    );
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(5)));
    rig
}

/// Checks that a start of 1 at `now` plays none of its children.
fn start_plays_no_child(rig: &mut Rig, now: SampleTime) {
    let go = rig.start(now, 1);
    for n in [5, 10] {
        assert!(
            changes(&go, n).iter().all(|(s, _)| !s.is_active()),
            "{n}: {go:?}"
        );
    }
}

#[test]
fn a_grandchilds_media_going_missing_clears_a_loaded_playlists_mark() {
    let mut rig = nested_sound_loaded_to_3_s(vec![]);
    let missing = rig.at(
        100,
        Input::MediaStatus {
            media: MediaRef::new("media/a.wav"),
            status: MediaStatus::Missing,
        },
    );
    assert_eq!(rig.state(10), CueState::Broken);
    assert_eq!(marks(&missing), vec![(id(1), None)], "nothing left to play");
    start_plays_no_child(&mut rig, 200);
}

#[test]
fn a_disarm_cue_on_a_grandchild_clears_a_loaded_playlists_mark() {
    let disarm = cue(
        2,
        CueKind::Disarm {
            target: Some(id(10)),
        },
    );
    let mut rig = nested_sound_loaded_to_3_s(vec![disarm]);
    let disarmed = rig.start(100, 2);
    assert_eq!(
        marks(&disarmed),
        vec![(id(1), None)],
        "nothing left to play"
    );
    // The binary writes the change into the model, as `SetArmed` asks.
    rig.find_mut(10).armed = false;
    assert!(marks(&rig.tick(150)).is_empty());
    start_plays_no_child(&mut rig, 200);
}

#[test]
fn a_shuffled_playlist_marks_the_child_its_pass_plays_next_and_none_before_it_is_drawn() {
    let kids = (10..15).map(|n| wait(n, 1.0)).collect();
    let mut rig = Rig::seeded(vec![grp(1, playlist(false, true), kids)], 7);
    assert_eq!(
        rig.engine.next_in_playlist(id(1)),
        None,
        "the order is drawn when it starts"
    );
    rig.go(0);
    for t in 1..5 {
        let marked = rig.engine.next_in_playlist(id(1));
        assert!(marked.is_some());
        let started: Vec<CueId> = starts(&rig.tick(t * 1000))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(
            started,
            vec![marked.unwrap()],
            "the marked child is the one that plays next"
        );
    }
    assert_eq!(
        rig.engine.next_in_playlist(id(1)),
        None,
        "the pass's last child plays"
    );
}

#[test]
fn a_stopping_playlist_marks_nothing_until_it_is_idle_again() {
    let mut rig = Rig::new(vec![grp(
        1,
        playlist(false, false),
        vec![cue(10, audio()), cue(11, audio())],
    )]);
    rig.go(0);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let fading = rig.at(
        100,
        Input::Stop {
            cue: id(1),
            fade_out: Some(FadeSpec {
                duration: 1.0,
                curve: FadeCurve::Linear,
            }),
        },
    );
    assert_eq!(
        marks(&fading),
        vec![(id(1), None)],
        "a stopping playlist starts no child"
    );
    assert_eq!(marks(&rig.stop(200, 1)), vec![(id(1), Some(id(10)))]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn edits_move_the_mark_and_a_group_that_leaves_playlist_mode_or_the_show_reports_none() {
    let mut rig = three_waits(false);
    // A reorder of the children while idle: the new first child.
    children_mut(&mut rig.ws.cue_lists[0].cues[0]).swap(0, 2);
    assert_eq!(marks(&rig.tick(10)), vec![(id(1), Some(id(12)))]);
    if let CueKind::Group { mode, .. } = &mut rig.ws.cue_lists[0].cues[0].kind {
        *mode = TIMELINE;
    }
    assert_eq!(marks(&rig.tick(20)), vec![(id(1), None)]);
    let mut rig = three_waits(false);
    rig.ws.cue_lists[0].cues.clear();
    assert_eq!(
        marks(&rig.tick(10)),
        vec![(id(1), None)],
        "a deleted group reports none, once"
    );
    assert!(marks(&rig.tick(20)).is_empty());
}

// ----- random -----

/// The child a random group started in `actions` (the group itself excluded).
fn picked(actions: &[Action], group: u128) -> Vec<CueId> {
    starts(actions)
        .into_iter()
        .map(|(c, _)| c)
        .filter(|c| *c != id(group))
        .collect()
}

/// `count` starts of random group 1 (instant children), one second apart.
fn pick_run(rig: &mut Rig, count: u64) -> Vec<CueId> {
    (0..count)
        .map(|i| {
            let start = rig.start(i * 1000, 1);
            let children = picked(&start, 1);
            assert_eq!(children.len(), 1, "{start:?}");
            // (Broken while a child is: QLab check G6.)
            assert!(matches!(rig.state(1), CueState::Idle | CueState::Broken));
            children[0]
        })
        .collect()
}

#[test]
fn random_group_plays_every_child_once_before_any_repeats() {
    // QLab 5: round-robin, each child once per cycle; no immediate repeat across cycles.
    let pick_sequence = |seed: u64| {
        let r = grp(1, RANDOM, vec![memo(10), memo(11), memo(12)]);
        let mut rig = Rig::seeded(vec![r], seed);
        pick_run(&mut rig, 42)
    };
    let picks = pick_sequence(5);
    for cycle in picks.chunks(3) {
        let mut sorted = cycle.to_vec();
        sorted.sort();
        assert_eq!(sorted, vec![id(10), id(11), id(12)], "{picks:?}");
    }
    assert!(picks.windows(2).all(|w| w[0] != w[1]), "{picks:?}");
    assert_eq!(pick_sequence(5), picks);
    assert_ne!(pick_sequence(6), picks);
}

#[test]
fn random_group_memory_lasts_as_long_as_the_engine() {
    // Not saved: a new engine (a workspace opened again) starts a fresh cycle, and the same
    // seed gives the same picks.
    let ws = vec![grp(1, RANDOM, vec![memo(10), memo(11), memo(12), memo(13)])];
    let mut first = Rig::seeded(ws.clone(), 9);
    let opening = pick_run(&mut first, 2);
    let mut again = Rig::seeded(ws, 9);
    assert_eq!(pick_run(&mut again, 2), opening);
    // Reset does not clear the cycle either: the next two finish it.
    first.at(5000, Input::Reset { cue: id(1) });
    let rest: Vec<CueId> = (0..2)
        .map(|i| picked(&first.start(6000 + i * 1000, 1), 1)[0])
        .collect();
    let mut cycle: Vec<CueId> = opening.iter().chain(&rest).copied().collect();
    cycle.sort();
    assert_eq!(cycle, vec![id(10), id(11), id(12), id(13)]);
}

#[test]
fn random_group_picks_only_armed_children_without_problems() {
    let mut disarmed = memo(11);
    disarmed.armed = false;
    let broken = cue(12, CueKind::Start { target: None });
    let r = grp(1, RANDOM, vec![memo(10), disarmed, broken, memo(13)]);
    for seed in 0..20 {
        let mut rig = Rig::seeded(vec![r.clone()], seed);
        let picks = pick_run(&mut rig, 8);
        assert!(
            picks.iter().all(|p| *p == id(10) || *p == id(13)),
            "{picks:?}"
        );
        assert!(picks.windows(2).all(|w| w[0] != w[1]), "{picks:?}");
    }
}

#[test]
fn random_group_with_no_playable_child_still_picks_one() {
    let mut a = memo(10);
    a.armed = false;
    let mut b = memo(11);
    b.armed = false;
    let mut rig = Rig::new(vec![grp(1, RANDOM, vec![a, b])]);
    let picks = pick_run(&mut rig, 4);
    assert!(picks.windows(2).all(|w| w[0] != w[1]), "{picks:?}");
}

#[test]
fn random_group_skips_a_child_that_is_already_playing() {
    // QLab 5 picks a child that is not already playing.
    let r = timed(
        grp(1, RANDOM, vec![wait(10, 10.0), memo(11), memo(12)]),
        1.0,
        0.0,
        DNC,
    );
    for seed in 0..20 {
        let mut rig = Rig::seeded(vec![r.clone()], seed);
        rig.start(0, 1);
        rig.start(0, 10);
        let pick = picked(&rig.tick(1000), 1);
        assert_eq!(pick.len(), 1);
        assert_ne!(pick[0], id(10), "seed {seed}");
    }
}

#[test]
fn random_group_cycle_follows_children_added_and_removed_mid_cycle() {
    // Candidates are the children as the group stands, not yet picked this cycle: an added
    // child joins the current cycle, a removed one drops out of it.
    for seed in 0..20 {
        let mut rig = Rig::seeded(
            vec![grp(1, RANDOM, vec![memo(10), memo(11), memo(12)])],
            seed,
        );
        let first = pick_run(&mut rig, 1)[0];
        children_mut(&mut rig.cues_mut()[0]).retain(|c| c.id != first);
        children_mut(&mut rig.cues_mut()[0]).push(memo(13));
        let rest: Vec<CueId> = (1..4)
            .map(|i| picked(&rig.start(i * 1000, 1), 1)[0])
            .collect();
        let mut cycle = rest.clone();
        cycle.sort();
        let mut want: Vec<CueId> = [10, 11, 12, 13]
            .iter()
            .map(|n| id(*n))
            .filter(|c| *c != first)
            .collect();
        want.sort();
        assert_eq!(cycle, want, "seed {seed}: {first:?} then {rest:?}");
    }
}

#[test]
fn random_group_with_one_child_always_starts_it() {
    let mut rig = Rig::new(vec![grp(1, RANDOM, vec![memo(10)])]);
    for i in 0..3 {
        assert!(starts(&rig.start(i, 1)).contains(&(id(10), i)));
    }
}

#[test]
fn random_group_chosen_child_continue_mode_applies() {
    // QLab check G1: the chosen child's auto-follow starts the child after it, every
    // time it is chosen; the group completes when both are done.
    let r = timed(
        grp(
            1,
            RANDOM,
            vec![timed(memo(10), 0.0, 0.0, AF), wait(11, 1.0)],
        ),
        0.0,
        0.0,
        AF,
    );
    for seed in 0..8 {
        let mut rig = Rig::seeded(vec![r.clone(), memo(2)], seed);
        for t in [0, 5000] {
            let start = rig.start(t, 1);
            let children = picked(&start, 1);
            if children.first() == Some(&id(10)) {
                assert_eq!(children, vec![id(10), id(11)]);
            } else {
                assert_eq!(children, vec![id(11)]);
            }
            let end = rig.tick(t + 1000);
            assert_eq!(changes(&end, 1), vec![(CueState::Idle, t + 1000)]);
            assert_eq!(running_at(&end, 2), Some(t + 1000));
        }
    }
}

// ----- nesting -----

#[test]
fn timeline_inside_a_playlist_inside_a_timeline() {
    let inner = timed(
        grp(
            20,
            TIMELINE,
            vec![wait(200, 1.0), timed(wait(201, 1.0), 0.5, 0.0, DNC)],
        ),
        0.0,
        0.0,
        DNC,
    );
    let pl = grp(2, playlist(false, false), vec![inner, wait(21, 1.0)]);
    let top = timed(grp(1, TIMELINE, vec![pl, wait(3, 0.5)]), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![top, memo(9)]);
    let go = rig.go(0);
    assert_eq!(
        starts(&go),
        vec![
            (id(1), 0),
            (id(2), 0),
            (id(3), 0),
            (id(20), 0),
            (id(200), 0),
            (id(201), 0)
        ]
    );
    let tick = rig.tick(1500);
    // 201 ran from 500 to 1500, so the inner timeline completes then and the playlist moves on.
    assert_eq!(changes(&tick, 20), vec![(CueState::Idle, 1500)]);
    assert_eq!(starts(&tick), vec![(id(21), 1500)]);
    let tick = rig.tick(2500);
    assert_eq!(changes(&tick, 2), vec![(CueState::Idle, 2500)]);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 2500)]);
    assert_eq!(running_at(&tick, 9), Some(2500));
}

#[test]
fn deepest_nesting_starts_on_one_sample() {
    let mut c = memo(1000);
    for depth in (1..MAX_GROUP_DEPTH as u128).rev() {
        c = grp(depth, TIMELINE, vec![c]);
    }
    let mut rig = Rig::new(vec![c, memo(5000)]);
    rig.cues_mut()[0].continue_mode = AF;
    let go = rig.go(0);
    assert_eq!(starts(&go).len(), MAX_GROUP_DEPTH + 1);
    assert_eq!(running_at(&go, 1000), Some(0));
    assert_eq!(running_at(&go, 5000), Some(0));
    for n in 1..MAX_GROUP_DEPTH as u128 {
        assert_eq!(rig.state(n), CueState::Idle);
    }
}

#[test]
fn looping_playlist_of_instant_children_is_cut() {
    let p = grp(1, playlist(true, false), vec![memo(10), memo(11)]);
    let mut rig = Rig::new(vec![p, memo(2)]);
    let go = rig.go(0);
    assert!(starts(&go).len() < CHAIN_WORK);
    assert!(
        warnings(&go)
            .iter()
            .any(|w| matches!(w, EngineWarning::ChainLimit { .. }))
    );
    assert_eq!(rig.state(1), CueState::Idle);
    assert!(!rig.engine.is_due(0));
    assert!(starts(&rig.tick(1)).is_empty());
}

#[test]
fn looping_playlist_of_zero_length_sounds_is_cut_across_feedback_calls_at_one_sample() {
    // Regression: each lap needs the mixer's end report, and a voice that
    // ends on its start sample (loaded past its file's end) is reported on that same sample. The
    // binary hands such reports over one call each, all at one `now`; if each call
    // counted for itself the playlist went round forever there and the control thread never got past it.
    let p = grp(1, playlist(true, false), vec![sound(10)]);
    let mut rig = Rig::new(vec![p, memo(2)]);
    let go = rig.go(0);
    assert_eq!(voice_starts(&go).len(), 1);
    let mut laps = 0;
    let mut cut = false;
    while rig.state(10) == CueState::Running {
        laps += 1;
        assert!(
            laps < CHAIN_WORK / 50,
            "still looping after {laps} end reports at one sample"
        );
        let ended = rig.ended(0, 10, 0);
        cut |= warnings(&ended)
            .iter()
            .any(|w| matches!(w, EngineWarning::ChainLimit { .. }));
    }
    assert!(cut, "cut with a ChainLimit warning");
    assert_eq!(rig.state(1), CueState::Idle, "the group completed");
    assert!(rig.engine.next_deadline().is_none());
    // The next sample starts afresh.
    let again = rig.start(1, 1);
    assert_eq!(voice_starts(&again), vec![(id(10), 1, 0)]);
}

#[test]
fn a_cut_looping_playlist_still_starts_the_cue_after_its_group() {
    // Regression: the group's own continue (the cue after the group) was dropped with the
    // zero-length loop.
    let mut p = grp(1, playlist(true, false), vec![memo(10), memo(11)]);
    p.continue_mode = AF;
    let sound_after = memo(2);
    let mut rig = Rig::new(vec![p, sound_after]);
    let go = rig.go(0);
    assert_eq!(
        running_at(&go, 2),
        Some(0),
        "the cue after the group started"
    );
    assert_eq!(
        warnings(&go)
            .iter()
            .filter(|w| matches!(w, EngineWarning::ChainLimit { cue, .. } if *cue == id(2)))
            .count(),
        0
    );
}

#[test]
fn a_cycle_through_a_group_is_cut() {
    // The group's auto-follow reaches a duplicate of its own id: a cycle of 4 starts per round.
    let g = timed(
        grp(1, TIMELINE, vec![memo(10), memo(11), memo(12)]),
        0.0,
        0.0,
        AF,
    );
    let dup = memo(1);
    let mut rig = Rig::new(vec![g, dup]);
    let go = rig.go(0);
    assert!(starts(&go).len() < CHAIN_WORK);
    assert!(
        warnings(&go)
            .iter()
            .any(|w| matches!(w, EngineWarning::ChainLimit { .. }))
    );
    assert!(!rig.engine.is_due(0));
}

// ----- operations on a group (CUE-05) -----

fn staged_rig() -> Rig {
    // At 500: 10 playing, 11 pre-waiting, 12 a Wait running, 13 inside a nested group playing.
    let g = timed(
        grp(
            1,
            TIMELINE,
            vec![
                sound(10),
                timed(wait(11, 1.0), 1.0, 0.0, DNC),
                wait(12, 2.0),
                grp(13, TIMELINE, vec![sound(130)]),
            ],
        ),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    rig.tick(500);
    rig
}

#[test]
fn stop_on_a_group_stops_every_active_descendant() {
    let mut rig = staged_rig();
    let stop = rig.stop(500, 1);
    let mut stopped = stopped_voices(&stop);
    stopped.sort();
    assert_eq!(stopped, vec![id(10), id(130)]);
    for n in [1, 10, 11, 12, 13, 130, 2] {
        assert_eq!(rig.state(n), CueState::Idle, "cue {n}");
    }
    assert!(rig.tick(5000).is_empty());
}

#[test]
fn stop_with_fade_on_a_group_is_stopping_until_its_children_have_faded() {
    let mut rig = staged_rig();
    let stop = rig.at(
        500,
        Input::Stop {
            cue: id(1),
            fade_out: Some(FadeSpec {
                duration: 1.0,
                curve: FadeCurve::Linear,
            }),
        },
    );
    assert_eq!(changes(&stop, 1), vec![(CueState::Stopping, 500)]);
    assert_eq!(changes(&stop, 13), vec![(CueState::Stopping, 500)]);
    assert_eq!(rig.state(10), CueState::Stopping);
    // Silent actions stop at once.
    assert_eq!(rig.state(11), CueState::Idle);
    assert_eq!(rig.state(12), CueState::Idle);
    let tick = rig.tick(1500);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 1500)]);
    assert_eq!(rig.state(13), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn pause_and_resume_on_a_group_keep_every_child_timing() {
    let mut rig = staged_rig();
    let pause = rig.at(500, Input::Pause { cue: id(1) });
    for n in [1, 10, 11, 12, 13, 130] {
        assert_eq!(rig.state(n), CueState::Paused, "cue {n}");
    }
    let paused_voices = pause
        .iter()
        .filter(|a| matches!(a, Action::PauseVoice { .. }))
        .count();
    assert_eq!(paused_voices, 2);
    assert!(rig.tick(3000).is_empty());

    let resume = rig.at(1500, Input::Resume { cue: id(1) });
    assert_eq!(changes(&resume, 11), vec![(CueState::PreWaiting, 1500)]);
    assert_eq!(rig.state(1), CueState::Running);
    // 11's pre-wait had 500 left, 12's action 1500.
    assert_eq!(running_at(&rig.tick(2000), 11), Some(2000));
    assert_eq!(changes(&rig.tick(3000), 12), vec![(CueState::Idle, 3000)]);
    rig.ended(3500, 10, 3500);
    let ended = rig.ended(3600, 130, 3600);
    assert_eq!(changes(&ended, 13), vec![(CueState::Idle, 3600)]);
    assert_eq!(changes(&ended, 1), vec![(CueState::Idle, 3600)]);
    assert_eq!(running_at(&ended, 2), Some(3600));
}

#[test]
fn start_on_a_paused_group_resumes_it_and_its_children() {
    let mut rig = staged_rig();
    rig.at(500, Input::Pause { cue: id(1) });
    let start = rig.start(700, 1);
    assert!(
        start
            .iter()
            .any(|a| matches!(a, Action::ResumeVoice { .. }))
    );
    assert_eq!(rig.state(10), CueState::Running);
    assert_eq!(rig.state(11), CueState::PreWaiting);
}

#[test]
fn second_trigger_on_a_running_group_is_ignored() {
    let mut rig = staged_rig();
    let start = rig.start(600, 1);
    assert_eq!(
        warnings(&start),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        }]
    );
    assert!(starts(&start).is_empty());
}

#[test]
fn reset_on_a_group_clears_broken_children() {
    let mut rig = staged_rig();
    rig.failed(600, 10);
    assert_eq!(rig.state(10), CueState::Broken);
    rig.at(700, Input::Reset { cue: id(1) });
    for n in [1, 10, 11, 12, 13, 130] {
        assert_eq!(rig.state(n), CueState::Idle, "cue {n}");
        assert_eq!(rig.engine.broken_reason(id(n)), None);
    }
}

#[test]
fn stopping_a_child_keeps_the_group_running_unless_it_was_the_last() {
    let g = |n| {
        timed(
            grp(n, TIMELINE, vec![wait(n * 10, 1.0), sound(n * 10 + 1)]),
            0.0,
            0.0,
            AF,
        )
    };
    // Not the last: the group completes with its other child and auto-follows.
    let mut rig = Rig::new(vec![g(1), memo(2)]);
    rig.go(0);
    rig.stop(100, 11);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(running_at(&rig.tick(1000), 2), Some(1000));

    // The last one: the group stops with it and does not follow.
    let mut rig = Rig::new(vec![g(1), memo(2)]);
    rig.go(0);
    rig.tick(1000);
    let stop = rig.stop(1500, 11);
    assert_eq!(changes(&stop, 1), vec![(CueState::Idle, 1500)]);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn load_on_a_group_loads_the_children_it_starts() {
    let g = timed(grp(1, TIMELINE, vec![sound(10), sound(11)]), 1.0, 0.0, DNC);
    let mut rig = Rig::new(vec![g]);
    let load = rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 1.5,
        },
    );
    let loads: Vec<_> = load
        .iter()
        .filter_map(|a| match a {
            Action::LoadVoice { cue, offset, .. } => Some((*cue, *offset)),
            _ => None,
        })
        .collect();
    assert_eq!(loads, vec![(id(10), 500), (id(11), 500)]);
    assert_eq!(rig.state(1), CueState::Loaded);
    let start = rig.start(100, 1);
    assert_eq!(
        voice_starts(&start),
        vec![(id(10), 100, 500), (id(11), 100, 500)]
    );
    // Stop unloads nothing twice and leaves everything idle.
    rig.stop(200, 1);
    assert_eq!(rig.state(10), CueState::Idle);
}

#[test]
fn feedback_naming_a_group_is_ignored() {
    let mut rig = staged_rig();
    let run = rig.engine.run_of(id(1)).unwrap();
    let fb = rig.at(
        600,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::VoiceRejected,
        },
    );
    assert!(fb.is_empty());
    assert!(rig.ended(700, 1, 700).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
}

// ----- a child breaking (rules inside groups) -----

#[test]
fn broken_child_keeps_its_auto_continue_and_the_group_does_not_auto_follow() {
    let g = timed(
        grp(1, GO_NEXT, vec![timed(sound(10), 0.0, 1.0, AC), memo(11)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    rig.failed(200, 10);
    assert_eq!(rig.state(10), CueState::Broken);
    assert_eq!(rig.state(1), CueState::Running);
    let tick = rig.tick(1000);
    assert_eq!(running_at(&tick, 11), Some(1000));
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 1000)]);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn broken_child_never_auto_follows_inside_a_group() {
    let g = timed(
        grp(1, GO_NEXT, vec![timed(sound(10), 0.0, 0.0, AF), memo(11)]),
        0.0,
        2.0,
        AC,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    let failed = rig.failed(200, 10);
    assert_eq!(rig.state(11), CueState::Idle);
    // The group's action is over; its own auto-continue is time-based and still fires.
    assert_eq!(changes(&failed, 1), vec![(CueState::PostWaiting, 200)]);
    assert_eq!(running_at(&rig.tick(2000), 2), Some(2000));
}

// ----- model edits while a group runs -----

#[test]
fn deleting_the_last_busy_child_stops_the_group() {
    let g = timed(
        grp(1, TIMELINE, vec![sound(10), wait(11, 2.0)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    children_mut(&mut rig.cues_mut()[0]).remove(1);
    let tick = rig.tick(500);
    assert_eq!(changes(&tick, 11), vec![(CueState::Idle, 500)]);
    assert_eq!(rig.state(1), CueState::Running);
    children_mut(&mut rig.cues_mut()[0]).clear();
    let tick = rig.tick(600);
    assert_eq!(stopped_voices(&tick), vec![id(10)]);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 600)]);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn deleting_a_running_group_stops_its_children() {
    let mut rig = staged_rig();
    rig.cues_mut().remove(0);
    let tick = rig.tick(600);
    let mut stopped = stopped_voices(&tick);
    stopped.sort();
    assert_eq!(stopped, vec![id(10), id(130)]);
    for n in [1, 10, 11, 12, 13, 130] {
        assert_eq!(rig.engine.state(id(n)), CueState::Idle);
    }
    assert_eq!(rig.engine.cue_states().count(), 0);
}

#[test]
fn child_added_to_a_running_timeline_is_not_started() {
    let mut rig = Rig::new(vec![grp(1, TIMELINE, vec![wait(10, 1.0)])]);
    rig.go(0);
    children_mut(&mut rig.cues_mut()[0]).push(wait(11, 5.0));
    assert!(starts(&rig.tick(500)).is_empty());
    assert_eq!(changes(&rig.tick(1000), 1), vec![(CueState::Idle, 1000)]);
    assert_eq!(rig.state(11), CueState::Idle);
}

// ----- robustness (regressions found by the property test) -----

#[test]
fn load_on_a_group_holding_its_own_id_terminates() {
    // Invalid workspace: a child shares its group's id.
    let g = grp(1, TIMELINE, vec![memo(1), sound(10)]);
    let mut rig = Rig::new(vec![g]);
    let load = rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
    );
    assert_eq!(rig.state(1), CueState::Loaded);
    assert_eq!(rig.state(10), CueState::Loaded);
    assert!(load.len() < 10);
    // Starting it does not keep itself running through its duplicate child.
    rig.start(10, 1);
    rig.ended(20, 10, 20);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_running_cue_whose_id_now_names_a_group_is_stopped() {
    // Duplicate ids: the sound runs, then is deleted, leaving a group with its id.
    let mut rig = Rig::new(vec![sound(6), grp(6, TIMELINE, vec![])]);
    rig.start(0, 6);
    assert_eq!(rig.state(6), CueState::Running);
    rig.cues_mut().remove(0);
    let tick = rig.tick(100);
    assert_eq!(stopped_voices(&tick), vec![id(6)]);
    assert_eq!(rig.state(6), CueState::Idle);
}

#[test]
fn go_on_a_duplicate_id_stays_on_playhead_positions() {
    // The playhead's id also occurs inside a group; the first occurrence (depth-first) is used.
    let inner = grp(1, GO_NEXT, vec![memo(2), memo(3)]);
    let mut rig = Rig::new(vec![inner, memo(2), memo(4)]);
    set_playhead(&mut rig, 2);
    rig.go(0);
    let p = rig.playhead();
    assert!(p.is_none_or(|p| CueEngine::playhead_positions(&rig.ws, list()).contains(&p)));
    assert_eq!(p, Some(id(3)));
}

#[test]
fn nesting_beyond_the_limit_does_not_panic() {
    // Validation refuses this; the engine must still cope (iterative walks).
    let mut c = sound(100_000);
    for depth in (1..200u128).rev() {
        c = grp(
            depth,
            if depth % 2 == 0 { TIMELINE } else { ENTER },
            vec![c],
        );
    }
    let mut rig = Rig::new(vec![c]);
    let go = rig.go(0);
    assert_eq!(voice_starts(&go), vec![(id(100_000), 0, 0)]);
    rig.at(10, Input::Pause { cue: id(1) });
    rig.at(20, Input::Resume { cue: id(1) });
    rig.stop(30, 1);
    assert_eq!(rig.engine.cue_states().count(), 0);
}

// ----- follow-up cases from review -----

fn fade(seconds: f64) -> Option<FadeSpec> {
    Some(FadeSpec {
        duration: seconds,
        curve: FadeCurve::Linear,
    })
}

#[test]
fn fade_stop_on_a_pre_waiting_group_cancels_its_action() {
    // The pre-wait stayed armed and started every child after the stop.
    let g = timed(grp(1, TIMELINE, vec![sound(10), sound(11)]), 1.0, 0.0, DNC);
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    rig.start(100, 10);
    let stop = rig.at(
        200,
        Input::Stop {
            cue: id(1),
            fade_out: fade(0.5),
        },
    );
    // The group stops at once; the child it already had fades out as usual.
    assert_eq!(changes(&stop, 1), vec![(CueState::Idle, 200)]);
    assert_eq!(rig.state(10), CueState::Stopping);
    assert_eq!(changes(&rig.tick(700), 10), vec![(CueState::Idle, 700)]);
    let tick = rig.tick(1000);
    assert!(voice_starts(&tick).is_empty(), "{tick:?}");
    assert_eq!(rig.engine.cue_states().count(), 0);
    assert_eq!(rig.engine.next_deadline(), None);
}

#[test]
fn fade_stop_on_a_pre_waiting_cue_cancels_its_action() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, AF), memo(2)]);
    rig.go(0);
    let stop = rig.at(
        200,
        Input::Stop {
            cue: id(1),
            fade_out: fade(0.5),
        },
    );
    assert_eq!(changes(&stop, 1), vec![(CueState::Idle, 200)]);
    assert!(rig.tick(1000).is_empty());
}

fn paused_with_end_in_flight(loop_: bool, fail: bool) -> (Rig, Vec<Action>) {
    // A child's end (dated before the pause) arrives while the playlist is paused.
    let g = grp(
        1,
        playlist(loop_, false),
        vec![sound(10), sound(11), sound(12)],
    );
    let mut rig = Rig::new(vec![g]);
    rig.go(0);
    rig.at(1000, Input::Pause { cue: id(1) });
    let run = rig.engine.run_of(id(10)).unwrap();
    let input = if fail {
        Input::ActionFailed {
            cue: id(10),
            run,
            reason: BrokenReason::StreamFailed,
        }
    } else {
        Input::ActionEnded {
            cue: id(10),
            run,
            at: 990,
        }
    };
    let report = rig.at(1010, input);
    assert!(starts(&report).is_empty(), "nothing starts while paused");
    assert_eq!(rig.state(1), CueState::Paused);
    let resume = rig.at(2000, Input::Resume { cue: id(1) });
    (rig, resume)
}

#[test]
fn paused_looping_playlist_moves_on_at_resume_after_an_end_in_flight() {
    let (rig, resume) = paused_with_end_in_flight(true, false);
    assert_eq!(starts(&resume), vec![(id(11), 2000)]);
    assert_eq!(voice_starts(&resume), vec![(id(11), 2000, 0)]);
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn paused_playlist_halts_at_resume_after_a_failure_in_flight() {
    // QLab check Q2: a child that broke while playing halts the playlist; looping, it has no
    // end to time a follow by, and the broken child's end is not known: it ends on the resume.
    let (rig, resume) = paused_with_end_in_flight(true, true);
    assert_eq!(rig.state(10), CueState::Broken);
    assert!(starts(&resume).is_empty());
    assert_eq!(
        changes(&resume, 1),
        vec![(CueState::Running, 2000), (CueState::Idle, 2000)]
    );
    assert!(rig.engine.next_deadline().is_none());
}

#[test]
fn paused_non_looping_playlist_does_not_skip_its_remaining_children() {
    let (mut rig, resume) = paused_with_end_in_flight(false, false);
    assert_eq!(starts(&resume), vec![(id(11), 2000)]);
    rig.ended(3000, 11, 3000);
    assert_eq!(rig.state(12), CueState::Running);
    let end = rig.ended(4000, 12, 4000);
    assert_eq!(changes(&end, 1), vec![(CueState::Idle, 4000)]);
}

#[test]
fn go_on_a_disarmed_enter_group_skips_it_as_a_unit() {
    // The playhead went inside a group that started nothing.
    let mut g = grp(1, ENTER, vec![memo(10), memo(11)]);
    g.armed = false;
    let mut rig = Rig::new(vec![g, memo(2)]);
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(1), 0)]);
    assert_eq!(rig.playhead(), Some(id(2)));
}

#[test]
fn shuffled_loop_never_repeats_a_child_across_a_pass_boundary() {
    for seed in 0..200u64 {
        let kids = (10..12).map(|n| wait(n, 1.0)).collect();
        let mut rig = Rig::seeded(vec![grp(1, playlist(true, true), kids)], seed);
        let mut all = rig.go(0);
        for t in 1..8u64 {
            all.extend(rig.tick(t * 1000));
        }
        let order: Vec<_> = starts(&all)
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| *c != id(1))
            .collect();
        assert_eq!(order.len(), 8);
        assert!(
            order.windows(2).all(|w| w[0] != w[1]),
            "seed {seed}: {order:?}"
        );
    }
}

// ----- further follow-up cases from review -----

/// Group 1 [10, 11] auto-follows into memo 2; 10 has ended, 11 plays. Group 1 is paused at 2000
/// while 11's end (or failure) report is in flight; returns the actions of the resume at 3000.
fn last_child_report_in_flight(mode: GroupMode, fail: bool) -> (Rig, Vec<Action>) {
    let g = timed(grp(1, mode, vec![sound(10), sound(11)]), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    if rig.state(10) == CueState::Running {
        rig.ended(1000, 10, 1000);
    }
    if rig.state(11) != CueState::Running {
        rig.start(1000, 11);
    }
    assert_eq!(rig.state(11), CueState::Running);
    rig.at(2000, Input::Pause { cue: id(1) });
    let run = rig.engine.run_of(id(11)).unwrap();
    let report = if fail {
        Input::ActionFailed {
            cue: id(11),
            run,
            reason: BrokenReason::StreamFailed,
        }
    } else {
        Input::ActionEnded {
            cue: id(11),
            run,
            at: 1990,
        }
    };
    rig.at(2010, report);
    let resume = rig.at(3000, Input::Resume { cue: id(1) });
    (rig, resume)
}

#[test]
fn paused_playlist_whose_last_child_ended_completes_and_auto_follows_on_resume() {
    // The group was stopped instead, and cue 2 never fired.
    let (rig, resume) = last_child_report_in_flight(playlist(false, false), false);
    assert_eq!(changes(&resume, 1).last(), Some(&(CueState::Idle, 3000)));
    assert_eq!(running_at(&resume, 2), Some(3000));
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn unpaused_playlist_whose_last_child_ended_auto_follows() {
    // Control for the case above.
    let g = timed(
        grp(1, playlist(false, false), vec![sound(10), sound(11)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    rig.ended(1000, 10, 1000);
    let end = rig.ended(2010, 11, 1990);
    assert_eq!(running_at(&end, 2), Some(1990));
}

#[test]
fn paused_playlist_whose_last_child_failed_completes_without_auto_follow() {
    let (rig, resume) = last_child_report_in_flight(playlist(false, false), true);
    assert_eq!(changes(&resume, 1).last(), Some(&(CueState::Idle, 3000)));
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(11), CueState::Broken);
}

#[test]
fn paused_group_whose_last_child_failed_keeps_its_auto_continue() {
    let g = timed(
        grp(1, playlist(false, false), vec![sound(10)]),
        0.0,
        5.0,
        AC,
    );
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.go(0);
    rig.at(1000, Input::Pause { cue: id(1) });
    rig.failed(1010, 10);
    let resume = rig.at(2000, Input::Resume { cue: id(1) });
    // Action over at the resume; the post-wait (frozen 1000..2000) still fires at 6000.
    assert_eq!(
        changes(&resume, 1),
        vec![(CueState::Running, 2000), (CueState::PostWaiting, 2000)]
    );
    assert_eq!(running_at(&rig.tick(6000), 2), Some(6000));
}

#[test]
fn paused_random_group_whose_child_ended_completes_on_resume() {
    let r = timed(grp(1, RANDOM, vec![sound(10)]), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![r, memo(2)]);
    rig.go(0);
    rig.at(1000, Input::Pause { cue: id(1) });
    let run = rig.engine.run_of(id(10)).unwrap();
    rig.at(
        1010,
        Input::ActionEnded {
            cue: id(10),
            run,
            at: 990,
        },
    );
    let resume = rig.at(2000, Input::Resume { cue: id(1) });
    assert_eq!(running_at(&resume, 2), Some(2000));
}

#[test]
fn paused_nested_playlist_completing_on_resume_moves_the_outer_one_on() {
    let inner = grp(5, playlist(false, false), vec![sound(10)]);
    let outer = timed(
        grp(1, playlist(false, false), vec![inner, sound(20)]),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![outer, memo(2)]);
    rig.go(0);
    assert_eq!(rig.state(10), CueState::Running);
    rig.at(1000, Input::Pause { cue: id(1) });
    let run = rig.engine.run_of(id(10)).unwrap();
    rig.at(
        1010,
        Input::ActionEnded {
            cue: id(10),
            run,
            at: 990,
        },
    );
    let resume = rig.at(2000, Input::Resume { cue: id(1) });
    assert_eq!(changes(&resume, 5).last(), Some(&(CueState::Idle, 2000)));
    assert_eq!(starts(&resume), vec![(id(20), 2000)]);
    assert_eq!(rig.state(1), CueState::Running);
    let end = rig.ended(3000, 20, 3000);
    assert_eq!(running_at(&end, 2), Some(3000));
}

// ----- load past the end of a playlist or random group -----

fn followed(mut g: Cue) -> Cue {
    g.continue_mode = ContinueMode::AutoFollow;
    g
}

#[test]
fn load_past_the_span_of_a_playlist_ends_the_group_at_the_start() {
    // [2 s, 3 s] is a 5 s span; loaded to 100 s nothing is left to play: the auto-follow comes
    // on the GO, not after the second wait.
    let g = followed(grp(
        1,
        playlist(false, false),
        vec![wait(10, 2.0), wait(11, 3.0)],
    ));
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    let start = rig.start(1000, 1);
    assert_eq!(rig.state(1), CueState::Idle);
    assert!(!changes(&start, 2).is_empty());
    // No child was loaded at its end, where the next start of the group would find it over.
    assert_eq!(rig.state(10), CueState::Idle);
    assert_eq!(rig.state(11), CueState::Idle);
    let again = rig.start(2000, 1);
    assert_eq!(running_at(&again, 10), Some(2000));
    assert_eq!(rig.engine.next_deadline(), Some(4000));
}

#[test]
fn load_past_the_span_of_a_random_group_ends_the_group_at_the_start() {
    let g = followed(grp(
        1,
        GroupMode::StartRandom,
        vec![wait(10, 2.0), wait(11, 3.0)],
    ));
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    let start = rig.start(1000, 1);
    assert!(!changes(&start, 2).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.state(10), CueState::Idle);
    assert_eq!(rig.state(11), CueState::Idle);
}

#[test]
fn load_within_the_span_of_a_playlist_still_loads_the_child_it_reaches() {
    let g = followed(grp(
        1,
        playlist(false, false),
        vec![wait(10, 2.0), wait(11, 3.0)],
    ));
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 1.0,
        },
    );
    rig.start(1000, 1);
    // The first child was loaded 1 s in: 1 s of it is left.
    assert_eq!(rig.state(10), CueState::Running);
    assert_eq!(rig.engine.next_deadline(), Some(2000));
}

#[test]
fn load_inside_the_closing_edge_of_a_timecode_child_still_loads_it() {
    // 24 frames at 24 fps are one second to the end frame, and the LTC sounds half a bit
    // (about 0.5 ms) longer for the edge that closes its last frame. Loaded 0.3 ms past the
    // frames but inside that edge, the child still has sound left: the playlist is not spent.
    let mut tc = timecode(1);
    if let CueKind::Timecode {
        rate,
        start_frame,
        end_frame,
        ..
    } = &mut tc
    {
        *rate = TimecodeRate::Fps24;
        *start_frame = 0;
        *end_frame = Some(24);
    }
    let g = followed(grp(
        1,
        playlist(false, false),
        vec![cue(10, tc), cue(11, CueKind::Memo)],
    ));
    let mut rig = Rig::with_config(vec![g, memo(2)], EngineConfig::new(192_000, 0, 1).unwrap());
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 1.0003,
        },
    );
    rig.start(1000, 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(10), CueState::Running);
}

#[test]
fn load_past_a_looping_playlist_does_not_clamp() {
    let g = followed(grp(
        1,
        playlist(true, false),
        vec![wait(10, 2.0), wait(11, 3.0)],
    ));
    let mut rig = Rig::new(vec![g, memo(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    rig.start(1000, 1);
    assert_eq!(rig.state(1), CueState::Running);
}

/// MSC SEQUENCE+ and - inside groups: a timeline group's children do not chain (each is its own
/// sequence); the first sequence of a group steps up to the group; from past the end, up is the
/// last sequence's first cue; down past the last sequence is past the end.
#[test]
fn sequence_steps_inside_groups_and_from_past_the_end() {
    let mut a = memo(20);
    a.continue_mode = AC;
    let mut tail = memo(3);
    tail.continue_mode = AF;
    let rig_cues = vec![grp(1, TIMELINE, vec![a, memo(21)]), memo(2), tail, memo(4)];
    let mut rig = Rig::new(rig_cues);
    let set = |rig: &mut Rig, cue: Option<CueId>| {
        rig.at(0, Input::SetPlayhead { list: list(), cue });
    };
    let step = |rig: &Rig, down: bool| rig.engine.sequence_step(&rig.ws, list(), down);
    set(&mut rig, Some(id(21)));
    assert_eq!(step(&rig, false), Some(Some(id(20))));
    set(&mut rig, Some(id(20)));
    assert_eq!(step(&rig, false), Some(Some(id(1))));
    set(&mut rig, None);
    assert_eq!(step(&rig, false), Some(Some(id(3))));
    assert_eq!(step(&rig, true), None);
    set(&mut rig, Some(id(3)));
    assert_eq!(step(&rig, true), Some(None));
    set(&mut rig, Some(id(1)));
    assert_eq!(step(&rig, false), None);
}

fn a_playlist(n: u128, loop_: bool, children: Vec<Cue>) -> Cue {
    let mode = playlist(loop_, false);
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )
}

/// The operator loads a playlist to a time, starts its first child on its own and then leaves that
/// child nothing to play: the time is past the playlist's end now, so its start plays no child and it
/// marks none, before and after it.
#[test]
fn a_playlist_loaded_past_its_end_by_an_edit_of_a_playing_child_marks_none() {
    let kids = vec![sound(11), memo(12)];
    let mut rig = Rig::new(vec![a_playlist(1, false, kids)]);
    let lengths = vec![(id(11), Some(5000))];
    rig.at(0, Input::CueLengths { lengths });
    let load = Input::Load {
        cue: id(1),
        time: 0.02,
    };
    rig.at(0, load);
    rig.start(0, 11);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let cues = vec![(id(11), Some(SliceProblem::NothingPlays))];
    rig.at(10, Input::SliceProblems { cues });
    assert_eq!(rig.state(11), CueState::Running);
    assert_eq!(rig.engine.next_in_playlist(id(1)), None);
    let started = starts(&rig.start(20, 1));
    assert_eq!(started, [(id(1), 20)], "no child");
    assert_eq!(rig.state(1), CueState::Running, "while its child sounds");
    assert_eq!(rig.engine.next_in_playlist(id(1)), None);
}

/// A playlist whose first child is a playlist playing on its own, with "play next" or "play previous"
/// as its second trigger: a start of the outer one moves the inner one on, or ends it if it has no
/// child to go on to, and then the next child plays. The mark names the one that plays.
#[test]
fn a_playlists_mark_foresees_that_play_next_ends_a_playlist_inside_it() {
    use SecondTrigger::{PlayNext, PlayPrevious};
    // The trigger, the inner one's children, whether it loops, whether it has moved on to its second
    // child, and the child marked and then played.
    for (option, count, loop_, moved, plays) in [
        (PlayNext, 1, false, false, 12),
        (PlayNext, 2, false, false, 10),
        (PlayNext, 2, false, true, 12),
        (PlayNext, 1, true, false, 10),
        (PlayPrevious, 1, false, false, 12),
        (PlayPrevious, 2, false, true, 10),
        (PlayPrevious, 1, true, false, 10),
    ] {
        let kids = (0..count).map(|n| sound(20 + n)).collect();
        let mut inner = a_playlist(10, loop_, kids);
        inner.second_trigger = option;
        let mut rig = Rig::new(vec![a_playlist(
            1,
            false,
            vec![inner, sound(12), sound(13)],
        )]);
        rig.start(0, 10);
        if moved {
            rig.ended(10, 20, 10);
            assert_eq!(rig.state(21), CueState::Running);
        }
        let what = format!("{option:?} {count} {loop_} {moved}");
        let marked = rig.engine.next_in_playlist(id(1));
        assert_eq!(marked, Some(id(plays)), "{what}");
        rig.start(100, 1);
        assert_eq!(rig.state(plays), CueState::Running, "{what}");
        let after = if plays == 10 { 12 } else { 13 };
        let marked = rig.engine.next_in_playlist(id(1));
        assert_eq!(marked, Some(id(after)), "{what}: after it");
    }
}

/// A child with no media, started on its own, only keeps its timing, and a start of the playlist takes
/// that run as the child playing. Once a stop has ended the run the start passes over the child, which
/// shows as broken before and after.
#[test]
fn the_mark_moves_on_when_a_stop_ends_the_run_of_a_child_with_static_problems() {
    for stop in [
        Input::PANIC,
        Input::HardStopAll,
        Input::Reset { cue: id(10) },
    ] {
        let mut broken = timed(sound(10), 1.0, 0.0, DNC);
        if let CueKind::Audio { media, .. } = &mut broken.kind {
            *media = None;
        }
        let children = vec![broken, wait(11, 1.0)];
        let mut rig = Rig::new(vec![grp(1, playlist(false, false), children)]);
        rig.start(0, 10);
        assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(10)));
        let stopped = rig.at(20, stop.clone());
        assert!(changes(&stopped, 10).is_empty(), "{stop:?}");
        assert_eq!(marks(&stopped), vec![(id(1), Some(id(11)))], "{stop:?}");
        // The start plays that one, once the broken child's pre-wait is over.
        rig.start(30, 1);
        assert_eq!(running_at(&rig.tick(1030), 11), Some(1030), "{stop:?}");
    }
}

// ----- a continue inside a Timeline group -----

fn vain() -> Vec<CueProblem> {
    vec![CueProblem::ContinueInTimeline]
}

#[test]
fn a_continue_in_a_timeline_group_marks_the_cue_and_the_group_and_the_group_still_plays() {
    // 10 and 11 continue, 12 does not, the last child follows; 2 is no child of the group.
    let g = grp(
        1,
        TIMELINE,
        vec![
            timed(sound(10), 0.0, 0.0, AC),
            timed(wait(11, 1.0), 0.0, 0.0, AF),
            wait(12, 1.0),
            timed(memo(13), 0.0, 0.0, AF),
        ],
    );
    let mut rig = Rig::checked(vec![
        timed(g, 0.0, 0.0, AF),
        timed(wait(2, 1.0), 0.0, 0.0, AC),
    ]);
    for marked in [10, 11, 13] {
        assert_eq!(rig.problems(marked), vain(), "{marked}");
        assert_eq!(rig.state(marked), CueState::Broken, "{marked}");
    }
    for clean in [1, 2, 12] {
        assert!(rig.problems(clean).is_empty(), "{clean}");
    }
    assert_eq!(rig.state(1), CueState::Broken);
    assert!(rig.engine.has_broken_descendant(id(1)));
    let broken: Vec<CueId> = rig.engine.broken_cues().iter().map(|(c, _)| *c).collect();
    assert_eq!(broken, [id(10), id(11), id(13)]);

    // GO plays every child at once, sound too; nothing is refused, and nothing is started twice.
    let go = rig.go(0);
    assert_eq!(voice_starts(&go), vec![(id(10), 0, 0)]);
    assert_eq!(running_at(&go, 11), Some(0));
    assert_eq!(running_at(&go, 12), Some(0));
    assert_eq!(starts(&go).len(), 5);
    assert!(warnings(&go).is_empty());
    assert_eq!(rig.state(10), CueState::Running);
    let tick = rig.tick(1000);
    assert!(starts(&tick).is_empty(), "11's follow starts nothing");
    assert_eq!(changes(&tick, 11), vec![(CueState::Broken, 1000)]);
    // The group goes on to its own follow when its last child ends, and shows its mark again.
    let end = rig.ended(1500, 10, 1500);
    assert_eq!(changes(&end, 1), vec![(CueState::Broken, 1500)]);
    assert_eq!(running_at(&end, 2), Some(1500));
}

#[test]
fn a_continue_counts_only_right_inside_a_timeline_group() {
    // In a Timeline group: a group that continues (20) is marked, not what continues inside it
    // (21), whose Start First group follows it. In a playlist a continue marks nothing.
    let inner = grp(
        20,
        GO_NEXT,
        vec![timed(memo(21), 0.0, 0.0, AC), timed(memo(22), 0.0, 0.0, AF)],
    );
    let deep = grp(30, TIMELINE, vec![timed(memo(31), 0.0, 0.0, AC)]);
    let outer = grp(1, TIMELINE, vec![timed(inner, 0.0, 0.0, AC), deep]);
    let songs = grp(
        2,
        playlist(false, false),
        vec![timed(memo(40), 0.0, 0.0, AF), memo(41)],
    );
    let rig = Rig::checked(vec![outer, songs]);
    for marked in [20, 31] {
        assert_eq!(rig.problems(marked), vain(), "{marked}");
    }
    for clean in [1, 2, 21, 22, 30, 40, 41] {
        assert!(rig.problems(clean).is_empty(), "{clean}");
    }
    let groups = rig.engine.groups_with_problems();
    assert_eq!(groups, [id(1), id(30)]);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn a_disarmed_cue_that_continues_in_a_timeline_group_is_marked_and_an_only_child_too() {
    let mut off = timed(sound(10), 0.0, 0.0, AC);
    off.armed = false;
    let mut gone = timed(sound(11), 0.0, 0.0, AF);
    gone.armed = false;
    gone.skip_if_disarmed = true;
    let only = grp(2, TIMELINE, vec![timed(memo(20), 0.0, 0.0, AF)]);
    let mut rig = Rig::checked(vec![grp(1, TIMELINE, vec![off, gone, memo(12)]), only]);
    for marked in [10, 11, 20] {
        assert_eq!(rig.problems(marked), vain(), "{marked}");
    }
    let go = rig.go(0);
    assert!(voice_starts(&go).is_empty(), "disarmed as ever");
    assert_eq!(running_at(&go, 12), Some(0));
    assert!(warnings(&go).is_empty());
}

#[test]
fn a_marked_cue_loads_starts_alone_and_is_refused_only_for_what_stops_it() {
    let child = timed(sound(10), 0.0, 0.0, AC);
    let mut rig = Rig::checked(vec![grp(1, TIMELINE, vec![child, memo(11)])]);
    // Loaded, it stays loaded and starts from there.
    rig.at(
        10,
        Input::Load {
            cue: id(10),
            time: 0.0,
        },
    );
    assert_eq!(rig.state(10), CueState::Loaded);
    let on = rig.start(20, 10);
    assert_eq!(voice_starts(&on), vec![(id(10), 20, 0)]);
    assert!(warnings(&on).is_empty());
    rig.ended(100, 10, 100);
    assert_eq!(rig.state(10), CueState::Broken);

    // Its file gone it does not play, and says that first.
    let file = MediaRef::new("media/a.wav");
    if let CueKind::Audio { media, .. } = &mut rig.find_mut(10).kind {
        *media = Some(file.clone());
    }
    let told = |status| Input::MediaStatus {
        media: file.clone(),
        status,
    };
    rig.at(200, told(MediaStatus::Missing));
    let missing = CueProblem::MediaMissing {
        media: file.clone(),
    };
    assert_eq!(
        rig.problems(10),
        vec![missing, CueProblem::ContinueInTimeline]
    );
    let refused = rig.go(300);
    assert!(voice_starts(&refused).is_empty());
    assert!(
        warnings(&refused)
            .iter()
            .any(|w| matches!(w, EngineWarning::CueBroken { cue } if *cue == id(10)))
    );
    // Found again, the mark that is left keeps nothing from playing.
    rig.at(400, told(MediaStatus::Available));
    assert_eq!(rig.problems(10), vain());
    let again = rig.start(5000, 10);
    assert_eq!(voice_starts(&again), vec![(id(10), 5000, 0)]);
}

fn told(actions: &[Action], n: u128) -> Vec<Vec<CueProblem>> {
    (actions.iter())
        .filter_map(|a| match a {
            Action::ProblemsChanged { cue, problems } if *cue == id(n) => Some(problems.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_marked_cue_started_broken_says_so_until_that_run_ends_and_then_shows_its_mark() {
    let child = timed(sound(10), 1.0, 0.0, AC);
    let mut rig = Rig::checked(vec![grp(1, TIMELINE, vec![child, wait(11, 5.0)])]);
    let file = MediaRef::new("media/a.wav");
    if let CueKind::Audio { media, .. } = &mut rig.find_mut(10).kind {
        *media = Some(file.clone());
    }
    let status = |status| Input::MediaStatus {
        media: file.clone(),
        status,
    };
    rig.at(10, status(MediaStatus::Missing));
    rig.go(100);
    // The file is found in the pre-wait: that run stays silent.
    let found = rig.at(200, status(MediaStatus::Available));
    let started = || vec![CueProblem::StartedBroken];
    assert_eq!(rig.problems(10), started());
    assert_eq!(told(&found, 10), [started()]);
    assert_eq!(rig.engine.broken_cues(), [(id(10), &started()[..])]);
    let end = rig.tick(1100);
    assert!(voice_starts(&end).is_empty());
    assert_eq!(told(&end, 10), [vain()]);
    assert_eq!(rig.problems(10), vain());
    assert_eq!(rig.engine.broken_cues().len(), 1);
    // It plays from now on; and with its continue gone nothing of the mark is left.
    let again = rig.start(1200, 10);
    assert_eq!(running_at(&again, 10), None, "its pre-wait first");
    assert_eq!(voice_starts(&rig.tick(2200)), vec![(id(10), 2200, 0)]);
    rig.ended(2500, 10, 2500);
    rig.find_mut(10).continue_mode = ContinueMode::DoNotContinue;
    rig.tick(2600);
    assert_eq!(rig.state(10), CueState::Idle);
    assert!(!rig.engine.has_broken_descendant(id(1)));
}

#[test]
fn a_failure_of_a_marked_cue_at_rest_is_told_and_so_is_its_reset() {
    let child = timed(sound(10), 0.0, 0.0, AF);
    let mut rig = Rig::checked(vec![grp(1, TIMELINE, vec![child, wait(11, 5.0)])]);
    rig.go(0);
    let run = rig.run(10);
    // It ends on its known length, its voice not reported over.
    rig.at(
        10,
        Input::ActionLength {
            cue: id(10),
            run,
            frames: 500,
        },
    );
    rig.tick(500);
    assert_eq!(rig.state(10), CueState::Broken);
    assert!(!rig.engine.cannot_play(id(10)));
    // Its file failed as its time ran out: the reason comes with the state, which is the same.
    let failed = rig.at(
        600,
        Input::ActionFailed {
            cue: id(10),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(changes(&failed, 10), vec![(CueState::Broken, 600)]);
    assert!(rig.engine.cannot_play(id(10)));
    let reset = rig.at(700, Input::Reset { cue: id(10) });
    assert_eq!(changes(&reset, 10), vec![(CueState::Broken, 700)]);
    assert!(!rig.engine.cannot_play(id(10)));
    assert!(changes(&rig.at(800, Input::ResetAll), 10).is_empty());
}

// ----- a group loaded to a time starts the child the time reaches -----

fn load_to(rig: &mut Rig, now: SampleTime, time: f64) -> Vec<Action> {
    rig.at(now, Input::Load { cue: id(1), time })
}

/// The voices loaded, with how far into their action.
fn voice_loads(actions: &[Action]) -> Vec<(CueId, SampleTime)> {
    let load = |a: &Action| match a {
        Action::LoadVoice { cue, offset, .. } => Some((*cue, *offset)),
        _ => None,
    };
    actions.iter().filter_map(load).collect()
}

/// Group 1 of `kids`, each sound in it and in its groups 10 s long.
fn ten_second_sounds(mode: GroupMode, kids: Vec<Cue>) -> Rig {
    let mut rig = Rig::new(vec![grp(1, mode, kids), memo(2)]);
    let sounds = [10, 11, 12, 20, 21];
    let lengths = sounds.map(|n| (id(n), Some(10_000))).to_vec();
    rig.at(0, Input::CueLengths { lengths });
    rig
}

/// Sounds 10, 11 (after 2 s of pre-wait) and 12: they start at 0, 10 and 22 s and end at 32 s.
fn three_sounds() -> Vec<Cue> {
    vec![sound(10), timed(sound(11), 2.0, 0.0, DNC), sound(12)]
}

#[test]
fn a_playlist_loaded_to_a_time_starts_the_child_the_time_reaches() {
    let changed = |change: fn(&mut Cue)| {
        let mut kids = three_sounds();
        change(&mut kids[1]);
        kids
    };
    let disarmed = || changed(|c| c.armed = false);
    let broken = || {
        changed(|c| {
            if let CueKind::Audio { media, .. } = &mut c.kind {
                *media = None;
            }
        })
    };
    let skipped = || {
        changed(|c| {
            c.armed = false;
            c.skip_if_disarmed = true;
        })
    };
    let nested = || {
        let inner = grp(5, playlist(false, false), vec![sound(20), sound(21)]);
        vec![sound(10), inner, sound(12)]
    };
    let timeline = || {
        let inner = grp(
            5,
            TIMELINE,
            vec![sound(20), timed(sound(21), 4.0, 0.0, DNC)],
        );
        vec![sound(10), inner]
    };
    // What it holds, whether it loops, the time, and the child that sounds first with its start
    // (samples after the GO) and how far into its sound.
    type Case = (
        &'static str,
        Vec<Cue>,
        bool,
        f64,
        Vec<(u128, SampleTime, SampleTime)>,
    );
    let cases: Vec<Case> = vec![
        (
            "in the first",
            three_sounds(),
            false,
            4.0,
            vec![(10, 0, 4000)],
        ),
        (
            "at a join",
            three_sounds(),
            false,
            10.0,
            vec![(11, 2000, 0)],
        ),
        (
            "in a pre-wait",
            three_sounds(),
            false,
            11.0,
            vec![(11, 1000, 0)],
        ),
        (
            "in a later one",
            three_sounds(),
            false,
            15.0,
            vec![(11, 0, 3000)],
        ),
        (
            "at the last join",
            three_sounds(),
            false,
            22.0,
            vec![(12, 0, 0)],
        ),
        ("at the end", three_sounds(), false, 32.0, vec![]),
        ("past the end", three_sounds(), false, 99.0, vec![]),
        ("looping", three_sounds(), true, 15.0, vec![(11, 0, 3000)]),
        (
            "the second pass",
            three_sounds(),
            true,
            47.0,
            vec![(11, 0, 3000)],
        ),
        (
            "the third pass",
            three_sounds(),
            true,
            64.0,
            vec![(10, 0, 0)],
        ),
        (
            "a disarmed one passed",
            disarmed(),
            false,
            13.0,
            vec![(12, 0, 3000)],
        ),
        (
            "in a disarmed one's wait",
            disarmed(),
            false,
            11.0,
            vec![(12, 0, 1000)],
        ),
        (
            "a broken one passed",
            broken(),
            false,
            13.0,
            vec![(12, 0, 1000)],
        ),
        (
            "in a broken one's wait",
            broken(),
            false,
            11.0,
            vec![(12, 1000, 0)],
        ),
        ("a skipped one", skipped(), false, 13.0, vec![(12, 0, 3000)]),
        (
            "a playlist inside",
            nested(),
            false,
            23.0,
            vec![(21, 0, 3000)],
        ),
        (
            "after a playlist inside",
            nested(),
            false,
            33.0,
            vec![(12, 0, 3000)],
        ),
        (
            "a timeline inside",
            timeline(),
            false,
            12.0,
            vec![(20, 0, 2000), (21, 2000, 0)],
        ),
    ];
    for (what, kids, loop_, time, want) in cases {
        let mut rig = ten_second_sounds(playlist(loop_, false), kids);
        let load = load_to(&mut rig, 10, time);
        // What will sound first is made ready by the load, where it will start.
        let ready: Vec<_> = want.iter().map(|(n, _, from)| (id(*n), *from)).collect();
        if !what.ends_with("wait") || what == "in a pre-wait" {
            assert_eq!(voice_loads(&load), ready, "{what}: loaded");
        }
        let marked = rig.engine.next_in_playlist(id(1));
        let mut sounded = voice_starts(&rig.start(1000, 1));
        assert_eq!(rig.state(1).is_active(), !want.is_empty(), "{what}");
        while sounded.len() < want.len() {
            let next = rig.engine.next_deadline().unwrap();
            assert!(next <= 5000, "{what}: {sounded:?}");
            sounded.extend(voice_starts(&rig.tick(next)));
        }
        let want: Vec<_> = (want.iter())
            .map(|(n, at, from)| (id(*n), 1000 + at, *from))
            .collect();
        assert_eq!(sounded, want, "{what}");
        assert_eq!(marked.is_some(), !want.is_empty(), "{what}: marked");
        if what == "in a later one" {
            assert_eq!(marked, Some(id(11)));
            // It goes on from there as ever, and nothing before it plays.
            let on = rig.ended(8000, 11, 8000);
            assert_eq!(voice_starts(&on), vec![(id(12), 8000, 0)]);
            assert_eq!(rig.state(10), CueState::Idle);
        }
        if what == "the second pass" {
            rig.ended(8000, 11, 8000);
            let round = rig.ended(18_000, 12, 18_000);
            assert_eq!(voice_starts(&round), vec![(id(10), 18_000, 0)]);
        }
    }
}

/// A child with no known end takes all the time after it: it loops for ever, or is not probed yet.
#[test]
fn a_playlist_loaded_into_an_endless_child_starts_that_one() {
    let mut rig = ten_second_sounds(playlist(false, false), three_sounds());
    let lengths = vec![(id(11), None)];
    rig.at(5, Input::CueLengths { lengths });
    let load = load_to(&mut rig, 10, 100.0);
    assert_eq!(voice_loads(&load), vec![(id(11), 88_000)]);
    let go = rig.start(1000, 1);
    assert_eq!(voice_starts(&go), vec![(id(11), 1000, 88_000)]);
}

/// Loaded again, a playlist lets go of the child it stood in: it neither plays nor keeps its place.
#[test]
fn a_playlist_loaded_again_leaves_no_child_at_the_old_time() {
    let mut rig = ten_second_sounds(playlist(true, false), three_sounds());
    load_to(&mut rig, 10, 5.0);
    assert_eq!(rig.state(10), CueState::Loaded);
    let again = load_to(&mut rig, 20, 15.0);
    assert_eq!(voice_loads(&again), vec![(id(11), 3000)]);
    assert_eq!(rig.state(10), CueState::Idle);
    let end = load_to(&mut rig, 30, 0.0);
    assert_eq!(voice_loads(&end), vec![(id(10), 0)]);
    assert_eq!(rig.state(11), CueState::Idle);
    let go = rig.start(1000, 1);
    assert_eq!(voice_starts(&go), vec![(id(10), 1000, 0)]);
    let on = [rig.ended(11_000, 10, 11_000), rig.tick(13_000)].concat();
    assert_eq!(voice_starts(&on), vec![(id(11), 13_000, 0)], "from its top");
    // While it is paused a load is refused, as for any cue that runs.
    rig.pause(14_000, 1);
    let paused = load_to(&mut rig, 15_000, 5.0);
    let refused = EngineWarning::LoadIgnored { cue: id(1) };
    assert_eq!(warnings(&paused), vec![refused]);
    rig.resume(16_000, 1);
    assert_eq!(rig.state(11), CueState::Running);
}

/// The order of a shuffled playlist is drawn at the load, so the child it stands in is ready.
#[test]
fn a_shuffled_playlist_loaded_to_a_time_plays_on_in_the_order_it_drew() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..20 {
        let kids = vec![sound(10), sound(11), sound(12)];
        let mut rig = Rig::seeded(vec![grp(1, playlist(false, true), kids)], seed);
        let lengths = [10, 11, 12].map(|n| (id(n), Some(10_000))).to_vec();
        rig.at(0, Input::CueLengths { lengths });
        let load = voice_loads(&load_to(&mut rig, 10, 13.0));
        let [(first, 3000)] = load[..] else {
            panic!("{load:?}");
        };
        assert_eq!(rig.engine.next_in_playlist(id(1)), Some(first));
        let go = voice_starts(&rig.start(1000, 1));
        assert_eq!(go, vec![(first, 1000, 3000)]);
        let first = first.0.as_u128();
        let next = voice_starts(&rig.ended(8000, first, 8000));
        let [(last, 8000, 0)] = next[..] else {
            panic!("one more: {next:?}");
        };
        assert_ne!(last, id(first));
        rig.ended(18_000, last.0.as_u128(), 18_000);
        assert_eq!(rig.state(1), CueState::Idle, "the third was passed");
        seen.insert(first);
    }
    assert_eq!(seen.len(), 3, "any of them can be the second");
}

/// A random group picks at the load, and its child starts at the loaded time. A load alone does
/// not count as a turn.
#[test]
fn a_random_group_loaded_to_a_time_starts_its_child_there() {
    let kids = vec![sound(10), sound(11), sound(12)];
    let mut rig = ten_second_sounds(RANDOM, kids);
    let mut played = std::collections::BTreeSet::new();
    for turn in 0..3 {
        let now = turn * 1000;
        load_to(&mut rig, now + 10, 7.0);
        let load = voice_loads(&load_to(&mut rig, now + 20, 4.0));
        let [(child, 4000)] = load[..] else {
            panic!("{load:?}");
        };
        let loaded = [10, 11, 12].map(|n| rig.state(n) == CueState::Loaded);
        assert_eq!(loaded.iter().filter(|l| **l).count(), 1);
        let go = voice_starts(&rig.start(now + 100, 1));
        assert_eq!(go, vec![(child, now + 100, 4000)]);
        played.insert(child);
        rig.stop(now + 200, 1);
    }
    assert_eq!(played.len(), 3, "each once before any again");
    // Its child's own continue carries the rest of the time on.
    let kids = vec![timed(sound(10), 0.0, 0.0, AF), sound(11)];
    let mut rig = ten_second_sounds(RANDOM, kids);
    rig.find_mut(11).armed = false;
    load_to(&mut rig, 0, 4.0);
    rig.find_mut(11).armed = true;
    let load = voice_loads(&load_to(&mut rig, 10, 13.0));
    if load.contains(&(id(10), 13_000)) {
        assert!(load.contains(&(id(11), 3000)), "{load:?}");
        rig.start(100, 1);
        assert_eq!(rig.state(10), CueState::Running, "until its end is told");
    }
}

/// A length that arrives, or an edit, after the load moves the point the playlist stands at: the
/// child it reaches now is made ready at once.
#[test]
fn a_length_told_after_the_load_makes_the_child_it_now_reaches_ready() {
    let mut rig = Rig::new(vec![grp(1, playlist(false, false), three_sounds())]);
    let load = load_to(&mut rig, 10, 15.0);
    assert_eq!(voice_loads(&load), vec![(id(10), 15_000)], "no length yet");
    let lengths = vec![(id(10), Some(10_000)), (id(11), Some(10_000))];
    let told = rig.at(20, Input::CueLengths { lengths });
    assert_eq!(voice_loads(&told), vec![(id(11), 3000)]);
    assert_eq!(rig.state(10), CueState::Idle);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    // A child taken out of the way by an edit: the GO starts what the time reaches now.
    children_mut(&mut rig.ws.cue_lists[0].cues[0]).remove(0);
    let go = rig.start(1000, 1);
    assert_eq!(voice_starts(&go), vec![(id(12), 1000, 3000)]);
    assert_eq!(rig.state(11), CueState::Idle);
    // One already playing on its own when the GO comes plays on where it is.
    rig.stop(1500, 1);
    load_to(&mut rig, 1600, 13.0);
    rig.start(1700, 12);
    let go = rig.start(1800, 1);
    assert!(voice_starts(&go).is_empty(), "{go:?}");
    let other = |w: &EngineWarning| matches!(w, EngineWarning::LoadIgnored { .. });
    assert!(!warnings(&go).iter().any(other), "{go:?}");
    assert_eq!(rig.state(12), CueState::Running);
}

/// The Load cue goes the same way as the Load to Time tool, a negative time counting back.
#[test]
fn a_load_cue_loads_a_playlist_to_the_child_its_time_reaches() {
    for (time, want) in [(15.0, (11, 3000)), (-4.0, (12, 6000))] {
        let mut rig = ten_second_sounds(playlist(false, false), three_sounds());
        let target = Some(id(1));
        let load_to_time = time;
        rig.find_mut(2).kind = CueKind::Load {
            target,
            load_to_time,
        };
        let load = rig.start(10, 2);
        let (child, from) = want;
        assert_eq!(voice_loads(&load), vec![(id(child), from)]);
        let go = rig.start(1000, 1);
        assert_eq!(voice_starts(&go), vec![(id(child), 1000, from)]);
    }
}

/// The chain inside a start-first group is carried on by a load of the group alone, as of a tile of
/// a cart, and past a broken first child.
#[test]
fn a_start_first_group_in_a_cart_carries_the_time_through_its_chain() {
    let kids = vec![timed(wait(10, 2.0), 0.0, 0.0, AF), wait(11, 3.0)];
    let mut ws = workspace(vec![grp(1, ENTER, kids)]);
    let mut loads = ws.cue_lists[0].clone();
    ws.cue_lists[0].cart = Some(Default::default());
    loads.id = list_id(901);
    loads.cues = vec![cue(
        2,
        CueKind::Load {
            target: Some(ws.cue_lists[0].id.as_target()),
            load_to_time: 3.0,
        },
    )];
    ws.cue_lists.push(loads);
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    rig.start(10, 2);
    rig.start(1000, 1);
    assert_eq!(rig.state(11), CueState::Running);
    rig.tick(3000);
    assert_eq!(rig.state(11), CueState::Idle, "2 s of it were left");

    let mut broken = timed(sound(10), 0.0, 0.0, AF);
    if let CueKind::Audio { media, .. } = &mut broken.kind {
        *media = None;
    }
    let mut rig = ten_second_sounds(ENTER, vec![broken, sound(11)]);
    let load = load_to(&mut rig, 10, 4.0);
    assert_eq!(voice_loads(&load), vec![(id(11), 4000)]);
    let go = rig.start(1000, 1);
    assert_eq!(voice_starts(&go), vec![(id(11), 1000, 4000)]);
}

// ----- a load leaves what plays alone -----

/// What an input did to voices that sound, whether in the show or in an audition.
fn voices_touched(actions: &[Action]) -> Vec<Action> {
    let touched = |a: &&Action| {
        let a = match a {
            Action::Audition { action, .. } => action.as_ref(),
            a => a,
        };
        matches!(
            a,
            Action::StopVoice { .. }
                | Action::PauseVoice { .. }
                | Action::ResumeVoice { .. }
                | Action::SeekVoice { .. }
        )
    };
    actions.iter().filter(touched).cloned().collect()
}

/// A cue inside a loaded group that has been started on its own is not the load's: loading again, a
/// length that arrives and a GO that finds another child let go only of what is loaded.
#[test]
fn a_load_that_leaves_a_group_leaves_the_cue_playing_in_it() {
    const HOWS: [&str; 6] = [
        "plays",
        "paused",
        "waits",
        "post-waits",
        "fades",
        "auditioned",
    ];
    const WAYS: [&str; 4] = [
        "load on",
        "load to the top",
        "lengths",
        "go after disarming",
    ];
    for (how, way) in HOWS.iter().flat_map(|h| WAYS.map(|w| (*h, w))) {
        let mut inside = sound(21);
        let mut mode = ENTER;
        match how {
            "waits" => inside.pre_wait = 9.0,
            "post-waits" => inside = timed(memo(21), 0.0, 9.0, AC),
            _ => mode = playlist(false, false),
        }
        let inner = grp(5, mode, vec![wait(20, 10.0), inside]);
        let mut rig = ten_second_sounds(playlist(false, false), vec![inner, sound(12)]);
        load_to(&mut rig, 10, 5.0);
        assert_eq!(rig.state(20), CueState::Loaded);
        if how == "auditioned" {
            rig.at(100, Input::AuditionStart { cue: id(21) });
        } else {
            rig.start(100, 21);
        }
        match how {
            "paused" => drop(rig.pause(110, 21)),
            "fades" => {
                let fade_out = Some(FadeSpec {
                    duration: 5.0,
                    curve: FadeCurve::Linear,
                });
                rig.at(
                    110,
                    Input::Stop {
                        cue: id(21),
                        fade_out,
                    },
                );
            }
            _ => {}
        }
        let shown = |rig: &Rig| (rig.state(21), rig.engine.audition_state(id(21)));
        let was = shown(&rig);
        assert!(was.0.is_active() || was.1.is_active(), "{how}");
        let done = match way {
            "load on" => load_to(&mut rig, 200, 25.0),
            "load to the top" => load_to(&mut rig, 200, 0.0),
            "lengths" => {
                rig.find_mut(20).kind = CueKind::Wait { duration: 1.0 };
                let lengths = vec![(id(21), Some(1000))];
                rig.at(200, Input::CueLengths { lengths })
            }
            _ => {
                rig.find_mut(5).armed = false;
                rig.start(200, 1)
            }
        };
        assert_eq!(voices_touched(&done), vec![], "{how}, {way}");
        assert_eq!(warnings(&done), vec![], "{how}, {way}");
        assert_eq!(shown(&rig), was, "{how}, {way}");
        if way != "load to the top" {
            assert!(!rig.state(20).is_active(), "{how}, {way}");
        }
        if way == "go after disarming" {
            assert_eq!(voice_starts(&done), vec![(id(12), 200, 5000)], "{how}");
        }
    }
}

/// A GO that comes to a child already playing keeps it as the child playing, loaded there or not.
#[test]
fn a_playlist_loaded_to_a_child_that_plays_goes_on_after_it_as_from_the_top() {
    let kids = || vec![sound(21), sound(12)];
    for loaded in [false, true] {
        let mut rig = ten_second_sounds(playlist(false, false), kids());
        if loaded {
            load_to(&mut rig, 10, 5.0);
            rig.start(100, 21);
            // Not asked for by anyone, so it says nothing of the child it finds playing.
            let lengths = vec![(id(21), Some(9000))];
            let told = rig.at(150, Input::CueLengths { lengths });
            assert_eq!(warnings(&told), vec![]);
        } else {
            rig.start(100, 21);
        }
        let go = rig.start(200, 1);
        assert_eq!(voice_starts(&go), vec![], "loaded: {loaded}");
        assert_eq!(voices_touched(&go), vec![], "loaded: {loaded}");
        assert_eq!(rig.state(1), CueState::Running);
        let on = rig.ended(9000, 21, 9000);
        assert_eq!(voice_starts(&on), vec![(id(12), 9000, 0)]);
    }
}

/// A start-first group lasts as long as the chain it plays, so a time past that is in the child
/// after it. A looping playlist whose pass takes no time ends at once, and holds no time either.
#[test]
fn a_playlist_loaded_past_a_start_first_group_starts_what_comes_after_it() {
    let follows = |n, mode| timed(sound(n), 0.0, 0.0, mode);
    let devamp = cue(
        22,
        CueKind::Devamp {
            target: Some(id(12)),
            start_next_cue: true,
            stop_target_when_slice_ends: false,
            devamp_mode: Default::default(),
        },
    );
    // What the inner group holds, and how long it plays: `None` for ever, or not known.
    let cases = [
        ("one sound", ENTER, vec![sound(20)], Some(10.0)),
        (
            "ends after the first",
            GO_NEXT,
            vec![sound(20), sound(21)],
            Some(10.0),
        ),
        (
            "a follow",
            GO_NEXT,
            vec![follows(20, AF), sound(21)],
            Some(20.0),
        ),
        (
            "a continue",
            ENTER,
            vec![timed(sound(20), 1.0, 2.0, AC), sound(21)],
            Some(13.0),
        ),
        (
            "a post-wait with nothing after it",
            ENTER,
            vec![timed(sound(20), 1.0, 14.0, AC)],
            Some(15.0),
        ),
        ("a devamp", ENTER, vec![devamp, sound(20)], None),
        (
            "no known length",
            ENTER,
            vec![follows(30, AF), sound(20)],
            None,
        ),
        ("a loop", playlist(true, false), vec![sound(20)], None),
        (
            "a loop of nothing",
            playlist(true, false),
            vec![memo(20)],
            Some(0.0),
        ),
    ];
    for (what, mode, kids, span) in cases {
        let inner = grp(5, mode, kids);
        let mut rig = ten_second_sounds(playlist(false, false), vec![inner, sound(12)]);
        load_to(&mut rig, 10, span.unwrap_or(100.0) + 5.0);
        let go = rig.start(1000, 1);
        let plays_on = voice_starts(&go) == vec![(id(12), 1000, 5000)];
        assert_eq!(plays_on, span.is_some(), "{what}: {go:?}");
    }
    // One whose first child is broken at run time ends at once.
    let inner = grp(5, ENTER, vec![follows(20, AF), sound(21)]);
    let mut rig = ten_second_sounds(playlist(false, false), vec![inner, sound(12)]);
    rig.start(10, 20);
    rig.failed(20, 20);
    load_to(&mut rig, 30, 5.0);
    let go = rig.start(1000, 1);
    assert_eq!(voice_starts(&go), vec![(id(12), 1000, 5000)]);
}

// ----- random shows loaded to a time -----

struct Draw(u64);

impl Draw {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    /// Up to four cues from the id `next` on, with groups `depth` deep; the length of each sound
    /// goes into `lengths`.
    fn cues(&mut self, next: &mut u128, lengths: &mut Lengths, depth: u32) -> Vec<Cue> {
        (0..=self.below(4))
            .map(|_| {
                let n = *next;
                *next += 1;
                let mut c = match self.below(10) {
                    0 | 1 if depth > 0 => {
                        let mode = match self.below(6) {
                            0 => TIMELINE,
                            1 | 2 => playlist(false, false),
                            3 => ENTER,
                            4 => GO_NEXT,
                            _ => playlist(true, false),
                        };
                        let mut kids = self.cues(next, lengths, depth - 1);
                        // One disarmed further on in a chain is not loaded: its pre-wait is
                        // waited out whole, so there is none here.
                        let first = matches!(mode, ENTER | GO_NEXT);
                        for c in kids.iter_mut().filter(|c| first && !c.armed) {
                            c.pre_wait = 0.0;
                        }
                        grp(n, mode, kids)
                    }
                    2 | 3 => wait(n, [0.0, 1.0, 2.0, 3.0][self.below(4) as usize]),
                    4 => memo(n),
                    _ => {
                        lengths.insert(n, 500 * (1 + self.below(8)));
                        sound(n)
                    }
                };
                c.pre_wait = [0.0, 0.0, 1.0, 1.5][self.below(4) as usize];
                c.post_wait = [0.0, 0.0, 0.0, 2.5][self.below(4) as usize];
                c.armed = self.below(8) > 0;
                c.skip_if_disarmed = self.below(2) == 0;
                c.continue_mode = [DNC, DNC, AF, AC][self.below(4) as usize];
                c
            })
            .collect()
    }

    /// Group 1 of cues drawn, with the length of each sound told.
    fn show(&mut self) -> (Rig, Lengths, u128) {
        let (mut next, mut lengths) = (10, Lengths::new());
        let kids = self.cues(&mut next, &mut lengths, 2);
        let mode = [playlist(false, false), playlist(true, false), TIMELINE];
        let mut rig = Rig::new(vec![grp(1, mode[self.below(3) as usize], kids)]);
        tell(&mut rig, 0, &lengths);
        (rig, lengths, next)
    }
}

type Lengths = std::collections::BTreeMap<u128, u64>;

fn tell(rig: &mut Rig, now: SampleTime, lengths: &Lengths) -> Vec<Action> {
    let lengths = (lengths.iter()).map(|(n, l)| (id(*n), Some(*l))).collect();
    rig.at(now, Input::CueLengths { lengths })
}

/// Starts group 1 on `at` and plays it on: each sound heard between `from` and `until`, with the
/// sample its start would have been on and the one it ends on.
fn heard(
    rig: &mut Rig,
    lengths: &Lengths,
    at: SampleTime,
    from: SampleTime,
    until: SampleTime,
) -> Vec<(i128, u128, SampleTime)> {
    let mut ends = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut actions = rig.start(at, 1);
    for _ in 0..3000 {
        for (cue, at, offset) in voice_starts(&actions) {
            let n = cue.0.as_u128();
            let end = at + lengths[&n].saturating_sub(offset);
            ends.insert((end, n));
            // One started past its end is not heard.
            if end > from.max(at) && at < until {
                out.push((i128::from(at) - i128::from(offset), n, end));
            }
        }
        let due = rig.engine.next_deadline().unwrap_or(SampleTime::MAX);
        let ended = ends.first().copied();
        let now = due.min(ended.map_or(SampleTime::MAX, |(end, _)| end));
        if now >= until {
            break;
        }
        actions = match ended {
            Some((end, n)) if end == now => {
                ends.pop_first();
                rig.ended(now, n, now)
            }
            _ => rig.tick(now),
        };
    }
    out.sort_unstable();
    out
}

/// Loaded to a time and started, a group sounds as it does when it has played up to that time.
#[test]
fn a_random_group_of_cues_loaded_to_a_time_plays_what_a_whole_run_plays_from_there() {
    for seed in 1..=600_u64 {
        let mut draw = Draw(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let (mut whole, lengths, _) = draw.show();
        let time = draw.below(40) * 500 + 250;
        let mut loaded = Rig::new(whole.ws.cue_lists[0].cues.clone());
        tell(&mut loaded, 0, &lengths);
        let go = 1000 + time;
        let want = heard(&mut whole, &lengths, 1000, go, go + 8000);
        load_to(&mut loaded, 10, time as f64 / 1000.0);
        let have = heard(&mut loaded, &lengths, go, go, go + 8000);
        assert_eq!(have, want, "seed {seed}, {time}: {:?}", loaded.ws.cue_lists);
    }
}

/// With cues inside it started on their own, no load, no length that arrives and no GO on the
/// group touches one that plays, waits or is paused.
#[test]
fn a_random_group_of_cues_is_loaded_round_those_that_play() {
    let mut met = 0;
    for seed in 1..=600_u64 {
        let mut draw = Draw(seed.wrapping_mul(0xa24b_aed4_963e_e407));
        let (mut rig, mut lengths, next) = draw.show();
        load_to(&mut rig, 10, draw.below(40) as f64 / 2.0);
        for now in [20, 30, 40] {
            let n = 10 + u128::from(draw.below((next - 10) as u64));
            rig.start(now, n);
            if draw.below(3) == 0 {
                rig.pause(now + 1, n);
            }
        }
        for now in (100..).step_by(10).take(6) {
            let active = |rig: &Rig| -> Vec<(u128, CueState)> {
                let of = (10..next).map(|n| (n, rig.state(n)));
                of.filter(|(_, s)| s.is_active()).collect()
            };
            let before = active(&rig);
            let done = if draw.below(2) == 0 {
                load_to(&mut rig, now, draw.below(40) as f64 / 2.0)
            } else {
                for length in lengths.values_mut() {
                    *length = 500 * (1 + draw.below(8));
                }
                let told = tell(&mut rig, now, &lengths);
                assert_eq!(warnings(&told), vec![], "seed {seed}");
                told
            };
            assert_eq!(voices_touched(&done), vec![], "seed {seed}");
            assert_eq!(active(&rig), before, "seed {seed}");
            met += before.len();
        }
        let go = rig.start(200, 1);
        let resumed = |a: &Action| matches!(a, Action::ResumeVoice { .. });
        let touched = voices_touched(&go);
        assert!(touched.iter().all(resumed), "seed {seed}: {touched:?}");
    }
    assert!(met > 3000, "{met}");
}

/// Cue 1: a playlist that crossfades over `x` seconds.
fn blended(x: f64, loop_: bool, children: Vec<Cue>) -> Cue {
    let mut p = grp(1, playlist(loop_, false), children);
    *crossfade_mut(&mut p) = PlaylistCrossfade {
        on: true,
        duration: x,
        ..Default::default()
    };
    p.second_trigger = SecondTrigger::PlayNext;
    p
}

fn crossfade_mut(c: &mut Cue) -> &mut PlaylistCrossfade {
    match &mut c.kind {
        CueKind::Group { crossfade, .. } => crossfade,
        _ => panic!("not a group"),
    }
}

/// Every move of a crossfade: the cue, its side, where to, from when and over how many samples.
fn crosses(actions: &[Action]) -> Vec<(CueId, CrossSide, CrossTo, SampleTime, SampleTime)> {
    let cross = |a: &Action| match a {
        Action::CrossVoice {
            cue,
            side,
            to,
            at,
            frames,
            ..
        } => Some((*cue, *side, *to, *at, *frames)),
        _ => None,
    };
    actions.iter().filter_map(cross).collect()
}

/// A rig of cue 1 and a wait that follows it, whose sounds are `lengths` long.
fn blending(mut playlist: Cue, lengths: &[(u128, u64)]) -> Rig {
    playlist.continue_mode = AF;
    let mut rig = Rig::new(vec![playlist, wait(2, 1.0)]);
    let lengths = lengths.iter().map(|(n, l)| (id(*n), Some(*l))).collect();
    rig.at(0, Input::CueLengths { lengths });
    rig
}

/// What the binary answers a start with.
fn lasts(rig: &mut Rig, now: SampleTime, n: u128, frames: u64) -> Vec<Action> {
    let run = rig.run(n);
    rig.at(
        now,
        Input::ActionLength {
            cue: id(n),
            run,
            frames,
        },
    )
}

use CrossSide::{Fall, Rise};
use CrossTo::{Full, Here, Silence};

/// Started on its own in a playlist that does not run, a child rises, and the list goes on from it.
#[test]
fn a_child_of_an_idle_playlist_started_by_itself_crossfades_into_the_next() {
    let p = blended(1.0, false, vec![sound(10), sound(11)]);
    let mut rig = blending(p, &[(10, 5000), (11, 5000)]);
    let started = rig.start(0, 10);
    assert_eq!(
        crosses(&started),
        [(id(10), Rise, Silence, 0, 0), (id(10), Rise, Full, 0, 1000)]
    );
    lasts(&mut rig, 0, 10, 5000);
    let join = rig.tick(4000);
    assert_eq!(voice_starts(&join), [(id(11), 4000, 0)]);
    assert!(rig.engine.is_crossfading_out(id(10)));
    assert!(!rig.engine.is_crossfading_out(id(11)));
}

/// The length of a playlist is the sum less the overlaps, with its waits, its groups and one inside it
/// that crossfades too; a follow-on, a load and what a Load cue counts back from all use it.
#[test]
fn a_crossfading_playlist_is_as_long_as_it_plays() {
    let mut inner = blended(0.5, false, vec![sound(20), sound(21)]);
    inner.id = id(12);
    let children = vec![sound(10), wait(11, 2.0), inner, sound(13)];
    let lengths = [(10, 5000), (13, 5000), (20, 2000), (21, 2000)];
    // 10 to 5000; 11 4000..6000; 12 6000..9500 (its own two overlap by 500); 13 8500..13500.
    let mut rig = blending(blended(1.0, false, children), &lengths);
    let mut said = rig.start(0, 1);
    let mut at = 0;
    while at < 13_500 {
        for (n, length) in lengths {
            if voice_starts(&said).iter().any(|(cue, ..)| *cue == id(n)) {
                lasts(&mut rig, at, n, length);
            }
        }
        at = rig.engine.next_deadline().unwrap();
        said = rig.tick(at);
    }
    assert_eq!(running_at(&said, 2), Some(13_500));
    // Loaded to its last sample it still plays, to its end it does not.
    for (time, plays) in [(13.499, true), (13.5, false)] {
        rig.at(20_000, Input::HardStopAll);
        rig.at(20_000, Input::Load { cue: id(1), time });
        let started = rig.start(20_000, 1);
        assert_eq!(!voice_starts(&started).is_empty(), plays, "{time}");
        assert_eq!(running_at(&started, 2).is_some(), !plays, "{time}");
    }
}

/// The last child falls though nothing comes: moved back, it is heard again; its end learnt anew is
/// the one it falls for.
#[test]
fn a_fall_that_is_no_longer_due_is_taken_back() {
    let mut rig = blending(blended(1.0, false, vec![sound(10)]), &[(10, 5000)]);
    rig.start(0, 1);
    lasts(&mut rig, 0, 10, 5000);
    let falls = rig.tick(4000);
    assert_eq!(crosses(&falls), [(id(10), Fall, Silence, 4000, 1000)]);
    let position = 1.0;
    rig.at(
        4500,
        Input::Seek {
            cue: id(10),
            position,
        },
    );
    let told = lasts(&mut rig, 4500, 10, 4000);
    let back = [told, rig.tick(4500)].concat();
    assert_eq!(crosses(&back), [(id(10), Fall, Full, 4500, 0)]);
    assert!(
        back.iter()
            .any(|a| matches!(a, Action::CrossfadeChanged { out: false, .. }))
    );
    let again = rig.tick(7500);
    assert_eq!(crosses(&again), [(id(10), Fall, Silence, 7500, 1000)]);
    assert_eq!(running_at(&rig.tick(8500), 2), Some(8500));
}

/// Edits of the time while a child plays: the join moves with it, one that would be past is now, over
/// what is left; switched off, the child plays to its end at full level.
#[test]
fn an_edited_crossfade_acts_from_the_next_join() {
    let start = || {
        let p = blended(1.0, false, vec![sound(10), sound(11)]);
        let mut rig = blending(p, &[(10, 5000), (11, 9000)]);
        rig.start(0, 1);
        lasts(&mut rig, 0, 10, 5000);
        rig.tick(2000);
        rig
    };
    for (x, join) in [(2.0, 3000), (4.0, 2000)] {
        let mut rig = start();
        crossfade_mut(rig.find_mut(1)).duration = x;
        let mut did = rig.tick(2000);
        if join > 2000 {
            assert_eq!(crosses(&did), []);
            did = rig.tick(join);
        }
        assert!(crosses(&did).contains(&(id(10), Fall, Silence, join, 5000 - join)));
        assert_eq!(voice_starts(&did), [(id(11), join, 0)]);
        assert_eq!(changes(&rig.tick(5000), 10), [(CueState::Idle, 5000)]);
    }
    let mut rig = start();
    crossfade_mut(rig.find_mut(1)).on = false;
    assert_eq!(crosses(&rig.tick(4500)), []);
    let end = rig.tick(5000);
    assert_eq!(
        (crosses(&end), voice_starts(&end)),
        (vec![], vec![(id(11), 5000, 0)])
    );
}

/// "Next" hammered: no more than eight fall at once, the one that has for longest is cut.
#[test]
fn a_hammered_next_leaves_a_bounded_number_falling() {
    let children: Vec<Cue> = (10..30).map(sound).collect();
    let mut rig = blending(blended(1.0, false, children), &[]);
    rig.start(0, 1);
    for k in 1..15_u64 {
        let out = rig.start(k, 1);
        let falling = (10..30)
            .filter(|n| rig.engine.is_crossfading_out(id(*n)))
            .count();
        assert_eq!(falling as u64, k.min(8), "{k}");
        let cut: Vec<CueId> = stopped_voices(&out);
        assert_eq!(
            cut,
            if k > 8 {
                vec![id(10 + u128::from(k) - 9)]
            } else {
                vec![]
            }
        );
        let turned = out
            .iter()
            .filter(|a| matches!(a, Action::CrossVoice { to: Here, .. }));
        assert_eq!(turned.count(), 1);
    }
}

/// Without a crossfade, or with one that takes no time, a playlist does what it always did.
#[test]
fn a_playlist_whose_crossfade_takes_no_time_plays_as_one_without() {
    let run = |on: bool, duration: f64| {
        let mut p = blended(duration, true, vec![sound(10), wait(11, 0.5), memo(12)]);
        crossfade_mut(&mut p).on = on;
        let mut rig = blending(p, &[(10, 1000)]);
        let mut said = rig.start(0, 1);
        said.extend(lasts(&mut rig, 0, 10, 1000));
        for at in [500, 1000, 1500] {
            said.extend(rig.tick(at));
        }
        said.extend(rig.start(1600, 1));
        said.extend(rig.at(1700, Input::PANIC));
        said
    };
    assert_eq!(run(true, 0.0), run(false, 3.0));
    assert!(crosses(&run(false, 3.0)).is_empty());
}

/// A loop left late: its end is known only then, with less than the crossfade to go. It falls over what
/// is left, and the next one is there at once.
#[test]
fn an_end_learnt_late_overlaps_what_is_left() {
    let p = blended(2.0, false, vec![sound(10), sound(11)]);
    let mut rig = blending(p, &[(11, 9000)]);
    rig.start(0, 1);
    assert_eq!(crosses(&rig.tick(20_000)), []);
    let told = lasts(&mut rig, 20_000, 10, 20_800);
    let join = [told, rig.tick(20_000)].concat();
    assert!(crosses(&join).contains(&(id(10), Fall, Silence, 20_000, 800)));
    assert_eq!(voice_starts(&join), [(id(11), 20_000, 0)]);
    assert_eq!(changes(&rig.tick(20_800), 10), [(CueState::Idle, 20_800)]);
}

/// An auditioned playlist crossfades on the audition outputs, and is marked as in the show.
#[test]
fn an_auditioned_playlist_crossfades_and_is_marked() {
    let p = blended(1.0, false, vec![sound(10), sound(11)]);
    let mut rig = blending(p, &[(10, 5000), (11, 5000)]);
    let said = rig.at(0, Input::AuditionStart { cue: id(1) });
    let on_its_outputs = |said: Vec<Action>| -> Vec<Action> {
        let inner = said.into_iter().filter_map(|a| match a {
            Action::Audition { action, .. } => Some(*action),
            _ => None,
        });
        inner.collect()
    };
    let run = on_its_outputs(said).iter().find_map(|a| match a {
        Action::StartVoice { run, .. } => Some(*run),
        _ => None,
    });
    let (cue, run, frames) = (id(10), run.unwrap(), 5000);
    rig.at(0, Input::ActionLength { cue, run, frames });
    let join = on_its_outputs(rig.tick(4000));
    assert!(crosses(&join).contains(&(id(10), Fall, Silence, 4000, 1000)));
    assert!(rig.engine.is_crossfading_out(id(10)));
    assert_eq!(rig.state(10), CueState::Idle, "not in the show");
}

/// A child that has left is over as it falls silent, though its voice would play on: moved on by hand,
/// pressed again with nothing to come, or told a longer end. Its voice is stopped there.
#[test]
fn the_voice_of_a_child_that_has_left_ends_with_its_fall() {
    let mut rig = blending(blended(1.0, false, vec![sound(10)]), &[]);
    rig.start(0, 1);
    rig.start(2000, 1);
    rig.start(2100, 1);
    let end = rig.tick(3000);
    assert_eq!(stopped_voices(&end), [id(10)]);
    assert_eq!(running_at(&end, 2), Some(3000));

    let p = blended(1.0, false, vec![sound(10), sound(11)]);
    let mut rig = blending(p, &[(10, 5000), (11, 9000)]);
    rig.start(0, 1);
    lasts(&mut rig, 0, 10, 5000);
    rig.tick(4000);
    lasts(&mut rig, 4100, 10, 6000);
    let end = rig.tick(5000);
    assert_eq!(stopped_voices(&end), [id(10)]);
    assert_eq!(changes(&end, 10), [(CueState::Idle, 5000)]);
}

/// A group too short for the crossfade, started on its own, keeps only its pre-wait and reports no state.
/// The playlist's mark is on it for as long, as a start would wait for it, and no longer.
#[test]
fn the_mark_follows_the_pre_wait_of_a_group_too_short_to_crossfade() {
    let short = timed(grp(10, GroupMode::Timeline, vec![sound(20)]), 2.0, 0.0, DNC);
    let mut rig = blending(
        blended(1.0, false, vec![short, sound(11)]),
        &[(20, 500), (11, 5000)],
    );
    assert_eq!(rig.problems(10), [CueProblem::ShorterThanCrossfade]);
    let next = |rig: &Rig| rig.engine.next_in_playlist(id(1));
    assert_eq!(next(&rig), Some(id(11)));
    rig.start(0, 10);
    assert_eq!(next(&rig), Some(id(10)));
    rig.tick(1999);
    assert_eq!(next(&rig), Some(id(10)));
    rig.tick(2000);
    assert_eq!(next(&rig), Some(id(11)));
}

/// Plays on to `to`, each voice told its length as it starts. All that was said, `said` first.
fn plays_on(
    rig: &mut Rig,
    lengths: &[(u128, u64)],
    mut said: Vec<Action>,
    to: SampleTime,
) -> Vec<Action> {
    let mut all = vec![];
    loop {
        let begun = voice_starts(&said);
        all.append(&mut said);
        for (cue, at, _) in begun {
            if let Some((n, length)) = lengths.iter().find(|(n, _)| id(*n) == cue) {
                all.extend(lasts(rig, at, *n, *length));
            }
        }
        match rig.engine.next_deadline() {
            Some(at) if at <= to => said = rig.tick(at),
            _ => return all,
        }
    }
}

/// A crossfading playlist (1 s) of the group 10 and the 5 s sound 13.
fn into_13(mode: GroupMode, inner: &[u128]) -> (Rig, Vec<(u128, u64)>) {
    let mut n = grp(10, mode, inner.iter().copied().map(sound).collect());
    n.second_trigger = SecondTrigger::PlayPrevious;
    let mut lengths: Vec<_> = inner.iter().map(|n| (*n, 5000)).collect();
    lengths.push((13, 5000));
    let rig = blending(blended(1.0, false, vec![n, sound(13)]), &lengths);
    (rig, lengths)
}

/// Where 13 comes in, where the group before it is over, and where what follows the playlist starts.
fn around_13(rig: &mut Rig, lengths: &[(u128, u64)], said: Vec<Action>) -> [Option<u64>; 3] {
    let said = plays_on(rig, lengths, said, 60_000);
    let over = changes(&said, 10).into_iter().rev();
    let over = over.filter(|(s, _)| *s == CueState::Idle).map(|c| c.1);
    [running_at(&said, 13), over.min(), running_at(&said, 2)]
}

/// What a group plays was moved back: the next child of the playlist around it starts a crossfade
/// before the group is over now, not before it would have been.
#[test]
fn the_next_child_waits_for_a_group_moved_back_inside() {
    let (mut rig, lengths) = into_13(playlist(false, false), &[20, 21, 22]);
    let said = rig.start(0, 1);
    plays_on(&mut rig, &lengths, said, 10_999);
    let said = rig.start(11_000, 10);
    assert_eq!(voice_starts(&said), [(id(21), 11_000, 0)]);
    assert_eq!(
        around_13(&mut rig, &lengths, said),
        [Some(20_000), Some(21_000), Some(25_000)]
    );

    // A sound in a timeline, back to its start.
    let (mut rig, lengths) = into_13(TIMELINE, &[20]);
    let said = rig.start(0, 1);
    plays_on(&mut rig, &lengths, said, 2999);
    let (cue, position) = (id(20), 0.0);
    let mut said = rig.at(3000, Input::Seek { cue, position });
    said.extend(lasts(&mut rig, 3000, 20, 5000));
    assert_eq!(
        around_13(&mut rig, &lengths, said),
        [Some(7000), Some(8000), Some(12_000)]
    );
}

/// What a group plays is paused as its join comes: when it is over nobody knows, so the next child
/// starts as it is. Resumed before that, the join is as much later.
#[test]
fn the_next_child_waits_for_a_group_paused_inside() {
    for (mode, inner, paused, resumed, came) in [
        (
            playlist(false, false),
            &[20, 21, 22][..],
            11_000,
            17_000,
            [21_000, 21_000, 26_000],
        ),
        (
            playlist(false, false),
            &[20, 21, 22],
            11_000,
            12_000,
            [15_000, 16_000, 20_000],
        ),
        (
            playlist(false, false),
            &[20, 21, 22],
            6000,
            8000,
            [16_000, 17_000, 21_000],
        ),
        (TIMELINE, &[20], 3000, 9000, [11_000, 11_000, 16_000]),
        (ENTER, &[20], 3000, 3500, [4500, 5500, 9500]),
    ] {
        let (mut rig, lengths) = into_13(mode, inner);
        let said = rig.start(0, 1);
        plays_on(&mut rig, &lengths, said, paused);
        let n = inner.iter().find(|n| rig.state(**n) == CueState::Running);
        let n = *n.unwrap();
        let mut said = rig.pause(paused, n);
        said.extend(plays_on(&mut rig, &lengths, vec![], resumed));
        assert_eq!(running_at(&said, 13), None, "{mode:?} {paused}");
        said = rig.resume(resumed, n);
        assert_eq!(
            around_13(&mut rig, &lengths, said),
            came.map(Some),
            "{mode:?} {paused}"
        );
    }
}

/// A group whose last sound fades out to a stop ends the list, as without a crossfade: nothing joins it.
#[test]
fn nothing_joins_a_group_that_is_being_stopped_inside() {
    let (mut rig, lengths) = into_13(TIMELINE, &[20]);
    let said = rig.start(0, 1);
    plays_on(&mut rig, &lengths, said, 3500);
    let (cue, fade_out) = (id(20), fade(1.0));
    let said = rig.at(3500, Input::Stop { cue, fade_out });
    assert_eq!(
        around_13(&mut rig, &lengths, said),
        [None, Some(4500), None]
    );
}

/// A group that is over sooner than it would have been is followed at once.
#[test]
fn the_next_child_starts_at_the_end_of_a_group_that_is_over_early() {
    let (mut rig, lengths) = into_13(TIMELINE, &[20]);
    let said = rig.start(0, 1);
    plays_on(&mut rig, &lengths, said, 1000);
    let said = rig.ended(1000, 20, 1000);
    assert_eq!(
        around_13(&mut rig, &lengths, said),
        [Some(1000), Some(1000), Some(6000)]
    );
}

/// The starts and ends of the sound `n`.
fn spans(actions: &[Action], n: u128) -> Vec<(CueState, SampleTime)> {
    let mut spans = changes(actions, n);
    spans.retain(|(s, _)| matches!(s, CueState::Running | CueState::Idle));
    spans
}

/// Its turn comes again while it still falls: it falls to the end, and the child ahead stays at full
/// level until then and falls for what it has left.
#[test]
fn a_loop_does_not_cut_a_child_that_still_falls() {
    use CueState::{Idle, Running};
    // The playlist, and its first child by itself in one that does not run.
    for start in [1, 10] {
        let lengths = [(10, 10_000), (11, 4000)];
        let mut rig = blending(blended(3.0, true, vec![sound(10), sound(11)]), &lengths);
        let said = rig.start(0, start);
        let said = plays_on(&mut rig, &lengths, said, 11_000);
        assert_eq!(
            spans(&said, 10),
            [(Running, 0), (Idle, 10_000), (Running, 10_000)]
        );
        assert_eq!(spans(&said, 11), [(Running, 7000), (Idle, 11_000)]);
        assert_eq!(stopped_voices(&said), []);
        let falls: Vec<_> = (crosses(&said).into_iter())
            .filter(|(_, side, ..)| *side == Fall)
            .collect();
        assert_eq!(
            falls,
            [
                (id(10), Fall, Silence, 7000, 3000),
                (id(11), Fall, Silence, 10_000, 1000)
            ]
        );
    }
}

/// The one that came in fails at once, and the turn is the falling one's again: it falls to its end
/// and starts then. Stopped instead, the list is over.
#[test]
fn a_child_that_falls_is_heard_out_when_the_next_one_fails() {
    use CueState::{Idle, Running};
    let failed = |start: u128| {
        let lengths = [(10, 5000), (11, 5000)];
        let mut rig = blending(blended(1.0, true, vec![sound(10), sound(11)]), &lengths);
        let said = rig.start(0, start);
        plays_on(&mut rig, &lengths, said, 4000);
        let (cue, run) = (id(11), rig.run(11));
        let reason = BrokenReason::StreamFailed;
        let said = rig.at(4050, Input::StartFailed { cue, run, reason });
        assert_eq!(voice_starts(&said), []);
        assert_eq!(stopped_voices(&said), [id(11)]);
        (rig, lengths)
    };
    for start in [1, 10] {
        let (mut rig, lengths) = failed(start);
        let said = plays_on(&mut rig, &lengths, vec![], 6000);
        assert_eq!(spans(&said, 10), [(Idle, 5000), (Running, 5000)]);
        assert_eq!(stopped_voices(&said), []);
    }
    let (mut rig, lengths) = failed(1);
    let mut said = rig.stop(4100, 10);
    said.extend(plays_on(&mut rig, &lengths, vec![], 20_000));
    assert_eq!(voice_starts(&said), []);
    assert_eq!(rig.state(1), CueState::Idle);
    // Paused with it: neither goes on until they are resumed.
    let (mut rig, lengths) = failed(1);
    rig.pause(4100, 1);
    assert_eq!(rig.engine.next_deadline(), None);
    let mut said = rig.resume(6100, 1);
    said = plays_on(&mut rig, &lengths, said, 8000);
    assert_eq!(voice_starts(&said), [(id(10), 7000, 0)]);
}

/// By hand a child that still falls is cut and starts at once. So is one paused as it falls when its
/// turn comes, as its fall has no end: it is silent.
#[test]
fn a_child_that_falls_is_started_again_by_hand() {
    let lengths = [(10, 9000), (11, 9000)];
    let mut rig = blending(blended(1.0, true, vec![sound(10), sound(11)]), &lengths);
    let said = rig.start(0, 1);
    plays_on(&mut rig, &lengths, said, 2000);
    rig.start(2000, 1);
    let back = rig.start(2100, 1);
    assert_eq!(stopped_voices(&back), [id(10)]);
    assert_eq!(voice_starts(&back), [(id(10), 2100, 0)]);

    let lengths = [(10, 10_000), (11, 4000)];
    let mut rig = blending(blended(3.0, true, vec![sound(10), sound(11)]), &lengths);
    let said = rig.start(0, 1);
    plays_on(&mut rig, &lengths, said, 7500);
    rig.pause(7500, 10);
    let said = plays_on(&mut rig, &lengths, vec![], 8000);
    assert_eq!(voice_starts(&said), [(id(10), 8000, 0)]);
}

/// Whatever a group is made of and whatever is done to the cues in it, the next child of the playlist
/// around it comes in no sooner than the crossfade before the group is over, and no later than that.
#[test]
fn a_random_group_is_joined_by_when_it_is_over() {
    const X: u64 = 700;
    let (mut met, mut moved) = (0, 0);
    for seed in 1..=1500_u64 {
        let mut draw = Draw(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let (mut next, mut lengths) = (11, Lengths::new());
        let mut n = grp(
            10,
            [TIMELINE, ENTER, playlist(false, false)][draw.below(3) as usize],
            draw.cues(&mut next, &mut lengths, 2),
        );
        fn vary(c: &mut Cue, draw: &mut Draw) {
            if let CueKind::Group { crossfade, .. } = &mut c.kind {
                (crossfade.on, crossfade.duration) = (draw.below(2) == 0, 0.4);
                c.second_trigger = match draw.below(2) {
                    0 => SecondTrigger::PlayNext,
                    _ => SecondTrigger::PlayPrevious,
                };
                children_mut(c).iter_mut().for_each(|c| vary(c, draw));
            }
        }
        vary(&mut n, &mut draw);
        lengths.insert(900, 5000);
        let all: Vec<_> = lengths.iter().map(|(n, l)| (*n, *l)).collect();
        let mut rig = blending(blended(X as f64 / 1000.0, false, vec![n, sound(900)]), &all);
        let mut said = rig.start(0, 1);
        let (mut now, mut acts, mut last) = (0, draw.below(5), 0);
        let mut told = vec![];
        for _ in 0..12 {
            now += 300 + draw.below(2500);
            told.extend(plays_on(&mut rig, &all, said, now));
            said = vec![];
            if acts == 0 || running_at(&told, 900).is_some() || !rig.state(10).is_active() {
                continue;
            }
            acts -= 1;
            let running: Vec<u128> = (11..next).filter(|n| rig.state(*n).is_active()).collect();
            let paused: Vec<u128> = (11..next)
                .filter(|n| rig.state(*n) == CueState::Paused)
                .collect();
            if running.is_empty() {
                continue;
            }
            last = now;
            let n = running[draw.below(running.len() as u64) as usize];
            said = match draw.below(4) {
                0 => rig.pause(now, n),
                1 if !paused.is_empty() => rig.resume(now, paused[0]),
                2 if rig.state(n) == CueState::Running && lengths.contains_key(&n) => {
                    let (cue, position) = (id(n), 0.0);
                    let mut did = rig.at(now, Input::Seek { cue, position });
                    did.extend(lasts(&mut rig, now, n, lengths[&n]));
                    did
                }
                _ => rig.start(now, n),
            };
        }
        for n in 10..next {
            if rig.state(n) == CueState::Paused {
                said.extend(rig.resume(now, n));
            }
        }
        told.extend(plays_on(&mut rig, &all, said, now + 60_000));
        let over = changes(&told, 10);
        let over = over.iter().rev().find(|(s, _)| *s == CueState::Idle);
        let (Some(came), Some((_, over))) = (running_at(&told, 900), over) else {
            continue;
        };
        let shows = || format!("seed {seed}: {came} {over}, {:?}", rig.ws.cue_lists);
        assert!(came + X >= *over && came <= *over, "{}", shows());
        met += u64::from(came < *over);
        moved += u64::from(came < *over && last > 0);
    }
    assert!(met > 300 && moved > 100, "{met} {moved}");
}

/// Nested as deep as can be, a group is looked at in one go as its join comes.
#[test]
fn a_deep_nest_is_joined_by_when_it_is_over() {
    let nest = |depth: u128| {
        (0..depth).fold(sound(100), |inner, k| {
            grp(200 + k, playlist(false, false), vec![inner])
        })
    };
    let lengths = [(100, 5000), (13, 5000)];
    let children = vec![nest(28), sound(13)];
    let mut rig = blending(blended(1.0, false, children), &lengths);
    let said = rig.start(0, 1);
    let said = plays_on(&mut rig, &lengths, said, 20_000);
    assert_eq!(running_at(&said, 13), Some(4000));
}

/// A group of cues that are all disarmed is waited for as long as its own pre-wait, crossfade or not:
/// the playlist it is in lasts that much longer.
#[test]
fn a_group_of_disarmed_cues_counts_with_its_pre_wait() {
    let mut off = sound(20);
    off.armed = false;
    let empty = timed(grp(12, TIMELINE, vec![off]), 1.0, 0.0, DNC);
    let mut inner = blended(0.4, false, vec![sound(11), empty]);
    inner.id = id(10);
    let lengths = [(11, 3500), (20, 1000), (13, 5000)];
    let mut rig = blending(blended(0.7, false, vec![inner, sound(13)]), &lengths);
    let said = rig.start(0, 1);
    // 12 waits from 3100 to 4100.
    assert_eq!(
        around_13(&mut rig, &lengths, said),
        [Some(3400), Some(4100), Some(8400)]
    );
}

/// A disarmed child that waits in a run of its own, and would be started afresh, is passed over like any
/// disarmed one: no second wait, and no gap for it. The mark says so too.
#[test]
fn a_disarmed_child_on_its_own_way_is_passed_over_in_a_crossfading_playlist() {
    let mut off = timed(sound(10), 1.0, 0.0, DNC);
    off.armed = false;
    off.second_trigger = SecondTrigger::HardStopAndRestart;
    let p = blended(1.0, false, vec![off, sound(11)]);
    let mut rig = blending(p, &[(10, 5000), (11, 5000)]);
    rig.start(0, 10);
    assert_eq!(rig.engine.state(id(10)), CueState::PreWaiting);
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(11)));
    let said = rig.start(500, 1);
    assert_eq!(voice_starts(&said), [(id(11), 500, 0)]);
}

/// Loads playlist 1 to `time` seconds and starts it, running it past its end: whether `c` was
/// loaded ahead of its turn, and whether `skipped` was ever loaded or run.
fn loaded_and_started(rig: &mut Rig, time: f64, skipped: u128, c: u128) -> (bool, bool) {
    let mut said = rig.at(100, Input::Load { cue: id(1), time });
    let ready = rig.state(c) == CueState::Loaded;
    said.extend(rig.start(200, 1));
    for t in (1..=8).map(|n| 200 + n * 5000) {
        said.extend(rig.tick(t));
    }
    let touched = changes(&said, skipped)
        .iter()
        .any(|(s, _)| *s != CueState::Idle);
    (ready, touched)
}

#[test]
fn a_playlist_loaded_to_a_join_loads_past_a_disarmed_child() {
    for pre in [0.0, 2.0] {
        let mut off = timed(wait(11, 5.0), pre, 0.0, DNC);
        off.armed = false;
        let children = vec![wait(10, 10.0), off, wait(12, 5.0)];
        let mut rig = Rig::new(vec![grp(1, playlist(false, false), children)]);
        assert_eq!(loaded_and_started(&mut rig, 10.0, 11, 12), (true, false));
        assert_eq!(rig.state(11), CueState::Idle);
    }
}

#[test]
fn a_looping_playlist_loaded_to_its_round_loads_past_a_disarmed_first_child() {
    let mut off = wait(10, 5.0);
    off.armed = false;
    let children = vec![off, wait(11, 5.0)];
    let mut rig = Rig::new(vec![grp(1, playlist(true, false), children)]);
    assert_eq!(loaded_and_started(&mut rig, 5.0, 10, 11), (true, false));
}

#[test]
fn a_playlist_loaded_to_a_join_loads_past_a_broken_child() {
    let mut gone = sound(11);
    if let CueKind::Audio { media, .. } = &mut gone.kind {
        *media = None;
    }
    let children = vec![wait(10, 10.0), gone, wait(12, 5.0)];
    let mut rig = Rig::new(vec![grp(1, playlist(false, false), children)]);
    assert!(loaded_and_started(&mut rig, 10.0, 11, 12).0);
}

#[test]
fn a_timeline_that_only_a_disarmed_child_makes_long_has_no_time_left() {
    let mut off = wait(11, 6.0);
    off.armed = false;
    let timeline = |kids| Rig::new(vec![grp(1, TIMELINE, kids)]);
    let left = |rig: &mut Rig| {
        rig.engine.take_shown_times(&rig.ws);
        rig.go(0);
        (rig.engine.timers(1000))
            .find(|t| t.cue == id(1))
            .map(|t| t.remaining)
    };
    let mut rig = timeline(vec![wait(10, 2.0), off.clone()]);
    assert_eq!(left(&mut rig), Some(None));
    // An armed one as long as the disarmed one: the length counts.
    let mut rig = timeline(vec![wait(10, 6.0), off]);
    assert_eq!(left(&mut rig), Some(Some(5000)));
}
