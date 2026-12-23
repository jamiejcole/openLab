// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Seek (a click in a cue's waveform moves where it plays, CUE-05 load to time). Virtual sample
//! clock at 1 kHz: one second is 1000 samples, and a file position of 1.5 s is frame 1500.

use crate::common::*;
use openlab_core::*;

use ContinueMode::{AutoContinue as AC, AutoFollow as AF, DoNotContinue as DNC};

impl Rig {
    fn seek(&mut self, now: SampleTime, n: u128, seconds: f64) -> Vec<Action> {
        self.at(
            now,
            Input::Seek {
                cue: id(n),
                position: seconds,
            },
        )
    }
}

/// The `SeekVoice` actions: `(run, from, at, position)`.
fn seeks(actions: &[Action]) -> Vec<(RunId, RunId, SampleTime, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::SeekVoice {
                run,
                from,
                at,
                position,
                ..
            } => Some((*run, *from, *at, *position)),
            _ => None,
        })
        .collect()
}

fn stops_or_starts(actions: &[Action]) -> usize {
    actions
        .iter()
        .filter(|a| {
            matches!(
                a,
                Action::StopVoice { .. }
                    | Action::StartVoice { .. }
                    | Action::PauseVoice { .. }
                    | Action::ResumeVoice { .. }
                    | Action::UnloadVoice { .. }
            )
        })
        .count()
}

#[test]
fn idle_cue_click_loads_at_the_point_and_go_plays_from_there() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.0, DNC)]);
    let load = rig.seek(0, 1, 1.5);
    let run = rig.run(1);
    assert_eq!(
        load,
        vec![
            Action::LoadVoiceAt {
                cue: id(1),
                run,
                position: 1500
            },
            Action::StateChanged {
                cue: id(1),
                state: CueState::Loaded,
                at: 0
            }
        ]
    );
    // GO plays the stream loaded there at once: the point clicked is where the sound starts,
    // so the pre-wait is past.
    let start = rig.start(2000, 1);
    assert!(start.contains(&Action::StartVoice {
        cue: id(1),
        run,
        at: 2000,
        offset: 0
    }));
    assert!(
        !start
            .iter()
            .any(|a| matches!(a, Action::LoadVoiceAt { .. } | Action::LoadVoice { .. })),
        "{start:?}"
    );
    // A second click on the loaded cue loads it at the new point instead.
    rig.stop(2100, 1);
    rig.seek(2200, 1, 0.5);
    let again = rig.seek(2300, 1, 0.75);
    assert!(
        again
            .iter()
            .any(|a| matches!(a, Action::UnloadVoice { .. }))
    );
    assert!(
        again
            .iter()
            .any(|a| matches!(a, Action::LoadVoiceAt { position: 750, .. }))
    );
    assert_eq!(rig.state(1), CueState::Loaded);
}

#[test]
fn a_cue_loaded_by_a_click_while_disarmed_plays_from_the_point_once_armed() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.find_mut(1).armed = false;
    let load = rig.seek(0, 1, 0.5);
    assert!(!load.iter().any(|a| matches!(a, Action::LoadVoiceAt { .. })));
    rig.find_mut(1).armed = true;
    let start = rig.start(100, 1);
    let run = rig.run(1);
    let at = start
        .iter()
        .position(|a| {
            *a == Action::LoadVoiceAt {
                cue: id(1),
                run,
                position: 500,
            }
        })
        .expect("loaded at the point");
    let go = start
        .iter()
        .position(|a| matches!(a, Action::StartVoice { offset: 0, .. }))
        .expect("started");
    assert!(at < go, "{start:?}");
}

