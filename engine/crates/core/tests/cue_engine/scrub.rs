// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Scrub: a running cue moved to another time of what its row counts. Virtual sample clock at
//! 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

use ContinueMode::{AutoContinue as AC, AutoFollow as AF, DoNotContinue as DNC};

impl Rig {
    fn scrub(&mut self, now: SampleTime, n: u128, to: f64) -> Vec<Action> {
        self.scrub_of(now, n, to, ScrubOf::Action)
    }

    fn scrub_of(&mut self, now: SampleTime, n: u128, to: f64, of: ScrubOf) -> Vec<Action> {
        let cue = id(n);
        self.at(now, Input::Scrub { cue, to, of })
    }

    /// The binary tells the action's length, as it does of a voice started or moved.
    fn lasts(&mut self, now: SampleTime, n: u128, frames: SampleTime) -> Vec<Action> {
        let run = self.run(n);
        self.at(
            now,
            Input::ActionLength {
                cue: id(n),
                run,
                frames,
            },
        )
    }

    /// What the cue's row counts: elapsed and left of its action.
    fn row(&self, n: u128, at: SampleTime) -> Option<(SampleTime, Option<SampleTime>)> {
        self.timer(n, Timer::Action, at)
    }

    fn timer(
        &self,
        n: u128,
        timer: Timer,
        at: SampleTime,
    ) -> Option<(SampleTime, Option<SampleTime>)> {
        (self.engine.timers(at))
            .find(|t| t.cue == id(n) && t.timer == timer)
            .map(|t| (t.elapsed, t.remaining))
    }
}

fn group_of(n: u128, mode: GroupMode, children: Vec<Cue>) -> Cue {
    let crossfade = Default::default();
    cue(
        n,
        CueKind::Group {
            crossfade,
            mode,
            children,
        },
    )
}

const PLAYLIST: GroupMode = GroupMode::Playlist {
    loop_: false,
    shuffle: false,
};

/// Each `SeekVoice`: the cue, when, where to and what of.
fn moves(actions: &[Action]) -> Vec<(CueId, SampleTime, SampleTime, SeekOf)> {
    (actions.iter())
        .filter_map(|a| match a {
            Action::SeekVoice {
                cue,
                at,
                position,
                of,
                ..
            } => Some((*cue, *at, *position, *of)),
            _ => None,
        })
        .collect()
}

/// Each `StartVoice`: the cue, when and how far into its action.
fn plays(actions: &[Action]) -> Vec<(CueId, SampleTime, SampleTime)> {
    (actions.iter())
        .filter_map(|a| match a {
            Action::StartVoice {
                cue, at, offset, ..
            } => Some((*cue, *at, *offset)),
            _ => None,
        })
        .collect()
}

/// The cues started over calls 10 samples apart.
fn started(rig: &mut Rig, from: SampleTime, to: SampleTime) -> Vec<(CueId, SampleTime)> {
    (from..=to)
        .step_by(10)
        .flat_map(|now| starts(&rig.tick(now)))
        .collect()
}

#[test]
fn a_sound_goes_on_from_the_point_and_ends_as_at_its_own_end() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.start(0, 1);
    rig.lasts(0, 1, 10_000);
    let moved = rig.scrub(1000, 1, 8.0);
    assert_eq!(moves(&moved), [(id(1), 1000, 8000, SeekOf::Action)]);
    assert!(voice_stops(&moved).is_empty());
    // The moved voice tells the action's whole length: 2 s are left.
    rig.lasts(1000, 1, 10_000);
    assert!(started(&mut rig, 1000, 2980).is_empty());
    assert_eq!(starts(&rig.tick(3000)), [(id(2), 3000)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn an_auto_continue_keeps_its_time_wherever_the_action_is_moved() {
    for to in [0.0, 9.5] {
        let mut rig = Rig::new(vec![timed(sound(1), 0.0, 4.0, AC), memo(2)]);
        rig.start(0, 1);
        rig.lasts(0, 1, 10_000);
        rig.scrub(1000, 1, to);
        rig.lasts(1000, 1, 10_000);
        assert_eq!(started(&mut rig, 1000, 6000), [(id(2), 4000)], "{to}");
        // Fired, it does not fire again.
        rig.scrub(6000, 1, 1.0);
        assert!(started(&mut rig, 6000, 9000).is_empty(), "{to}");
    }
}

#[test]
fn a_paused_sound_waits_at_the_point_for_its_resume() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), memo(2)]);
    rig.start(0, 1);
    rig.lasts(0, 1, 10_000);
    rig.pause(1000, 1);
    rig.scrub(2000, 1, 10.0);
    rig.lasts(2000, 1, 10_000);
    assert_eq!(rig.state(1), CueState::Paused);
    assert!(started(&mut rig, 2000, 4000).is_empty());
    rig.scrub(4000, 1, 9.0);
    rig.lasts(4000, 1, 10_000);
    let resumed = rig.resume(5000, 1);
    assert!(
        (resumed.iter()).any(|a| matches!(a, Action::ResumeVoice { offset: 9000, .. })),
        "{resumed:?}"
    );
    assert_eq!(started(&mut rig, 5000, 7000), [(id(2), 6000)]);
}

