// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Cue engine behaviour, driven by a virtual sample clock. The rate is
//! 1 kHz, so one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

fn config(lookahead: SampleTime) -> EngineConfig {
    EngineConfig::new(RATE, lookahead, 1).unwrap()
}

use ContinueMode::{AutoContinue as AC, AutoFollow as AF, DoNotContinue as DNC};

/// The sample cue `n`'s action started on, from its StateChanged to Running.
fn running_at(actions: &[Action], n: u128) -> Option<SampleTime> {
    changes(actions, n)
        .into_iter()
        .find(|(s, _)| *s == CueState::Running)
        .map(|(_, at)| at)
}

fn is_voice_action(a: &Action) -> bool {
    matches!(
        a,
        Action::LoadVoice { .. }
            | Action::UnloadVoice { .. }
            | Action::StartVoice { .. }
            | Action::StopVoice { .. }
            | Action::PauseVoice { .. }
            | Action::ResumeVoice { .. }
    )
}

// ----- timing (CUE-02) -----

#[test]
fn action_starts_on_the_exact_sample_the_pre_wait_ends() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.5, 0.0, DNC)]);
    let go = rig.go(100);
    assert_eq!(changes(&go, 1), vec![(CueState::PreWaiting, 100)]);
    assert!(voice_starts(&go).is_empty());
    assert_eq!(rig.engine.next_deadline(), Some(1600));

    assert!(rig.tick(1599).is_empty());
    assert_eq!(rig.state(1), CueState::PreWaiting);

    let tick = rig.tick(1600);
    assert_eq!(voice_starts(&tick), vec![(id(1), 1600)]);
    assert_eq!(changes(&tick, 1), vec![(CueState::Running, 1600)]);
    assert!(warnings(&tick).is_empty());
    // Audio has no known duration: nothing more until feedback.
    assert_eq!(rig.engine.next_deadline(), None);
}

#[test]
fn lookahead_commits_a_deadline_inside_the_window_on_its_own_sample() {
    let mut rig = Rig::with_config(vec![timed(sound(1), 1.5, 0.0, DNC)], config(16));
    rig.go(100);
    assert!(rig.tick(1583).is_empty());
    let tick = rig.tick(1590);
    assert_eq!(voice_starts(&tick), vec![(id(1), 1600)]);
    assert!(warnings(&tick).is_empty());
}

#[test]
fn a_changed_lookahead_applies_from_the_next_call() {
    let mut rig = Rig::with_config(vec![timed(sound(1), 1.5, 0.0, DNC)], config(16));
    rig.go(100);
    // The window grows to 64: a tick at 1540 now commits the start on its sample.
    rig.engine.set_lookahead(64).unwrap();
    assert_eq!(rig.engine.config().lookahead(), 64);
    assert!(rig.engine.is_due(1540));
    let tick = rig.tick(1540);
    assert_eq!(voice_starts(&tick), vec![(id(1), 1600)]);
    assert!(warnings(&tick).is_empty());
    // Over one second: refused, nothing changes.
    assert!(rig.engine.set_lookahead(RATE as u64 + 1).is_err());
    assert_eq!(rig.engine.config().lookahead(), 64);
}

#[test]
fn late_tick_starts_the_voice_now_and_reports_how_late() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, DNC)]);
    rig.go(0);
    let tick = rig.tick(1250);
    assert_eq!(voice_starts(&tick), vec![(id(1), 1250)]);
    // The state change belongs to the deadline, not to the tick.
    assert_eq!(changes(&tick, 1), vec![(CueState::Running, 1000)]);
    assert_eq!(
        warnings(&tick),
        vec![EngineWarning::LateStart {
            cue: id(1),
            late_by: 250
        }]
    );
}

#[test]
fn late_tick_does_not_drift_later_cues() {
    let cues = || {
        vec![
            timed(timer(1, 9, 1.0), 1.0, 2.0, AC),
            timed(wait(2, 0.25), 0.5, 1.0, AF),
            sound(3),
            sound(9),
        ]
    };
    // Ticked on every deadline.
    let mut exact = Rig::new(cues());
    let mut log = exact.go(0);
    while let Some(d) = exact.engine.next_deadline() {
        log.extend(exact.tick(d));
    }
    // One tick far too late.
    let mut late = Rig::new(cues());
    let mut late_log = late.go(0);
    late_log.extend(late.tick(10_000));

    for n in 1..=3 {
        assert_eq!(changes(&log, n), changes(&late_log, n), "cue {n}");
    }
    // A starts acting at 1000; B is triggered at 3000, acts at 3500 for 250; C follows at 3750.
    assert_eq!(running_at(&late_log, 2), Some(3500));
    assert_eq!(
        changes(&late_log, 3),
        vec![(CueState::PreWaiting, 3750), (CueState::Running, 3750)]
    );
    assert_eq!(voice_starts(&log), vec![(id(3), 3750)]);
    assert_eq!(voice_starts(&late_log), vec![(id(3), 10_000)]);
}

#[test]
fn wait_cue_runs_for_its_duration() {
    let mut rig = Rig::new(vec![timed(wait(1, 2.0), 0.5, 0.0, DNC)]);
    rig.go(0);
    assert_eq!(running_at(&rig.tick(500), 1), Some(500));
    assert_eq!(rig.engine.next_deadline(), Some(2500));
    assert_eq!(changes(&rig.tick(2500), 1), vec![(CueState::Idle, 2500)]);
}

#[test]
fn memo_completes_at_once() {
    let mut rig = Rig::new(vec![memo(1)]);
    let go = rig.go(10);
    assert_eq!(
        changes(&go, 1),
        vec![
            (CueState::PreWaiting, 10),
            (CueState::Running, 10),
            (CueState::Idle, 10)
        ]
    );
    assert!(go.iter().all(|a| !is_voice_action(a)));
}

// ----- continue modes (CUE-03) -----

#[test]
fn auto_continue_triggers_the_next_cue_when_the_post_wait_elapses() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 2.0, AC), sound(2)]);
    rig.go(0);
    rig.tick(1000);
    assert_eq!(rig.engine.next_deadline(), Some(3000));
    assert!(rig.tick(2999).is_empty());
    let tick = rig.tick(3000);
    assert_eq!(voice_starts(&tick), vec![(id(2), 3000)]);
    // A is still playing; its post-wait is done.
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn auto_continue_without_post_wait_triggers_at_action_start() {
    let mut rig = Rig::new(vec![
        timed(sound(1), 1.0, 0.0, AC),
        timed(sound(2), 0.5, 0.0, DNC),
    ]);
    rig.go(0);
    let tick = rig.tick(1000);
    assert_eq!(voice_starts(&tick), vec![(id(1), 1000)]);
    assert_eq!(changes(&tick, 2), vec![(CueState::PreWaiting, 1000)]);
    assert_eq!(voice_starts(&rig.tick(1500)), vec![(id(2), 1500)]);
}