#[test]
fn playing_cue_click_jumps_there_without_a_stop_or_a_restart() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let old = rig.run(1);
    let moved = rig.seek(400, 1, 2.0);
    let fresh = rig.run(1);
    assert_ne!(fresh, old);
    assert_eq!(seeks(&moved), vec![(fresh, old, 400, 2000)]);
    assert_eq!(stops_or_starts(&moved), 0, "{moved:?}");
    assert!(
        !moved
            .iter()
            .any(|a| matches!(a, Action::StateChanged { .. })),
        "{moved:?}"
    );
    assert_eq!(rig.state(1), CueState::Running);
    // The voice it moved from is no one's: its end report changes nothing.
    let late = rig.at(
        500,
        Input::ActionEnded {
            cue: id(1),
            run: old,
            at: 450,
        },
    );
    assert!(changes(&late, 1).is_empty(), "{late:?}");
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn auto_follow_after_a_click_fires_at_the_new_end_once() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), sound(2)]);
    rig.start(0, 1);
    let old = rig.run(1);
    rig.at(
        0,
        Input::ActionLength {
            cue: id(1),
            run: old,
            frames: 1000,
        },
    );
    assert_eq!(rig.engine.next_deadline(), Some(1000));
    rig.seek(200, 1, 5.0);
    // Until the moved voice's length is known the old end is gone.
    assert_eq!(rig.engine.next_deadline(), None);
    let fresh = rig.run(1);
    rig.at(
        210,
        Input::ActionLength {
            cue: id(1),
            run: fresh,
            frames: 300,
        },
    );
    // Counted from the move: 200 + 300.
    assert_eq!(rig.engine.next_deadline(), Some(500));
    let follow = rig.tick(500);
    assert_eq!(starts(&follow), vec![(id(2), 500)]);
    // The old voice's end (it was moved from before 1000) starts nothing again.
    let stale = rig.at(
        1001,
        Input::ActionEnded {
            cue: id(1),
            run: old,
            at: 1000,
        },
    );
    assert!(starts(&stale).is_empty(), "{stale:?}");
    assert!(starts(&rig.tick(1100)).is_empty());
}

#[test]
fn paused_cue_click_moves_and_stays_paused_and_resume_plays_from_there() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.pause(300, 1);
    let old = rig.run(1);
    let moved = rig.seek(500, 1, 1.0);
    let fresh = rig.run(1);
    assert_eq!(seeks(&moved), vec![(fresh, old, 500, 1000)]);
    assert_eq!(rig.state(1), CueState::Paused);
    assert!(changes(&moved, 1).is_empty(), "{moved:?}");
    let resumed = rig.resume(800, 1);
    let resume = resumed
        .iter()
        .find_map(|a| match a {
            Action::ResumeVoice {
                paused, at, offset, ..
            } => Some((*paused, *at, *offset)),
            _ => None,
        })
        .unwrap();
    // The moved voice resumes from where it was moved to (offset 0 of the moved voice).
    assert_eq!(resume, (fresh, 800, 0));
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn pre_wait_click_ends_the_pre_wait_and_starts_from_the_point_now() {
    let mut rig = Rig::new(vec![timed(sound(1), 2.0, 0.0, DNC)]);
    rig.start(0, 1);
    assert_eq!(rig.state(1), CueState::PreWaiting);
    let run = rig.run(1);
    let now = rig.seek(300, 1, 1.25);
    let load = now
        .iter()
        .position(|a| {
            *a == Action::LoadVoiceAt {
                cue: id(1),
                run,
                position: 1250,
            }
        })
        .expect("loaded at the point");
    let start = now
        .iter()
        .position(|a| {
            *a == Action::StartVoice {
                cue: id(1),
                run,
                at: 300,
                offset: 0,
            }
        })
        .expect("started now");
    assert!(load < start);
    assert_eq!(rig.state(1), CueState::Running);
    // The pre-wait's old end starts nothing more.
    assert!(voice_starts(&rig.tick(2000)).is_empty());
}

#[test]
fn a_click_in_a_paused_pre_wait_starts_the_point_on_the_resume() {
    let mut rig = Rig::new(vec![timed(sound(1), 2.0, 0.0, DNC)]);
    rig.start(0, 1);
    rig.pause(100, 1);
    let moved = rig.seek(200, 1, 0.5);
    assert!(voice_starts(&moved).is_empty(), "{moved:?}");
    assert_eq!(rig.state(1), CueState::Paused);
    let resumed = rig.resume(900, 1);
    assert_eq!(voice_starts(&resumed), vec![(id(1), 900)]);
    assert!(
        resumed
            .iter()
            .any(|a| matches!(a, Action::LoadVoiceAt { position: 500, .. }))
    );
}

#[test]
fn post_wait_click_moves_only_the_sound_and_the_continue_fires_once_on_time() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 2.0, AC), sound(2)]);
    rig.start(0, 1);
    let moved = rig.seek(500, 1, 3.0);
    assert_eq!(seeks(&moved).len(), 1);
    assert_eq!(rig.engine.next_deadline(), Some(2000));
    let cont = rig.tick(2000);
    assert_eq!(starts(&cont), vec![(id(2), 2000)]);
    assert!(starts(&rig.tick(4000)).is_empty());
}

