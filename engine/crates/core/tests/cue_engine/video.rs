// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Video cues (CT-03, VID-03) in the cue engine: their problems, and their picture played as a
//! voice (the binary hands a Video cue's voice to the stage host).
//! Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

fn rig(cues: Vec<Cue>) -> Rig {
    let mut ws = workspace(cues);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    rig.check_cache = true;
    rig
}

fn video_on(n: u128, stage: Option<StageId>) -> Cue {
    cue(
        n,
        CueKind::Video {
            picture: Default::default(),
            media: Some(MediaRef::new("media/v.mov")),
            stage,
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        },
    )
}

fn length(rig: &mut Rig, now: SampleTime, n: u128, frames: SampleTime) -> Vec<Action> {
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

#[test]
fn a_video_cue_with_stage_none_is_broken_with_that_reason_and_does_not_play() {
    let mut rig = rig(vec![video_on(1, None), memo(2)]);
    assert_eq!(rig.problems(1), vec![CueProblem::NoStage]);
    assert_eq!(rig.state(1), CueState::Broken);
    let actions = rig.go(5);
    assert!(voice_starts(&actions).is_empty(), "{actions:?}");
    // Given a stage, it plays.
    if let CueKind::Video { stage, .. } = &mut rig.find_mut(1).kind {
        *stage = Some(stage_id(1));
    }
    rig.engine.model_changed();
    rig.tick(6);
    assert!(rig.problems(1).is_empty());
    rig.set_playhead(7, 1);
    assert_eq!(voice_starts(&rig.go(8)), vec![(id(1), 8)]);
}

#[test]
fn a_video_cue_with_no_file_or_a_stage_that_is_gone_is_broken() {
    let mut no_file = video_on(1, Some(stage_id(1)));
    if let CueKind::Video { media, .. } = &mut no_file.kind {
        *media = None;
    }
    let mut rig = rig(vec![no_file, video_on(2, Some(stage_id(1)))]);
    assert_eq!(rig.problems(1), vec![CueProblem::NoMedia]);
    assert!(rig.problems(2).is_empty());
    // The stage is removed: every cue on it breaks, and comes back with it.
    let stages = std::mem::take(&mut rig.ws.stages);
    rig.engine.model_changed();
    rig.tick(1);
    assert_eq!(
        rig.problems(2),
        vec![CueProblem::StageMissing { stage: stage_id(1) }]
    );
    rig.ws.stages = stages;
    rig.engine.model_changed();
    rig.tick(2);
    assert!(rig.problems(2).is_empty());
}

#[test]
fn a_missing_or_unplayable_video_file_breaks_the_cue_until_it_is_back() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    let media = MediaRef::new("media/v.mov");
    rig.at(
        1,
        Input::MediaStatus {
            media: media.clone(),
            status: MediaStatus::Missing,
        },
    );
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::MediaMissing {
            media: media.clone()
        }]
    );
    rig.at(
        2,
        Input::MediaStatus {
            media: media.clone(),
            status: MediaStatus::Unsupported {
                reason: "damaged".into(),
            },
        },
    );
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::MediaUnsupported {
            media: media.clone(),
            reason: "damaged".into()
        }]
    );
    rig.at(
        3,
        Input::MediaStatus {
            media,
            status: MediaStatus::Available,
        },
    );
    assert!(rig.problems(1).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn go_plays_a_video_cue_as_a_voice_that_ends_on_its_last_frame() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), memo(2)]);
    let actions = rig.go(10);
    assert_eq!(voice_starts(&actions), vec![(id(1), 10)]);
    assert_eq!(rig.state(1), CueState::Running);
    // The binary knows the file's length (2 s): the cue ends on that sample, not later.
    length(&mut rig, 10, 1, 2000);
    rig.tick(2009);
    assert_eq!(rig.state(1), CueState::Running);
    let actions = rig.tick(2010);
    assert_eq!(changes(&actions, 1), vec![(CueState::Idle, 2010)]);
}

#[test]
fn a_still_with_no_duration_runs_until_it_is_stopped() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    rig.go(0);
    rig.tick(3_600_000);
    assert_eq!(rig.state(1), CueState::Running);
    let actions = rig.stop(3_600_001, 1);
    assert_eq!(voice_stops(&actions), vec![(id(1), 3_600_001, None)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn pause_resume_load_to_time_and_panic_act_on_a_video_cue_as_on_an_audio_cue() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    rig.ws.settings.panic_duration = 1.0;
    // Load to 1.5 s: the picture is prepared there.
    let actions = rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 1.5,
        },
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::LoadVoice { offset: 1500, .. })),
        "{actions:?}"
    );
    let actions = rig.go(10);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::StartVoice {
                at: 10,
                offset: 1500,
                ..
            }
        )),
        "{actions:?}"
    );
    let actions = rig.pause(510, 1);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::PauseVoice {
                at: 510,
                offset: 2000,
                ..
            }
        )),
        "{actions:?}"
    );
    assert_eq!(rig.state(1), CueState::Paused);
    let actions = rig.resume(900, 1);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::ResumeVoice {
                at: 900,
                offset: 2000,
                ..
            }
        )),
        "{actions:?}"
    );
    // Panic fades the picture over the panic time, then stops it.
    let actions = rig.at(1000, Input::PANIC);
    let stops = voice_stops(&actions);
    assert_eq!(stops.len(), 1, "{actions:?}");
    assert_eq!(stops[0].2.map(|f| f.frames), Some(1000));
}

#[test]
fn a_decode_failure_breaks_only_that_video_cue() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        video_on(2, Some(stage_id(1))),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    let run = rig.run(1);
    rig.at(
        5,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::DecodeFailed,
        },
    );
    assert_eq!(rig.state(1), CueState::Broken);
    assert_eq!(rig.state(2), CueState::Running);
}

/// A Devamp cue may target a Video cue (VID-07: its loops are an Audio cue's): the devamp goes
/// to the picture's voice, and once the binary says where it leaves the loop the cue after the
/// Devamp cue starts on that sample.
#[test]
fn a_devamp_cue_devamps_a_looping_video_cue_and_starts_the_next_cue_at_the_loop_end() {
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: true,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        devamp,
        memo(3),
        memo(4),
    ]);
    assert!(rig.problems(2).is_empty(), "{:?}", rig.problems(2));
    rig.start(0, 1);
    rig.set_playhead(0, 2);
    let go = rig.go(100);
    assert!(
        go.iter().any(|a| matches!(
            a,
            Action::DevampVoice {
                at: 100,
                stop: false,
                ..
            }
        )),
        "{go:?}"
    );
    let run = rig.run(1);
    rig.at(
        150,
        Input::DevampScheduled {
            cue: id(1),
            run,
            at: 2000,
        },
    );
    assert!(starts(&rig.tick(1999)).is_empty());
    assert_eq!(starts(&rig.tick(2000)), vec![(id(3), 2000)]);
    assert_eq!(rig.state(1), CueState::Running);
}

/// A Video cue whose trims and slices the binary cannot plan for its file shows broken with
/// why, as an Audio cue does, until the plan can be played again.
#[test]
fn a_video_cue_whose_slices_cannot_play_is_broken_until_fixed() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    rig.at(
        1,
        Input::SliceProblems {
            cues: vec![(
                id(1),
                Some(SliceProblem::Unplayable {
                    reason: "a looping slice is too short".into(),
                }),
            )],
        },
    );
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::SlicesUnplayable {
            reason: "a looping slice is too short".into()
        }]
    );
    // An edit of the trims makes the report stale: the binary checks the new plan.
    if let CueKind::Video { timing, .. } = &mut rig.find_mut(1).kind {
        timing.start_time = 0.5;
    }
    rig.engine.model_changed();
    rig.tick(2);
    assert!(rig.problems(1).is_empty());
}

fn sounding_on(n: u128, patch: Option<PatchId>) -> Cue {
    let mut c = video_on(n, Some(stage_id(1)));
    if let CueKind::Video { sound, .. } = &mut c.kind {
        sound.patch = patch;
    }
    c
}

fn sound(rig: &mut Rig, now: SampleTime, sounds: bool) {
    rig.at(
        now,
        Input::MediaSound {
            media: vec![(MediaRef::new("media/v.mov"), sounds)],
        },
    );
}

/// A Video cue needs its output patch only while its file is told to have sound: then no patch,
/// a patch the workspace lacks and a patch with no device break it as they break an Audio cue,
/// and it does not start; a file without sound is never broken by patches.
#[test]
fn a_video_cue_whose_file_has_sound_needs_its_patch() {
    let mut rig = rig(vec![
        sounding_on(1, None),
        sounding_on(2, Some(patch_id(9))),
        sounding_on(3, Some(patch_id(1))),
    ]);
    for n in 1..=3 {
        assert!(rig.problems(n).is_empty(), "no sound told: cue {n}");
    }
    sound(&mut rig, 1, true);
    assert_eq!(rig.problems(1), vec![CueProblem::NoPatch]);
    assert_eq!(
        rig.problems(2),
        vec![CueProblem::PatchMissing { patch: patch_id(9) }]
    );
    assert!(rig.problems(3).is_empty());
    assert_eq!(rig.state(1), CueState::Broken);
    let actions = rig.at(2, Input::Start { cue: id(1) });
    assert!(voice_starts(&actions).is_empty(), "{actions:?}");
    // The patch loses its device: the device problem, cleared when it is back.
    let status = |resolution| Input::PatchStatus {
        patch: patch_id(1),
        resolution,
    };
    rig.at(3, status(PatchResolution::Unmapped));
    assert_eq!(
        rig.problems(3),
        vec![CueProblem::DeviceUnavailable {
            patch: patch_id(1),
            resolution: PatchResolution::Unmapped
        }]
    );
    let mapped = PatchResolution::Mapped {
        device: "Out".into(),
        channels: vec![0, 1],
    };
    rig.at(4, status(mapped));
    assert!(rig.problems(3).is_empty());
    // A file without sound needs no patch.
    sound(&mut rig, 5, false);
    for n in 1..=3 {
        assert!(rig.problems(n).is_empty(), "no sound: cue {n}");
    }
}