#[test]
fn what_has_no_time_to_be_moved_to_is_left_alone_without_a_word() {
    let with_pre = || timed(sound(1), 2.0, 0.0, DNC);
    let cases: [(&str, Cue, Vec<Input>); 8] = [
        ("idle", sound(1), vec![]),
        (
            "loaded",
            sound(1),
            vec![Input::Load {
                cue: id(1),
                time: 1.0,
            }],
        ),
        ("pre-wait", with_pre(), vec![Input::Start { cue: id(1) }]),
        (
            "ended",
            wait(1, 0.0),
            vec![Input::Start { cue: id(1) }, Input::Tick],
        ),
        (
            "fading out",
            sound(1),
            vec![
                Input::Start { cue: id(1) },
                Input::Stop {
                    cue: id(1),
                    fade_out: Some(FadeSpec {
                        duration: 3.0,
                        ..no_fade()
                    }),
                },
            ],
        ),
        (
            "panicked",
            sound(1),
            vec![Input::Start { cue: id(1) }, Input::PANIC],
        ),
        (
            "timecode",
            cue(1, timecode(1)),
            vec![Input::Start { cue: id(1) }],
        ),
        (
            "start first",
            group_of(1, GroupMode::StartFirstAndEnter, vec![sound(2)]),
            vec![Input::Start { cue: id(1) }],
        ),
    ];
    for (what, c, before) in cases {
        for of in [ScrubOf::Action, ScrubOf::Pass, ScrubOf::PostWait] {
            let mut rig = Rig::panicking(vec![c.clone(), memo(9)]);
            for input in before.clone() {
                rig.at(100, input);
            }
            let state = rig.state(1);
            let said = rig.scrub_of(200, 1, 1.5, of);
            assert!(said.is_empty(), "{what} {of:?}: {said:?}");
            assert_eq!(rig.state(1), state, "{what}");
        }
    }
    // One that is not there any more, too.
    let mut rig = Rig::new(vec![memo(2)]);
    assert!(rig.scrub(0, 1, 1.0).is_empty());
}

#[test]
fn a_wait_ends_and_follows_at_its_moved_end() {
    for mode in [AF, AC] {
        let mut rig = Rig::new(vec![timed(wait(1, 10.0), 0.0, 0.0, mode), memo(2)]);
        rig.start(0, 1);
        assert!(rig.scrub(1000, 1, 9.0).is_empty());
        assert_eq!(rig.row(1, 1000), Some((9000, Some(1000))));
        // Back again, then past its end.
        rig.scrub(1500, 1, 5.0);
        assert_eq!(rig.row(1, 1600), Some((5100, Some(4900))));
        assert!(started(&mut rig, 1500, 4000).is_empty(), "{mode:?}");
        assert_eq!(
            starts(&rig.scrub(4000, 1, 99.0)),
            [(id(2), 4000)],
            "{mode:?}"
        );
        assert_eq!(rig.state(1), CueState::Idle);
        assert!(started(&mut rig, 4010, 15_000).is_empty(), "{mode:?}");
    }
}