#[test]
fn a_click_after_the_sound_ended_in_the_post_wait_is_ignored() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 2.0, AC), sound(2)]);
    rig.start(0, 1);
    rig.ended(600, 1, 500);
    assert_eq!(rig.state(1), CueState::PostWaiting);
    let click = rig.seek(700, 1, 0.2);
    assert_eq!(
        warnings(&click),
        vec![EngineWarning::LoadIgnored { cue: id(1) }]
    );
    assert!(seeks(&click).is_empty());
    assert_eq!(starts(&rig.tick(2000)), vec![(id(2), 2000)]);
}

#[test]
fn a_click_on_a_stopping_cue_is_ignored_silently_and_one_that_is_not_audio_with_a_warning() {
    let mut rig = Rig::new(vec![sound(1), memo(2)]);
    rig.start(0, 1);
    rig.at(
        100,
        Input::Stop {
            cue: id(1),
            fade_out: Some(FadeSpec {
                duration: 1.0,
                curve: FadeCurve::Linear,
            }),
        },
    );
    let click = rig.seek(200, 1, 0.5);
    assert_eq!(warnings(&click), vec![], "a stopping cue says nothing");
    assert!(seeks(&click).is_empty());
    let memo = rig.seek(200, 2, 0.5);
    assert_eq!(
        warnings(&memo),
        vec![EngineWarning::LoadIgnored { cue: id(2) }]
    );
    let unknown = rig.seek(200, 9, 0.5);
    assert_eq!(
        warnings(&unknown),
        vec![EngineWarning::UnknownCue { cue: id(9) }]
    );
}

#[test]
fn broken_cue_click_loads_nothing_and_stays_broken() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.at(
        0,
        Input::MediaStatus {
            media: MediaRef::new("media/a.wav"),
            status: MediaStatus::Missing,
        },
    );
    let click = rig.seek(10, 1, 0.5);
    assert_eq!(
        warnings(&click),
        vec![EngineWarning::CueBroken { cue: id(1) }]
    );
    assert!(
        !click
            .iter()
            .any(|a| matches!(a, Action::LoadVoiceAt { .. } | Action::SeekVoice { .. }))
    );
    assert_eq!(rig.state(1), CueState::Broken);
    // Broken at run time too: a failed voice is not moved.
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 1.0, AC), sound(2)]);
    rig.start(0, 1);
    rig.failed(100, 1);
    let click = rig.seek(200, 1, 0.5);
    assert_eq!(
        warnings(&click),
        vec![EngineWarning::CueBroken { cue: id(1) }]
    );
    assert!(seeks(&click).is_empty());
}

#[test]
fn a_cue_its_lost_device_left_paused_loads_nothing_while_the_device_is_away() {
    let mut rig = Rig::new(vec![sound(1)]);
    let mapped = PatchResolution::Mapped {
        device: "Interface".into(),
        channels: vec![0, 1],
    };
    let missing = PatchResolution::DeviceMissing {
        device: "Interface".into(),
    };
    rig.at(
        0,
        Input::PatchStatus {
            patch: patch_id(1),
            resolution: mapped.clone(),
        },
    );
    rig.start(10, 1);
    rig.at(
        20,
        Input::PatchStatus {
            patch: patch_id(1),
            resolution: missing,
        },
    );
    let run = rig.run(1);
    rig.at(
        30,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::DeviceLost,
        },
    );
    rig.at(30, Input::DeviceLost);
    assert!(rig.engine.is_lost(id(1)));
    let click = rig.seek(40, 1, 0.5);
    assert_eq!(
        warnings(&click),
        vec![EngineWarning::CueBroken { cue: id(1) }]
    );
    assert!(
        !click
            .iter()
            .any(|a| matches!(a, Action::LoadVoiceAt { .. } | Action::SeekVoice { .. })),
        "{click:?}"
    );
    assert!(rig.engine.is_lost(id(1)));
    // Back: the mark clears and the click loads it there.
    rig.at(
        50,
        Input::PatchStatus {
            patch: patch_id(1),
            resolution: mapped,
        },
    );
    let back = rig.seek(60, 1, 0.5);
    assert!(
        back.iter()
            .any(|a| matches!(a, Action::LoadVoiceAt { position: 500, .. }))
    );
    assert_eq!(rig.state(1), CueState::Loaded);
}