/// A Fade cue may target a Video cue: it fades the levels of its sound as an Audio cue's.
#[test]
fn a_fade_cue_ramps_a_playing_video_cues_levels() {
    let fade = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 1.0,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-20.0),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: false,
            mode: FadeMode::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    );
    let mut rig = rig(vec![sounding_on(1, Some(patch_id(1))), fade]);
    assert!(rig.problems(2).is_empty(), "a Video cue is a Fade's target");
    rig.at(1, Input::Start { cue: id(1) });
    let actions = rig.at(100, Input::Start { cue: id(2) });
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::Ramp { cue, param: LevelParam::Master, .. } if *cue == id(1)
        )),
        "{actions:?}"
    );
}

// Fade cues on a Video cue's picture (VID-05).

const OPACITY: LevelParam = LevelParam::Picture(PictureParam::Opacity);

/// A Fade of Video cue `target` over `seconds` with `curve`, moving the picture values `set`
/// ticks, in `mode`.
fn picture_fade(
    n: u128,
    target: u128,
    seconds: f64,
    curve: FadeCurve,
    mode: FadeMode,
    set: impl FnOnce(&mut FadeGeometry),
) -> Cue {
    let mut geometry = FadeGeometry::default();
    set(&mut geometry);
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: seconds,
            curve: FadeCueCurve::like(curve),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: None,
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: false,
            mode,
            geometry: Box::new(geometry),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    )
}

/// A linear absolute Fade of cue 1's opacity to `to` over `seconds`.
fn opacity_fade(n: u128, seconds: f64, to: f64) -> Cue {
    picture_fade(n, 1, seconds, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.fade_opacity = true;
        g.opacity = to;
    })
}

/// Each turn: (turn, from, degrees).
fn turns(actions: &[Action]) -> Vec<(Turn, f32, f32)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Picture {
                turn: Some(turn),
                from,
                to,
                ..
            } => Some((*turn, *from, *to)),
            _ => None,
        })
        .collect()
}

fn turn_fade(
    n: u128,
    rotation_type: RotationType,
    mode: FadeMode,
    set: impl FnOnce(&mut FadeGeometry),
) -> Cue {
    picture_fade(n, 1, 2.0, FadeCurve::Linear, mode, |g| {
        g.fade_rotation = true;
        g.rotation_type = rotation_type;
        set(g);
    })
}

/// A 3D Fade turns its target the shortest way to its orientation: 270 about Y is reached as
/// 90 the other way, along the Fade's curve over its duration (#870 "Fade rotation, 3D
/// orientation").
#[test]
fn a_3d_turn_goes_the_shortest_way_to_the_fades_orientation() {
    let fade = turn_fade(2, RotationType::Orientation, FadeMode::Absolute, |g| {
        g.orientation = Orientation::about_axis(Axis::Y, 270.0);
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    let t = turns(&go);
    assert_eq!(t.len(), 1);
    let (turn, from, degrees) = t[0];
    assert_eq!(from, 0.0);
    assert!((degrees - 90.0).abs() < 1e-4, "{degrees}");
    assert!(turn.base.near(Orientation::UPRIGHT, 1e-12));
    assert!(
        turn.at(f64::from(degrees))
            .near(Orientation::about_axis(Axis::Y, 270.0), 1e-6)
    );
    assert!(picture_ramps(&go).is_empty(), "only the turn moves");
}

/// A single-axis Fade turns its typed degrees about its axis, the long way: 360 about X is a
/// full turn ending upright (#870 "Fade rotation, single axis").
#[test]
fn a_single_axis_turn_goes_its_typed_degrees() {
    let fade = turn_fade(2, RotationType::X, FadeMode::Absolute, |g| {
        g.rotation = 360.0
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    let (turn, _, degrees) = turns(&rig.start(0, 2))[0];
    assert_eq!(degrees, 360.0);
    assert_eq!(turn.axis, [1.0, 0.0, 0.0]);
    assert!(
        turn.at(180.0)
            .near(Orientation::about_axis(Axis::X, 180.0), 1e-9)
    );
    assert!(turn.at(360.0).near(Orientation::UPRIGHT, 1e-9));
}

/// Rotation unticked never turns the target, whatever orientation is typed (#870 "Rotation
/// unticked").
#[test]
fn an_unticked_rotation_never_turns_the_target() {
    let fade = picture_fade(2, 1, 1.0, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.orientation = Orientation::about_axis(Axis::Y, 90.0);
        g.fade_opacity = true;
        g.opacity = 0.5;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    assert!(turns(&go).is_empty());
    assert_eq!(picture_ramps(&go).len(), 1);
}

/// A second Fade turning a picture mid-turn starts from where the first has it: its base is the
/// first turn's orientation then; a pause holds the turn and a resume carries it on.
#[test]
fn a_turn_taken_over_mid_way_starts_where_the_picture_is_and_a_pause_holds_it() {
    let first = turn_fade(2, RotationType::Z, FadeMode::Absolute, |g| {
        g.rotation = 180.0
    });
    let second = turn_fade(3, RotationType::Orientation, FadeMode::Absolute, |g| {
        g.orientation = Orientation::UPRIGHT;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), first, second]);
    rig.start(0, 1);
    rig.start(0, 2);
    // Halfway through its 2 s: 90 about Z.
    let paused = rig.pause(1000, 2);
    let (held, from, degrees) = turns(&paused)[0];
    assert_eq!(from, degrees, "held where it is");
    assert!((degrees - 90.0).abs() < 0.01, "{degrees}");
    assert!(
        held.at(f64::from(degrees))
            .near(Orientation::about_axis(Axis::Z, 90.0), 1e-4)
    );
    let resumed = rig.resume(1500, 2);
    let (again, from, degrees) = turns(&resumed)[0];
    assert_eq!(again, held);
    assert!((from - 90.0).abs() < 0.01 && degrees == 180.0);
    // The second takes it over from where it is then: back to upright, the shortest way.
    let go = rig.start(1500, 3);
    let (turn, from, degrees) = turns(&go)[0];
    assert_eq!(from, 0.0);
    assert!(turn.base.near(Orientation::about_axis(Axis::Z, 90.0), 1e-4));
    assert!((degrees - 90.0).abs() < 0.01);
    assert!(turn.at(f64::from(degrees)).near(Orientation::UPRIGHT, 1e-4));
}

/// The target's own orientation edited while a Fade turns it takes the turn over at once: the
/// picture is drawn at the edit (#870 "Editing while it fades", the turn).
#[test]
fn an_orientation_edit_takes_a_turn_over() {
    let fade = turn_fade(2, RotationType::Y, FadeMode::Absolute, |g| {
        g.rotation = 90.0
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    let edited = Orientation::about_axis(Axis::X, 10.0);
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(1).kind {
        geometry.orientation = edited;
    }
    rig.engine.model_changed();
    let t = turns(&rig.tick(1000));
    assert_eq!(t.len(), 1);
    let (turn, from, degrees) = t[0];
    assert_eq!((from, degrees), (0.0, 0.0));
    assert_eq!(turn.base, edited);
}

/// #870 "Editing while it fades" (Q524): an edit of one value a Fade moves takes it over and
/// ends the Fade at once without stopping the target; the other picture values it moves go on
/// to where they were going.
#[test]
fn an_edit_taking_one_picture_value_over_leaves_the_others_fading_on() {
    let fade = picture_fade(2, 1, 4.0, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.fade_opacity = true;
        g.opacity = 0.0;
        g.fade_translation = true;
        g.translation = Pair { x: 400.0, y: 0.0 };
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(1).kind {
        geometry.opacity = 0.8;
    }
    rig.engine.model_changed();
    rig.tick(1000);
    assert_eq!(rig.state(2), CueState::Idle, "the Fade is over");
    assert_eq!(rig.state(1), CueState::Running, "the target plays on");
    assert_eq!(
        rig.level(1, TX, 2000),
        Some(200.0),
        "the position still moving"
    );
    assert_eq!(rig.level(1, TX, 4000), Some(400.0), "to where it was going");
    assert_eq!(rig.level(1, OPACITY, 4000), Some(0.8), "the edit holds");
}

/// A live opacity takes a Fade's over in the same way, within what an opacity may be. What else the Fade
/// moved goes on, and is told as it is seen meanwhile. Before the start it waits, but for an edit of it.
#[test]
fn a_live_picture_value_takes_a_fade_over_and_waits_for_a_start() {
    let fade = picture_fade(2, 1, 4.0, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.fade_opacity = true;
        g.opacity = 0.0;
        g.fade_translation = true;
        g.translation = Pair { x: 400.0, y: 0.0 };
    });
    let other = video_on(3, Some(stage_id(1)));
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade, other]);
    let live = |cue, param, value| Input::SetLive {
        cue: id(cue),
        values: vec![(param, value)],
    };
    rig.start(0, 1);
    rig.start(0, 2);
    rig.at(1000, live(1, OPACITY, 7.0));
    assert_eq!(rig.state(2), CueState::Idle, "the Fade is over");
    assert_eq!(rig.state(1), CueState::Running, "the target plays on");
    assert_eq!(rig.level(1, OPACITY, 4000), Some(1.0));
    let now = rig.engine.live_values(id(1), 2000);
    assert!(now.contains(&(TX, 200.0)), "still on its way: {now:?}");
    let turn = LevelParam::Picture(PictureParam::Rotation);
    let turned = rig.at(1100, live(1, turn, 90.0));
    assert!(turned.is_empty(), "{turned:?}");

    let load = Input::Load {
        cue: id(3),
        time: 0.0,
    };
    rig.at(5000, load);
    rig.at(5000, live(3, OPACITY, 0.25));
    rig.at(5000, live(3, TX, 30.0));
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(3).kind {
        geometry.translation.x = 10.0;
    }
    rig.engine.model_changed();
    let went: Vec<_> = (rig.start(5100, 3).iter())
        .filter_map(|a| match a {
            Action::Ramp {
                param,
                gain,
                at,
                frames,
                ..
            } => Some((*param, *gain, *at, *frames)),
            _ => None,
        })
        .collect();
    assert_eq!(went, vec![(OPACITY, 0.25, 5100, 0)]);
}

/// A Fade of 4 s (4000 samples) in Path mode on cue 1 along `points`.
fn path_fade(
    n: u128,
    mode: FadeMode,
    points: &[(f64, f64)],
    set: impl FnOnce(&mut FadePath),
) -> Cue {
    let mut c = picture_fade(n, 1, 4.0, FadeCurve::SCurve, mode, |_| {});
    if let CueKind::Fade { path, .. } = &mut c.kind {
        path.on = true;
        path.points = points.iter().map(|&(x, y)| Pair { x, y }).collect();
        set(path);
    }
    c
}

const TX: LevelParam = LevelParam::Picture(PictureParam::TranslationX);
const TY: LevelParam = LevelParam::Picture(PictureParam::TranslationY);

/// #870 "Run along the path": a three-point path in translation, absolute, no merge: the
/// picture follows it at an even speed by length (the curve's S shape not used), at half the
/// path's length halfway, at the end at the end.
#[test]
fn a_path_fade_moves_the_picture_along_its_path_evenly() {
    // 300 right, then 100 up: 400 long.
    let fade = path_fade(
        2,
        FadeMode::Absolute,
        &[(0.0, 0.0), (300.0, 0.0), (300.0, 100.0)],
        |_| {},
    );
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    let shaped: Vec<PictureParam> = go
        .iter()
        .filter_map(|a| match a {
            Action::Picture {
                param,
                path: Some(_),
                ..
            } => Some(*param),
            _ => None,
        })
        .collect();
    assert_eq!(
        shaped,
        vec![PictureParam::TranslationX, PictureParam::TranslationY]
    );
    assert_eq!(rig.level(1, TX, 1000), Some(100.0));
    assert_eq!(rig.level(1, TX, 2000), Some(200.0));
    assert_eq!(rig.level(1, TY, 3500), Some(50.0));
    assert_eq!(
        (rig.level(1, TX, 4000), rig.level(1, TY, 4000)),
        (Some(300.0), Some(100.0))
    );
    rig.tick(4000);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, TY, 9000), Some(100.0), "it stays at the end");
}

/// #870 "Merge": with merge a quarter, the picture comes onto the path from where it is, on it
/// a quarter of the way through at the point a quarter along.
#[test]
fn a_path_fade_with_merge_comes_onto_the_path_from_where_the_picture_is() {
    let mut target = video_on(1, Some(stage_id(1)));
    if let CueKind::Video { geometry, .. } = &mut target.kind {
        geometry.translation = Pair { x: -400.0, y: 0.0 };
    }
    let fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0), (400.0, 0.0)], |p| {
        p.merge = 0.25
    });
    let mut rig = rig(vec![target, fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    assert_eq!(rig.level(1, TX, 0), Some(-400.0));
    assert_eq!(
        rig.level(1, TX, 1000),
        Some(100.0),
        "on the path a quarter along"
    );
    assert_eq!(rig.level(1, TX, 2000), Some(200.0));
}

/// #870 "Relative path": each point is added to the picture's translation (a scale
/// multiplied, a turn turned on from its own); run again it adds again.
#[test]
fn a_relative_path_adds_its_points_to_where_the_picture_is() {
    let mut target = video_on(1, Some(stage_id(1)));
    if let CueKind::Video { geometry, .. } = &mut target.kind {
        geometry.translation = Pair { x: 200.0, y: 100.0 };
    }
    let fade = path_fade(2, FadeMode::Relative, &[(0.0, 0.0), (50.0, -20.0)], |_| {});
    let mut rig = rig(vec![target, fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.tick(4000);
    assert_eq!(
        (rig.level(1, TX, 4000), rig.level(1, TY, 4000)),
        (Some(250.0), Some(80.0))
    );
    rig.start(5000, 2);
    assert_eq!(
        (rig.level(1, TX, 9000), rig.level(1, TY, 9000)),
        (Some(300.0), Some(60.0))
    );
}

/// #870 "Axes pop-up": custom axes, x a turn about Z and y a scale x: the turn goes from
/// upright by the path's x, the scale by its y; translation is not moved.
#[test]
fn a_path_on_custom_axes_turns_and_scales_the_picture() {
    let fade = path_fade(2, FadeMode::Absolute, &[(0.0, 1.0), (90.0, 2.0)], |p| {
        p.x = PathAxis::RotationZ;
        p.y = PathAxis::ScaleX;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    let (turn, _, end) = turns(&go)[0];
    assert_eq!(end, 90.0);
    assert!(
        turn.at(90.0)
            .near(Orientation::about_axis(Axis::Z, 90.0), 1e-9)
    );
    assert_eq!(
        rig.level(1, LevelParam::Picture(PictureParam::ScaleX), 2000),
        Some(1.5)
    );
    assert_eq!(rig.level(1, TX, 2000), None, "translation is not moved");
}

/// #870 "Loop": a looping path's Fade has no end; it goes round each duration until stopped,
/// and a stop holds the picture where it is.
#[test]
fn a_looping_path_goes_round_until_its_fade_is_stopped() {
    let fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0), (400.0, 0.0)], |p| {
        p.looped = true;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.tick(9000);
    assert_eq!(rig.state(2), CueState::Running, "past its duration");
    assert_eq!(
        rig.level(1, TX, 9000),
        Some(100.0),
        "a quarter into its third pass"
    );
    rig.stop(9000, 2);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, TX, 11_000), Some(100.0), "held where it was");
}

/// A looping path Fade that also moves opacity and the master level fades those over one pass
/// (its duration), not over the endless loop: the path alone goes round until stopped.
#[test]
fn a_looping_path_fades_its_other_values_over_one_pass() {
    let mut fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0), (400.0, 0.0)], |p| {
        p.looped = true;
    });
    if let CueKind::Fade {
        geometry, levels, ..
    } = &mut fade.kind
    {
        geometry.fade_opacity = true;
        geometry.opacity = 0.0;
        levels.master_db = Some(-20.0);
    }
    let mut rig = rig(vec![sounding_on(1, Some(patch_id(1))), fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    let master: Vec<SampleTime> = go
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                param: LevelParam::Master,
                frames,
                ..
            } => Some(*frames),
            _ => None,
        })
        .collect();
    assert_eq!(master, vec![4000], "the master over one pass");
    assert_eq!(
        picture_ramps(&go)
            .iter()
            .map(|r| (r.1, r.4))
            .collect::<Vec<_>>(),
        vec![(PictureParam::Opacity, 4000)],
        "the opacity over one pass"
    );
    assert!((rig.level(1, OPACITY, 2000).unwrap() - 0.5).abs() < 1e-3);
    assert_eq!(rig.level(1, OPACITY, 4000), Some(0.0));
    rig.tick(9000);
    assert_eq!(rig.state(2), CueState::Running, "the path still goes round");
    assert_eq!(rig.level(1, TX, 9000), Some(100.0));
    assert_eq!(rig.level(1, OPACITY, 9000), Some(0.0));
}