#[test]
fn a_paused_wait_stays_at_its_end_and_follows_on_the_resume() {
    let mut rig = Rig::new(vec![timed(wait(1, 10.0), 0.0, 0.0, AF), memo(2)]);
    rig.start(0, 1);
    rig.pause(1000, 1);
    assert!(rig.scrub(2000, 1, 20.0).is_empty());
    assert_eq!(rig.row(1, 3000), Some((10_000, Some(0))));
    assert!(started(&mut rig, 2000, 5000).is_empty());
    assert_eq!(starts(&rig.resume(5000, 1)), [(id(2), 5000)]);
}

#[test]
fn a_post_wait_is_moved_by_its_own_count_alone() {
    let mut rig = Rig::new(vec![timed(memo(1), 0.0, 10.0, AC), memo(2)]);
    rig.start(0, 1);
    assert_eq!(rig.state(1), CueState::PostWaiting);
    // What counts another time is not it.
    assert!(rig.scrub(1000, 1, 9.0).is_empty());
    rig.scrub_of(1000, 1, 8.0, ScrubOf::PostWait);
    let post = |rig: &Rig, at| rig.timer(1, Timer::PostWait, at);
    assert_eq!(post(&rig, 1000), Some((8000, Some(2000))));
    rig.pause(2000, 1);
    rig.scrub_of(2500, 1, 99.0, ScrubOf::PostWait);
    assert_eq!(post(&rig, 2600), Some((10_000, Some(0))));
    assert!(started(&mut rig, 2500, 5000).is_empty());
    assert_eq!(starts(&rig.resume(5000, 1)), [(id(2), 5000)]);
    // A cue still in its action has no post-wait to move, though one counts.
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 10.0, AC), memo(2)]);
    rig.start(0, 1);
    rig.scrub_of(1000, 1, 10.0, ScrubOf::PostWait);
    assert_eq!(started(&mut rig, 1000, 12_000), [(id(2), 10_000)]);
}

/// A Fade of cue 1's master over 10 s, evenly.
fn even_fade(n: u128, stop: bool) -> Cue {
    let CueKind::Fade { mut levels, .. } = fade(1) else {
        panic!()
    };
    levels.master_db = Some(SILENCE_DB);
    let mut kind = fade(1);
    if let CueKind::Fade {
        duration,
        curve,
        stop_target_when_done,
        ..
    } = &mut kind
    {
        *duration = 10.0;
        *curve = FadeCueCurve::like(FadeCurve::Linear);
        *stop_target_when_done = stop;
    }
    cue(n, kind)
}

