// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! `Input::ActionLength`: an audio action whose length the binary knows ends on a deadline, so
//! continues and playlist moves come on the end sample itself.
//! 1 kHz, so one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

impl Rig {
    fn length(&mut self, now: SampleTime, n: u128, frames: SampleTime) -> Vec<Action> {
        let run = self.run(n);
        self.at(
            now,
            Input::ActionLength {
                cue: cue_id(n),
                run,
                frames,
            },
        )
    }
}

fn sound(n: u128, mode: ContinueMode) -> Cue {
    let mut c = cue(n, audio());
    c.continue_mode = mode;
    c
}

fn starts(actions: &[Action]) -> Vec<(CueId, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StartVoice { cue, at, .. } => Some((*cue, *at)),
            _ => None,
        })
        .collect()
}

use ContinueMode::{AutoFollow as AF, DoNotContinue as DNC};

#[test]
fn auto_follow_comes_on_the_end_sample() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    r.length(0, 1, 500);
    assert_eq!(r.engine.next_deadline(), Some(500));
    assert!(starts(&r.at(499, Input::Tick)).is_empty());
    let a = r.at(500, Input::Tick);
    assert_eq!(starts(&a), vec![(cue_id(2), 500)]);
    assert_eq!(r.engine.state(cue_id(1)), CueState::Idle);
    assert!(
        !a.iter()
            .any(|x| matches!(x, Action::Warning(EngineWarning::LateStart { .. })))
    );
}

#[test]
fn with_a_lookahead_the_successor_is_committed_ahead_on_its_sample() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 100);
    r.at(0, Input::Go { list: list_id(1) });
    r.length(0, 1, 500);
    let a = r.at(450, Input::Tick);
    assert_eq!(starts(&a), vec![(cue_id(2), 500)]);
}

#[test]
fn the_voice_report_after_the_deadline_is_stale() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC), sound(3, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    r.length(0, 1, 500);
    r.at(500, Input::Tick);
    let a = r.at(
        510,
        Input::ActionEnded {
            cue: cue_id(1),
            run,
            at: 500,
        },
    );
    assert!(a.is_empty(), "{a:?}");
    assert_eq!(r.engine.state(cue_id(3)), CueState::Idle);
}

#[test]
fn an_earlier_end_report_still_wins() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    r.length(0, 1, 500);
    let a = r.at(
        310,
        Input::ActionEnded {
            cue: cue_id(1),
            run,
            at: 300,
        },
    );
    assert_eq!(starts(&a), vec![(cue_id(2), 310)]);
    assert_eq!(r.engine.next_deadline(), None);
}

#[test]
fn a_pause_moves_the_end_by_its_length() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    r.length(0, 1, 500);
    r.at(200, Input::Pause { cue: cue_id(1) });
    assert_eq!(r.engine.next_deadline(), None);
    r.at(700, Input::Resume { cue: cue_id(1) });
    assert_eq!(r.engine.next_deadline(), Some(1000));
    assert!(starts(&r.at(999, Input::Tick)).is_empty());
    assert_eq!(starts(&r.at(1000, Input::Tick)), vec![(cue_id(2), 1000)]);
}

#[test]
fn a_length_sent_while_paused_counts_from_the_resume() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    r.at(200, Input::Pause { cue: cue_id(1) });
    r.length(300, 1, 500);
    r.at(700, Input::Resume { cue: cue_id(1) });
    assert_eq!(r.engine.next_deadline(), Some(1000));
}

/// An end time edited while the cue plays: the binary tells the length again, shorter or
/// longer (never shorter than where the voice is). The end moves there and the continue comes
/// once, on the new end, not again at the old one.
#[test]
fn a_length_told_again_while_it_plays_moves_the_end_and_its_continue() {
    for (told, end) in [(300, 300), (800, 800), (100, 100)] {
        let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
        r.at(0, Input::Go { list: list_id(1) });
        r.length(0, 1, 500);
        // Told on the sample it ends: carried out in the same call.
        let mut started = starts(&r.length(100, 1, told));
        if end > 100 {
            assert_eq!(r.engine.next_deadline(), Some(end), "told {told}");
        }
        for t in (150..=1000).step_by(50) {
            started.extend(starts(&r.at(t, Input::Tick)));
        }
        assert_eq!(started, vec![(cue_id(2), end)], "told {told}");
    }
}

/// Told while paused, the new length holds on the resume: ahead of the pause point it plays
/// on to it, behind it the action ends on the resume.
#[test]
fn a_length_told_again_while_paused_holds_on_the_resume() {
    for (told, end) in [(300, 800), (150, 700)] {
        let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
        r.at(0, Input::Go { list: list_id(1) });
        r.length(0, 1, 500);
        r.at(200, Input::Pause { cue: cue_id(1) });
        r.length(300, 1, told);
        assert_eq!(r.engine.next_deadline(), None, "told {told}");
        let a = r.at(700, Input::Resume { cue: cue_id(1) });
        let mut started = starts(&a);
        assert_eq!(r.engine.next_deadline().unwrap_or(700), end, "told {told}");
        for t in (750..=1500).step_by(50) {
            started.extend(starts(&r.at(t, Input::Tick)));
        }
        assert_eq!(started, vec![(cue_id(2), end)], "told {told}");
    }
}