/// A looping path Fade whose target is not running follows no path: it ends after one pass.
#[test]
fn a_looping_path_fade_with_no_running_target_ends_after_one_pass() {
    let fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0), (400.0, 0.0)], |p| {
        p.looped = true;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 2);
    assert_eq!(rig.state(2), CueState::Running);
    rig.tick(4000);
    assert_eq!(rig.state(2), CueState::Idle);
}

/// An edit taking one value of a looping path Fade over (Q524) ends the Fade; the path's values
/// are held where they are, never left going round with no Fade to stop them.
#[test]
fn an_edit_taking_over_a_looping_path_fade_holds_the_path_where_it_is() {
    let mut fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0), (400.0, 0.0)], |p| {
        p.looped = true;
    });
    if let CueKind::Fade { geometry, .. } = &mut fade.kind {
        geometry.fade_opacity = true;
        geometry.opacity = 0.0;
    }
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.tick(5000);
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(1).kind {
        geometry.opacity = 0.8;
    }
    rig.engine.model_changed();
    rig.tick(5000);
    assert_eq!(rig.state(2), CueState::Idle, "the Fade is over");
    assert_eq!(rig.state(1), CueState::Running, "the target plays on");
    assert_eq!(rig.level(1, TX, 5000), Some(100.0));
    assert_eq!(rig.level(1, TX, 7000), Some(100.0), "held where it was");
    assert_eq!(rig.level(1, OPACITY, 7000), Some(0.8), "the edit holds");
}

/// #870 "Path is not built" no more; a Path-mode Fade whose path has fewer than two points is
/// broken until it has two (QLab 5: a new path has none).
#[test]
fn a_path_mode_fade_with_fewer_than_two_points_is_broken() {
    let fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0)], |_| {});
    let rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    assert_eq!(rig.problems(2), vec![CueProblem::PathTooShort]);
    let fine = path_fade(3, FadeMode::Absolute, &[(0.0, 0.0), (1.0, 0.0)], |_| {});
    let rig = self::rig(vec![video_on(1, Some(stage_id(1))), fine]);
    assert!(rig.problems(3).is_empty(), "a path is something to fade");
}

/// A pause holds a path where it is; the resume goes on along it from there.
#[test]
fn a_paused_path_fade_goes_on_from_where_it_was() {
    let fade = path_fade(2, FadeMode::Absolute, &[(0.0, 0.0), (400.0, 0.0)], |_| {});
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.pause(1000, 2);
    assert_eq!(rig.level(1, TX, 3000), Some(100.0));
    rig.resume(3000, 2);
    assert_eq!(rig.level(1, TX, 4000), Some(200.0));
    assert_eq!(rig.level(1, TX, 6000), Some(400.0));
}