#[test]
fn post_wait_longer_than_the_action_reports_post_waiting() {
    let mut rig = Rig::new(vec![
        timed(timer(1, 9, 1.0), 0.0, 3.0, AC),
        memo(2),
        sound(9),
    ]);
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
fn auto_follow_triggers_the_next_cue_when_the_action_ends() {
    let mut rig = Rig::new(vec![
        timed(sound(1), 0.0, 5.0, AF),
        timed(sound(2), 0.5, 0.0, DNC),
    ]);
    rig.go(0);
    // The post-wait is ignored in auto-follow.
    assert!(rig.tick(6000).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
    // Feedback arrives after the voice ended at 6500.
    let ended = rig.ended(6600, 1, 6500);
    assert_eq!(changes(&ended, 1), vec![(CueState::Idle, 6500)]);
    assert_eq!(changes(&ended, 2), vec![(CueState::PreWaiting, 6500)]);
    assert_eq!(voice_starts(&rig.tick(7000)), vec![(id(2), 7000)]);
}

#[test]
fn auto_follow_on_a_wait_cue_follows_its_duration() {
    let mut rig = Rig::new(vec![timed(wait(1, 2.0), 1.0, 0.0, AF), memo(2)]);
    rig.go(0);
    rig.tick(1000);
    assert_eq!(running_at(&rig.tick(3000), 2), Some(3000));
}

#[test]
fn do_not_continue_triggers_nothing() {
    let mut rig = Rig::new(vec![timed(wait(1, 1.0), 0.0, 0.5, DNC), memo(2)]);
    rig.go(0);
    rig.tick(500);
    rig.tick(1000);
    assert_eq!(rig.engine.next_deadline(), None);
    assert!(rig.tick(100_000).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn zero_wait_auto_continue_chain_starts_on_one_sample() {
    let mut rig = Rig::new(vec![
        timed(sound(1), 0.0, 0.0, AC),
        timed(sound(2), 0.0, 0.0, AC),
        timed(sound(3), 0.0, 0.0, DNC),
        sound(4),
    ]);
    let go = rig.go(500);
    assert_eq!(
        voice_starts(&go),
        vec![(id(1), 500), (id(2), 500), (id(3), 500)]
    );
    assert_eq!(rig.playhead(), Some(id(4)));
}

#[test]
fn self_triggering_cycle_is_cut() {
    // Two cues with one id (invalid, but the engine must survive it): each time the first
    // completes it follows on to the "next" one, which is itself again.
    let a = timed(memo(1), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![a.clone(), a]);
    let go = rig.go(0);
    let starts = changes(&go, 1)
        .iter()
        .filter(|(s, _)| *s == CueState::PreWaiting)
        .count();
    assert!((FEW_TURNS..CHAIN_WORK).contains(&starts));
    let limit = starts;
    assert_eq!(
        warnings(&go),
        vec![EngineWarning::ChainLimit { cue: id(1), limit }]
    );
    // The chain is cut, not deferred: nothing is left to do.
    assert_eq!(rig.engine.next_deadline(), None);
    assert!(rig.tick(1).is_empty());
}

#[test]
fn two_cue_cycle_is_cut() {
    // A → B → A (a duplicate of A's id) → B → …
    let a = timed(memo(1), 0.0, 0.0, AC);
    let b = timed(memo(2), 0.0, 0.0, AC);
    let mut rig = Rig::new(vec![a.clone(), b, a]);
    let go = rig.go(0);
    let starts = go
        .iter()
        .filter(|a| {
            matches!(
                a,
                Action::StateChanged {
                    state: CueState::PreWaiting,
                    ..
                }
            )
        })
        .count();
    assert!((2 * FEW_TURNS..CHAIN_WORK).contains(&starts));
    assert!(matches!(
        warnings(&go).as_slice(),
        [EngineWarning::ChainLimit { .. }]
    ));
    assert_eq!(rig.engine.next_deadline(), None);
}

#[test]
fn cycle_with_post_waits_is_bounded_per_call() {
    // A cycle with time in it never hangs a call: each call only reaches its own deadlines.
    let a = timed(memo(1), 0.0, 1.0, AC);
    let mut rig = Rig::new(vec![a.clone(), a]);
    rig.go(0);
    for t in 1..=5 {
        let tick = rig.tick(t * 1000);
        assert_eq!(running_at(&tick, 1), Some(t * 1000));
        assert!(warnings(&tick).is_empty());
    }
}

#[test]
fn disarmed_cue_skips_its_action_but_keeps_timing_and_continue() {
    let mut a = timed(sound(1), 1.0, 0.0, AC);
    a.armed = false;
    let mut rig = Rig::new(vec![a, sound(2)]);
    rig.go(0);
    let tick = rig.tick(1000);
    assert_eq!(voice_starts(&tick), vec![(id(2), 1000)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn network_cue_sends_completes_at_once_and_continues() {
    let send = timed(
        cue(
            1,
            CueKind::Network {
                destination: net_id(1),
                address: "/go".into(),
                args: vec![],
                send: Default::default(),
            },
        ),
        0.0,
        0.0,
        AF,
    );
    let mut rig = Rig::new(vec![send, memo(2), sound(10)]);
    let go = rig.go(0);
    assert!(warnings(&go).is_empty());
    assert!(go.iter().any(|a| matches!(
        a,
        Action::SendNetwork { cue, message: openlab_core::NetworkMessage::Osc { address, .. }, .. } if *cue == id(1) && address == "/go"
    )));
    assert_eq!(rig.state(10), CueState::Idle);
    assert_eq!(running_at(&go, 2), Some(0));
    assert!(go.iter().all(|a| !is_voice_action(a)));
}

// ----- GO (PB-01) and double-GO (PB-02) -----

#[test]
fn go_starts_the_playhead_cue_and_skips_its_continue_chain() {
    let mut rig = Rig::new(vec![
        timed(sound(1), 1.0, 0.0, AC),
        timed(sound(2), 0.0, 0.0, AF),
        timed(sound(3), 0.0, 0.0, DNC),
        sound(4),
    ]);
    assert_eq!(rig.playhead(), Some(id(1)));
    let go = rig.go(0);
    assert!(go.contains(&Action::PlayheadChanged {
        list: list(),
        cue: Some(id(4)),
        rev: 2,
    }));
    assert_eq!(rig.state(1), CueState::PreWaiting);
    assert_eq!(rig.state(4), CueState::Idle);
    rig.go(100);
    assert_eq!(rig.playhead(), None);
}

#[test]
fn go_on_an_auto_continue_last_cue_leaves_the_playhead_past_the_end() {
    let mut rig = Rig::new(vec![memo(1), timed(memo(2), 0.0, 0.0, AC)]);
    rig.at(0, Input::PlayheadNext { list: list() });
    rig.go(0);
    assert_eq!(rig.playhead(), None);
}

#[test]
fn go_on_empty_list_and_past_the_end_is_ignored() {
    let mut empty = Rig::new(vec![]);
    assert_eq!(empty.playhead(), None);
    assert_eq!(
        empty.go(0),
        vec![Action::GoIgnored {
            list: list(),
            reason: GoIgnoredReason::NoCue
        }]
    );

    let mut rig = Rig::new(vec![memo(1)]);
    rig.go(0);
    assert_eq!(rig.playhead(), None);
    assert_eq!(
        rig.go(1000),
        vec![Action::GoIgnored {
            list: list(),
            reason: GoIgnoredReason::NoCue
        }]
    );
}

#[test]
fn go_on_unknown_list_is_ignored() {
    let mut rig = Rig::new(vec![memo(1)]);
    let other = list_id(99);
    assert_eq!(
        rig.at(0, Input::Go { list: other }),
        vec![Action::GoIgnored {
            list: other,
            reason: GoIgnoredReason::UnknownList
        }]
    );
}

#[test]
fn go_on_an_active_cue_is_ignored_but_moves_the_playhead() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.go(0);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(10, Input::PlayheadPrevious { list: list() });
    let go = rig.go(500);
    assert!(go.iter().all(|a| !is_voice_action(a)));
    assert!(changes(&go, 1).is_empty());
    assert_eq!(
        warnings(&go),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        }]
    );
    assert_eq!(rig.engine.run_of(id(1)), Some(run));
    assert_eq!(rig.playhead(), Some(id(2)));
}

#[test]
fn continue_into_an_active_cue_is_ignored() {
    // [A, A] (duplicate ids): A's auto-continue targets itself while it is still running.
    let a = timed(memo(1), 0.0, 0.0, AC);
    let mut rig = Rig::new(vec![a.clone(), a]);
    let go = rig.go(0);
    assert_eq!(
        warnings(&go),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        }]
    );
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn go_on_a_broken_cue_warns_and_moves_on() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(
        100,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    let go = rig.go(200);
    assert_eq!(warnings(&go), vec![EngineWarning::CueBroken { cue: id(1) }]);
    assert_eq!(rig.playhead(), Some(id(2)));
}

#[test]
fn a_go_is_told_only_when_it_starts_something() {
    let absent = |mut c: Cue| {
        (c.armed, c.skip_if_disarmed) = (false, true);
        c
    };
    let g = cue(10, group(vec![sound(11)]));
    let mut rig = Rig::new(vec![
        timed(sound(1), 0.0, 0.0, AC),
        sound(2),
        g,
        absent(sound(3)),
        memo(4),
    ]);
    rig.ws.settings.min_go_interval = 0.5;
    // The cue the GO is for; not what comes of it.
    assert_eq!(gone(&rig.go(0)), [(id(1), false)]);
    assert!(gone(&rig.go(100)).is_empty(), "too soon after the last");
    assert_eq!(gone(&rig.go(1000)), [(id(10), false)]);
    // Nothing else is one, whoever starts the cue.
    rig.at(1500, Input::HardStopAll);
    assert!(gone(&rig.start(1600, 1)).is_empty());
    // On a cue that plays, and with it paused.
    rig.set_playhead(1700, 1);
    assert!(gone(&rig.go(2000)).is_empty(), "it runs already");
    rig.pause(2100, 1);
    rig.set_playhead(2200, 1);
    assert_eq!(gone(&rig.go(3000)), [(id(1), false)], "it went on");
    // On a cue that is as if not there the playhead only moves on.
    rig.set_playhead(3100, 3);
    assert!(gone(&rig.go(4000)).is_empty());
    assert_eq!(gone(&rig.go(5000)), [(id(4), false)]);
    assert!(gone(&rig.go(6000)).is_empty(), "nothing stands by");
}

/// A listener counts on both.
#[test]
fn a_cue_with_no_length_tells_that_it_started_and_that_it_ended() {
    let mut rig = Rig::new(vec![memo(1)]);
    let go = rig.go(100);
    assert_eq!(
        changes(&go, 1),
        [
            (CueState::PreWaiting, 100),
            (CueState::Running, 100),
            (CueState::Idle, 100)
        ]
    );
}

fn double_go_rig() -> Rig {
    let mut rig = Rig::new(vec![memo(1), memo(2), memo(3)]);
    rig.ws.settings.min_go_interval = 0.5;
    rig
}

fn double_go(actions: &[Action]) -> bool {
    actions.contains(&Action::GoIgnored {
        list: list(),
        reason: GoIgnoredReason::DoubleGo,
    })
}

#[test]
fn double_go_inside_the_interval_is_ignored() {
    let mut rig = double_go_rig();
    rig.go(1000);
    let second = rig.go(1499);
    assert!(double_go(&second));
    assert_eq!(second.len(), 1);
    assert_eq!(rig.playhead(), Some(id(2)));
    // The interval runs from the accepted GO, not the ignored one.
    assert!(!double_go(&rig.go(1500)));
}

#[test]
fn go_exactly_at_the_interval_is_accepted() {
    let mut rig = double_go_rig();
    rig.go(1000);
    assert!(!double_go(&rig.go(1500)));
    assert_eq!(rig.playhead(), Some(id(3)));
}

#[test]
fn go_just_past_the_interval_is_accepted() {
    let mut rig = double_go_rig();
    rig.go(1000);
    assert!(!double_go(&rig.go(1501)));
    assert_eq!(rig.playhead(), Some(id(3)));
}

#[test]
fn zero_interval_never_ignores_a_go() {
    let mut rig = Rig::new(vec![memo(1), memo(2)]);
    rig.go(1000);
    assert!(!double_go(&rig.go(1000)));
    assert_eq!(rig.playhead(), None);
}

#[test]
fn clock_going_backwards_does_not_block_go() {
    let mut rig = double_go_rig();
    rig.go(1_000_000);
    assert!(!double_go(&rig.go(10)));
}

fn protection(actions: &[Action]) -> Vec<bool> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::GoProtection { active } => Some(*active),
            _ => None,
        })
        .collect()
}

/// QLab 5, manual p. 100: after a GO the protection is in force until the time passes, a GO
/// inside it starts nothing and does not extend it, and the first GO after it is accepted.
#[test]
fn go_protection_is_reported_from_the_accepted_go_until_its_time_passes() {
    let mut rig = double_go_rig();
    assert_eq!(protection(&rig.go(1000)), [true]);
    assert_eq!(
        rig.engine.next_wake(),
        Some(1500),
        "the control loop wakes for the end"
    );
    assert_eq!(rig.engine.next_deadline(), None, "no cue owns it");
    let ignored = rig.go(1200);
    assert!(double_go(&ignored));
    assert!(
        protection(&ignored).is_empty(),
        "an ignored GO does not extend it"
    );
    assert!(protection(&rig.tick(1400)).is_empty());
    assert_eq!(protection(&rig.tick(1500)), [false]);
    assert!(protection(&rig.tick(1600)).is_empty(), "it ends once");
    let accepted = rig.go(1600);
    assert!(!double_go(&accepted));
    assert_eq!(protection(&accepted), [true]);
}