#[test]
fn a_fade_on_the_cue_carries_on_on_the_moved_voice() {
    let mut rig = Rig::new(vec![sound(1), cue(2, fade(1))]);
    rig.start(0, 1);
    rig.start(0, 2);
    let half = rig.level(1, LevelParam::Master, 1000).unwrap();
    let moved = rig.seek(1000, 1, 3.0);
    let fresh = rig.run(1);
    let ramps: Vec<(SampleTime, f32, SampleTime)> = moved
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                run,
                param: LevelParam::Master,
                at,
                gain,
                frames,
                ..
            } if *run == fresh => Some((*at, *gain, *frames)),
            _ => None,
        })
        .collect();
    // On its first sample it has the fade's level there, then goes on to the fade's end.
    assert_eq!(ramps.len(), 2, "{moved:?}");
    assert_eq!((ramps[0].0, ramps[0].2), (1000, 0));
    assert!((ramps[0].1 - half).abs() < 1e-6);
    assert_eq!((ramps[1].0, ramps[1].1, ramps[1].2), (1000, 0.0, 4000));
    // The fade still stops its target when it completes, the moved voice.
    let done = rig.tick(5000);
    assert!(done.iter().any(|a| matches!(
        a,
        Action::StopVoice { run, .. } if *run == fresh
    )));
}

#[test]
fn a_ducked_cue_stays_ducked_after_a_click() {
    let mut ducker = timed(sound(2), 0.0, 0.0, DNC);
    ducker.duck_others = DuckOthers {
        enabled: true,
        db: -12.0,
        duration: 1.0,
    };
    let mut rig = Rig::new(vec![sound(1), ducker]);
    rig.start(0, 1);
    rig.start(0, 2);
    let moved = rig.seek(2000, 1, 3.0);
    let fresh = rig.run(1);
    let ducks: Vec<(f32, SampleTime)> = moved
        .iter()
        .filter_map(|a| match a {
            Action::DuckVoice {
                run, gain, frames, ..
            } if *run == fresh => Some((*gain, *frames)),
            _ => None,
        })
        .collect();
    let want = level_db(-12.0);
    assert_eq!(ducks.len(), 1, "{moved:?}");
    assert!((ducks[0].0 - want).abs() < 1e-4, "{ducks:?}");
    assert_eq!(ducks[0].1, 0);
}

fn level_db(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

#[test]
fn a_pending_devamp_goes_to_the_moved_voice() {
    let mut loop_cue = sound(1);
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut loop_cue.kind
    {
        *last_slice_play_count = 0.into();
    }
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(cue_id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: Default::default(),
        },
    );
    let mut rig = Rig::new(vec![loop_cue, devamp]);
    rig.start(0, 1);
    rig.start(100, 2);
    let moved = rig.seek(200, 1, 0.5);
    let fresh = rig.run(1);
    assert!(moved.contains(&Action::DevampVoice {
        cue: id(1),
        run: fresh,
        at: 200,
        stop: false
    }));
}

#[test]
fn a_group_child_moved_while_its_group_runs_leaves_its_siblings_alone() {
    let mut rig = Rig::new(vec![cue(10, group(vec![sound(1), sound(2)]))]);
    rig.start(0, 10);
    let sibling = rig.run(2);
    let moved = rig.seek(300, 1, 1.0);
    assert!(
        moved.iter().all(|a| match a {
            Action::SeekVoice { cue, .. } => *cue == id(1),
            Action::StateChanged { .. } => false,
            Action::Ramp { cue, .. } | Action::DuckVoice { cue, .. } => *cue == id(1),
            _ => true,
        }),
        "{moved:?}"
    );
    assert_eq!(rig.run(2), sibling);
    assert_eq!(rig.state(10), CueState::Running);
    assert_eq!(rig.state(2), CueState::Running);
}

#[test]
fn previewing_cue_click_jumps_the_preview_and_does_not_end_it() {
    let mut rig = Rig::new(vec![sound(1)]);
    let started = rig.preview(0, 1);
    let old = started
        .iter()
        .find_map(|a| match a {
            Action::PreviewStart { run, .. } => Some(*run),
            _ => None,
        })
        .unwrap();
    let moved = rig.seek(300, 1, 2.0);
    let fresh = rig.engine.preview_run(id(1)).unwrap();
    assert_ne!(fresh, old);
    assert!(fresh.0 >= PREVIEW_RUN_BASE);
    assert!(seeks(&moved).contains(&(fresh, old, 300, 2000)));
    assert!(
        !moved.iter().any(|a| matches!(
            a,
            Action::PreviewChanged { .. } | Action::PreviewStop { .. }
        )),
        "{moved:?}"
    );
    assert!(rig.engine.is_previewing(id(1)));
    // The idle show cue is loaded at the point too.
    assert_eq!(rig.state(1), CueState::Loaded);
    // Stopping the preview stops the moved voice.
    let stop = rig.stop_preview(400, 1);
    assert!(stop.iter().any(|a| matches!(
        a,
        Action::PreviewStop { run, .. } if *run == fresh
    )));
}

