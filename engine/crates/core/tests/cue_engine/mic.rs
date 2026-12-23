// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Mic cues (CT-02) in the cue engine: why one is broken (QLab 5 manual p. 188), that GO starts
//! its voice and it runs until stopped or its duration ends, and that a Fade cue moves its
//! levels. Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

fn mic_rig(cues: Vec<Cue>) -> Rig {
    let mut ws = workspace(cues);
    ws.input_patches.push(input_patch());
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    rig.check_cache = true;
    rig
}

fn set_mic(rig: &mut Rig, n: u128, f: impl FnOnce(&mut CueKind)) {
    f(&mut rig.find_mut(n).kind);
    rig.last = None;
}

fn status(rig: &mut Rig, now: SampleTime, resolution: InputResolution) -> Vec<Action> {
    rig.at(
        now,
        Input::InputStatus {
            patch: input_id(1),
            resolution,
        },
    )
}

fn available(channels: u16) -> InputResolution {
    InputResolution::Available {
        device: "USB Interface".into(),
        channels,
    }
}

/// Each reason QLab gives a Mic cue for being broken, and that it clears once fixed: no input
/// or output patch, a patch not in the workspace, no microphone access, a device gone or with
/// too few inputs. GO on a broken Mic cue starts no voice.
#[test]
fn a_mic_cue_shows_why_it_cannot_play_and_clears_when_fixed() {
    let mut rig = mic_rig(vec![cue(1, mic()), memo(2)]);
    assert!(
        rig.problems(1).is_empty(),
        "unreported input is taken as there"
    );
    set_mic(&mut rig, 1, |k| {
        if let CueKind::Mic {
            input_patch, patch, ..
        } = k
        {
            (*input_patch, *patch) = (None, None);
        }
    });
    rig.tick(1);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::NoInputPatch, CueProblem::NoPatch]
    );
    set_mic(&mut rig, 1, |k| {
        if let CueKind::Mic {
            input_patch, patch, ..
        } = k
        {
            (*input_patch, *patch) = (Some(input_id(9)), Some(patch_id(9)));
        }
    });
    rig.tick(2);
    assert_eq!(
        rig.problems(1),
        vec![
            CueProblem::InputPatchMissing { patch: input_id(9) },
            CueProblem::PatchMissing { patch: patch_id(9) },
        ]
    );
    set_mic(&mut rig, 1, |k| *k = mic());
    rig.tick(3);
    assert!(rig.problems(1).is_empty());

    let denied = InputResolution::PermissionDenied {
        device: "USB Interface".into(),
    };
    status(&mut rig, 4, denied.clone());
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::InputUnavailable {
            patch: input_id(1),
            resolution: denied,
        }]
    );
    assert_eq!(rig.state(1), CueState::Broken);
    let actions = rig.go(5);
    assert!(voice_starts(&actions).is_empty());
    assert!(actions.contains(&Action::Warning(EngineWarning::CueBroken { cue: id(1) })));

    let gone = InputResolution::DeviceMissing {
        device: "USB Interface".into(),
    };
    status(&mut rig, 6, gone.clone());
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::InputUnavailable {
            patch: input_id(1),
            resolution: gone,
        }]
    );
    // Channels 3 and 4 of a two-input device.
    set_mic(&mut rig, 1, |k| {
        if let CueKind::Mic { first_channel, .. } = k {
            *first_channel = 3;
        }
    });
    status(&mut rig, 7, available(2));
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::InputChannelsMissing {
            patch: input_id(1),
            needed: 4,
            available: 2,
        }]
    );
    status(&mut rig, 8, available(4));
    assert!(rig.problems(1).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
}

/// GO starts a Mic cue's voice; with no duration it runs until stopped, with one it is a
/// timed cue whose voice ends then; Stop and Panic stop it.
#[test]
fn go_starts_a_mic_cue_that_runs_until_stopped_and_panic_stops_it() {
    let mut rig = mic_rig(vec![cue(1, mic()), memo(2)]);
    let actions = rig.go(0);
    assert_eq!(voice_starts(&actions), vec![(id(1), 0)]);
    rig.tick(600_000);
    assert_eq!(
        rig.state(1),
        CueState::Running,
        "ten minutes on, still live"
    );
    let actions = rig.stop(600_010, 1);
    assert_eq!(voice_stops(&actions).len(), 1);

    rig.start(700_000, 1);
    assert_eq!(rig.state(1), CueState::Running);
    let actions = rig.at(700_100, Input::Panic);
    assert_eq!(voice_stops(&actions).len(), 1);
}

/// A Fade cue can target a Mic cue (QLab 5 manual p. 186: its levels fade as an Audio cue's)
/// and ramps its master.
#[test]
fn a_fade_cue_fades_a_playing_mic_cue() {
    let fade = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 2.0,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-20.0),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: true,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    );
    let mut rig = mic_rig(vec![cue(1, mic()), fade]);
    assert!(rig.problems(2).is_empty(), "{:?}", rig.problems(2));
    rig.go(0);
    let actions = rig.go(100);
    assert!(
        actions.iter().any(|a| matches!(a,
            Action::Ramp { cue, param: LevelParam::Master, frames: 2000, .. } if *cue == id(1))),
        "{actions:?}"
    );
    let actions = rig.tick(2_100);
    assert_eq!(voice_stops(&actions).len(), 1, "stops its target when done");
}