/// A clock that goes back (a device reopened) ends protection dated on the old clock at once, so
/// the GO button's border cannot stay up.
#[test]
fn protection_ends_when_the_clock_goes_back() {
    let mut rig = double_go_rig();
    assert_eq!(protection(&rig.go(1000)), [true]);
    let back = rig.tick(10);
    assert_eq!(protection(&back), [false]);
    assert!(rig.engine.next_wake().is_none());
}

#[test]
fn a_zero_interval_reports_no_protection() {
    let mut rig = Rig::new(vec![memo(1), memo(2)]);
    assert!(protection(&rig.go(1000)).is_empty());
    assert!(rig.engine.next_wake().is_none());
}

// ----- playhead navigation (PB-05, CL-06) -----

fn numbered_rig() -> Rig {
    Rig::new(vec![
        numbered(1, "1", CueKind::Memo),
        numbered(2, "2", CueKind::Memo),
        numbered(3, "3", group(vec![numbered(30, "3.1", CueKind::Memo)])),
    ])
}

fn moved(actions: &[Action]) -> Option<Option<CueId>> {
    actions.iter().find_map(|a| match a {
        Action::PlayheadChanged { cue, .. } => Some(*cue),
        _ => None,
    })
}

#[test]
fn first_handle_reports_the_initial_playhead() {
    let mut engine = CueEngine::new(config(0));
    let ws = workspace(vec![memo(1)]);
    let actions = engine.handle(&ws, Input::Tick, 0);
    assert_eq!(
        actions,
        vec![Action::PlayheadChanged {
            list: list(),
            cue: Some(id(1)),
            rev: 1,
        }]
    );
    assert_eq!(engine.standing_by(&ws, list()).map(|c| c.id), Some(id(1)));
}

#[test]
fn next_and_previous_move_without_firing() {
    let mut rig = numbered_rig();
    let next = |rig: &mut Rig| rig.at(0, Input::PlayheadNext { list: list() });
    let previous = |rig: &mut Rig| rig.at(0, Input::PlayheadPrevious { list: list() });

    assert_eq!(moved(&next(&mut rig)), Some(Some(id(2))));
    assert_eq!(moved(&next(&mut rig)), Some(Some(id(3))));
    // Over the timeline group as a unit (QLab 5 enters only "start first and enter" groups).
    assert_eq!(moved(&next(&mut rig)), Some(None));
    assert!(next(&mut rig).is_empty());
    assert_eq!(moved(&previous(&mut rig)), Some(Some(id(3))));
    previous(&mut rig);
    previous(&mut rig);
    assert_eq!(rig.playhead(), Some(id(1)));
    assert!(previous(&mut rig).is_empty());
    assert!(rig.engine.cue_states().next().is_none());
}

#[test]
fn jump_by_id_and_number() {
    let mut rig = numbered_rig();
    let to = |cue| Input::SetPlayhead {
        list: list(),
        cue: Some(cue),
    };
    assert_eq!(moved(&rig.at(0, to(id(3)))), Some(Some(id(3))));
    let by_number = |n: &str| Input::SetPlayheadByNumber {
        list: list(),
        number: n.into(),
    };
    assert_eq!(moved(&rig.at(0, by_number("2"))), Some(Some(id(2))));
    assert_eq!(
        rig.at(
            0,
            Input::SetPlayhead {
                list: list(),
                cue: None
            }
        ),
        vec![Action::PlayheadChanged {
            list: list(),
            cue: None,
            rev: 4,
        }]
    );
    assert!(rig.engine.cue_states().next().is_none());
}

#[test]
fn bad_jumps_warn_and_leave_the_playhead() {
    let mut rig = numbered_rig();
    // A cue that is not in the list.
    assert_eq!(
        rig.at(
            0,
            Input::SetPlayhead {
                list: list(),
                cue: Some(id(999))
            }
        ),
        vec![Action::Warning(EngineWarning::NotInList {
            list: list(),
            cue: id(999)
        })]
    );
    assert_eq!(
        rig.at(
            0,
            Input::SetPlayheadByNumber {
                list: list(),
                number: "nope".into()
            }
        ),
        vec![Action::Warning(EngineWarning::NumberNotFound {
            list: list(),
            number: "nope".into()
        })]
    );
    let other = list_id(9);
    assert_eq!(
        rig.at(0, Input::PlayheadNext { list: other }),
        vec![Action::Warning(EngineWarning::UnknownList { list: other })]
    );
    assert_eq!(rig.playhead(), Some(id(1)));
}

#[test]
fn deleting_the_playhead_cue_moves_to_the_cue_after_it() {
    let mut rig = Rig::new(vec![memo(1), memo(2), memo(3), memo(4)]);
    rig.at(0, Input::PlayheadNext { list: list() });
    // Delete 2 and 3 at once: the first survivor after 2 is 4.
    rig.cues_mut().retain(|c| c.id != id(2) && c.id != id(3));
    assert_eq!(moved(&rig.tick(1)), Some(Some(id(4))));
    // Delete the last cue under the playhead: past the end.
    rig.cues_mut().retain(|c| c.id != id(4));
    assert_eq!(moved(&rig.tick(2)), Some(None));
}

#[test]
fn reordering_keeps_the_playhead_on_its_cue() {
    let mut rig = Rig::new(vec![memo(1), memo(2), memo(3)]);
    rig.at(0, Input::PlayheadNext { list: list() });
    rig.cues_mut().reverse();
    assert!(rig.tick(1).is_empty());
    assert_eq!(rig.playhead(), Some(id(2)));
}

#[test]
fn empty_list_gaining_cues_stands_on_the_first() {
    let mut rig = Rig::new(vec![]);
    rig.cues_mut().push(memo(5));
    assert_eq!(moved(&rig.tick(1)), Some(Some(id(5))));
}

#[test]
fn new_and_removed_lists_get_and_lose_playheads() {
    let mut rig = Rig::new(vec![memo(1)]);
    rig.ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "Second".into(),
        cues: vec![memo(7)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    assert_eq!(
        rig.tick(1),
        vec![Action::PlayheadChanged {
            list: list_id(2),
            cue: Some(id(7)),
            rev: 2,
        }]
    );
    rig.ws.cue_lists.remove(1);
    rig.tick(2);
    assert_eq!(rig.engine.playhead(list_id(2)), None);
}

// ----- pause and resume -----

#[test]
fn pause_and_resume_keep_the_remaining_pre_wait_exactly() {
    let mut rig = Rig::new(vec![timed(sound(1), 2.0, 0.0, DNC)]);
    rig.go(0);
    assert_eq!(
        changes(&rig.at(500, Input::Pause { cue: id(1) }), 1),
        vec![(CueState::Paused, 500)]
    );
    assert_eq!(rig.engine.next_deadline(), None);
    assert!(rig.tick(50_000).is_empty());
    let resume = rig.at(60_500, Input::Resume { cue: id(1) });
    assert_eq!(changes(&resume, 1), vec![(CueState::PreWaiting, 60_500)]);
    assert!(resume.iter().all(|a| !is_voice_action(a)));
    assert_eq!(rig.engine.next_deadline(), Some(62_000));
    assert_eq!(voice_starts(&rig.tick(62_000)), vec![(id(1), 62_000)]);
}

#[test]
fn pause_and_resume_keep_the_remaining_post_wait_and_voice_position() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 2.0, AC), memo(2)]);
    rig.go(0);
    let run = rig.engine.run_of(id(1)).unwrap();
    let pause = rig.at(500, Input::Pause { cue: id(1) });
    assert_eq!(
        pause,
        vec![
            Action::PauseVoice {
                cue: id(1),
                run,
                at: 500,
                offset: 500
            },
            Action::StateChanged {
                cue: id(1),
                state: CueState::Paused,
                at: 500
            }
        ]
    );
    let resume = rig.at(5500, Input::Resume { cue: id(1) });
    assert_eq!(resumed(&resume), [(5500, 500)]);
    assert_eq!(rig.engine.next_deadline(), Some(7000));
    assert_eq!(running_at(&rig.tick(7000), 2), Some(7000));
    // A second pause measures from where the first left off.
    rig.at(8000, Input::Pause { cue: id(1) });
    assert_eq!(
        resumed(&rig.at(9000, Input::Resume { cue: id(1) })),
        [(9000, 3000)]
    );
}

#[test]
fn pause_freezes_a_wait_cue_action() {
    let mut rig = Rig::new(vec![wait(1, 2.0)]);
    rig.go(0);
    rig.at(1500, Input::Pause { cue: id(1) });
    rig.at(4000, Input::Resume { cue: id(1) });
    assert_eq!(rig.engine.next_deadline(), Some(4500));
}

// ----- stop, load, reset -----

#[test]
fn stop_during_pre_wait_cancels_the_action_and_its_continue() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, AC), sound(2)]);
    rig.go(0);
    let stop = rig.at(
        500,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    assert_eq!(changes(&stop, 1), vec![(CueState::Idle, 500)]);
    assert!(stop.iter().all(|a| !is_voice_action(a)));
    assert!(rig.tick(100_000).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn stopping_a_cue_cancels_its_auto_follow() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.go(0);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(
        100,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    // The voice's own end report (reason Stopped) arrives afterwards and is stale.
    let late = rig.at(
        200,
        Input::ActionEnded {
            cue: id(1),
            run,
            at: 100,
        },
    );
    assert!(late.is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
}

fn fade(seconds: f64) -> Option<FadeSpec> {
    Some(FadeSpec {
        duration: seconds,
        curve: FadeCurve::EqualPower,
    })
}

#[test]
fn stop_with_fade_ends_when_the_fade_does() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 10.0, AC), memo(2)]);
    rig.go(0);
    let run = rig.engine.run_of(id(1)).unwrap();
    let stop = rig.at(
        1000,
        Input::Stop {
            cue: id(1),
            fade_out: fade(0.5),
        },
    );
    assert_eq!(
        stop,
        vec![
            Action::StopVoice {
                cue: id(1),
                run,
                at: 1000,
                fade: Some(StopFade {
                    frames: 500,
                    curve: FadeCurve::EqualPower
                }),
                ring: false,
            },
            Action::StateChanged {
                cue: id(1),
                state: CueState::Stopping,
                at: 1000
            }
        ]
    );
    assert_eq!(rig.engine.next_deadline(), Some(1500));
    // Without waiting for feedback, which may be lost.
    assert_eq!(changes(&rig.tick(1500), 1), vec![(CueState::Idle, 1500)]);
    // The post-wait was cancelled.
    assert!(rig.tick(20_000).is_empty());
}