#[test]
fn a_burst_of_clicks_moves_one_voice_and_costs_a_go_nothing() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.start(0, 1);
    let mut all = Vec::new();
    for k in 0..200u32 {
        all.extend(rig.seek(100, 1, f64::from(k) / 100.0));
    }
    let moves = seeks(&all);
    assert_eq!(moves.len(), 200);
    // Each move is from the one before: one voice, never several.
    for pair in moves.windows(2) {
        assert_eq!(pair[1].1, pair[0].0);
    }
    assert_eq!(stops_or_starts(&all), 0);
    assert_eq!(rig.state(1), CueState::Running);
    // The budget a GO needs is untouched.
    assert_eq!(starts(&rig.start(100, 2)), vec![(id(2), 100)]);
}

#[test]
fn hostile_positions_are_taken_as_the_file_start_or_its_far_end() {
    let mut rig = Rig::new(vec![sound(1)]);
    for (secs, frame) in [
        (f64::NAN, 0),
        (-3.0, 0),
        (f64::NEG_INFINITY, 0),
        (f64::INFINITY, SampleTime::MAX),
        (1e300, SampleTime::MAX),
    ] {
        let load = rig.seek(0, 1, secs);
        assert!(
            load.iter().any(|a| matches!(
                a,
                Action::LoadVoiceAt { position, .. } if *position == frame
            )),
            "{secs}: {load:?}"
        );
    }
}

// ----- a playing cue follows its patch to another device (AUD-07) -----

impl Rig {
    fn device_moved(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        let run = self.run(n);
        self.at(now, Input::DeviceMoved { cue: id(n), run })
    }
}

/// The `RelocateVoice` actions: `(run, from, at, position)`.
fn relocations(actions: &[Action]) -> Vec<(RunId, RunId, SampleTime, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::RelocateVoice {
                run,
                from,
                at,
                position,
                ..
            } => Some((*run, *from, *at, *position)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_playing_cue_moved_to_another_device_plays_on_in_step_and_follows_once() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), sound(2)]);
    rig.start(0, 1);
    let old = rig.run(1);
    rig.at(
        0,
        Input::ActionLength {
            cue: id(1),
            run: old,
            frames: 1000,
        },
    );
    let moved = rig.device_moved(400, 1);
    let fresh = rig.run(1);
    // Where it is now, no restart, no stop and no state change.
    assert_eq!(relocations(&moved), vec![(fresh, old, 400, 400)]);
    assert_eq!(stops_or_starts(&moved), 0, "{moved:?}");
    assert!(changes(&moved, 1).is_empty(), "{moved:?}");
    assert_eq!(rig.state(1), CueState::Running);
    // The moved voice tells its length counted from the action's start, as before.
    rig.at(
        410,
        Input::ActionLength {
            cue: id(1),
            run: fresh,
            frames: 1000,
        },
    );
    assert_eq!(rig.engine.next_deadline(), Some(1000));
    assert_eq!(starts(&rig.tick(1000)), vec![(id(2), 1000)]);
    // The old voice's end on the old device starts nothing again.
    let stale = rig.at(
        1001,
        Input::ActionEnded {
            cue: id(1),
            run: old,
            at: 1000,
        },
    );
    assert!(starts(&stale).is_empty(), "{stale:?}");
    assert!(starts(&rig.tick(1500)).is_empty());
}

#[test]
fn a_paused_cue_moved_to_another_device_stays_paused_and_resumes_from_where_it_froze() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.pause(300, 1);
    let old = rig.run(1);
    let moved = rig.device_moved(500, 1);
    let fresh = rig.run(1);
    assert_eq!(relocations(&moved), vec![(fresh, old, 500, 300)]);
    assert_eq!(rig.state(1), CueState::Paused);
    let resumed = rig.resume(800, 1);
    let resume = resumed
        .iter()
        .find_map(|a| match a {
            Action::ResumeVoice {
                paused, at, offset, ..
            } => Some((*paused, *at, *offset)),
            _ => None,
        })
        .unwrap();
    assert_eq!(resume, (fresh, 800, 300));
    assert_eq!(rig.state(1), CueState::Running);
}