/// Each picture ramp: (cue, param, at, to, frames, curve).
fn picture_ramps(
    actions: &[Action],
) -> Vec<(CueId, PictureParam, SampleTime, f32, SampleTime, RampCurve)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                cue,
                at,
                param: LevelParam::Picture(p),
                gain,
                frames,
                curve,
                ..
            } => Some((*cue, *p, *at, *gain, *frames, curve.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_fade_moves_only_the_ticked_picture_values_along_its_curve() {
    let fade = picture_fade(2, 1, 3.0, FadeCurve::SCurve, FadeMode::Absolute, |g| {
        g.fade_opacity = true;
        g.opacity = 0.0;
        // Unticked: kept, never faded.
        g.translation = Pair { x: 500.0, y: 0.0 };
        g.scale = Pair { x: 4.0, y: 4.0 };
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    assert!(
        rig.problems(2).is_empty(),
        "a ticked picture value is something to fade"
    );
    rig.start(0, 1);
    let go = rig.start(1000, 2);
    assert_eq!(
        picture_ramps(&go),
        vec![(
            id(1),
            PictureParam::Opacity,
            1000,
            0.0,
            3000,
            RampCurve::from(FadeCurve::SCurve)
        )]
    );
    // No level of its sound moves: none was set.
    assert!(go.iter().all(|a| !matches!(
        a,
        Action::Ramp {
            param: LevelParam::Master | LevelParam::Output(_) | LevelParam::Crosspoint { .. },
            ..
        }
    )));
    assert_eq!(rig.state(1), CueState::Fading);
    let half = ramp_value(1.0, 0.0, 1500, 3000, FadeCurve::SCurve) as f32;
    assert_eq!(rig.level(1, OPACITY, 2500), Some(half));
    assert_eq!(
        rig.level(1, LevelParam::Picture(PictureParam::ScaleX), 2500),
        None
    );
    rig.tick(4000);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.level(1, OPACITY, 4000), Some(0.0));
}

#[test]
fn a_picture_fade_with_stop_target_when_done_stops_the_video_on_its_last_sample() {
    let mut fade = opacity_fade(2, 2.0, 0.0);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = true;
    }
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(500, 2);
    assert!(voice_stops(&rig.tick(2499)).is_empty());
    assert_eq!(voice_stops(&rig.tick(2500)), vec![(id(1), 2500, None)]);
}

#[test]
fn a_relative_picture_fade_multiplies_opacity_and_scale_and_adds_to_position_and_rotation() {
    let mut target = video_on(1, Some(stage_id(1)));
    if let CueKind::Video { geometry, .. } = &mut target.kind {
        geometry.opacity = 0.8;
        geometry.translation = Pair { x: 50.0, y: -20.0 };
        geometry.scale = Pair { x: 3.0, y: 0.5 };
        geometry.orientation = Orientation::about_axis(Axis::Z, 300.0);
    }
    let fade = picture_fade(2, 1, 1.0, FadeCurve::Linear, FadeMode::Relative, |g| {
        g.fade_opacity = true;
        g.opacity = 0.5;
        g.fade_translation = true;
        g.translation = Pair { x: 100.0, y: 10.0 };
        g.fade_scale = true;
        g.scale = Pair { x: 2.0, y: 2.0 };
        g.fade_rotation = true;
        g.rotation_type = RotationType::Z;
        g.rotation = 90.0;
    });
    let mut rig = rig(vec![target, fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    // The turn: 90 degrees more about Z from where it stands.
    let (turn, from, degrees) = turns(&go)[0];
    assert_eq!((from, degrees), (0.0, 90.0));
    assert!(
        turn.at(f64::from(degrees))
            .near(Orientation::about_axis(Axis::Z, 390.0), 1e-6)
    );
    let to: Vec<(PictureParam, f32)> = picture_ramps(&go).iter().map(|r| (r.1, r.3)).collect();
    assert_eq!(
        to,
        vec![
            (PictureParam::Opacity, 0.4),
            (PictureParam::TranslationX, 150.0),
            (PictureParam::TranslationY, -10.0),
            (PictureParam::ScaleX, 6.0),
            (PictureParam::ScaleY, 1.0),
        ]
    );
    // Run again from where the first left them: relative to the values now.
    rig.tick(1000);
    rig.stop(1000, 2);
    let again = rig.start(1500, 2);
    let to: Vec<(PictureParam, f32)> = picture_ramps(&again).iter().map(|r| (r.1, r.3)).collect();
    assert_eq!(to[0], (PictureParam::Opacity, 0.2));
    assert_eq!(to[1], (PictureParam::TranslationX, 250.0));
}

#[test]
fn a_relative_fade_leaves_a_transparent_picture_alone() {
    let mut target = video_on(1, Some(stage_id(1)));
    if let CueKind::Video { geometry, .. } = &mut target.kind {
        geometry.opacity = 0.0;
    }
    let fade = picture_fade(2, 1, 1.0, FadeCurve::Linear, FadeMode::Relative, |g| {
        g.fade_opacity = true;
        g.opacity = 0.5;
    });
    let mut rig = rig(vec![target, fade]);
    rig.start(0, 1);
    assert!(picture_ramps(&rig.start(0, 2)).is_empty());
}

#[test]
fn a_later_picture_fade_takes_the_value_over_from_where_it_is() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        opacity_fade(2, 4.0, 0.0),
        opacity_fade(3, 1.0, 1.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    let second = rig.start(1000, 3);
    assert_eq!(
        picture_ramps(&second),
        vec![(
            id(1),
            PictureParam::Opacity,
            1000,
            1.0,
            1000,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
    // From where the first had it: no jump.
    assert_eq!(rig.level(1, OPACITY, 1000), Some(0.75));
    assert_eq!(rig.level(1, OPACITY, 1500), Some(0.875));
    // The first no longer owns it: pausing or stopping it sends nothing.
    assert!(picture_ramps(&rig.pause(1500, 2)).is_empty());
    assert!(picture_ramps(&rig.stop(1600, 2)).is_empty());
    rig.tick(2000);
    assert_eq!(rig.level(1, OPACITY, 2000), Some(1.0));
}

/// The stage host moves a paused picture's values on the clock as it does a playing one's, so a
/// Fade over a pause of its target is on the stage all along: its resume sends none of them.
#[test]
fn a_picture_fade_runs_on_over_a_pause_of_its_target() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        opacity_fade(2, 4.0, 0.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.pause(1000, 1);
    assert!(picture_ramps(&rig.resume(2000, 1)).is_empty());
    assert_eq!(rig.level(1, OPACITY, 2000), Some(0.5));
    assert_eq!(rig.level(1, OPACITY, 3000), Some(0.25));
}

#[test]
fn pausing_a_picture_fade_holds_its_value_and_resuming_carries_on() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        opacity_fade(2, 4.0, 0.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    // Held where it is, at once (a picture has no de-zipper).
    assert_eq!(
        picture_ramps(&rig.pause(1000, 2)),
        vec![(
            id(1),
            PictureParam::Opacity,
            1000,
            0.75,
            0,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
    assert_eq!(rig.level(1, OPACITY, 2500), Some(0.75));
    assert_eq!(
        picture_ramps(&rig.resume(3000, 2)),
        vec![(
            id(1),
            PictureParam::Opacity,
            3000,
            0.0,
            3000,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
    assert_eq!(rig.level(1, OPACITY, 4500), Some(0.375));
    rig.tick(6000);
    assert_eq!(rig.level(1, OPACITY, 6000), Some(0.0));
}

#[test]
fn a_panic_holds_a_picture_fade_where_it_is_while_the_picture_fades_out() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        opacity_fade(2, 4.0, 0.0),
    ]);
    rig.ws.settings.panic_duration = 2.0;
    rig.start(0, 1);
    rig.start(0, 2);
    let panic = rig.at(1000, Input::PANIC);
    assert_eq!(
        picture_ramps(&panic),
        vec![(
            id(1),
            PictureParam::Opacity,
            1000,
            0.75,
            0,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
    let stops = voice_stops(&panic);
    assert_eq!(stops.len(), 1, "{panic:?}");
    assert_eq!((stops[0].0, stops[0].1), (id(1), 1000));
    assert_eq!(stops[0].2.map(|f| f.frames), Some(2000));
}

#[test]
fn a_picture_fade_on_a_video_that_is_not_running_moves_nothing() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        opacity_fade(2, 1.0, 0.0),
    ]);
    let go = rig.start(0, 2);
    assert!(picture_ramps(&go).is_empty());
    // Said to the binary only; the app lists no such warning.
    assert_eq!(
        warnings(&go),
        vec![EngineWarning::TargetNotRunning {
            cue: id(2),
            target: id(1)
        }]
    );
    assert_eq!(rig.state(2), CueState::Running);
    rig.tick(1000);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn an_edit_of_a_value_a_fade_moves_takes_it_over_and_ends_the_fade_without_stopping() {
    let mut fade = opacity_fade(2, 4.0, 0.0);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = true;
    }
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    // An edit of another value changes nothing for the fade.
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(1).kind {
        geometry.layer = 3;
    }
    rig.engine.model_changed();
    assert!(picture_ramps(&rig.tick(500)).is_empty());
    assert_eq!(rig.state(2), CueState::Running);
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(1).kind {
        geometry.opacity = 0.5;
    }
    rig.engine.model_changed();
    let edit = rig.tick(1000);
    assert_eq!(
        picture_ramps(&edit),
        vec![(
            id(1),
            PictureParam::Opacity,
            1000,
            0.5,
            10,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
    // The fade is over at once and does not stop its target.
    assert_eq!(rig.state(2), CueState::Idle);
    assert!(voice_stops(&rig.tick(4000)).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.level(1, OPACITY, 4000), Some(0.5), "the model's value");
    // A later edit of it reaches the picture the same way.
    if let CueKind::Video { geometry, .. } = &mut rig.find_mut(1).kind {
        geometry.opacity = 0.9;
    }
    rig.engine.model_changed();
    assert_eq!(
        picture_ramps(&rig.tick(5000)),
        vec![(
            id(1),
            PictureParam::Opacity,
            5000,
            0.9,
            10,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
}

#[test]
fn a_zero_length_picture_fade_sets_the_value_at_once() {
    let mut rig = rig(vec![
        video_on(1, Some(stage_id(1))),
        opacity_fade(2, 0.0, 0.25),
    ]);
    rig.start(0, 1);
    let go = rig.start(700, 2);
    assert_eq!(
        picture_ramps(&go),
        vec![(
            id(1),
            PictureParam::Opacity,
            700,
            0.25,
            0,
            RampCurve::from(FadeCurve::Linear)
        )]
    );
    assert_eq!(rig.level(1, OPACITY, 700), Some(0.25));
}

#[test]
fn volume_limits_never_touch_a_picture_value() {
    let fade = picture_fade(2, 1, 1.0, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.fade_scale = true;
        g.scale = Pair { x: 50.0, y: 50.0 };
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.tick(1000);
    rig.ws.settings.output_max_db = -30.0;
    rig.engine.model_changed();
    assert!(picture_ramps(&rig.tick(1500)).is_empty());
    assert_eq!(
        rig.level(1, LevelParam::Picture(PictureParam::ScaleX), 1500),
        Some(50.0)
    );
}

#[test]
fn a_group_fade_moves_no_picture() {
    let fade = picture_fade(3, 2, 1.0, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.fade_opacity = true;
        g.opacity = 0.0;
    });
    let mut rig = rig(vec![
        cue(2, group(vec![video_on(1, Some(stage_id(1)))])),
        fade,
    ]);
    rig.start(0, 2);
    assert!(picture_ramps(&rig.start(10, 3)).is_empty());
}

#[test]
fn picture_values_alone_are_nothing_to_fade_for_a_target_without_a_picture() {
    let fade = picture_fade(3, 1, 1.0, FadeCurve::Linear, FadeMode::Absolute, |g| {
        g.fade_opacity = true;
        g.opacity = 0.0;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), cue(2, audio()), fade]);
    assert!(rig.problems(3).is_empty());
    let retarget = |rig: &mut Rig, to: u128, now| {
        if let CueKind::Fade { target, .. } = &mut rig.find_mut(3).kind {
            *target = Some(id(to));
        }
        rig.engine.model_changed();
        rig.tick(now);
    };
    retarget(&mut rig, 2, 1);
    assert_eq!(rig.problems(3), vec![CueProblem::NothingToFade]);
    assert_eq!(rig.state(3), CueState::Broken);
    retarget(&mut rig, 1, 2);
    assert!(rig.problems(3).is_empty());
    // The target itself made into an Audio cue: the same.
    rig.find_mut(1).kind = audio();
    rig.engine.model_changed();
    rig.tick(3);
    assert_eq!(rig.problems(3), vec![CueProblem::NothingToFade]);
    // A Group target is moved by levels only.
    rig.find_mut(1).kind = group(vec![]);
    rig.engine.model_changed();
    rig.tick(4);
    assert_eq!(rig.problems(3), vec![CueProblem::NothingToFade]);
}

fn seek(rig: &mut Rig, now: SampleTime, n: u128, seconds: f64) -> Vec<Action> {
    rig.at(
        now,
        Input::Seek {
            cue: id(n),
            position: seconds,
        },
    )
}

#[test]
fn an_idle_video_cue_seeked_is_loaded_at_the_point_past_its_pre_wait_and_go_starts_there() {
    let mut cue = video_on(1, Some(stage_id(1)));
    cue.pre_wait = 2.0;
    let mut rig = rig(vec![cue]);
    let loaded = seek(&mut rig, 0, 1, 1.5);
    assert!(
        loaded
            .iter()
            .any(|a| matches!(a, Action::LoadVoice { offset: 1500, .. })),
        "{loaded:?}"
    );
    assert_eq!(rig.state(1), CueState::Loaded);
    // The point is where the picture starts: the pre-wait is over.
    let go = rig.go(100);
    assert!(
        go.iter().any(|a| matches!(
            a,
            Action::StartVoice {
                at: 100,
                offset: 1500,
                ..
            }
        )),
        "{go:?}"
    );
    // A second seek of the loaded cue loads it at the new point.
    rig.stop(150, 1);
    seek(&mut rig, 200, 1, 0.5);
    let again = seek(&mut rig, 300, 1, 0.75);
    assert!(
        again
            .iter()
            .any(|a| matches!(a, Action::LoadVoice { offset: 750, .. })),
        "{again:?}"
    );
    assert_eq!(rig.state(1), CueState::Loaded);
}

#[test]
fn a_playing_video_cue_seeked_moves_to_the_point_and_ends_where_its_length_says() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    rig.go(0);
    let old = rig.run(1);
    length(&mut rig, 0, 1, 4000);
    assert_eq!(rig.engine.next_deadline(), Some(4000));
    let moved = seek(&mut rig, 1000, 1, 3.0);
    let fresh = rig.run(1);
    assert_ne!(fresh, old);
    assert!(
        moved.iter().any(|a| matches!(
            a,
            Action::SeekVoice {
                from,
                run,
                at: 1000,
                position: 3000,
                ..
            } if *from == old && *run == fresh
        )),
        "{moved:?}"
    );
    assert_eq!(rig.state(1), CueState::Running, "no stop, no restart");
    // The picture says its whole length again (offset included): the end is 1 s from the move.
    length(&mut rig, 1010, 1, 4000);
    assert_eq!(rig.engine.next_deadline(), Some(2000));
    // The run it moved from is no one's.
    let stale = rig.at(
        1500,
        Input::ActionEnded {
            cue: id(1),
            run: old,
            at: 1400,
        },
    );
    assert!(changes(&stale, 1).is_empty(), "{stale:?}");
    // Paused halfway, then seeked: the cue stays paused and the resume plays from the new point.
    let paused = rig.pause(1500, 1);
    assert!(
        paused
            .iter()
            .any(|a| matches!(a, Action::PauseVoice { offset: 3500, .. }))
    );
    let before = rig.run(1);
    let moved = seek(&mut rig, 1600, 1, 1.0);
    assert!(
        moved.iter().any(|a| matches!(
            a,
            Action::SeekVoice { from, position: 1000, .. } if *from == before
        )),
        "{moved:?}"
    );
    assert_eq!(rig.state(1), CueState::Paused);
    let resumed = rig.resume(2000, 1);
    assert!(
        resumed
            .iter()
            .any(|a| matches!(a, Action::ResumeVoice { offset: 1000, .. })),
        "{resumed:?}"
    );
}

#[test]
fn a_video_cue_seeked_in_its_pre_wait_starts_its_action_at_the_point_now() {
    let mut cue = video_on(1, Some(stage_id(1)));
    cue.pre_wait = 5.0;
    let mut rig = rig(vec![cue]);
    rig.go(0);
    assert_eq!(rig.state(1), CueState::PreWaiting);
    let moved = seek(&mut rig, 1000, 1, 2.0);
    let started = rig.tick(1000);
    let all: Vec<&Action> = moved.iter().chain(started.iter()).collect();
    assert!(
        all.iter().any(|a| matches!(
            a,
            Action::StartVoice {
                at: 1000,
                offset: 2000,
                ..
            }
        )),
        "{all:?}"
    );
    assert_eq!(rig.state(1), CueState::Running);
}

/// A Video cue that loops forever has no length; a negative load time counts back from one
/// pass of it, pre-wait included, as for an Audio cue.
#[test]
fn a_negative_load_time_on_a_looping_video_cue_counts_back_from_one_pass() {
    let load = cue(
        1,
        CueKind::Load {
            target: Some(id(2)),
            load_to_time: -1.5,
        },
    );
    let mut rig = rig(vec![load, video_on(2, Some(stage_id(1)))]);
    rig.find_mut(2).pre_wait = 1.0;
    rig.engine.model_changed();
    let passes = [(id(2), Some(4000))].into_iter().collect();
    rig.at(0, Input::CuePassLengths { lengths: passes });
    let go = rig.go(0);
    // 1 s pre-wait + one 4 s pass; 1.5 s back: 2.5 s into the picture.
    assert!(
        go.iter().any(|a| matches!(
            a,
            Action::LoadVoice { cue, offset: 2500, .. } if *cue == id(2)
        )),
        "{go:?}"
    );
}

/// #842 V5: a Video cue previews from its start through its stage, with no pre-wait, no state, no
/// continue and the playhead where it was; its picture's length is when it ends, and a stop
/// ends it at once.
#[test]
fn a_video_cue_previews_from_its_start_and_ends_on_the_length_its_picture_reports() {
    let mut v = video_on(1, Some(stage_id(1)));
    v.pre_wait = 5.0;
    v.continue_mode = ContinueMode::AutoFollow;
    let mut rig = rig(vec![v, memo(2)]);
    let started = rig.preview(100, 1);
    let run = rig.engine.preview_run(id(1)).expect("previewing");
    assert!(
        started.contains(&Action::PreviewStart {
            cue: id(1),
            run,
            at: 100
        }),
        "{started:?}"
    );
    assert!(rig.engine.is_previewing(id(1)));
    assert_eq!(rig.state(1), CueState::Idle, "no show state");
    assert_eq!(rig.state(2), CueState::Idle, "no auto-follow");
    // The picture tells its length: the preview ends on that sample, stopping the picture there.
    rig.at(
        110,
        Input::ActionLength {
            cue: id(1),
            run,
            frames: 2000,
        },
    );
    assert!(rig.tick(2000).is_empty(), "still playing before its end");
    let ended = rig.tick(2200);
    assert!(
        ended.contains(&Action::PreviewStop {
            cue: id(1),
            run,
            at: 2100,
            fade: None
        }),
        "{ended:?}"
    );
    assert!(ended.contains(&Action::PreviewChanged {
        cue: id(1),
        active: false,
        at: 2100
    }));
    assert!(!rig.engine.is_previewing(id(1)));
}

#[test]
fn a_video_previews_stop_and_pause_all_act_on_its_run_and_a_still_with_no_length_plays_on() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    rig.preview(0, 1);
    let run = rig.engine.preview_run(id(1)).expect("previewing");
    // No length told (a still without a duration): it plays until stopped.
    assert!(rig.tick(100_000).is_empty());
    assert!(rig.engine.is_previewing(id(1)));
    let paused = rig.at(100_100, Input::PauseAll);
    assert!(
        paused.iter().any(
            |a| matches!(a, Action::PauseVoice { cue, run: r, .. } if *cue == id(1) && *r == run)
        ),
        "{paused:?}"
    );
    rig.at(100_200, Input::ResumeAll);
    let new_run = rig.engine.preview_run(id(1)).expect("still previewing");
    assert_ne!(new_run, run, "a resume is a fresh run");
    let stopped = rig.stop_preview(100_300, 1);
    assert!(
        stopped.iter().any(|a| matches!(a, Action::PreviewStop { cue, run: r, .. } if *cue == id(1) && *r == new_run)),
        "{stopped:?}"
    );
    assert!(!rig.engine.is_previewing(id(1)));
}

#[test]
fn a_video_previews_end_is_not_taken_from_a_stale_length() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1)))]);
    rig.preview(0, 1);
    let run = rig.engine.preview_run(id(1)).expect("previewing");
    // A length for another run (a show run's) never ends the preview.
    rig.at(
        10,
        Input::ActionLength {
            cue: id(1),
            run: RunId(run.0 + 1),
            frames: 50,
        },
    );
    assert!(rig.tick(1000).is_empty());
    assert!(rig.engine.is_previewing(id(1)));
}

#[test]
fn an_edit_while_a_video_cue_previews_leaves_the_preview_playing_and_a_kind_change_stops_it() {
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), memo(2)]);
    rig.preview(0, 1);
    assert!(rig.engine.is_previewing(id(1)));
    // Any edit signals the engine: the preview of a Video cue is still a preview of a cue.
    rig.engine.model_changed();
    rig.tick(10);
    assert!(rig.engine.is_previewing(id(1)), "an edit does not stop it");
    // The cue made into something that does not preview stops it.
    rig.find_mut(1).kind = CueKind::Memo;
    rig.engine.model_changed();
    let after = rig.tick(20);
    assert!(!rig.engine.is_previewing(id(1)), "{after:?}");
    assert!(
        after
            .iter()
            .any(|a| matches!(a, Action::PreviewStop { cue, .. } if *cue == id(1))),
        "{after:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Text cues (CT-05): a picture made from text, shown on a stage until stopped.

fn text_on(n: u128, stage: Option<StageId>) -> Cue {
    cue(
        n,
        CueKind::Text {
            picture: Default::default(),
            stage,
            geometry: Default::default(),
            style: Default::default(),
        },
    )
}

fn edit_style(rig: &mut Rig, n: u128, f: impl FnOnce(&mut TextStyle)) {
    if let CueKind::Text { style, .. } = &mut rig.find_mut(n).kind {
        f(style);
    }
    rig.engine.model_changed();
}

/// "Broken states": no stage, a stage that is gone, a font the stage host reported missing and a
/// size no stage plays each break the cue with their reason, GO on it starts nothing and the
/// next cue is still reached, and fixing each clears it.
#[test]
fn a_text_cue_is_broken_for_no_stage_a_missing_font_or_an_invalid_size_until_fixed() {
    let mut rig = rig(vec![
        text_on(1, None),
        memo(2),
        text_on(3, Some(stage_id(1))),
    ]);
    assert_eq!(rig.problems(1), vec![CueProblem::NoStage]);
    assert_eq!(rig.state(1), CueState::Broken);
    assert!(voice_starts(&rig.go(5)).is_empty());
    assert!(rig.problems(3).is_empty());
    // Given a good stage, it is ready.
    if let CueKind::Text { stage, .. } = &mut rig.find_mut(1).kind {
        *stage = Some(stage_id(1));
    }
    rig.engine.model_changed();
    rig.tick(6);
    assert!(rig.problems(1).is_empty());
    // The stage host says the cue's font is not on this machine.
    rig.at(
        10,
        Input::FontStatus {
            fonts: vec![("Helvetica-Bold".into(), true)],
        },
    );
    let missing = CueProblem::MissingFont {
        font: "Helvetica-Bold".into(),
    };
    assert_eq!(rig.problems(1), vec![missing.clone()]);
    assert_eq!(rig.problems(3), vec![missing.clone()]);
    assert_eq!(rig.state(1), CueState::Broken);
    // A cue in another font is not affected; choosing the other font clears it.
    edit_style(&mut rig, 3, |s| s.font = "Menlo-Regular".into());
    rig.tick(11);
    assert!(rig.problems(3).is_empty());
    // The stored name is kept as it was while the cue is broken.
    match &rig.find_mut(1).kind {
        CueKind::Text { style, .. } => assert_eq!(style.font, "Helvetica-Bold"),
        other => panic!("{other:?}"),
    }
    // The font comes back (installed): the cue is ready again without an edit.
    rig.at(
        12,
        Input::FontStatus {
            fonts: vec![("Helvetica-Bold".into(), false)],
        },
    );
    assert!(rig.problems(1).is_empty());
    // A styled part's font counts too: missing, it breaks the cue; back, it clears it.
    edit_style(&mut rig, 3, |s| {
        s.runs = vec![TextRun {
            start: 0,
            length: 1,
            font: Some("Gone-Font".into()),
            ..TextRun::default()
        }];
    });
    rig.tick(12);
    rig.at(
        12,
        Input::FontStatus {
            fonts: vec![("Gone-Font".into(), true)],
        },
    );
    assert_eq!(
        rig.problems(3),
        vec![CueProblem::MissingFont {
            font: "Gone-Font".into()
        }]
    );
    assert!(rig.problems(1).is_empty(), "a cue without that part is not");
    rig.at(
        12,
        Input::FontStatus {
            fonts: vec![("Gone-Font".into(), false)],
        },
    );
    assert!(rig.problems(3).is_empty());
    // An absurd width marks it broken ("invalid size") and fixing the value clears it.
    edit_style(&mut rig, 1, |s| s.width = Some(1_000_000.0));
    rig.tick(13);
    assert_eq!(rig.problems(1), vec![CueProblem::InvalidSize]);
    edit_style(&mut rig, 1, |s| s.width = Some(600.0));
    rig.tick(14);
    assert!(rig.problems(1).is_empty());
    // The stage is removed: the cue breaks, and comes back with it.
    let stages = std::mem::take(&mut rig.ws.stages);
    rig.engine.model_changed();
    rig.tick(15);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::StageMissing { stage: stage_id(1) }]
    );
    rig.ws.stages = stages;
    rig.engine.model_changed();
    rig.tick(16);
    assert!(rig.problems(1).is_empty());
}

/// A Text cue plays as a still shown until it is stopped: its voice starts at GO, it has no
/// length of its own, and Stop ends it. A Fade cue may target it.
#[test]
fn a_text_cue_starts_a_picture_that_stays_until_it_is_stopped() {
    let mut rig = rig(vec![
        text_on(1, Some(stage_id(1))),
        memo(2),
        cue(3, fade(1)),
    ]);
    assert!(rig.problems(1).is_empty());
    assert!(rig.problems(3).is_empty(), "a Fade may target a Text cue");
    assert_eq!(voice_starts(&rig.go(5)), vec![(id(1), 5)]);
    rig.tick(6000);
    assert_eq!(
        rig.state(1),
        CueState::Running,
        "nothing ends a text on its own"
    );
    let actions = rig.stop(6001, 1);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::StopVoice { cue, .. } if *cue == id(1))),
        "{actions:?}"
    );
}

/// Revert Fade Action on a Fade of a picture (QLab 5 manual p. 247): its opacity and its turn go
/// back to where they were before it ran, at once (a picture has no de-zipper).
#[test]
fn revert_fade_action_puts_a_pictures_values_back_at_once() {
    let fade = turn_fade(2, RotationType::Z, FadeMode::Absolute, |g| {
        g.rotation = 90.0;
        g.fade_opacity = true;
        g.opacity = 0.25;
    });
    let mut rig = rig(vec![video_on(1, Some(stage_id(1))), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.tick(2000);
    let back = rig.at(2100, Input::RevertFade { cue: id(2) });
    assert_eq!(
        picture_ramps(&back),
        vec![(
            id(1),
            PictureParam::Opacity,
            2100,
            1.0,
            0,
            RampCurve::LINEAR
        )]
    );
    let t = turns(&back);
    assert_eq!(t.len(), 1);
    let (turn, from, to) = t[0];
    assert_eq!((from, to), (90.0, 0.0), "back along the same turn");
    assert!(turn.at(0.0).near(Orientation::UPRIGHT, 1e-9));
}

// ---------------------------------------------------------------------------------------------
// Fades of a picture's effects (VID-10).

const fn of_effect(n: u128, kind: EffectKind, param: &'static str) -> LevelParam {
    LevelParam::Effect {
        effect: EffectId(uuid::Uuid::from_u128(n)),
        kind,
        param,
    }
}

const BRIGHTNESS: LevelParam = of_effect(1, EffectKind::Colour, "brightness");
const CONTRAST: LevelParam = of_effect(1, EffectKind::Colour, "contrast");

/// `c` with these effects of its picture (in a Fade cue: those it moves).
fn through(mut c: Cue, list: serde_json::Value) -> Cue {
    set_picture_effects(&mut c.kind, effects(list));
    c
}

/// Effect 1, colour, at `brightness`, as a Fade cue or its target holds it.
fn colour(brightness: f64, ticks: &[&str]) -> serde_json::Value {
    let params = serde_json::json!({ "brightness": brightness });
    picture_effect(1, "colour", params, ticks)
}

/// Video cue 1 with colour effect 1 at `brightness`.
fn graded(brightness: f64) -> Cue {
    let list = serde_json::json!([colour(brightness, &[])]);
    through(video_on(1, Some(stage_id(1))), list)
}

/// A linear Fade of cue 1 over `seconds` that moves what `list` ticks and nothing else.
fn effects_fade(n: u128, seconds: f64, mode: FadeMode, list: serde_json::Value) -> Cue {
    through(
        picture_fade(n, 1, seconds, FadeCurve::Linear, mode, |_| {}),
        list,
    )
}

fn brightness_fade(n: u128, seconds: f64, to: f64) -> Cue {
    let list = serde_json::json!([colour(to, &["brightness"])]);
    effects_fade(n, seconds, FadeMode::Absolute, list)
}

/// Each ramp of an effect's value: (param, at, to, frames).
fn effect_ramps(actions: &[Action]) -> Vec<(LevelParam, SampleTime, f32, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                at,
                param: param @ LevelParam::Effect { .. },
                gain,
                frames,
                ..
            } => Some((*param, *at, *gain, *frames)),
            _ => None,
        })
        .collect()
}