#[test]
fn stop_with_fade_also_ends_on_feedback() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.go(0);
    rig.at(
        1000,
        Input::Stop {
            cue: id(1),
            fade_out: fade(0.5),
        },
    );
    assert_eq!(
        changes(&rig.ended(1400, 1, 1400), 1),
        vec![(CueState::Idle, 1400)]
    );
}

#[test]
fn stop_with_fade_on_a_silent_action_stops_at_once() {
    let mut rig = Rig::new(vec![wait(1, 5.0)]);
    rig.go(0);
    let stop = rig.at(
        1000,
        Input::Stop {
            cue: id(1),
            fade_out: fade(1.0),
        },
    );
    assert_eq!(changes(&stop, 1), vec![(CueState::Idle, 1000)]);
}

#[test]
fn stop_never_lands_before_the_voice_start() {
    // With lookahead a start can be committed on a sample after `now`; a stop at `now` must not
    // overtake it in the mixer.
    let mut rig = Rig::with_config(vec![timed(sound(1), 1.0, 0.0, DNC)], config(20));
    rig.go(0);
    rig.tick(990);
    let run = rig.engine.run_of(id(1)).unwrap();
    let stop = rig.at(
        990,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    assert!(stop.contains(&Action::StopVoice {
        cue: id(1),
        run,
        at: 1000,
        fade: None,
        ring: false
    }));
}

#[test]
fn load_to_time_inside_the_action() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, DNC)]);
    let load = rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 1.5,
        },
    );
    let run = rig.engine.run_of(id(1)).unwrap();
    assert_eq!(
        load,
        vec![
            Action::LoadVoice {
                cue: id(1),
                run,
                offset: 500
            },
            Action::StateChanged {
                cue: id(1),
                state: CueState::Loaded,
                at: 0
            }
        ]
    );
    // Starting skips the pre-wait and plays from 0.5 s into the file, with the same run.
    let start = rig.start(2000, 1);
    assert!(start.contains(&Action::StartVoice {
        cue: id(1),
        run,
        at: 2000,
        offset: 500
    }));
}

#[test]
fn load_to_time_inside_the_pre_wait() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, DNC)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 0.4,
        },
    );
    rig.start(2000, 1);
    assert_eq!(rig.engine.next_deadline(), Some(2600));
    assert!(rig.tick(2600).iter().any(|a| matches!(
        a,
        Action::StartVoice {
            at: 2600,
            offset: 0,
            ..
        }
    )));
}

#[test]
fn load_to_time_shortens_known_durations_and_post_waits() {
    let mut rig = Rig::new(vec![
        timed(timer(1, 9, 3.0), 1.0, 2.0, AC),
        memo(2),
        sound(9),
    ]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 2.5,
        },
    );
    let start = rig.start(10_000, 1);
    // 1.5 s into the action: the 2 s post-wait has 0.5 s left, the 3 s wait 1.5 s.
    assert_eq!(running_at(&start, 1), Some(10_000));
    assert_eq!(running_at(&rig.tick(10_500), 2), Some(10_500));
    assert_eq!(
        changes(&rig.tick(11_500), 1),
        vec![(CueState::Idle, 11_500)]
    );
}

// ----- load past the end (QLab 5 loads it to its end) -----
//
// `t` is a position on the cue's own timeline. The action is over once `t` is past its length
// (the action is clamped, at its start); the post-wait is not clamped and counts from `t`.

#[test]
fn load_past_the_end_sits_loaded_at_the_end() {
    // Pre-wait 1 s + a 3 s wait = a 4 s length; loading to 100 s leaves the cue loaded: it does
    // not complete, nothing follows, and no deadline is held. The cue it continues into is
    // loaded with the rest of the time (96 s), and starts nothing either.
    let mut rig = Rig::new(vec![timed(wait(1, 3.0), 1.0, 5.0, AC), memo(2)]);
    let load = rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    assert_eq!(
        load,
        vec![
            Action::StateChanged {
                cue: id(1),
                state: CueState::Loaded,
                at: 0
            },
            Action::StateChanged {
                cue: id(2),
                state: CueState::Loaded,
                at: 0
            }
        ]
    );
    assert_eq!(rig.engine.next_deadline(), None);
    assert!(rig.tick(50_000).is_empty());
    assert_eq!(rig.state(1), CueState::Loaded);
    assert_eq!(rig.state(2), CueState::Loaded);
}

#[test]
fn started_after_a_load_past_the_end_the_action_is_over_and_the_post_wait_counts_from_the_time() {
    // Pre-wait 1 s, a 3 s wait, a 5 s post-wait. Loaded to 4.5 s (3.5 s into the action, past
    // its 3 s): the action ends at once and the post-wait has 5 - 3.5 = 1.5 s left.
    let mut rig = Rig::new(vec![
        timed(timer(1, 9, 3.0), 1.0, 5.0, AC),
        memo(2),
        sound(9),
    ]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 4.5,
        },
    );
    let start = rig.start(10_000, 1);
    assert_eq!(
        changes(&start, 1).last(),
        Some(&(CueState::PostWaiting, 10_000))
    );
    assert_eq!(rig.engine.next_deadline(), Some(11_500));
    assert!(!changes(&rig.tick(11_500), 2).is_empty());
    // Loaded to 100 s: no post-wait left either, so the next cue starts at the GO.
    let mut rig = Rig::new(vec![
        timed(timer(1, 9, 3.0), 1.0, 5.0, AC),
        memo(2),
        sound(9),
    ]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    let start = rig.start(10_000, 1);
    assert!(!changes(&start, 2).is_empty());
}

#[test]
fn load_past_the_end_of_a_memo_counts_the_post_wait_from_the_time() {
    // Pre-wait 1 s, a memo (no action), a 10 s post-wait; loaded to 5 s: 4 s past the pre-wait,
    // so 6 s of post-wait are left.
    let mut rig = Rig::new(vec![timed(memo(1), 1.0, 10.0, AC), memo(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 5.0,
        },
    );
    rig.start(5000, 1);
    assert_eq!(rig.engine.next_deadline(), Some(11_000));
}

#[test]
fn load_past_the_end_of_a_group_counts_the_post_wait_from_the_time() {
    let group_cue = || {
        let mut g = cue(1, group(vec![wait(2, 2.0)]));
        g.post_wait = 5.0;
        g.continue_mode = AC;
        g
    };
    // Loaded 2 s in (the child's whole 2 s wait): 3 s of post-wait left.
    let mut rig = Rig::new(vec![group_cue(), memo(3)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 2.0,
        },
    );
    rig.start(1000, 1);
    assert_eq!(rig.engine.next_deadline(), Some(4000));
    // Loaded far past it: no post-wait left, the next cue starts at the GO.
    let mut rig = Rig::new(vec![group_cue(), memo(3)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    let start = rig.start(1000, 1);
    assert!(!changes(&start, 3).is_empty());
}

#[test]
fn a_cue_disarmed_at_load_and_armed_before_the_start_keeps_its_load_time() {
    // Regression: the load time must not depend on whether the cue was armed
    // when it was loaded.
    let mut a = sound(1);
    a.armed = false;
    let mut w = wait(2, 3.0);
    w.armed = false;
    let mut rig = Rig::new(vec![a, w]);
    for (n, time) in [(1, 5.0), (2, 2.0)] {
        rig.at(0, Input::Load { cue: id(n), time });
    }
    for c in &mut rig.ws.cue_lists[0].cues {
        c.armed = true;
    }
    let start = rig.start(1000, 1);
    assert!(start.iter().any(|x| matches!(
        x,
        Action::StartVoice {
            at: 1000,
            offset: 5000,
            ..
        }
    )));
    rig.start(1000, 2);
    // 1 s of the 3 s wait is left.
    assert_eq!(rig.engine.next_deadline(), Some(2000));
}

#[test]
fn load_past_the_end_of_an_audio_cue_is_the_binarys_to_clamp() {
    // The offset goes to the mixer as asked; the binary loads it to the end of the plan (an
    // infinite loop wraps within its loop).
    let mut rig = Rig::new(vec![sound(1)]);
    let load = rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 100.0,
        },
    );
    let run = rig.engine.run_of(id(1)).unwrap();
    assert!(load.contains(&Action::LoadVoice {
        cue: id(1),
        run,
        offset: 100_000
    }));
    assert_eq!(rig.state(1), CueState::Loaded);
}

#[test]
fn reset_clears_a_broken_cue() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(
        10,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::VoiceRejected,
        },
    );
    assert_eq!(
        rig.engine.broken_reason(id(1)),
        Some(BrokenReason::VoiceRejected)
    );
    assert_eq!(
        changes(&rig.at(20, Input::Reset { cue: id(1) }), 1),
        vec![(CueState::Idle, 20)]
    );
    assert_eq!(rig.engine.broken_reason(id(1)), None);
    assert_eq!(voice_starts(&rig.start(30, 1)), vec![(id(1), 30)]);
}

#[test]
fn start_on_a_paused_cue_resumes_it() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(100, Input::Pause { cue: id(1) });
    let start = rig.start(300, 1);
    assert_eq!(resumed(&start), [(300, 100)]);
    // The resumed segment has its own id and names the one it continues.
    let fresh = rig.engine.run_of(id(1)).unwrap();
    assert_ne!(fresh, run);
    assert_eq!(resume_ids(&start), [(fresh, run)]);
}

// ----- feedback -----