/// A resume committed with the planned end inside the lookahead window completes the run
/// in that same call; the voice still plays to that sample, and its own reports for the fresh id
/// come after the run is over and are stale.
#[test]
fn a_resume_whose_known_end_is_in_the_window_completes_the_run_ahead() {
    let mut r = Rig::with_lookahead(vec![sound(1, DNC)], 300);
    r.at(0, Input::Go { list: list_id(1) });
    r.at(0, Input::Pause { cue: cue_id(1) });
    r.length(10, 1, 100);
    let a = r.at(500, Input::Resume { cue: cue_id(1) });
    let fresh = a.iter().find_map(|x| match x {
        Action::ResumeVoice { run, at: 500, .. } => Some(*run),
        _ => None,
    });
    let fresh = fresh.expect("resumed on its sample");
    assert!(a.contains(&Action::StateChanged {
        cue: cue_id(1),
        state: CueState::Idle,
        at: 600,
    }));
    assert_eq!(r.engine.run_of(cue_id(1)), None);
    let late = r.at(
        610,
        Input::ActionEnded {
            cue: cue_id(1),
            run: fresh,
            at: 600,
        },
    );
    assert!(late.is_empty(), "{late:?}");
}

#[test]
fn a_stop_cancels_the_planned_end() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    r.length(0, 1, 500);
    r.at(
        200,
        Input::Stop {
            cue: cue_id(1),
            fade_out: Some(FadeSpec {
                duration: 0.1,
                curve: FadeCurve::Linear,
            }),
        },
    );
    assert_eq!(r.engine.next_deadline(), Some(300));
    let a = r.at(300, Input::Tick);
    assert!(starts(&a).is_empty());
    assert_eq!(r.engine.state(cue_id(1)), CueState::Idle);
    assert_eq!(r.engine.next_deadline(), None);
    // A hard stop leaves nothing either.
    r.at(400, Input::Start { cue: cue_id(1) });
    r.length(400, 1, 500);
    r.at(
        450,
        Input::Stop {
            cue: cue_id(1),
            fade_out: None,
        },
    );
    assert_eq!(r.engine.next_deadline(), None);
}

#[test]
fn a_failure_cancels_the_planned_end() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    r.length(0, 1, 500);
    r.at(
        100,
        Input::ActionFailed {
            cue: cue_id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(r.engine.next_deadline(), None);
    assert!(starts(&r.at(500, Input::Tick)).is_empty());
}

#[test]
fn a_devamp_answer_and_its_length_end_the_loop_on_time() {
    let devamp = cue(
        3,
        CueKind::Devamp {
            target: Some(cue_id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC), devamp], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    // Looping: no length yet.
    r.at(600, Input::Start { cue: cue_id(3) });
    r.at(
        600,
        Input::DevampScheduled {
            cue: cue_id(1),
            run,
            at: 800,
        },
    );
    // Leaves the loop on 800 with 200 frames of outro: 1000 in all.
    r.length(600, 1, 1000);
    assert_eq!(starts(&r.at(1000, Input::Tick)), vec![(cue_id(2), 1000)]);
}

#[test]
fn a_playlist_moves_on_on_the_end_sample() {
    let playlist = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: vec![sound(1, DNC), sound(2, DNC)],
        },
    );
    let mut r = Rig::with_lookahead(vec![playlist], 0);
    r.at(0, Input::Go { list: list_id(1) });
    r.length(0, 1, 400);
    assert_eq!(starts(&r.at(400, Input::Tick)), vec![(cue_id(2), 400)]);
}

#[test]
fn a_stale_or_unknown_length_is_ignored() {
    let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let a = r.at(
        0,
        Input::ActionLength {
            cue: cue_id(1),
            run: RunId(9999),
            frames: 10,
        },
    );
    assert!(a.is_empty());
    assert_eq!(r.engine.next_deadline(), None);
}

/// Flow 5: the next cue starts at the file's end, not when the echoes are over.
#[test]
fn a_follow_goes_by_the_files_end_and_the_echoes_go_on_under_it() {
    let mut first = echoing(1);
    first.continue_mode = AF;
    let mut r = Rig::with_lookahead(vec![first, sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    r.length(0, 1, 500);
    let a = r.tick(500);
    assert_eq!(starts(&a), vec![(cue_id(2), 500)]);
    assert_eq!(r.state(1), CueState::Idle);
    // Not shown before the mixer says it sounds, and not running once it does.
    assert!(!r.engine.is_tailing(cue_id(1)) && r.engine.lets_ring(run));
    r.at(
        501,
        Input::ActionEnded {
            cue: cue_id(1),
            run,
            at: 500,
        },
    );
    let a = r.tail_began(501, 1, run);
    assert_eq!(
        a,
        vec![Action::TailChanged {
            cue: cue_id(1),
            tailing: true,
            at: 501
        }]
    );
    assert_eq!(r.state(1), CueState::Idle);
    assert_eq!(r.engine.timers(600).count(), 0);
    let a = r.tail_ended(1200, 1, run);
    assert_eq!(tail_changes(&a), vec![(cue_id(1), false, 1200)]);
    assert!(!r.engine.lets_ring(run));
}

/// A playlist and the group around it go by the file's end too.
#[test]
fn a_group_and_a_playlist_do_not_wait_for_a_tail() {
    let list = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: vec![echoing(1), echoing(2)],
        },
    );
    let mut r = Rig::new(vec![list]);
    r.start(0, 10);
    let run = r.run(1);
    r.ended(500, 1, 500);
    assert_eq!(r.state(2), CueState::Running);
    r.tail_began(500, 1, run);
    let last = r.run(2);
    r.ended(900, 2, 900);
    r.tail_began(900, 2, last);
    assert_eq!(r.state(10), CueState::Idle);
    assert!(r.engine.tailing().eq([cue_id(1), cue_id(2)]));
}