/// Flow 9: only the ticked numbers of the target's effects glide over the Fade's duration, and
/// stay. A number not ticked, a choice (which has no tick) and an effect switched off in the Fade
/// are left as they are; one switched off in the target is moved all the same. A Text cue's the
/// same.
#[test]
fn a_fade_glides_only_the_ticked_numbers_of_its_targets_picture_effects() {
    let own = serde_json::json!([
        colour(0.0, &[]),
        { "id": effect_id(2), "kind": "tint", "on": false },
        { "id": effect_id(3), "kind": "gamma" },
    ]);
    let mut off = picture_effect(3, "gamma", serde_json::json!({ "power": 5.0 }), &["power"]);
    off["on"] = false.into();
    let grade = serde_json::json!({ "brightness": 0.5, "contrast": 3.0 });
    let tint = serde_json::json!({ "mode": 1.0, "amount": 0.25 });
    let wanted = serde_json::json!([
        picture_effect(1, "colour", grade, &["brightness"]),
        picture_effect(2, "tint", tint, &["amount", "mode"]),
        off,
    ]);
    let amount = of_effect(2, EffectKind::Tint, "amount");
    for target in [
        video_on(1, Some(stage_id(1))),
        text_on(1, Some(stage_id(1))),
    ] {
        let fade = effects_fade(2, 4.0, FadeMode::Absolute, wanted.clone());
        let mut rig = rig(vec![through(target, own.clone()), fade]);
        assert!(rig.problems(2).is_empty());
        rig.start(0, 1);
        assert_eq!(
            effect_ramps(&rig.start(1000, 2)),
            vec![(BRIGHTNESS, 1000, 0.5, 4000), (amount, 1000, 0.25, 4000)]
        );
        assert_eq!(rig.state(1), CueState::Fading);
        assert_eq!(rig.level(1, BRIGHTNESS, 3000), Some(0.25));
        assert!(effect_ramps(&rig.tick(5000)).is_empty());
        assert_eq!(
            (rig.state(1), rig.state(2)),
            (CueState::Running, CueState::Idle)
        );
        assert_eq!(rig.level(1, BRIGHTNESS, 9000), Some(0.5));
        assert_eq!(rig.level(1, CONTRAST, 9000), None);
    }
}