#[test]
fn stale_and_unknown_feedback_is_ignored() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let old = rig.engine.run_of(id(1)).unwrap();
    rig.at(
        90,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    rig.start(100, 1);
    let new = rig.engine.run_of(id(1)).unwrap();
    let ended = |cue, run| Input::ActionEnded { cue, run, at: 150 };
    let failed = |cue, run| Input::ActionFailed {
        cue,
        run,
        reason: BrokenReason::StreamFailed,
    };
    assert!(rig.at(200, ended(id(1), old)).is_empty());
    assert!(rig.at(200, failed(id(1), old)).is_empty());
    assert!(rig.at(200, ended(id(77), new)).is_empty());
    assert!(rig.at(200, failed(id(77), new)).is_empty());
    assert!(rig.at(200, ended(id(1), RunId(u64::MAX))).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    // Feedback for an idle cue.
    let mut idle = Rig::new(vec![sound(1)]);
    assert!(idle.at(0, ended(id(1), RunId(1))).is_empty());
}

#[test]
fn feedback_before_the_action_start_is_clamped_to_it() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.start(1000, 1);
    let ended = rig.ended(1200, 1, 3);
    assert_eq!(changes(&ended, 1), vec![(CueState::Idle, 1000)]);
    assert_eq!(running_at(&ended, 2), Some(1000));
}

#[test]
fn operations_on_unknown_cues_warn() {
    let mut rig = Rig::new(vec![memo(1)]);
    for input in [
        Input::Start { cue: id(9) },
        Input::Stop {
            cue: id(9),
            fade_out: None,
        },
        Input::Pause { cue: id(9) },
        Input::Resume { cue: id(9) },
        Input::Load {
            cue: id(9),
            time: 0.0,
        },
        Input::Reset { cue: id(9) },
    ] {
        assert_eq!(
            rig.at(0, input),
            vec![Action::Warning(EngineWarning::UnknownCue { cue: id(9) })]
        );
    }
}

// ----- model edits -----

#[test]
fn deleting_a_running_cue_stops_it() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 5.0, AC), memo(2)]);
    rig.go(0);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.cues_mut().remove(0);
    let tick = rig.tick(100);
    assert!(tick.contains(&Action::StopVoice {
        cue: id(1),
        run,
        at: 100,
        fade: None,
        ring: false
    }));
    assert!(
        warnings(&tick).is_empty(),
        "deleting a playing cue posts nothing"
    );
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 100)]);
    assert!(rig.tick(10_000).is_empty());
}

/// The engine stops a removed cue and a cue turned into the other sort (group or not), and
/// leaves a cue that moved or stayed running. An undo or redo reaches it as any edit does.
#[test]
fn an_edit_stops_the_cues_it_removes_or_turns_into_the_other_sort() {
    let mut rig = Rig::new(vec![
        timed(sound(1), 0.0, 5.0, DNC),
        memo(2),
        timed(sound(3), 0.0, 5.0, DNC),
    ]);
    rig.start(0, 1);
    rig.start(0, 3);
    let first = rig.cues_mut().remove(0);
    rig.cues_mut().push(first);
    assert!(warnings(&rig.tick(10)).is_empty());
    assert_eq!(rig.state(1), CueState::Running);

    rig.cues_mut().retain(|c| c.id != id(1));
    for c in rig.cues_mut().iter_mut() {
        if c.id == id(3) {
            c.kind = CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Timeline,
                children: vec![],
            };
        }
    }
    let tick = rig.tick(100);
    assert!(warnings(&tick).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
    assert!(!rig.state(3).is_active());
}

/// A previewed group that an edit removes is no longer previewed.
#[test]
fn an_edit_that_removes_a_previewed_group_ends_its_preview() {
    let mut rig = Rig::new(vec![cue(1, group(vec![sound(11)])), memo(2)]);
    let out = rig.at(10, Input::Preview { cue: id(1) });
    assert!(rig.engine.is_previewing(id(1)), "{out:?}");
    rig.cues_mut().retain(|c| c.id != id(1));
    rig.tick(20);
    assert!(!rig.engine.is_previewing(id(1)));
}

#[test]
fn deleting_a_loaded_cue_unloads_it() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
    );
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.cues_mut().clear();
    assert!(
        rig.tick(1)
            .contains(&Action::UnloadVoice { cue: id(1), run })
    );
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn edited_waits_apply_to_timers_not_yet_started() {
    let mut rig = Rig::new(vec![
        timed(timer(1, 9, 1.0), 1.0, 3.0, AC),
        memo(2),
        sound(9),
    ]);
    rig.go(0);
    // The pre-wait is already counting; the post-wait starts with the action and takes the edit.
    rig.cues_mut()[0].pre_wait = 5.0;
    rig.cues_mut()[0].post_wait = 0.5;
    rig.tick(1000);
    assert_eq!(rig.engine.next_deadline(), Some(1500));
    // Once the post-wait is counting, edits leave it alone.
    let mut rig = Rig::new(vec![
        timed(timer(1, 9, 1.0), 0.0, 3.0, AC),
        memo(2),
        sound(9),
    ]);
    rig.go(0);
    rig.cues_mut()[0].post_wait = 0.5;
    rig.tick(500);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(running_at(&rig.tick(3000), 2), Some(3000));
}

/// Sets a Wait or Fade cue's duration with the editing command the inspector sends.
fn set_duration(ws: &mut Workspace, n: u128, value: f64) {
    ws.apply(Command::SetCueProperty {
        id: id(n),
        property: CueProperty::Duration { value },
    })
    .unwrap();
}

/// QLab 5.5.3: a running Wait takes its edited duration. It ends at the new length from its
/// start (its auto-follow fires then), or at once when it is already past it.
#[test]
fn a_running_wait_takes_its_edited_duration() {
    // (edited at, new duration, where it ends)
    for (at, edited, end) in [(500, 1.0, 1000), (500, 3.0, 3000), (1500, 0.5, 1500)] {
        let case = format!("{edited} s at {at}");
        let mut rig = Rig::new(vec![timed(wait(1, 2.0), 0.0, 0.0, AF), memo(2)]);
        rig.go(0);
        rig.tick(at - 1);
        set_duration(&mut rig.ws, 1, edited);
        let edit = rig.tick(at);
        if end > at {
            assert_eq!(running_at(&edit, 2), None, "{case}");
            assert!(running_at(&rig.tick(end - 1), 2).is_none(), "{case}");
            assert_eq!(running_at(&rig.tick(end), 2), Some(end), "{case}");
        } else {
            assert_eq!(running_at(&edit, 2), Some(end), "{case}");
        }
        assert_eq!(rig.state(1), CueState::Idle, "{case}");
        // The next run takes the edit too.
        rig.start(5000, 1);
        let next = 5000 + (edited * 1000.0) as SampleTime;
        assert_eq!(running_at(&rig.tick(next), 2), Some(next), "{case}");
    }
}

/// Flow: a Wait cue's post-wait follows its duration (QLab 5, manual p. 688; measured in 5.6.5:
/// pre-wait 1 s, 2 s wait, auto-continue: the next cue starts at 3 s). The stored post-wait
/// plays no part.
#[test]
fn a_wait_cues_post_wait_follows_its_duration() {
    for stored in [0.0, 7.0] {
        let mut rig = Rig::new(vec![timed(wait(1, 2.0), 1.0, stored, AC), memo(2)]);
        rig.go(0);
        rig.tick(1000);
        assert!(running_at(&rig.tick(2999), 2).is_none(), "stored {stored}");
        assert_eq!(
            running_at(&rig.tick(3000), 2),
            Some(3000),
            "stored {stored}"
        );
    }
}

/// A running Wait cue's edited duration moves its pending auto-continue with its end.
#[test]
fn a_running_wait_cues_auto_continue_moves_with_its_edited_duration() {
    for (edited, end) in [(4.0, 4000), (1.0, 1000), (0.5, 600)] {
        let mut rig = Rig::new(vec![timed(wait(1, 2.0), 0.0, 0.0, AC), memo(2)]);
        rig.go(0);
        rig.tick(599);
        set_duration(&mut rig.ws, 1, edited);
        let edit = rig.tick(600);
        if end > 600 {
            assert!(running_at(&rig.tick(end - 1), 2).is_none(), "{edited}");
            assert_eq!(running_at(&rig.tick(end), 2), Some(end), "{edited}");
        } else {
            assert_eq!(running_at(&edit, 2), Some(end), "{edited}");
        }
    }
}

/// A paused Wait shortened to less than it had run ends on the resume, not while paused.
#[test]
fn a_paused_wait_shortened_past_its_elapsed_time_ends_on_the_resume() {
    let mut rig = Rig::new(vec![timed(wait(1, 2.0), 0.0, 0.0, AF), memo(2)]);
    rig.go(0);
    rig.at(1500, Input::Pause { cue: id(1) });
    set_duration(&mut rig.ws, 1, 0.5);
    assert_eq!(running_at(&rig.tick(1600), 2), None);
    assert_eq!(rig.state(1), CueState::Paused);
    let resumed = rig.at(4000, Input::Resume { cue: id(1) });
    assert_eq!(running_at(&resumed, 2), Some(4000));
    // Paused at 1500, lengthened to 3 s: 1.5 s are left after the resume.
    let mut rig = Rig::new(vec![timed(wait(1, 2.0), 0.0, 0.0, AF), memo(2)]);
    rig.go(0);
    rig.at(1500, Input::Pause { cue: id(1) });
    set_duration(&mut rig.ws, 1, 3.0);
    rig.tick(1600);
    rig.at(4000, Input::Resume { cue: id(1) });
    assert!(running_at(&rig.tick(5499), 2).is_none());
    assert_eq!(running_at(&rig.tick(5500), 2), Some(5500));
}

#[test]
fn a_wait_duration_edited_during_its_pre_wait_applies_to_its_action() {
    let mut rig = Rig::new(vec![timed(wait(1, 2.0), 1.0, 0.0, AF), memo(2)]);
    rig.go(0);
    set_duration(&mut rig.ws, 1, 0.5);
    rig.tick(500);
    assert_eq!(running_at(&rig.tick(1000), 1), Some(1000));
    assert_eq!(running_at(&rig.tick(1500), 2), Some(1500));
}

#[test]
fn continue_goes_to_the_cue_that_is_next_when_it_fires() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 1.0, AC), memo(2), memo(3)]);
    rig.go(0);
    rig.cues_mut().swap(1, 2);
    let tick = rig.tick(1000);
    assert_eq!(running_at(&tick, 3), Some(1000));
    assert_eq!(rig.state(2), CueState::Idle);
}