// ----- a playing cue follows an edit to its slices or play counts -----

impl Rig {
    fn plan_edited(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        let run = self.run(n);
        self.at(now, Input::PlanEdited { cue: id(n), run })
    }
}

/// A plan edited while the cue plays replaces its voice in step, as a device move does: a fresh
/// run where it is now, no stop, no state change. The old length is forgotten: the new plan
/// may loop until devamped, so nothing ends the action at the old end.
#[test]
fn a_plan_edited_while_playing_moves_the_voice_in_step_and_forgets_its_length() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), sound(2)]);
    rig.start(0, 1);
    let old = rig.run(1);
    rig.at(
        0,
        Input::ActionLength {
            cue: id(1),
            run: old,
            frames: 1000,
        },
    );
    let moved = rig.plan_edited(400, 1);
    let fresh = rig.run(1);
    assert_eq!(relocations(&moved), vec![(fresh, old, 400, 400)]);
    assert_eq!(stops_or_starts(&moved), 0, "{moved:?}");
    assert!(changes(&moved, 1).is_empty(), "{moved:?}");
    assert_eq!(rig.engine.next_deadline(), None);
    assert!(starts(&rig.tick(1500)).is_empty(), "the old end is gone");
    assert_eq!(rig.state(1), CueState::Running);
    // A finite new plan's length is told by the moved voice and kept.
    rig.at(
        1510,
        Input::ActionLength {
            cue: id(1),
            run: fresh,
            frames: 2000,
        },
    );
    assert_eq!(starts(&rig.tick(2000)), vec![(id(2), 2000)]);
}

/// Paused: the plan edit moves the voice, which stays paused, and forgets the old length (a
/// device move keeps it: its plan is the same); the resumed voice tells the new one.
#[test]
fn a_plan_edited_while_paused_forgets_the_length_and_resumes_where_it_froze() {
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), sound(2)]);
    rig.start(0, 1);
    let old = rig.run(1);
    rig.at(
        0,
        Input::ActionLength {
            cue: id(1),
            run: old,
            frames: 1000,
        },
    );
    rig.pause(300, 1);
    let moved = rig.plan_edited(500, 1);
    let fresh = rig.run(1);
    assert_eq!(relocations(&moved), vec![(fresh, old, 500, 300)]);
    assert_eq!(rig.state(1), CueState::Paused);
    rig.resume(800, 1);
    // 300 frames had played; the old length would end it on 1500.
    assert!(starts(&rig.tick(1600)).is_empty(), "the old end is gone");
    assert_eq!(rig.state(1), CueState::Running);
}

/// A moved voice's plan edited before it takes over (a device move then an edit, or a paused
/// device move of a voice with an edit waiting): the length the move told is forgotten,
/// playing or paused, so the action does not end there; the voice tells the new one. A stale
/// run's is ignored.
#[test]
fn a_length_made_unknown_is_forgotten_playing_or_paused() {
    for paused in [false, true] {
        let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AF), sound(2)]);
        rig.start(0, 1);
        let old = rig.run(1);
        let told = |run| Input::ActionLength {
            cue: id(1),
            run,
            frames: 1000,
        };
        rig.at(0, told(old));
        if paused {
            rig.pause(300, 1);
        }
        rig.device_moved(400, 1);
        let fresh = rig.run(1);
        rig.at(400, told(fresh));
        let stale = rig.at(
            410,
            Input::ActionLengthUnknown {
                cue: id(1),
                run: old,
            },
        );
        assert!(stale.is_empty(), "{stale:?}");
        if !paused {
            assert_eq!(
                rig.engine.next_deadline(),
                Some(1000),
                "a stale run's is ignored"
            );
        }
        rig.at(
            420,
            Input::ActionLengthUnknown {
                cue: id(1),
                run: fresh,
            },
        );
        assert_eq!(rig.engine.next_deadline(), None, "paused {paused}");
        if paused {
            rig.resume(500, 1);
        }
        assert!(
            starts(&rig.tick(2000)).is_empty(),
            "paused {paused}: the old end is gone"
        );
        assert_eq!(rig.state(1), CueState::Running, "paused {paused}");
        rig.at(
            2010,
            Input::ActionLength {
                cue: id(1),
                run: fresh,
                frames: 3000,
            },
        );
        assert_eq!(rig.state(1), CueState::Running, "paused {paused}");
    }
}