/// Flow 9: a pause holds the value, a resume goes on, a second Fade takes over from where the
/// first has it and the first does no more, a stop leaves it, and a revert puts it back at once.
/// What a picture drawn anew needs (flow 16) is told as for its geometry.
#[test]
fn a_faded_picture_effect_is_held_resumed_taken_over_and_reverted() {
    let mut rig = rig(vec![
        graded(0.0),
        brightness_fade(2, 1.0, 1.0),
        brightness_fade(3, 1.0, 0.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    assert_eq!(
        effect_ramps(&rig.pause(500, 2)),
        vec![(BRIGHTNESS, 500, 0.5, 0)]
    );
    assert_eq!(
        effect_ramps(&rig.resume(2000, 2)),
        vec![(BRIGHTNESS, 2000, 1.0, 500)]
    );
    assert_eq!(
        effect_ramps(&rig.start(2250, 3)),
        vec![(BRIGHTNESS, 2250, 0.0, 1000)]
    );
    assert_eq!(rig.level(1, BRIGHTNESS, 2250), Some(0.75));
    let ramps = rig.engine.fade_ramps(id(1), 2750);
    assert_eq!(ramps.len(), 1);
    assert_eq!(
        (ramps[0].param, ramps[0].value, ramps[0].to, ramps[0].end),
        (BRIGHTNESS, 0.375, 0.0, 3250)
    );
    assert!(effect_ramps(&rig.stop(2300, 2)).is_empty());
    assert_eq!(
        effect_ramps(&rig.stop(2750, 3)),
        vec![(BRIGHTNESS, 2750, 0.375, 0)]
    );
    assert_eq!(
        effect_ramps(&rig.at(3000, Input::RevertFade { cue: id(3) })),
        vec![(BRIGHTNESS, 3000, 0.75, 0)]
    );
}

/// A relative Fade moves a number on by its own, from where it is, and a number ends within its
/// range whatever is asked of it.
#[test]
fn a_relative_fade_adds_to_a_picture_effect_and_every_target_is_within_range() {
    let hue = of_effect(1, EffectKind::Colour, "hue");
    let list = |brightness: f64, hue: f64| {
        let params = serde_json::json!({ "brightness": brightness, "hue": hue });
        serde_json::json!([picture_effect(1, "colour", params, &["brightness", "hue"])])
    };
    let mut rig = rig(vec![
        graded(0.5),
        effects_fade(2, 1.0, FadeMode::Relative, list(-0.25, 120.0)),
        effects_fade(3, 1.0, FadeMode::Relative, list(0.0, -90.0)),
        effects_fade(4, 1.0, FadeMode::Absolute, list(-7.0, 1e9)),
    ]);
    rig.start(0, 1);
    assert_eq!(
        effect_ramps(&rig.start(0, 2)),
        vec![(BRIGHTNESS, 0, 0.25, 1000), (hue, 0, 120.0, 1000)]
    );
    // Again halfway: on from where it is then, and no further than it can go.
    rig.start(1000, 2);
    assert_eq!(rig.level(1, hue, 2000), Some(180.0));
    assert_eq!(
        effect_ramps(&rig.start(1500, 3)),
        vec![(BRIGHTNESS, 1500, 0.125, 1000), (hue, 1500, 60.0, 1000)]
    );
    assert_eq!(
        effect_ramps(&rig.start(3000, 4)),
        vec![(BRIGHTNESS, 3000, -1.0, 1000), (hue, 3000, 180.0, 1000)]
    );
}

/// A relative Fade lowers a number whose range starts at 0 by a negative amount, and stops at the
/// range's end; a second one, taking over halfway, adds to where the first has it. In absolute mode
/// an amount left from the other mode goes no further than the range.
#[test]
fn a_relative_fade_lowers_contrast_and_stops_at_the_end_of_its_range() {
    let fade = |n, mode, contrast: f64| {
        let params = serde_json::json!({ "contrast": contrast });
        let list = serde_json::json!([picture_effect(1, "colour", params, &["contrast"])]);
        effects_fade(n, 1.0, mode, list)
    };
    let mut rig = rig(vec![
        graded(0.0),
        fade(2, FadeMode::Relative, -0.5),
        fade(3, FadeMode::Relative, -0.25),
        fade(4, FadeMode::Relative, -3.0),
        fade(5, FadeMode::Absolute, -0.5),
    ]);
    rig.start(0, 1);
    assert_eq!(
        effect_ramps(&rig.start(0, 2)),
        vec![(CONTRAST, 0, 0.5, 1000)]
    );
    assert_eq!(
        effect_ramps(&rig.start(500, 3)),
        vec![(CONTRAST, 500, 0.5, 1000)]
    );
    assert_eq!(rig.level(1, CONTRAST, 500), Some(0.75));
    assert!(effect_ramps(&rig.stop(600, 2)).is_empty());
    rig.tick(1500);
    assert_eq!(
        effect_ramps(&rig.start(2000, 4)),
        vec![(CONTRAST, 2000, 0.0, 1000)]
    );
    rig.at(3000, Input::RevertFade { cue: id(4) });
    assert_eq!(
        effect_ramps(&rig.start(3000, 5)),
        vec![(CONTRAST, 3000, 0.0, 1000)]
    );
}

/// Flow 9: a Fade of picture effects alone has something to fade, unless none of their numbers is
/// ticked or its target has no picture; and it is broken, naming the effect and its list, while
/// its target lacks one it moves. An effect of the sound under the same id is another.
#[test]
fn a_fade_of_picture_effects_its_target_lacks_is_broken_and_says_so() {
    let missing = |n| {
        vec![CueProblem::EffectMissing {
            list: Medium::Picture,
            effect: effect_id(n),
        }]
    };
    let nothing = || vec![CueProblem::NothingToFade];
    let set = |rig: &mut Rig, now, n, list| {
        set_picture_effects(&mut rig.find_mut(n).kind, effects(list));
        rig.tick(now)
    };
    let mut rig = rig(vec![graded(0.0), brightness_fade(2, 1.0, 1.0)]);
    assert!(rig.problems(2).is_empty());
    set(&mut rig, 1, 2, serde_json::json!([colour(1.0, &[])]));
    assert_eq!(rig.problems(2), nothing());
    // A choice cannot be ticked, nor anything of an effect openLab does not have.
    let mode = serde_json::json!({ "mode": 1.0 });
    let ripple = serde_json::json!({ "radius": 9.0 });
    let list = serde_json::json!([
        picture_effect(5, "tint", mode, &["mode"]),
        picture_effect(6, "ripple", ripple, &["radius"]),
    ]);
    set(&mut rig, 2, 2, list);
    assert_eq!(rig.problems(2), nothing());
    set(
        &mut rig,
        3,
        2,
        serde_json::json!([colour(1.0, &["brightness"])]),
    );
    assert!(rig.problems(2).is_empty());

    let a = set(&mut rig, 4, 1, serde_json::json!([]));
    assert_eq!(rig.problems(2), missing(1));
    assert!(a.contains(&Action::StateChanged {
        cue: id(2),
        state: CueState::Broken,
        at: 4
    }));
    // The same id in its sound's list, or another kind under it, mends nothing.
    let sound = effects(serde_json::json!([delay(1, 100.0)]));
    set_effects(&mut rig.find_mut(1).kind, sound);
    let gamma = serde_json::json!([{ "id": effect_id(1), "kind": "gamma" }]);
    set(&mut rig, 5, 1, gamma);
    assert_eq!(rig.problems(2), missing(1));
    set(&mut rig, 6, 1, serde_json::json!([colour(0.0, &[])]));
    assert!(rig.problems(2).is_empty());
    // An Audio cue has no picture: the ticks count for nothing.
    rig.find_mut(1).kind = audio();
    rig.tick(7);
    assert_eq!(rig.problems(2), nothing());
}

/// One Fade moves the volume, the geometry, an effect of the sound and one of the picture together,
/// and stops its target when done. The two effects share an id and a parameter's name, as ids
/// are only unique within a list.
#[test]
fn one_fade_moves_volume_geometry_and_both_sorts_of_effect_at_once() {
    let of_sound = of_effect(1, EffectKind::Compressor, "threshold");
    let of_picture = of_effect(1, EffectKind::Key, "threshold");
    let list = |kind: &str, threshold: f64| {
        let params = serde_json::json!({ "threshold": threshold });
        let mut effect = picture_effect(1, kind, params, &["threshold"]);
        if kind == "compressor" {
            effect.as_object_mut().unwrap().remove("fade");
        }
        serde_json::json!([effect])
    };
    let mut target = through(sounding_on(1, Some(patch_id(1))), list("key", 0.5));
    set_effects(&mut target.kind, effects(list("compressor", -20.0)));
    let mut fade = through(opacity_fade(2, 2.0, 0.0), list("key", 1.0));
    set_effects(&mut fade.kind, effects(list("compressor", -40.0)));
    if let CueKind::Fade {
        levels,
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        levels.master_db = Some(-120.0);
        *stop_target_when_done = true;
    }
    let mut rig = rig(vec![target, fade]);
    assert!(rig.problems(2).is_empty());
    rig.start(0, 1);
    rig.start(0, 2);
    let at = |rig: &Rig, now| {
        [LevelParam::Master, OPACITY, of_sound, of_picture]
            .map(|param| rig.level(1, param, now).unwrap())
    };
    assert_eq!(at(&rig, 1000), [0.5, 0.5, -30.0, 0.75]);
    rig.pause(1000, 2);
    assert_eq!(at(&rig, 5000), [0.5, 0.5, -30.0, 0.75]);
    rig.resume(6000, 2);
    assert_eq!(at(&rig, 7000), [0.0, 0.0, -40.0, 1.0]);
    let end = rig.tick(7000);
    assert_eq!(voice_stops(&end), vec![(id(1), 7000, None)]);
    assert_eq!(
        (rig.state(1), rig.state(2)),
        (CueState::Idle, CueState::Idle)
    );
}

/// A target not playing: nothing is moved, nor when it starts during the Fade, which still takes
/// its time.
#[test]
fn a_fade_of_a_picture_effect_on_a_video_that_is_not_running_moves_nothing() {
    let mut rig = rig(vec![graded(0.0), brightness_fade(2, 1.0, 1.0)]);
    let go = rig.start(0, 2);
    assert!(effect_ramps(&go).is_empty());
    assert_eq!(
        warnings(&go),
        vec![EngineWarning::TargetNotRunning {
            cue: id(2),
            target: id(1)
        }]
    );
    assert!(effect_ramps(&rig.start(500, 1)).is_empty());
    assert_eq!(rig.level(1, BRIGHTNESS, 900), None);
    assert_eq!(rig.state(2), CueState::Running);
    rig.tick(1000);
    assert_eq!(rig.state(2), CueState::Idle);
}

/// The target ends, or is started afresh, during the Fade: the new run has the cue's own values,
/// the Fade ends on its time and touches it no more. A movie that loops is faded across its loops.
#[test]
fn a_fade_of_a_picture_effect_outlives_its_targets_run_and_crosses_its_loops() {
    let mut target = graded(0.0);
    if let CueKind::Video { timing, .. } = &mut target.kind {
        timing.last_slice_play_count = PlayCount::Endless;
    }
    let mut rig = rig(vec![target, brightness_fade(2, 4.0, 1.0)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.tick(2000);
    assert_eq!(rig.level(1, BRIGHTNESS, 2000), Some(0.5));
    // Its picture ends of itself (the binary says so), and it is started again.
    rig.ended(2000, 1, 2000);
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Running);
    rig.start(2500, 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(effect_ramps(&rig.pause(3000, 2)).is_empty());
    assert!(effect_ramps(&rig.resume(3500, 2)).is_empty());
    assert!(effect_ramps(&rig.tick(4500)).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, BRIGHTNESS, 4500), None);
    let back = rig.at(4600, Input::RevertFade { cue: id(2) });
    assert!(effect_ramps(&back).is_empty());
}

/// A panic holds the effect where the Fade has it while the picture fades out; a second one ends
/// the picture and moves nothing.
#[test]
fn a_panic_holds_a_fade_of_a_picture_effect_where_it_is() {
    let mut rig = rig(vec![graded(0.0), brightness_fade(2, 4.0, 1.0)]);
    rig.ws.settings.panic_duration = 2.0;
    rig.start(0, 1);
    rig.start(0, 2);
    let panic = rig.at(1000, Input::PANIC);
    assert_eq!(effect_ramps(&panic), vec![(BRIGHTNESS, 1000, 0.25, 0)]);
    assert_eq!(voice_stops(&panic)[0].2.map(|f| f.frames), Some(2000));
    let again = rig.at(1500, Input::PANIC);
    assert!(effect_ramps(&again).is_empty());
    assert_eq!(voice_stops(&again).len(), 1);
    assert_eq!(rig.state(1), CueState::Idle);
}

/// Flows 2 and 3: an edit of a playing picture's effects comes as the sound's do, said to be of the
/// picture: a value as a short ramp, a tick, a new order as the whole list followed by where a Fade
/// has what it moves. An effect removed leaves the Fade, which goes on to its end.
#[test]
fn an_edit_of_a_playing_pictures_effects_reaches_it_and_a_removed_one_leaves_its_fade() {
    let exposure = |stops: f64, on: bool| {
        serde_json::json!({
            "id": effect_id(2), "kind": "exposure", "on": on, "params": { "stops": stops },
        })
    };
    let stops = of_effect(2, EffectKind::Exposure, "stops");
    let mut target = graded(0.0);
    let list = serde_json::json!([colour(0.0, &[]), exposure(0.0, true)]);
    set_picture_effects(&mut target.kind, effects(list));
    let mut rig = rig(vec![target, brightness_fade(2, 4.0, 1.0)]);
    let set = |rig: &mut Rig, now, list: &serde_json::Value| {
        set_picture_effects(&mut rig.find_mut(1).kind, effects(list.clone()));
        rig.tick(now)
    };
    rig.start(0, 1);
    rig.start(0, 2);
    let run = rig.run(1);
    // Of an effect the Fade does not move: the Fade goes on.
    let list = serde_json::json!([colour(0.0, &[]), exposure(2.0, true)]);
    assert_eq!(
        effect_ramps(&set(&mut rig, 100, &list)),
        vec![(stops, 100, 2.0, 10)]
    );
    let list = serde_json::json!([colour(0.0, &[]), exposure(2.0, false)]);
    let a = set(&mut rig, 200, &list);
    assert!(a.contains(&Action::SwitchEffect {
        cue: id(1),
        run,
        at: 200,
        effect: effect_id(2),
        kind: EffectKind::Exposure,
        on: false,
    }));
    let list = serde_json::json!([exposure(2.0, false), colour(0.0, &[])]);
    let a = set(&mut rig, 1000, &list);
    assert!(a.contains(&Action::SetEffects {
        cue: id(1),
        run,
        at: 1000,
        list: Medium::Picture,
        effects: effects(list),
    }));
    assert_eq!(
        effect_ramps(&a),
        vec![(BRIGHTNESS, 1000, 0.25, 0), (BRIGHTNESS, 1000, 1.0, 3000)]
    );
    let a = set(&mut rig, 2000, &serde_json::json!([exposure(2.0, false)]));
    assert!(effect_ramps(&a).is_empty());
    assert_eq!(rig.level(1, BRIGHTNESS, 2000), None);
    assert_eq!(rig.state(2), CueState::Running);
    assert!(effect_ramps(&rig.tick(4000)).is_empty());
    assert_eq!(rig.state(2), CueState::Broken, "its target lacks it now");
}

/// An edit of an effect's value a Fade moves takes it over and ends the Fade without stopping its
/// target; what else of the picture it moves goes on to where it was going, as when a value of the
/// geometry is edited (Q524).
#[test]
fn an_edit_of_a_picture_effect_a_fade_moves_takes_it_over_and_the_rest_goes_on() {
    let both = serde_json::json!({ "brightness": 1.0, "contrast": 3.0 });
    let list = serde_json::json!([picture_effect(
        1,
        "colour",
        both,
        &["brightness", "contrast"]
    )]);
    let mut fade = through(opacity_fade(2, 4.0, 0.0), list);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = true;
    }
    let mut rig = rig(vec![graded(0.0), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    let edit = effects(serde_json::json!([colour(-0.5, &[])]));
    set_picture_effects(&mut rig.find_mut(1).kind, edit);
    let a = rig.tick(1000);
    assert_eq!(effect_ramps(&a), vec![(BRIGHTNESS, 1000, -0.5, 10)]);
    assert!(picture_ramps(&a).is_empty());
    assert_eq!(
        (rig.state(1), rig.state(2)),
        (CueState::Running, CueState::Idle)
    );
    assert_eq!(rig.level(1, CONTRAST, 2000), Some(2.0));
    assert_eq!(rig.level(1, OPACITY, 2000), Some(0.5));
    assert!(voice_stops(&rig.tick(4000)).is_empty());
}