// ----- transition table -----

#[derive(Clone, Copy, Debug)]
enum Setup {
    Idle,
    Loaded,
    PreWaiting,
    Running,
    Paused,
    PostWaiting,
    Stopping,
    Broken,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Start,
    Stop,
    StopFade,
    Pause,
    Resume,
    Load,
    Reset,
}

/// Cue 1 (audio, pre-wait 1 s, auto-continue after 5 s) brought into `from` by sample 2000; the
/// operation comes at 2200.
fn table_rig(from: Setup) -> Rig {
    let x = timed(sound(1), 1.0, 5.0, AC);
    let mut rig = Rig::new(vec![x, memo(2)]);
    let run_x = |rig: &mut Rig| {
        rig.start(0, 1);
        rig.tick(1000);
    };
    match from {
        Setup::Idle => {}
        Setup::Loaded => {
            rig.at(
                0,
                Input::Load {
                    cue: id(1),
                    time: 0.0,
                },
            );
        }
        Setup::PreWaiting => {
            rig.start(1500, 1);
        }
        Setup::Running => run_x(&mut rig),
        Setup::Paused => {
            run_x(&mut rig);
            rig.at(1500, Input::Pause { cue: id(1) });
        }
        Setup::PostWaiting => {
            run_x(&mut rig);
            rig.ended(1900, 1, 1800);
        }
        Setup::Stopping => {
            run_x(&mut rig);
            rig.at(
                1500,
                Input::Stop {
                    cue: id(1),
                    fade_out: fade(1.0),
                },
            );
        }
        Setup::Broken => {
            run_x(&mut rig);
            let run = rig.engine.run_of(id(1)).unwrap();
            rig.at(
                1500,
                Input::ActionFailed {
                    cue: id(1),
                    run,
                    reason: BrokenReason::StreamFailed,
                },
            );
        }
    }
    rig.tick(2000);
    rig
}

fn op_input(op: Op) -> Input {
    let cue = id(1);
    match op {
        Op::Start => Input::Start { cue },
        Op::Stop => Input::Stop {
            cue,
            fade_out: None,
        },
        Op::StopFade => Input::Stop {
            cue,
            fade_out: fade(1.0),
        },
        Op::Pause => Input::Pause { cue },
        Op::Resume => Input::Resume { cue },
        Op::Load => Input::Load { cue, time: 0.0 },
        Op::Reset => Input::Reset { cue },
    }
}

/// What the voice side of the actions must be.
#[derive(Clone, Copy, Debug, PartialEq)]
enum V {
    /// No voice action.
    Nothing,
    Load,
    Unload,
    UnloadThenLoad,
    Stop,
    StopFade,
    Pause,
    Resume,
}

fn voice_kinds(actions: &[Action]) -> Vec<V> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::LoadVoice { .. } => Some(V::Load),
            Action::UnloadVoice { .. } => Some(V::Unload),
            Action::StopVoice { fade: None, .. } => Some(V::Stop),
            Action::StopVoice { fade: Some(_), .. } => Some(V::StopFade),
            Action::PauseVoice { .. } => Some(V::Pause),
            Action::ResumeVoice { .. } => Some(V::Resume),
            _ => None,
        })
        .collect()
}

fn expected_voice(v: V) -> Vec<V> {
    match v {
        V::Nothing => vec![],
        V::UnloadThenLoad => vec![V::Unload, V::Load],
        other => vec![other],
    }
}

#[test]
fn every_transition_table_row() {
    use CueState as S;
    use Op as O;
    use Setup as F;
    #[rustfmt::skip]
    let table: &[(F, O, S, V, Option<EngineWarning>)] = &[
        (F::Idle, O::Start, S::PreWaiting, V::Nothing, None),
        (F::Idle, O::Stop, S::Idle, V::Nothing, None),
        (F::Idle, O::StopFade, S::Idle, V::Nothing, None),
        (F::Idle, O::Pause, S::Idle, V::Nothing, None),
        (F::Idle, O::Resume, S::Idle, V::Nothing, None),
        (F::Idle, O::Load, S::Loaded, V::Load, None),
        (F::Idle, O::Reset, S::Idle, V::Nothing, None),

        (F::Loaded, O::Start, S::PreWaiting, V::Nothing, None),
        (F::Loaded, O::Stop, S::Idle, V::Unload, None),
        (F::Loaded, O::StopFade, S::Idle, V::Unload, None),
        (F::Loaded, O::Pause, S::Loaded, V::Nothing, None),
        (F::Loaded, O::Resume, S::Loaded, V::Nothing, None),
        (F::Loaded, O::Load, S::Loaded, V::UnloadThenLoad, None),
        (F::Loaded, O::Reset, S::Idle, V::Unload, None),

        (F::PreWaiting, O::Start, S::PreWaiting, V::Nothing, Some(EngineWarning::TriggerIgnored { cue: id(1), state: S::PreWaiting })),
        (F::PreWaiting, O::Stop, S::Idle, V::Nothing, None),
        (F::PreWaiting, O::StopFade, S::Idle, V::Nothing, None),
        (F::PreWaiting, O::Pause, S::Paused, V::Nothing, None),
        (F::PreWaiting, O::Resume, S::PreWaiting, V::Nothing, None),
        (F::PreWaiting, O::Load, S::PreWaiting, V::Nothing, Some(EngineWarning::LoadIgnored { cue: id(1) })),
        (F::PreWaiting, O::Reset, S::Idle, V::Nothing, None),

        (F::Running, O::Start, S::Running, V::Nothing, Some(EngineWarning::TriggerIgnored { cue: id(1), state: S::Running })),
        (F::Running, O::Stop, S::Idle, V::Stop, None),
        (F::Running, O::StopFade, S::Stopping, V::StopFade, None),
        (F::Running, O::Pause, S::Paused, V::Pause, None),
        (F::Running, O::Resume, S::Running, V::Nothing, None),
        (F::Running, O::Load, S::Running, V::Nothing, Some(EngineWarning::LoadIgnored { cue: id(1) })),
        (F::Running, O::Reset, S::Idle, V::Stop, None),

        (F::Paused, O::Start, S::Running, V::Resume, None),
        (F::Paused, O::Stop, S::Idle, V::Stop, None),
        (F::Paused, O::StopFade, S::Idle, V::Stop, None),
        (F::Paused, O::Pause, S::Paused, V::Nothing, None),
        (F::Paused, O::Resume, S::Running, V::Resume, None),
        (F::Paused, O::Load, S::Paused, V::Nothing, Some(EngineWarning::LoadIgnored { cue: id(1) })),
        (F::Paused, O::Reset, S::Idle, V::Stop, None),

        (F::PostWaiting, O::Start, S::PostWaiting, V::Nothing, Some(EngineWarning::TriggerIgnored { cue: id(1), state: S::PostWaiting })),
        (F::PostWaiting, O::Stop, S::Idle, V::Nothing, None),
        (F::PostWaiting, O::StopFade, S::Idle, V::Nothing, None),
        (F::PostWaiting, O::Pause, S::Paused, V::Nothing, None),
        (F::PostWaiting, O::Resume, S::PostWaiting, V::Nothing, None),
        (F::PostWaiting, O::Load, S::PostWaiting, V::Nothing, Some(EngineWarning::LoadIgnored { cue: id(1) })),
        (F::PostWaiting, O::Reset, S::Idle, V::Nothing, None),

        (F::Stopping, O::Start, S::Stopping, V::Nothing, Some(EngineWarning::TriggerIgnored { cue: id(1), state: S::Stopping })),
        (F::Stopping, O::Stop, S::Idle, V::Stop, None),
        (F::Stopping, O::StopFade, S::Idle, V::Stop, None),
        (F::Stopping, O::Pause, S::Stopping, V::Nothing, None),
        (F::Stopping, O::Resume, S::Stopping, V::Nothing, None),
        (F::Stopping, O::Load, S::Stopping, V::Nothing, Some(EngineWarning::LoadIgnored { cue: id(1) })),
        (F::Stopping, O::Reset, S::Idle, V::Stop, None),

        (F::Broken, O::Start, S::Broken, V::Nothing, Some(EngineWarning::CueBroken { cue: id(1) })),
        (F::Broken, O::Stop, S::Broken, V::Nothing, None),
        (F::Broken, O::StopFade, S::Broken, V::Nothing, None),
        (F::Broken, O::Pause, S::Broken, V::Nothing, None),
        (F::Broken, O::Resume, S::Broken, V::Nothing, None),
        (F::Broken, O::Load, S::Broken, V::Nothing, Some(EngineWarning::CueBroken { cue: id(1) })),
        (F::Broken, O::Reset, S::Idle, V::Nothing, None),
    ];
    assert_eq!(table.len(), 8 * 7);
    for &(from, op, expect, voice, ref warning) in table {
        let mut rig = table_rig(from);
        let before = rig.state(1);
        let actions = rig.at(2200, op_input(op));
        let row = format!("{from:?} --{op:?}-->");
        assert_eq!(rig.state(1), expect, "{row} state");
        assert_eq!(voice_kinds(&actions), expected_voice(voice), "{row} voice");
        assert_eq!(
            warnings(&actions),
            warning.iter().cloned().collect::<Vec<_>>(),
            "{row}"
        );
        // The reported state change matches, and nothing is reported for a no-op.
        let last = changes(&actions, 1).last().map(|(s, _)| *s);
        if before == expect && !matches!(op, Op::Start | Op::Load) {
            assert_eq!(last, None, "{row} reported a change");
        } else if before != expect {
            assert_eq!(last, Some(expect), "{row} report");
        }
        // A cue left idle has nothing pending, and its continue was cancelled (the next cue may
        // stand loaded at its top, loaded with cue 1's sequence, but it never starts).
        if expect == S::Idle {
            assert!(rig.tick(100_000).is_empty(), "{row} left work behind");
            assert!(!rig.state(2).is_active(), "{row} continued");
        }
    }
}

#[test]
fn table_start_from_loaded_keeps_the_run() {
    let mut rig = table_rig(Setup::Loaded);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.start(2200, 1);
    assert!(rig.tick(3200).contains(&Action::StartVoice {
        cue: id(1),
        run,
        at: 3200,
        offset: 0
    }));
}