/// The mixer's reports can be lost: a tail's beginning also tells that the sound ended, and a
/// tail nobody ends is cut.
#[test]
fn a_lost_report_neither_holds_the_show_nor_leaves_a_cue_ringing() {
    let mut first = echoing(1);
    first.continue_mode = AF;
    let mut r = Rig::with_lookahead(vec![first, sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    let a = r.tail_began(500, 1, run);
    assert_eq!(starts(&a), vec![(cue_id(2), 500)]);
    assert!(r.engine.is_tailing(cue_id(1)));
    let limit = 500 + (TAIL_LIMIT_SECONDS * 1000.0) as SampleTime;
    assert_eq!(r.engine.next_deadline(), Some(limit));
    assert!(tail_changes(&r.tick(limit - 1)).is_empty());
    let a = r.tick(limit);
    assert_eq!(rings(&a), vec![(run, limit, None, false)]);
    assert_eq!(tail_changes(&a), vec![(cue_id(1), false, limit)]);
    assert_eq!(r.engine.next_deadline(), None);
    // Both the end and the tail's beginning lost: the tail's end tells of them.
    r.at(100_000, Input::Reset { cue: cue_id(2) });
    r.start(100_000, 1);
    let run = r.run(1);
    let a = r.tail_ended(100_900, 1, run);
    assert_eq!(starts(&a), vec![(cue_id(2), 100_900)]);
    assert_eq!(r.state(1), CueState::Idle);
    assert!(!r.engine.lets_ring(run));
}

fn fail(r: &mut Rig, now: SampleTime, run: RunId) -> Vec<Action> {
    let (cue, reason) = (cue_id(1), BrokenReason::StreamFailed);
    r.at(now, Input::ActionFailed { cue, run, reason })
}

/// A failure that comes after the planned end breaks the cue and moves nothing, but not once the
/// cue was started again, loaded or reset.
#[test]
fn a_failure_after_the_planned_end_breaks_the_cue_unless_it_has_begun_again() {
    let again = [
        None,
        Some(Input::Start { cue: cue_id(1) }),
        Some(Input::Load {
            cue: cue_id(1),
            time: 0.0,
        }),
        Some(Input::Reset { cue: cue_id(1) }),
        Some(Input::ResetAll),
    ];
    for again in again {
        let mut r = Rig::with_lookahead(vec![sound(1, AF), sound(2, DNC)], 0);
        r.at(0, Input::Go { list: list_id(1) });
        let run = r.run(1);
        r.length(0, 1, 500);
        assert_eq!(starts(&r.at(500, Input::Tick)), vec![(cue_id(2), 500)]);
        if let Some(input) = again.clone() {
            r.at(600, input);
        }
        let before = r.engine.state(cue_id(1));
        assert!(starts(&fail(&mut r, 700, run)).is_empty(), "{again:?}");
        let expected = if again.is_some() {
            before
        } else {
            CueState::Broken
        };
        assert_eq!(r.engine.state(cue_id(1)), expected, "{again:?}");
        // Told twice, a reset between: it is a cue like any other again.
        r.at(800, Input::Reset { cue: cue_id(1) });
        fail(&mut r, 900, run);
        assert_eq!(r.engine.state(cue_id(1)), CueState::Idle, "{again:?}");
    }
}

/// In its post-wait the cue shows broken at once and its auto-continue still comes on time.
#[test]
fn a_failure_in_the_post_wait_after_the_planned_end_keeps_the_continue() {
    let mut first = sound(1, ContinueMode::AutoContinue);
    first.post_wait = 2.0;
    let mut r = Rig::with_lookahead(vec![first, sound(2, DNC)], 0);
    r.at(0, Input::Go { list: list_id(1) });
    let run = r.run(1);
    r.length(0, 1, 500);
    r.at(500, Input::Tick);
    assert_eq!(r.engine.state(cue_id(1)), CueState::PostWaiting);
    assert!(starts(&fail(&mut r, 700, run)).is_empty());
    assert_eq!(r.engine.state(cue_id(1)), CueState::Broken);
    assert_eq!(starts(&r.at(2000, Input::Tick)), vec![(cue_id(2), 2000)]);
    assert_eq!(r.engine.state(cue_id(1)), CueState::Broken);
}