/// A plan edit while a devamp waits for its answer is held for it, as a device move is; the
/// leave stays where the answer put it.
#[test]
fn a_plan_edit_during_a_devamp_waits_for_its_answer() {
    let mut rig = devamped_loop();
    let run = rig.run(1);
    let held = rig.plan_edited(200, 1);
    assert!(relocations(&held).is_empty(), "{held:?}");
    let answered = rig.at(
        210,
        Input::DevampScheduled {
            cue: id(1),
            run,
            at: 900,
        },
    );
    assert_eq!(relocations(&answered).len(), 1, "{answered:?}");
    assert_eq!(rig.engine.next_deadline(), Some(900));
}

#[test]
fn a_fade_in_progress_carries_over_to_the_moved_voice() {
    let mut rig = Rig::new(vec![sound(1), cue(2, fade(1))]);
    rig.start(0, 1);
    rig.start(0, 2);
    let half = rig.level(1, LevelParam::Master, 1000).unwrap();
    let moved = rig.device_moved(1000, 1);
    let fresh = rig.run(1);
    let ramps: Vec<(SampleTime, f32, SampleTime)> = moved
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                run,
                param: LevelParam::Master,
                at,
                gain,
                frames,
                ..
            } if *run == fresh => Some((*at, *gain, *frames)),
            _ => None,
        })
        .collect();
    assert_eq!(ramps.len(), 2, "{moved:?}");
    assert!((ramps[0].1 - half).abs() < 1e-6);
    assert_eq!((ramps[1].0, ramps[1].1, ramps[1].2), (1000, 0.0, 4000));
}

/// A looping cue whose Devamp cue starts the next cue as it leaves the loop.
fn devamped_loop() -> Rig {
    let mut loop_cue = sound(1);
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut loop_cue.kind
    {
        *last_slice_play_count = 0.into();
    }
    let devamp = cue(
        3,
        CueKind::Devamp {
            target: Some(cue_id(1)),
            start_next_cue: true,
            stop_target_when_slice_ends: false,
            devamp_mode: Default::default(),
        },
    );
    let mut rig = Rig::new(vec![loop_cue, devamp, sound(4)]);
    rig.start(0, 1);
    rig.start(100, 3);
    rig
}

/// Review rounds 1 and 2: a move while a devamp is sent and not yet answered waits for the
/// answer (about one block): until then only the audio side knows where the voice is in its
/// loop. Scheduled, the move is made at once; the leave deadline stays where the answer put it
/// and no devamp is sent again (the binary gives the moved voice the same leave), so the next
/// cue starts once, on the leave sample. A move once it is scheduled is made at once too.
#[test]
fn a_move_during_a_devamp_waits_only_for_its_answer_and_keeps_the_leave() {
    let mut rig = devamped_loop();
    let run = rig.run(1);
    let held = rig.device_moved(200, 1);
    assert!(relocations(&held).is_empty(), "{held:?}");
    assert_eq!(rig.run(1), run);
    let answered = rig.at(
        210,
        Input::DevampScheduled {
            cue: id(1),
            run,
            at: 900,
        },
    );
    let moved = relocations(&answered);
    assert_eq!(moved.len(), 1, "{answered:?}");
    assert_eq!((moved[0].1, moved[0].2), (run, 210));
    assert!(
        !answered
            .iter()
            .any(|a| matches!(a, Action::DevampVoice { .. })),
        "{answered:?}"
    );
    assert_eq!(rig.engine.next_deadline(), Some(900));
    // Scheduled, a later move goes at once too.
    let again = rig.device_moved(300, 1);
    assert_eq!(relocations(&again).len(), 1, "{again:?}");
    assert!(
        !again
            .iter()
            .any(|a| matches!(a, Action::DevampVoice { .. }))
    );
    let left = rig.tick(900);
    assert_eq!(starts(&left), vec![(id(4), 900)]);
    assert!(starts(&rig.tick(2000)).is_empty());
}

/// The same, the devamp then ignored (no loop to leave): the held move is made then.
#[test]
fn a_move_during_a_devamp_that_is_then_ignored_is_made_then() {
    let mut rig = devamped_loop();
    let run = rig.run(1);
    assert!(relocations(&rig.device_moved(200, 1)).is_empty());
    let ignored = rig.at(250, Input::DevampIgnored { cue: id(1), run });
    let moved = relocations(&ignored);
    assert_eq!(moved.len(), 1, "{ignored:?}");
    assert_eq!((moved[0].1, moved[0].2), (run, 250));
    assert!(starts(&ignored).is_empty());
}