// Event rows of the table.

#[test]
fn event_post_wait_elapses_while_running() {
    let mut rig = table_rig(Setup::Running);
    let tick = rig.tick(6000);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(changes(&tick, 1).is_empty());
    assert_eq!(running_at(&tick, 2), Some(6000));
}

#[test]
fn event_post_wait_elapses_while_post_waiting() {
    let mut rig = table_rig(Setup::PostWaiting);
    let tick = rig.tick(6000);
    assert_eq!(changes(&tick, 1), vec![(CueState::Idle, 6000)]);
    assert_eq!(running_at(&tick, 2), Some(6000));
}

#[test]
fn event_action_ends_with_post_wait_pending() {
    let mut rig = table_rig(Setup::Running);
    assert_eq!(
        changes(&rig.ended(2500, 1, 2400), 1),
        vec![(CueState::PostWaiting, 2400)]
    );
}

#[test]
fn event_fade_out_completes() {
    let mut rig = table_rig(Setup::Stopping);
    assert_eq!(changes(&rig.tick(2500), 1), vec![(CueState::Idle, 2500)]);
}

#[test]
fn event_failure_breaks_every_running_state() {
    // The failed run's voice is released at once, so nothing can keep sounding.
    // Cue 1 auto-continues 5 s after its action start: a failure keeps that schedule (a device_lost
    // failure cancels it: `a_device_lost_run_cancels_its_auto_continue_and_pre_wait`), except
    // where it was already cancelled (stopping) or is held by a pause.
    for (from, voice, continues_at) in [
        (Setup::Loaded, V::Unload, None),
        (Setup::PreWaiting, V::Nothing, Some(7500)),
        (Setup::Running, V::Stop, Some(6000)),
        (Setup::Paused, V::Stop, None),
        (Setup::PostWaiting, V::Nothing, Some(6000)),
        (Setup::Stopping, V::Stop, None),
    ] {
        let mut rig = table_rig(from);
        let run = rig.engine.run_of(id(1)).unwrap();
        let failed = rig.at(
            2200,
            Input::ActionFailed {
                cue: id(1),
                run,
                reason: BrokenReason::StreamFailed,
            },
        );
        assert_eq!(
            changes(&failed, 1),
            vec![(CueState::Broken, 2200)],
            "{from:?}"
        );
        assert_eq!(voice_kinds(&failed), expected_voice(voice), "{from:?}");
        let later = rig.tick(100_000);
        assert!(later.iter().all(|a| !is_voice_action(a)), "{from:?}");
        assert!(changes(&later, 1).is_empty(), "{from:?}");
        assert_eq!(running_at(&later, 2), continues_at, "{from:?}");
        assert_eq!(rig.state(1), CueState::Broken, "{from:?}");
        assert_eq!(
            rig.engine.broken_reason(id(1)),
            Some(BrokenReason::StreamFailed),
            "{from:?}"
        );
    }
}

fn break_cue(rig: &mut Rig, now: SampleTime) -> Vec<Action> {
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(
        now,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    )
}

#[test]
fn broken_cue_keeps_its_auto_continue_on_the_exact_sample() {
    // Break during the pre-wait: the action is skipped, the timing is kept.
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 2.0, AC), memo(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
    );
    rig.go(0);
    break_cue(&mut rig, 500);
    assert_eq!(rig.engine.next_deadline(), Some(1000));
    let tick = rig.tick(1000);
    assert!(tick.iter().all(|a| !is_voice_action(a)));
    assert_eq!(rig.state(1), CueState::Broken);
    assert_eq!(rig.engine.next_deadline(), Some(3000));
    assert!(rig.tick(2999).is_empty());
    assert_eq!(running_at(&rig.tick(3000), 2), Some(3000));
    assert_eq!(rig.state(1), CueState::Broken);

    // Break while running.
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 2.0, AC), memo(2)]);
    rig.go(0);
    rig.tick(1000);
    break_cue(&mut rig, 1500);
    assert_eq!(running_at(&rig.tick(3000), 2), Some(3000));
}

#[test]
fn broken_paused_cue_keeps_its_continue_held_until_resumed() {
    // A failure does not change when the continue fires: the pause still holds it.
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 2.0, AC), memo(2)]);
    rig.go(0);
    rig.at(500, Input::Pause { cue: id(1) });
    break_cue(&mut rig, 600);
    assert!(rig.tick(10_000).is_empty());
    let resume = rig.at(10_500, Input::Resume { cue: id(1) });
    assert!(resume.iter().all(|a| !is_voice_action(a)));
    assert_eq!(rig.state(1), CueState::Broken);
    // 1.5 s of post-wait were left at the pause.
    assert_eq!(rig.engine.next_deadline(), Some(12_000));
    assert_eq!(running_at(&rig.tick(12_000), 2), Some(12_000));
}

#[test]
fn broken_cue_never_auto_follows() {
    // Break during pre-wait, while running, and while paused.
    for setup in 0..3 {
        let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, AF), memo(2)]);
        rig.go(0);
        match setup {
            0 => {}
            1 => {
                rig.tick(1000);
            }
            _ => {
                rig.tick(1000);
                rig.at(1200, Input::Pause { cue: id(1) });
            }
        }
        break_cue(&mut rig, 1500);
        rig.tick(100_000);
        rig.at(100_000, Input::Resume { cue: id(1) });
        rig.tick(200_000);
        assert_eq!(rig.state(2), CueState::Idle, "setup {setup}");
        assert_eq!(rig.state(1), CueState::Broken, "setup {setup}");
        assert_eq!(rig.engine.next_deadline(), None, "setup {setup}");
    }
}

#[test]
fn stop_or_reset_on_a_broken_cue_cancels_its_pending_continue() {
    for stop in [true, false] {
        let mut rig = Rig::new(vec![timed(sound(1), 0.0, 2.0, AC), memo(2)]);
        rig.go(0);
        break_cue(&mut rig, 500);
        let input = if stop {
            Input::Stop {
                cue: id(1),
                fade_out: None,
            }
        } else {
            Input::Reset { cue: id(1) }
        };
        let actions = rig.at(1000, input);
        assert!(actions.iter().all(|a| !is_voice_action(a)));
        assert_eq!(
            rig.state(1),
            if stop {
                CueState::Broken
            } else {
                CueState::Idle
            }
        );
        assert_eq!(rig.engine.next_deadline(), None);
        assert!(rig.tick(100_000).is_empty());
        assert_eq!(rig.state(2), CueState::Idle);
    }
}

#[test]
fn event_paused_timers_do_not_run() {
    let mut rig = table_rig(Setup::Paused);
    assert!(rig.tick(1_000_000).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
}

#[test]
fn resume_with_a_clock_that_went_back_resumes_where_it_paused() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(5000, Input::Pause { cue: id(1) });
    let resume = rig.at(100, Input::Resume { cue: id(1) });
    assert_eq!(resumed(&resume), [(100, 5000)]);
    assert_eq!(resume_ids(&resume)[0].1, run);
}

#[test]
fn failed_running_voice_is_stopped_and_stop_reset_stay_safe() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    let failed = rig.at(
        100,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(voice_kinds(&failed), vec![V::Stop]);
    assert!(failed.contains(&Action::StopVoice {
        cue: id(1),
        run,
        at: 100,
        fade: None,
        ring: false
    }));
    // The voice is gone; Stop and Reset have nothing left to silence and do not panic.
    assert!(
        rig.at(
            110,
            Input::Stop {
                cue: id(1),
                fade_out: None
            }
        )
        .is_empty()
    );
    assert_eq!(
        changes(&rig.at(120, Input::Reset { cue: id(1) }), 1),
        vec![(CueState::Idle, 120)]
    );
}

#[test]
fn failed_paused_voice_is_stopped() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.at(100, Input::Pause { cue: id(1) });
    let run = rig.engine.run_of(id(1)).unwrap();
    let failed = rig.at(
        110,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert!(failed.contains(&Action::StopVoice {
        cue: id(1),
        run,
        at: 110,
        fade: None,
        ring: false
    }));
    assert_eq!(rig.state(1), CueState::Broken);
}

#[test]
fn end_report_dated_during_a_pause_is_ignored() {
    // A paused voice cannot end by itself: a report dated after the pause sample comes from
    // carrying out the pause. One dated on it is an end.
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(500, Input::Pause { cue: id(1) });
    assert!(rig.ended(520, 1, 501).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    assert_eq!(rig.state(2), CueState::Idle);
    let resume = rig.at(1000, Input::Resume { cue: id(1) });
    assert_eq!(resumed(&resume), [(1000, 500)]);
    assert_eq!(resume_ids(&resume)[0].1, run);
}

/// An end dated before the pause, arriving after it, completes the action but its auto-follow
/// waits for the resume: a paused cue starts nothing. Without an auto-follow it completes
/// on its own sample.
#[test]
fn end_before_the_pause_completes_and_follows_on_the_resume() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.start(0, 1);
    rig.at(500, Input::Pause { cue: id(1) });
    let ended = rig.ended(520, 1, 480);
    assert!(changes(&ended, 1).is_empty(), "{ended:?}");
    assert_eq!(running_at(&ended, 2), None);
    let resume = rig.at(1000, Input::Resume { cue: id(1) });
    assert_eq!(changes(&resume, 1).last(), Some(&(CueState::Idle, 1000)));
    assert_eq!(running_at(&resume, 2), Some(1000));

    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, DNC), memo(2)]);
    rig.start(0, 1);
    rig.at(500, Input::Pause { cue: id(1) });
    let ended = rig.ended(520, 1, 480);
    assert_eq!(changes(&ended, 1), vec![(CueState::Idle, 480)]);
    assert_eq!(running_at(&ended, 2), None);
}

fn pause_offset(actions: &[Action]) -> Option<SampleTime> {
    actions.iter().find_map(|a| match a {
        Action::PauseVoice { offset, .. } => Some(*offset),
        _ => None,
    })
}