#[test]
fn a_fades_target_has_at_once_the_level_of_the_new_point() {
    let master = LevelParam::Master;
    let mut rig = Rig::new(vec![sound(1), even_fade(2, true)]);
    rig.start(0, 1);
    rig.start(1000, 2);
    let near = |a: Option<f32>, b: f32| (a.unwrap() - b).abs() < 1e-4;
    assert!(near(rig.level(1, master, 3000), 0.8));
    for (now, to, level) in [(3000, 7.0, 0.3), (4000, 2.0, 0.8)] {
        let out = rig.scrub(now, 2, to);
        assert!(near(rig.level(1, master, now + 10), level - 1e-3), "{to}");
        // At once, then the rest of the way, arriving with the action's end.
        let ramps: Vec<_> = (out.iter())
            .filter_map(|a| match a {
                Action::Ramp { at, frames, .. } => Some((*at, *frames)),
                _ => None,
            })
            .collect();
        // The step takes 10 ms, and the rest goes on from its end.
        let left = 10_000 - (to * 1000.0) as SampleTime;
        assert_eq!(ramps, [(now, 10), (now + 10, left - 10)], "{to}");
        assert!(near(rig.level(1, master, now + left), 0.0), "{to}");
    }
    // Paused, the level moves and waits there.
    rig.pause(5000, 2);
    rig.scrub(5500, 2, 5.0);
    assert!(near(rig.level(1, master, 9000), 0.5));
    rig.resume(9000, 2);
    assert!(near(rig.level(1, master, 9000), 0.5));
    assert!(near(rig.level(1, master, 14_000), 0.0));
    // At its end it does what it does there.
    let done = rig.scrub(10_000, 2, 10.0);
    assert_eq!(voice_stops(&done).len(), 1, "{done:?}");
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_fade_gives_no_level_back_that_another_has_taken_over() {
    let mut rig = Rig::new(vec![sound(1), even_fade(2, false), even_fade(3, false)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.start(5000, 3);
    let out = rig.scrub(6000, 2, 0.0);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn messages_sent_over_a_time_go_on_with_one_for_the_new_point() {
    let mut c = crate::network::network(1);
    if let CueKind::Network { send, .. } = &mut c.kind {
        (send.duration, send.fps) = (10.0, 10);
    }
    let mut rig = Rig::new(vec![c]);
    let sends = |actions: &[Action]| -> Vec<SampleTime> {
        (actions.iter())
            .filter_map(|a| match a {
                Action::SendNetwork { at, .. } => Some(*at),
                _ => None,
            })
            .collect()
    };
    rig.start(0, 1);
    for now in (10..1050).step_by(10) {
        rig.tick(now);
    }
    assert_eq!(sends(&rig.scrub(1050, 1, 9.0)), [1050]);
    let rest: Vec<SampleTime> = (1060..3000)
        .step_by(10)
        .flat_map(|now| sends(&rig.tick(now)))
        .collect();
    assert_eq!(rest, (1150..=2050).step_by(100).collect::<Vec<_>>());
    assert_eq!(rig.state(1), CueState::Idle);
}

/// A timeline of a 10 s sound, a 4 s one 5 s in, and a command 6 s in, known to last so.
fn timeline() -> Rig {
    let start = |n| {
        cue(
            n,
            CueKind::Start {
                target: Some(id(9)),
            },
        )
    };
    let children = vec![
        sound(11),
        timed(sound(12), 5.0, 0.0, DNC),
        timed(start(13), 6.0, 0.0, DNC),
    ];
    let group = timed(group_of(1, GroupMode::Timeline, children), 0.0, 0.0, AF);
    let mut rig = Rig::new(vec![group, memo(2), memo(9)]);
    let lengths = vec![(id(11), Some(10_000)), (id(12), Some(4000))];
    rig.at(0, Input::CueLengths { lengths });
    rig
}

#[test]
fn a_timeline_takes_its_children_to_where_they_are_at_that_time() {
    let mut rig = timeline();
    rig.start(0, 1);
    rig.lasts(0, 11, 10_000);
    // Into the second sound, past the command: it is not sent.
    let out = rig.scrub(1000, 1, 7.0);
    assert_eq!(moves(&out), [(id(11), 1000, 7000, SeekOf::Action)]);
    assert_eq!(plays(&out), [(id(12), 1000, 2000)]);
    assert!(starts(&out).iter().all(|(c, _)| *c != id(9)), "{out:?}");
    assert_eq!(rig.state(13), CueState::Idle);
    assert_eq!(rig.row(1, 1000).unwrap().0, 7000);
    rig.lasts(1000, 11, 10_000);
    rig.lasts(1000, 12, 4000);
    // Before both: the second waits again, and the command comes when it is due.
    let out = rig.scrub(2000, 1, 4.0);
    assert_eq!(moves(&out), [(id(11), 2000, 4000, SeekOf::Action)]);
    assert_eq!(voice_stops(&out).len(), 1);
    assert_eq!(rig.state(12), CueState::PreWaiting);
    rig.lasts(2000, 11, 10_000);
    assert_eq!(rig.state(1), CueState::Running);
    let out: Vec<_> = (2010..=4000)
        .step_by(10)
        .flat_map(|t| rig.tick(t))
        .collect();
    assert_eq!(plays(&out), [(id(12), 3000, 0)]);
    assert!(starts(&out).contains(&(id(9), 4000)), "{out:?}");
}

#[test]
fn a_timeline_moved_to_its_end_ends_with_its_children_and_follows_once() {
    let mut rig = timeline();
    rig.start(0, 1);
    rig.lasts(0, 11, 10_000);
    let out = rig.scrub(1000, 1, 10.0);
    assert!(starts(&out).is_empty(), "{out:?}");
    let out = rig.lasts(1000, 11, 10_000);
    assert_eq!(starts(&out), [(id(2), 1000)], "{out:?}");
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_paused_timeline_stays_paused_with_all_it_plays_there() {
    let mut rig = timeline();
    rig.start(0, 1);
    rig.lasts(0, 11, 10_000);
    rig.pause(1000, 1);
    rig.scrub(2000, 1, 7.0);
    for n in [1, 11, 12] {
        assert_eq!(rig.state(n), CueState::Paused, "{n}");
    }
    assert_eq!(rig.row(1, 9000).unwrap().0, 7000);
    let out = rig.resume(9000, 1);
    // The one that had not sounded yet starts there, without a sound before the resume.
    let on: Vec<_> = (out.iter())
        .filter_map(|a| match a {
            Action::ResumeVoice { cue, offset, .. } | Action::StartVoice { cue, offset, .. } => {
                Some((*cue, *offset))
            }
            _ => None,
        })
        .collect();
    assert_eq!(on, [(id(11), 7000), (id(12), 2000)], "{out:?}");
}

#[test]
fn a_child_passed_over_in_a_paused_timeline_stands_at_its_end() {
    let mut rig = timeline();
    rig.start(0, 1);
    rig.lasts(0, 11, 10_000);
    (1..=600).for_each(|t| drop(rig.tick(t * 10)));
    rig.lasts(5000, 12, 4000);
    rig.pause(6000, 1);
    let out = rig.scrub(7000, 1, 9.5);
    let to = [
        (id(11), 7000, 9500, SeekOf::Action),
        (id(12), 7000, 4000, SeekOf::Action),
    ];
    assert_eq!(moves(&out), to);
}

/// Three sounds of 10 s one after the other, then a memo.
fn playlist(crossfade: f64) -> Rig {
    let mut group = group_of(1, PLAYLIST, vec![sound(11), sound(12), sound(13)]);
    if let CueKind::Group { crossfade: c, .. } = &mut group.kind {
        (c.on, c.duration) = (crossfade > 0.0, crossfade);
    }
    let mut rig = Rig::new(vec![timed(group, 0.0, 0.0, AF), memo(2)]);
    let lengths = (11..=13).map(|n| (id(n), Some(10_000))).collect();
    rig.at(0, Input::CueLengths { lengths });
    rig.start(0, 1);
    rig.lasts(0, 11, 10_000);
    rig
}

#[test]
fn a_playlist_plays_the_child_that_time_falls_in() {
    let mut rig = playlist(0.0);
    // In the child it plays.
    let out = rig.scrub(1000, 1, 6.0);
    assert_eq!(moves(&out), [(id(11), 1000, 6000, SeekOf::Action)]);
    rig.lasts(1000, 11, 10_000);
    // In the last one.
    let out = rig.scrub(2000, 1, 23.0);
    assert_eq!(plays(&out), [(id(13), 2000, 3000)]);
    assert_eq!(voice_stops(&out).len(), 1);
    rig.lasts(2000, 13, 10_000);
    // Back to the second: the third comes after it.
    let out = rig.scrub(3000, 1, 19.0);
    assert_eq!(plays(&out), [(id(12), 3000, 9000)]);
    rig.lasts(3000, 12, 10_000);
    let out: Vec<_> = (3010..=4010)
        .step_by(10)
        .flat_map(|t| rig.tick(t))
        .collect();
    assert_eq!(plays(&out), [(id(13), 4000, 0)]);
    assert_eq!(rig.state(1), CueState::Running);
    // Its end is the group's, which follows once.
    let out = rig.scrub(5000, 1, 30.0);
    assert_eq!(starts(&out), [(id(2), 5000)], "{out:?}");
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_paused_playlist_plays_from_the_point_on_its_resume() {
    let mut rig = playlist(0.0);
    rig.pause(1000, 1);
    assert!(plays(&rig.scrub(2000, 1, 23.0)).is_empty());
    assert!(plays(&rig.scrub(2100, 1, 14.0)).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    assert_eq!(plays(&rig.resume(3000, 1)), [(id(12), 3000, 4000)]);
    // At its end it ends on the resume, though nothing was left to end as it was moved there.
    let mut rig = playlist(0.0);
    rig.pause(1000, 1);
    rig.scrub(1500, 1, 14.0);
    assert!(starts(&rig.scrub(2000, 1, 30.0)).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    assert_eq!(starts(&rig.resume(3000, 1)), [(id(2), 3000)]);
}

#[test]
fn a_crossfading_playlist_goes_on_crossfading_from_the_point() {
    // Steps of 8 s: the third child starts 16 s in.
    let mut rig = playlist(2.0);
    let out = rig.scrub(1000, 1, 15.0);
    assert_eq!(plays(&out), [(id(12), 1000, 7000)], "{out:?}");
    rig.lasts(1000, 12, 10_000);
    let out: Vec<_> = (1010..=2500)
        .step_by(10)
        .flat_map(|t| rig.tick(t))
        .collect();
    assert_eq!(plays(&out), [(id(13), 2000, 0)]);
    // Back while the two cross: one child plays.
    let out = rig.scrub(2600, 1, 3.0);
    assert_eq!(plays(&out), [(id(11), 2600, 3000)]);
    assert_eq!(voice_stops(&out).len(), 2, "{out:?}");
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn a_group_in_a_group_is_moved_with_it() {
    let inner = group_of(20, PLAYLIST, vec![wait(21, 4.0), wait(22, 4.0)]);
    let outer = group_of(1, GroupMode::Timeline, vec![wait(11, 20.0), inner]);
    let mut rig = Rig::new(vec![outer]);
    rig.start(0, 1);
    rig.scrub(1000, 1, 5.0);
    assert_eq!(rig.state(21), CueState::Idle);
    assert_eq!(rig.row(22, 1000), Some((1000, Some(3000))));
    // Past the inner one, and back into it.
    rig.scrub(2000, 1, 12.0);
    assert_eq!(rig.state(20), CueState::Idle);
    rig.scrub(3000, 1, 2.0);
    assert_eq!(rig.row(21, 3000), Some((2000, Some(2000))));
    assert_eq!(rig.row(11, 3000), Some((2000, Some(18_000))));
}

#[test]
fn a_preview_is_moved_alone() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.preview(0, 1);
    let out = rig.scrub(1000, 1, 4.0);
    assert_eq!(moves(&out), [(id(1), 1000, 4000, SeekOf::Action)]);
    assert_eq!(rig.state(1), CueState::Idle);
    // Beside the show's run, whose row it is, the preview stays.
    rig.start(2000, 1);
    let run = rig.run(1);
    let out = rig.scrub(3000, 1, 2.0);
    assert!(
        matches!(out[..], [Action::SeekVoice { from, .. }] if from == run),
        "{out:?}"
    );
}

#[test]
fn a_stop_of_everything_after_a_scrub_leaves_nothing() {
    for what in [Input::StopAll, Input::HardStopAll, Input::ResetAll] {
        let mut rig = timeline();
        rig.start(0, 1);
        rig.scrub(1000, 1, 7.0);
        rig.at(1000, what.clone());
        for n in [1, 11, 12, 13] {
            assert_eq!(rig.state(n), CueState::Idle, "{what:?} {n}");
        }
        assert!(started(&mut rig, 1010, 20_000).is_empty(), "{what:?}");
    }
}

/// A Fade of cue 9's master to silence over 4 s, evenly.
fn short_fade(n: u128, pre_wait: f64, stop: bool) -> Cue {
    let mut c = timed(even_fade(n, stop), pre_wait, 0.0, DNC);
    if let CueKind::Fade {
        duration, target, ..
    } = &mut c.kind
    {
        (*duration, *target) = (4.0, Some(id(9)));
    }
    c
}

/// `group` with the sound 9 beside it, both started, and the clock on 2 s: the Fade in the group
/// is half way.
fn beside(group: Cue) -> Rig {
    let mut rig = Rig::new(vec![timed(group, 0.0, 0.0, AF), memo(2), sound(9)]);
    rig.start(0, 9);
    rig.start(0, 1);
    (1..=200).for_each(|t| drop(rig.tick(t * 10)));
    assert!((heard(&rig, 2000) - 0.5).abs() < 0.01);
    rig
}

/// The master of cue 9, which a Fade moves.
fn heard(rig: &Rig, at: SampleTime) -> f32 {
    rig.level(9, LevelParam::Master, at).unwrap()
}

/// The groups a 4 s Fade can be passed over in, with a time in them past it.
fn with_a_fade(stop: bool) -> Vec<(&'static str, Cue, f64)> {
    let fade = || short_fade(11, 0.0, stop);
    let list = |n, last: Cue| group_of(n, PLAYLIST, vec![fade(), last]);
    let after = || wait(13, 10.0);
    let chain = GroupMode::StartFirstAndGoToNext;
    vec![
        ("playlist", list(1, after()), 6.0),
        (
            "timeline",
            group_of(1, GroupMode::Timeline, vec![fade(), after()]),
            6.0,
        ),
        (
            "playlist in a playlist",
            group_of(1, PLAYLIST, vec![list(20, wait(12, 1.0)), after()]),
            6.0,
        ),
        (
            "playlist in a timeline",
            group_of(1, GroupMode::Timeline, vec![list(20, after())]),
            6.0,
        ),
        (
            "timeline two deep",
            group_of(
                1,
                PLAYLIST,
                vec![
                    group_of(
                        20,
                        PLAYLIST,
                        vec![group_of(21, GroupMode::Timeline, vec![fade()])],
                    ),
                    after(),
                ],
            ),
            6.0,
        ),
        (
            "start first in a playlist",
            group_of(
                1,
                PLAYLIST,
                vec![group_of(20, chain, vec![fade()]), after()],
            ),
            6.0,
        ),
    ]
}

#[test]
fn a_fade_under_way_that_is_passed_has_done_what_it_does() {
    for (what, group, to) in with_a_fade(false) {
        let mut rig = beside(group);
        let out = rig.scrub(2000, 1, to);
        assert!(voice_stops(&out).is_empty(), "{what}: {out:?}");
        rig.tick(2010);
        assert!(heard(&rig, 2010) < 1e-3, "{what}");
        assert_eq!(rig.state(11), CueState::Idle, "{what}");
        assert_eq!(rig.state(13), CueState::Running, "{what}");
        // Gone by then, it is not moved again, and its group is over with what plays.
        let _ = started(&mut rig, 2020, 9000);
        assert!(heard(&rig, 9000) < 1e-3, "{what}");
    }
    for (what, group, to) in with_a_fade(true) {
        let mut rig = beside(group);
        let out = rig.scrub(2000, 1, to);
        assert_eq!(voice_stops(&out).len(), 1, "{what}: {out:?}");
        assert_eq!(rig.state(9), CueState::Idle, "{what}");
        assert_eq!(rig.state(13), CueState::Running, "{what}");
        let follows = started(&mut rig, 2010, 20_000);
        let second = follows.iter().filter(|(cue, _)| *cue == id(2)).count();
        assert_eq!(second, 1, "{what}: {follows:?}");
        assert_eq!(rig.state(1), CueState::Idle, "{what}");
    }
}

#[test]
fn a_fade_passed_while_paused_stops_its_target_on_the_resume_alone() {
    for (what, group, to) in with_a_fade(true) {
        for back in [None, Some(1.0)] {
            let mut rig = beside(group.clone());
            rig.pause(2000, 1);
            // Past it, and further.
            for (now, to) in [(2100, to), (2200, to + 1.0)] {
                let out = rig.scrub(now, 1, to);
                assert!(voice_stops(&out).is_empty(), "{what}: {out:?}");
                assert!(heard(&rig, now + 10) < 1e-3, "{what}");
            }
            assert!(started(&mut rig, 2210, 3000).is_empty(), "{what}");
            assert_eq!(rig.state(9), CueState::Running, "{what}");
            let Some(back) = back else {
                let out = rig.resume(3000, 1);
                assert_eq!(voice_stops(&out).len(), 1, "{what}: {out:?}");
                assert_eq!(rig.state(13), CueState::Running, "{what}");
                let follows = started(&mut rig, 3010, 20_000);
                let second = follows.iter().filter(|(cue, _)| *cue == id(2)).count();
                assert_eq!(second, 1, "{what}: {follows:?}");
                continue;
            };
            // Back in it, it has the level of that time, or begins again from it, and stops its
            // target at its own end.
            rig.scrub(3000, 1, back);
            let level = heard(&rig, 3010);
            let anew = what.starts_with("start first");
            let want = if anew { 1.0 } else { 0.75 };
            assert!((level - want).abs() < 0.01, "{what}: {level}");
            let mut stops = voice_stops(&rig.resume(4000, 1)).len();
            (401..700).for_each(|t| stops += voice_stops(&rig.tick(t * 10)).len());
            assert_eq!((stops, rig.state(9)), (0, CueState::Fading), "{what}");
            let out: Vec<_> = (700..=710).flat_map(|t| rig.tick(t * 10)).collect();
            assert_eq!(voice_stops(&out).len(), 1, "{what}: {out:?}");
            assert_eq!(rig.state(9), CueState::Idle, "{what}");
        }
    }
}

#[test]
fn a_fade_that_starts_after_the_new_time_gives_its_levels_back() {
    let fade = || short_fade(11, 0.0, true);
    let list = |children| group_of(20, PLAYLIST, children);
    let groups = [
        ("playlist", vec![wait(10, 1.0), fade(), wait(13, 9.0)]),
        (
            "nested",
            vec![wait(10, 1.0), list(vec![fade(), wait(13, 9.0)])],
        ),
        (
            "start first",
            vec![
                wait(10, 1.0),
                group_of(20, GroupMode::StartFirstAndGoToNext, vec![fade()]),
            ],
        ),
    ];
    for (what, children) in groups {
        for pause in [false, true] {
            let group = group_of(1, PLAYLIST, children.clone());
            let mut rig = Rig::new(vec![group, sound(9)]);
            rig.start(0, 9);
            rig.start(0, 1);
            (1..=300).for_each(|t| drop(rig.tick(t * 10)));
            if pause {
                rig.pause(3000, 1);
                // Past it and back before it, all is as before the Fade.
                rig.scrub(3000, 1, 9.0);
            }
            rig.scrub(3010, 1, 0.5);
            assert!((heard(&rig, 3030) - 1.0).abs() < 1e-3, "{what} {pause}");
            if pause {
                assert!(voice_stops(&rig.resume(3030, 1)).is_empty(), "{what}");
            }
            assert_eq!(rig.state(9), CueState::Running, "{what} {pause}");
            assert_eq!(rig.state(10), CueState::Running, "{what} {pause}");
        }
    }
}

#[test]
fn a_child_a_passed_fade_stops_is_as_it_would_be_by_then() {
    // (the children beside the Fade of 1 to 5 s, its target, whether it and cue 12 play at 8 s)
    let fade = |target| {
        let mut c = short_fade(11, 1.0, true);
        if let CueKind::Fade { target: t, .. } = &mut c.kind {
            *t = Some(id(target));
        }
        c
    };
    let list = |a: Cue, b: Cue| group_of(20, PLAYLIST, vec![a, b]);
    let cases = [
        ("a sound beside it", sound(21), (false, false)),
        (
            "the child of a playlist",
            list(sound(21), sound(12)),
            (false, false),
        ),
        (
            "one due before the end",
            list(wait(12, 4.0), sound(21)),
            (false, false),
        ),
        (
            "one due after the end",
            list(wait(12, 6.0), sound(21)),
            (true, false),
        ),
        (
            "one over before the end",
            list(wait(21, 3.0), sound(12)),
            (false, true),
        ),
    ];
    for (what, other, plays) in cases {
        for pause in [false, true] {
            let children = vec![other.clone(), fade(21), wait(13, 20.0)];
            let mut rig = Rig::new(vec![group_of(1, GroupMode::Timeline, children)]);
            let lengths = vec![(id(21), Some(20_000)), (id(12), Some(20_000))];
            rig.at(0, Input::CueLengths { lengths });
            rig.start(0, 1);
            (1..=200).for_each(|t| drop(rig.tick(t * 10)));
            if pause {
                rig.pause(2000, 1);
            }
            rig.scrub(2000, 1, 8.0);
            if pause {
                rig.resume(3000, 1);
            }
            rig.tick(3010);
            let on = (rig.state(21).is_active(), rig.state(12).is_active());
            assert_eq!(on, plays, "{what}, paused: {pause}");
            assert_eq!(rig.state(13), CueState::Running, "{what}");
        }
    }
}

#[test]
fn a_child_disarmed_since_it_started_is_moved_and_not_taken_to_its_start() {
    let children = vec![short_fade(11, 0.0, false), wait(13, 10.0)];
    let mut rig = beside(group_of(1, GroupMode::Timeline, children));
    rig.find_mut(11).armed = false;
    rig.scrub(2000, 1, 3.0);
    assert!((heard(&rig, 2010) - 0.25).abs() < 0.01);
}