/// A held move is dropped with the run: a stop before the devamp is done moves nothing.
#[test]
fn a_move_held_for_a_devamp_is_dropped_by_a_stop() {
    let mut rig = devamped_loop();
    let run = rig.run(1);
    rig.device_moved(200, 1);
    rig.stop(300, 1);
    let late = rig.at(350, Input::DevampIgnored { cue: id(1), run });
    assert!(relocations(&late).is_empty(), "{late:?}");
}

#[test]
fn a_ducked_cue_moved_to_another_device_stays_ducked() {
    let mut ducker = timed(sound(2), 0.0, 0.0, DNC);
    ducker.duck_others = DuckOthers {
        enabled: true,
        db: -12.0,
        duration: 1.0,
    };
    let mut rig = Rig::new(vec![sound(1), ducker]);
    rig.start(0, 1);
    rig.start(0, 2);
    let moved = rig.device_moved(2000, 1);
    let fresh = rig.run(1);
    assert!(
        moved.iter().any(|a| matches!(
            a,
            Action::DuckVoice { run, gain, frames: 0, .. }
                if *run == fresh && (*gain - level_db(-12.0)).abs() < 1e-4
        )),
        "{moved:?}"
    );
}

#[test]
fn a_device_move_of_a_stale_stopping_or_waiting_run_does_nothing() {
    let mut rig = Rig::new(vec![timed(sound(1), 2.0, 0.0, DNC), sound(2)]);
    // In its pre-wait: nothing plays yet (its start plays on the patch's device then).
    rig.start(0, 1);
    assert!(relocations(&rig.device_moved(100, 1)).is_empty());
    // A stale report names a run the cue no longer has.
    rig.start(0, 2);
    let stale = rig.at(
        200,
        Input::DeviceMoved {
            cue: id(2),
            run: RunId(9999),
        },
    );
    assert!(relocations(&stale).is_empty(), "{stale:?}");
    // Stopping with a fade: it ends where it is.
    rig.at(
        300,
        Input::Stop {
            cue: id(2),
            fade_out: Some(FadeSpec {
                duration: 1.0,
                curve: FadeCurve::Linear,
            }),
        },
    );
    assert!(relocations(&rig.device_moved(400, 2)).is_empty());
}

#[test]
fn a_group_child_moved_to_another_device_leaves_its_siblings_alone() {
    let mut rig = Rig::new(vec![cue(10, group(vec![sound(1), sound(2)]))]);
    rig.start(0, 10);
    let sibling = rig.run(2);
    let moved = rig.device_moved(300, 1);
    assert!(
        moved.iter().all(|a| match a {
            Action::RelocateVoice { cue, .. }
            | Action::Ramp { cue, .. }
            | Action::DuckVoice { cue, .. } => *cue == id(1),
            Action::StateChanged { .. } => false,
            _ => true,
        }),
        "{moved:?}"
    );
    assert_eq!(rig.run(2), sibling);
    assert_eq!(rig.state(10), CueState::Running);
}

/// A voice moved in its file starts with the cue's own effects: it is given what a Fade has made of
/// them, and the rest of the Fade.
#[test]
fn a_seek_gives_the_moved_voice_the_faded_effects() {
    let time = LevelParam::Effect {
        effect: effect_id(1),
        kind: EffectKind::Delay,
        param: "time",
    };
    let mut c = cue(2, fade(1));
    if let CueKind::Fade { levels, .. } = &mut c.kind {
        levels.master_db = None;
    }
    set_effects(&mut c.kind, effects(serde_json::json!([delay(1, 1350.0)])));
    let mut rig = Rig::new(vec![echoing(1), c]);
    rig.start(0, 1);
    rig.start(0, 2);
    let a = rig.at(
        2500,
        Input::Seek {
            cue: id(1),
            position: 1.0,
        },
    );
    let sent: Vec<_> = (a.iter())
        .filter_map(|a| match a {
            Action::Ramp {
                run,
                param,
                gain,
                frames,
                ..
            } => Some((*run, *param, *gain, *frames)),
            _ => None,
        })
        .collect();
    let run = rig.run(1);
    assert_eq!(sent, vec![(run, time, 850.0, 0), (run, time, 1350.0, 2500)]);
}