#[test]
fn voice_position_counts_from_a_start_committed_in_the_lookahead() {
    // The voice starts at 100 although the pause came at 95.
    let mut rig = Rig::with_config(vec![timed(sound(1), 0.1, 0.0, DNC)], config(10));
    rig.start(0, 1);
    assert_eq!(voice_starts(&rig.tick(95)), vec![(id(1), 100)]);
    assert_eq!(
        pause_offset(&rig.at(95, Input::Pause { cue: id(1) })),
        Some(0)
    );
    rig.at(200, Input::Resume { cue: id(1) });
    assert_eq!(
        pause_offset(&rig.at(300, Input::Pause { cue: id(1) })),
        Some(100)
    );
}

#[test]
fn voice_position_counts_from_a_late_start() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, DNC)]);
    rig.start(0, 1);
    assert_eq!(voice_starts(&rig.tick(1250)), vec![(id(1), 1250)]);
    assert_eq!(
        pause_offset(&rig.at(1500, Input::Pause { cue: id(1) })),
        Some(250)
    );
}

#[test]
fn lookahead_window_excludes_its_end() {
    // With lookahead one block, `now .. now + block` is the next block; its end is the first
    // sample of the block after, which is not committed yet.
    let mut rig = Rig::with_config(vec![timed(sound(1), 1.6, 0.0, DNC)], config(10));
    rig.start(0, 1);
    assert!(rig.tick(1590).is_empty());
    assert_eq!(voice_starts(&rig.tick(1591)), vec![(id(1), 1600)]);
}

#[test]
fn config_is_checked() {
    assert_eq!(
        EngineConfig::new(0, 0, 0),
        Err(EngineConfigError::SampleRate(0))
    );
    assert_eq!(
        EngineConfig::new(MAX_SAMPLE_RATE + 1, 0, 0),
        Err(EngineConfigError::SampleRate(MAX_SAMPLE_RATE + 1))
    );
    assert_eq!(
        EngineConfig::new(48_000, 48_001, 0),
        Err(EngineConfigError::Lookahead {
            lookahead: 48_001,
            max: 48_000
        })
    );
    let ok = EngineConfig::new(48_000, 48_000, 0).unwrap();
    assert_eq!((ok.sample_rate().get(), ok.lookahead()), (48_000, 48_000));
    assert!(EngineConfig::new(MAX_SAMPLE_RATE, 0, 0).is_ok());
}

#[test]
fn end_report_of_a_pause_arriving_after_resume_is_ignored() {
    // A pause carried out as a stop reports its end late, after a quick resume.
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.start(0, 1);
    let paused_run = rig.engine.run_of(id(1)).unwrap();
    rig.at(500, Input::Pause { cue: id(1) });
    rig.at(600, Input::Resume { cue: id(1) });
    let late = rig.at(
        610,
        Input::ActionEnded {
            cue: id(1),
            run: paused_run,
            at: 500,
        },
    );
    assert!(late.is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(2), CueState::Idle);
    // The resumed voice's own end still completes the cue and follows.
    let ended = rig.ended(1000, 1, 900);
    assert_eq!(changes(&ended, 1), vec![(CueState::Idle, 900)]);
    assert_eq!(running_at(&ended, 2), Some(900));
}

/// `(at, offset)` of every ResumeVoice.
fn resumed(actions: &[Action]) -> Vec<(SampleTime, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::ResumeVoice { at, offset, .. } => Some((*at, *offset)),
            _ => None,
        })
        .collect()
}

/// `(run, paused)` of every ResumeVoice.
fn resume_ids(actions: &[Action]) -> Vec<(RunId, RunId)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::ResumeVoice { run, paused, .. } => Some((*run, *paused)),
            _ => None,
        })
        .collect()
}

#[test]
fn wake_rule_ticks_a_deadline_at_now_on_time() {
    // With lookahead 0 a deadline at `now` must be due at `now`, not a wake later.
    let mut rig = Rig::new(vec![timed(sound(1), 1.6, 0.0, DNC)]);
    rig.start(0, 1);
    assert!(!rig.engine.is_due(1599));
    assert!(rig.engine.is_due(1600));
    let tick = rig.tick(1600);
    assert_eq!(voice_starts(&tick), vec![(id(1), 1600)]);
    assert!(warnings(&tick).is_empty());
    assert!(!rig.engine.is_due(u64::MAX));

    // With lookahead the window's end is excluded.
    let mut rig = Rig::with_config(vec![timed(sound(1), 1.6, 0.0, DNC)], config(10));
    rig.start(0, 1);
    assert!(!rig.engine.is_due(1590));
    assert!(rig.engine.is_due(1591));
}

/// Commands after a restart are dated on the new clock, not held behind samples of the old one.
#[test]
fn a_clock_that_went_back_leaves_no_floor_behind() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.at(9000, Input::Pause { cue: id(1) });
    let stop = rig.at(
        100,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    let at = stop.iter().find_map(|a| match a {
        Action::StopVoice { at, .. } => Some(*at),
        _ => None,
    });
    assert_eq!(at, Some(100), "{stop:?}");
}

/// What a GO comes to by somebody who saw a cue stand by, when others may have been faster.
#[test]
fn a_go_on_what_was_seen_knows_the_gos_since() {
    let list = list();
    let mut rig = Rig::new((1..=4).map(memo).collect());
    let head = |rig: &Rig| rig.engine.head(list).unwrap();
    let judged = |rig: &Rig, (cue, rev)| rig.engine.head_seen(&rig.ws, list, cue, rev, false);
    rig.tick(0);
    let first = head(&rig);
    assert_eq!(judged(&rig, first), HeadSeen::StandsBy);
    rig.at(0, Input::PlayheadNext { list });
    assert_eq!(judged(&rig, first), HeadSeen::Elsewhere(id(1)));
    rig.at(0, Input::GoFrom { list, cue: id(1) });
    assert_eq!(judged(&rig, first), HeadSeen::Started);
    // Put back on purpose, it is news to who saw that alone.
    let cue = Some(id(1));
    rig.at(0, Input::SetPlayhead { list, cue });
    assert_eq!(judged(&rig, first), HeadSeen::Started);
    assert_eq!(judged(&rig, head(&rig)), HeadSeen::StandsBy);
    // One that is gone, a change that never was, and nothing standing by.
    let (_, rev) = head(&rig);
    assert_eq!(judged(&rig, (Some(id(9)), rev)), HeadSeen::Outdated);
    assert_eq!(judged(&rig, (cue, rev + 1)), HeadSeen::Outdated);
    assert_eq!(judged(&rig, (None, rev)), HeadSeen::Outdated);
    // However many moves come after, but not GOs: past the last 256 nobody can say.
    let two = (Some(id(2)), rev);
    for _ in 0..600 {
        rig.at(0, Input::SetPlayhead { list, cue: None });
        rig.at(0, Input::SetPlayhead { list, cue });
    }
    assert_eq!(judged(&rig, two), HeadSeen::Elsewhere(id(2)));
    for n in 1..=257 {
        assert_eq!(judged(&rig, two), HeadSeen::Elsewhere(id(2)), "{n}");
        rig.at(n * 10_000, Input::GoFrom { list, cue: id(3) });
    }
    assert_eq!(judged(&rig, two), HeadSeen::Outdated);
    // A list brought back has forgotten.
    let seen = head(&rig);
    let lists = std::mem::take(&mut rig.ws.cue_lists);
    rig.tick(3_000_000);
    rig.ws.cue_lists = lists;
    rig.tick(3_000_001);
    assert_eq!(judged(&rig, seen), HeadSeen::Outdated);
}

/// An engine made later numbers from where no earlier one came to: what was seen of that one, a cue
/// that was there and was not started since, says nothing to it.
#[test]
fn what_was_seen_of_an_earlier_engine_is_outdated() {
    let ws = workspace(vec![memo(1), memo(2)]);
    let list = list();
    let run = |from| {
        let mut engine = CueEngine::new(config(0).with_heads_from(from));
        engine.handle(&ws, Input::Tick, 0);
        engine
    };
    let (earlier, later) = (run(1_000), run(2_000));
    let (cue, rev) = earlier.head(list).unwrap();
    let judged = |engine: &CueEngine| engine.head_seen(&ws, list, cue, rev, false);
    assert_eq!(judged(&earlier), HeadSeen::StandsBy);
    assert_eq!(judged(&later), HeadSeen::Outdated);
    assert_eq!(later.head(list), Some((cue, 2_001)));
}

/// What a call did to the playheads is told by list: put elsewhere or where it stood, by a GO or not,
/// whatever cues it went through; nothing of a list that was let be.
#[test]
fn what_a_call_did_to_each_playhead_is_known() {
    let (here, there) = (list(), list_id(2));
    let to = |n| CueKind::GoTo {
        target: Some(id(n)),
    };
    let mut leads = memo(1);
    leads.continue_mode = ContinueMode::AutoContinue;
    let mut rig = Rig::new(vec![leads, cue(2, to(8)), memo(3), cue(4, to(3))]);
    let mut second = rig.ws.cue_lists[0].clone();
    second.id = there;
    second.cues = vec![memo(7), memo(8)];
    rig.ws.cue_lists.push(second);
    rig.tick(0);
    let did = |rig: &mut Rig, input| {
        let mark = rig.engine.head_rev();
        rig.at(0, input);
        let told = |h: HeadPut| (h.list, h.cue, h.went);
        rig.engine
            .heads_put_since(mark)
            .map(told)
            .collect::<Vec<_>>()
    };
    let go = Input::Go { list: here };
    assert_eq!(
        did(&mut rig, go),
        [(here, Some(id(3)), true), (there, Some(id(8)), false)]
    );
    let stands = Some(id(3));
    let start = Input::Start { cue: id(4) };
    assert_eq!(did(&mut rig, start), [(here, stands, false)]);
    let (list, cue) = (here, stands);
    let put = Input::SetPlayhead { list, cue };
    assert_eq!(did(&mut rig, put), [(here, stands, false)]);
    let gone = Input::SetPlayhead {
        list,
        cue: Some(id(99)),
    };
    assert_eq!(did(&mut rig, gone), []);
    assert_eq!(did(&mut rig, Input::PANIC), []);
    let all = did(&mut rig, Input::ResetAll);
    assert_eq!(
        all,
        [(here, Some(id(1)), false), (there, Some(id(7)), false)]
    );
}
