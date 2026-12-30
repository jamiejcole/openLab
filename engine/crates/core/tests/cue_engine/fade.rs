// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Fade cues (CT-10 audio levels). Virtual sample
//! clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

use ContinueMode::{AutoFollow as AF, DoNotContinue as DNC};

/// A Fade of cue `target` over `seconds` to `levels`.
fn fade_to(
    n: u128,
    target: u128,
    seconds: f64,
    curve: FadeCurve,
    levels: FadeLevels,
    stop: bool,
) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: seconds,
            curve: FadeCueCurve::like(curve),
            levels,
            stop_target_when_done: stop,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    )
}

fn master(db: f64) -> FadeLevels {
    FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: Some(db),
        output_db: vec![],
        crosspoints: vec![],
    }
}

/// A linear master fade of cue 1 over `seconds` to `db`.
fn master_fade(n: u128, seconds: f64, db: f64) -> Cue {
    fade_to(n, 1, seconds, FadeCurve::Linear, master(db), false)
}

#[derive(Debug, PartialEq)]
struct R {
    cue: CueId,
    at: SampleTime,
    param: LevelParam,
    gain: f32,
    frames: SampleTime,
    curve: RampCurve,
}

fn ramps(actions: &[Action]) -> Vec<R> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                cue,
                at,
                param,
                gain,
                frames,
                curve,
                ..
            } => Some(R {
                cue: *cue,
                at: *at,
                param: *param,
                gain: *gain,
                frames: *frames,
                curve: curve.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn ramp(n: u128, at: SampleTime, param: LevelParam, gain: f32, frames: SampleTime) -> R {
    R {
        cue: id(n),
        at,
        param,
        gain,
        frames,
        curve: RampCurve::from(FadeCurve::Linear),
    }
}

const M: LevelParam = LevelParam::Master;

#[test]
fn fade_ramps_the_targets_levels_with_its_curve_and_duration() {
    let levels = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: Some(SILENCE_DB),
        // Output 2 is beyond the target's two outputs: ignored.
        output_db: vec![Some(-6.0), None, Some(-3.0)],
        crosspoints: vec![
            FadeCrosspoint {
                input: 1,
                output: 0,
                db: -10.0,
            },
            // Output 5 does not exist: ignored.
            FadeCrosspoint {
                input: 0,
                output: 5,
                db: -10.0,
            },
        ],
    };
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 5.0, FadeCurve::EqualPower, levels, false),
    ]);
    rig.start(0, 1);
    let run = rig.run(1);
    let go = rig.start(1000, 2);
    let eq = |param, gain| R {
        cue: id(1),
        at: 1000,
        param,
        gain,
        frames: 5000,
        curve: RampCurve::from(FadeCurve::EqualPower),
    };
    assert_eq!(
        ramps(&go),
        vec![
            eq(M, 0.0),
            eq(LevelParam::Output(0), db_to_gain(-6.0)),
            eq(
                LevelParam::Crosspoint {
                    input: 1,
                    output: 0
                },
                db_to_gain(-10.0)
            ),
        ]
    );
    assert!(
        go.iter()
            .all(|a| !matches!(a, Action::Ramp { run: r, .. } if *r != run))
    );
    assert!(warnings(&go).is_empty());
    assert_eq!(rig.state(1), CueState::Fading);
    assert_eq!(rig.state(2), CueState::Running);
    // The unlisted crosspoint starts from silence, the rest from the model's levels.
    let xp = LevelParam::Crosspoint {
        input: 1,
        output: 0,
    };
    assert_eq!(rig.level(1, xp, 1000), Some(0.0));
    assert_eq!(rig.level(1, M, 1000), Some(1.0));
    assert_eq!(
        rig.level(1, M, 3500),
        Some(ramp_gain(1.0, 0.0, 2500, 5000, FadeCurve::EqualPower))
    );
    // The fade's action completes at its end; the target is back to running.
    assert!(changes(&rig.tick(5999), 2).is_empty());
    let end = rig.tick(6000);
    assert_eq!(changes(&end, 2), vec![(CueState::Idle, 6000)]);
    assert_eq!(changes(&end, 1), vec![(CueState::Running, 6000)]);
    assert_eq!(rig.level(1, M, 6000), Some(0.0));
}

/// A Fade of cue 1's master to `db` over 5.12 s (half way is a whole number of the curve's
/// 64-sample knots) on `curve`.
fn curved_fade(n: u128, db: f64, curve: FadeCueCurve) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 5.12,
            curve,
            levels: master(db),
            stop_target_when_done: false,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    )
}

#[test]
fn a_custom_curve_puts_the_level_on_qlabs_smooth_curve_near_its_point() {
    // Falling (0 dB to silence) with a point drawn at 20 % of the way up, half way along. As
    // QLab 5 draws it, the point is the control of a quadratic Bezier from the start to the end:
    // half way the curve is at 1/4 · 1 + 1/2 · 0.2 + 1/4 · 0 = 0.35, not on the point.
    let curve = FadeCueCurve {
        audio_domain: AudioDomain::Linear,
        rising: CurveShape::default(),
        falling: CurveShape {
            kind: CurveType::Custom,
            parameter: 1.0,
            points: vec![CurvePoint { t: 0.5, v: 0.2 }],
        },
    };
    let mut rig = Rig::new(vec![sound(1), curved_fade(2, SILENCE_DB, curve)]);
    rig.start(0, 1);
    let go = rig.start(1000, 2);
    assert!(matches!(
        &ramps(&go)[..],
        [R {
            curve: RampCurve::Shaped(_),
            frames: 5120,
            ..
        }]
    ));
    let half = rig.level(1, M, 1000 + 2560).unwrap();
    assert!((half - 0.35).abs() < 1e-6, "{half}");
    // A quarter and three quarters of the way: 0.6375 and 0.1375 on the same Bezier.
    let quarter = rig.level(1, M, 1000 + 1280).unwrap();
    assert!((quarter - 0.6375).abs() < 1e-6, "{quarter}");
    let three = rig.level(1, M, 1000 + 3840).unwrap();
    assert!((three - 0.1375).abs() < 1e-6, "{three}");
    assert_eq!(rig.level(1, M, 1000 + 5120), Some(0.0));
}

#[test]
fn a_fade_moves_its_level_in_its_audio_domain() {
    // Straight up from silence to 0 dB: half way is half the slider's travel (−24 dB), half the
    // dB from the workspace minimum (−60 dB, so −30 dB), or half the amplitude.
    let straight = CurveShape {
        kind: CurveType::Linear,
        ..Default::default()
    };
    for (domain, want) in [
        (AudioDomain::Slider, 0.0625f32),
        (AudioDomain::Decibel, db_to_gain(-30.0)),
        (AudioDomain::Linear, 0.5),
    ] {
        let curve = FadeCueCurve {
            audio_domain: domain,
            rising: straight.clone(),
            falling: straight.clone(),
        };
        let mut rig = Rig::new(vec![sound(1), curved_fade(2, 0.0, curve)]);
        rig.ws.settings.output_min_db = -60.0;
        rig.ws
            .apply(Command::SetCueProperty {
                id: id(1),
                property: CueProperty::Kind {
                    value: {
                        let mut k = rig.ws.find_cue(id(1)).unwrap().kind.clone();
                        k.levels_mut().unwrap().master_db = SILENCE_DB;
                        k
                    },
                },
            })
            .unwrap();
        rig.start(0, 1);
        rig.start(1000, 2);
        let half = rig.level(1, M, 1000 + 2560).unwrap();
        assert!((half - want).abs() < 1e-6, "{domain:?}: {half}");
    }
}

#[test]
fn stop_target_when_done_stops_it_on_the_fades_last_sample() {
    let mut rig = Rig::new(vec![
        sound(1),
        timed(
            fade_to(2, 1, 2.0, FadeCurve::Linear, master(SILENCE_DB), true),
            0.0,
            0.0,
            AF,
        ),
        memo(3),
    ]);
    rig.start(0, 1);
    rig.start(500, 2);
    assert!(voice_stops(&rig.tick(2499)).is_empty());
    let end = rig.tick(2500);
    assert_eq!(voice_stops(&end), vec![(id(1), 2500, None)]);
    assert_eq!(changes(&end, 1), vec![(CueState::Idle, 2500)]);
    // Its auto-follow fires on the same sample.
    assert_eq!(changes(&end, 3)[0], (CueState::PreWaiting, 2500));
}

/// A Fade whose stored path loops but that is aimed at an Audio cue follows no path: it is an
/// ordinary Fade that ends after its duration, its master ramp timed by it and its stop target
/// when done carried out (a looping Fade that never ended left the sound playing for ever).
#[test]
fn a_looping_path_fade_aimed_at_an_audio_cue_fades_and_ends() {
    let mut fade = fade_to(2, 1, 1.0, FadeCurve::Linear, master(SILENCE_DB), true);
    if let CueKind::Fade { path, .. } = &mut fade.kind {
        path.on = true;
        path.looped = true;
        path.points = vec![Pair { x: 0.0, y: 0.0 }, Pair { x: 100.0, y: 0.0 }];
    }
    let mut rig = Rig::new(vec![sound(1), fade]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    assert_eq!(ramps(&go), vec![ramp(1, 0, M, 0.0, 1000)]);
    let end = rig.tick(1000);
    assert_eq!(voice_stops(&end), vec![(id(1), 1000, None)]);
    assert_eq!(rig.state(2), CueState::Idle, "the Fade ended");
    assert_eq!(rig.state(1), CueState::Idle, "its target stopped");
}

/// Edits a Fade's duration as the inspector's `Duration` command does.
fn set_duration(rig: &mut Rig, n: u128, value: f64) {
    rig.ws
        .apply(Command::SetCueProperty {
            id: id(n),
            property: CueProperty::Duration { value },
        })
        .unwrap();
}

/// A linear 2 s fade of cue 1 from 0 dB to silence, started on 500 (its gain at `t` samples into
/// it is `1 − t / 2000`), auto-following into memo 3.
fn running_fade(stop: bool) -> Rig {
    let mut rig = Rig::new(vec![
        sound(1),
        timed(
            fade_to(2, 1, 2.0, FadeCurve::Linear, master(SILENCE_DB), stop),
            0.0,
            0.0,
            AF,
        ),
        memo(3),
    ]);
    rig.start(0, 1);
    rig.start(500, 2);
    rig
}

/// QLab 5.5.3: a running Fade takes its edited duration but keeps its rate. Shortened, it ends
/// at the new end (auto-follow then) where its original curve has got to; the level is held
/// there. Shortened to less than it has run, it ends at once, where it is.
#[test]
fn a_shortened_running_fade_ends_early_where_its_curve_is() {
    // (edited at, new duration, end, level there)
    for (at, edited, end, gain) in [
        (1000, 1.0, 1500, 0.5),
        (1000, 1.5, 2000, 0.25),
        (1500, 0.5, 1500, 0.5),
    ] {
        let case = format!("{edited} s at {at}");
        let mut rig = running_fade(false);
        rig.tick(at - 1);
        set_duration(&mut rig, 2, edited);
        let edit = rig.tick(at);
        let mut out = edit.clone();
        if end > at {
            // The ramp the mixer has goes on as planned until the new end.
            assert!(ramps(&edit).is_empty(), "{case}: {edit:?}");
            assert_eq!(changes(&edit, 3), vec![], "{case}");
            out = rig.tick(end - 1);
            assert!(ramps(&out).is_empty(), "{case}: {out:?}");
            out = rig.tick(end);
        }
        assert_eq!(ramps(&out), vec![ramp(1, end, M, gain, 0)], "{case}");
        assert_eq!(changes(&out, 3)[0], (CueState::PreWaiting, end), "{case}");
        assert_eq!(rig.state(1), CueState::Running, "{case}");
        assert_eq!(rig.engine.fade_level(id(1), M, end + 5000), Some(gain));
    }
}

/// Lengthened, it keeps its rate too: the levels arrive when they would have, and the cue
/// completes (auto-follow) on the new end without moving them again.
#[test]
fn a_lengthened_running_fade_keeps_its_ramps_and_completes_later() {
    let mut rig = running_fade(false);
    set_duration(&mut rig, 2, 4.0);
    assert!(ramps(&rig.tick(1000)).is_empty());
    assert_eq!(rig.engine.fade_level(id(1), M, 2500), Some(0.0));
    assert!(changes(&rig.tick(4499), 3).is_empty());
    let end = rig.tick(4500);
    assert!(ramps(&end).is_empty(), "{end:?}");
    assert_eq!(changes(&end, 3)[0], (CueState::PreWaiting, 4500));
    assert_eq!(rig.state(1), CueState::Running);
}

/// "Stop target when done" stops the target on the new end.
#[test]
fn a_shortened_fade_stops_its_target_on_the_new_end() {
    let mut rig = running_fade(true);
    set_duration(&mut rig, 2, 1.0);
    rig.tick(1000);
    assert!(voice_stops(&rig.tick(1499)).is_empty());
    assert_eq!(voice_stops(&rig.tick(1500)), vec![(id(1), 1500, None)]);
}

/// Paused, then shortened: the resume ramps from the held level to where the original curve is
/// at the new length, ending on the new end moved on by the pause.
#[test]
fn a_paused_fade_shortened_resumes_to_where_its_curve_ends() {
    let mut rig = running_fade(false);
    let paused = rig.at(1000, Input::Pause { cue: id(2) });
    assert_eq!(ramps(&paused), vec![ramp(1, 1000, M, 0.75, 0)]);
    set_duration(&mut rig, 2, 1.5);
    rig.tick(1200);
    // Paused 500 samples in: 1000 of the 1500 are left after the resume.
    let resumed = rig.at(2000, Input::Resume { cue: id(2) });
    assert_eq!(ramps(&resumed), vec![ramp(1, 2000, M, 0.25, 1000)]);
    assert!(changes(&rig.tick(2999), 3).is_empty());
    let end = rig.tick(3000);
    assert!(ramps(&end).is_empty(), "{end:?}");
    assert_eq!(changes(&end, 3)[0], (CueState::PreWaiting, 3000));
}

#[test]
fn stop_target_in_the_lookahead_window_lands_on_the_exact_sample() {
    let mut rig = Rig::with_lookahead(
        vec![
            sound(1),
            fade_to(2, 1, 2.0, FadeCurve::Linear, master(SILENCE_DB), true),
        ],
        64,
    );
    rig.start(0, 1);
    rig.start(500, 2);
    let tick = rig.tick(2450);
    assert_eq!(voice_stops(&tick), vec![(id(1), 2500, None)]);
}

#[test]
fn chained_fades_start_from_where_the_last_one_ended() {
    let mut rig = Rig::new(vec![
        sound(1),
        timed(master_fade(2, 2.0, -20.0), 0.0, 0.0, AF),
        master_fade(3, 1.0, 0.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    let end = rig.tick(2000);
    assert_eq!(ramps(&end), vec![ramp(1, 2000, M, 1.0, 1000)]);
    assert_eq!(rig.level(1, M, 2000), Some(db_to_gain(-20.0)));
    assert_eq!(
        rig.level(1, M, 2500),
        Some(ramp_gain(
            db_to_gain(-20.0),
            1.0,
            500,
            1000,
            FadeCurve::Linear
        ))
    );
    assert_eq!(rig.state(1), CueState::Fading);
    rig.tick(3000);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.level(1, M, 3000), Some(1.0));
}

#[test]
fn a_fade_interrupted_by_another_continues_from_its_current_value() {
    let mut rig = Rig::new(vec![
        sound(1),
        master_fade(2, 4.0, SILENCE_DB),
        master_fade(3, 1.0, 0.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    let second = rig.start(1000, 3);
    assert_eq!(ramps(&second), vec![ramp(1, 1000, M, 1.0, 1000)]);
    // The mixer starts the new ramp from where the first one stood: 0.75.
    assert_eq!(rig.level(1, M, 1000), Some(0.75));
    assert_eq!(rig.level(1, M, 1500), Some(0.875));
    // The first fade no longer owns the master: pausing or stopping it sends nothing.
    assert!(ramps(&rig.pause(1500, 2)).is_empty());
    assert!(ramps(&rig.stop(1600, 2)).is_empty());
    assert_eq!(rig.state(1), CueState::Fading);
    rig.tick(2000);
    assert_eq!(rig.level(1, M, 2000), Some(1.0));
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn pausing_a_fade_holds_its_ramp_and_resuming_carries_on() {
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 4.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    let pause = rig.pause(1000, 2);
    assert_eq!(ramps(&pause), vec![ramp(1, 1000, M, 0.75, 0)]);
    assert_eq!(changes(&pause, 1), vec![(CueState::Running, 1000)]);
    assert_eq!(rig.state(2), CueState::Paused);
    assert_eq!(rig.level(1, M, 2500), Some(0.75));
    // Resumed at 3000 with 3000 samples left: it ends on 6000.
    let resume = rig.resume(3000, 2);
    assert_eq!(ramps(&resume), vec![ramp(1, 3000, M, 0.0, 3000)]);
    assert_eq!(changes(&resume, 1), vec![(CueState::Fading, 3000)]);
    assert_eq!(rig.level(1, M, 4500), Some(0.375));
    rig.tick(5999);
    assert_eq!(rig.state(2), CueState::Running);
    rig.tick(6000);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, M, 6000), Some(0.0));
}

#[test]
fn stopping_a_fade_leaves_the_levels_where_they_are() {
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 4.0, FadeCurve::Linear, master(SILENCE_DB), true),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    let stop = rig.stop(1000, 2);
    assert_eq!(ramps(&stop), vec![ramp(1, 1000, M, 0.75, 0)]);
    assert_eq!(changes(&stop, 1), vec![(CueState::Running, 1000)]);
    // Stop target when done never fires: the fade did not complete.
    assert!(voice_stops(&rig.tick(4000)).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.level(1, M, 4000), Some(0.75));
}

#[test]
fn stopping_a_paused_fade_sends_nothing_more() {
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 4.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.pause(1000, 2);
    assert!(ramps(&rig.stop(2000, 2)).is_empty());
    assert_eq!(rig.level(1, M, 3000), Some(0.75));
}

#[test]
fn a_relative_fade_of_an_audio_cue_moves_its_level_by_the_fades_db() {
    let mut fade = master_fade(2, 1.0, -6.0);
    if let CueKind::Fade { mode, .. } = &mut fade.kind {
        *mode = FadeMode::Relative;
    }
    // A second, absolute Fade to the same value, to tell the two apart.
    let mut rig = Rig::new(vec![sound(1), fade, master_fade(3, 1.0, -6.0)]);
    rig.start(0, 1);
    // The cue's master is 0 dB: 6 dB down from there, and again from where that ended.
    let first = rig.start(1000, 2);
    assert_eq!(
        ramps(&first),
        vec![ramp(1, 1000, M, db_to_gain(-6.0), 1000)]
    );
    rig.tick(2000);
    let second = rig.start(3000, 2);
    let twice = db_to_gain(-6.0) * db_to_gain(-6.0);
    assert_eq!(ramps(&second), vec![ramp(1, 3000, M, twice, 1000)]);
    rig.tick(4000);
    // The absolute Fade ends at its own value wherever the level was.
    let third = rig.start(5000, 3);
    assert_eq!(
        ramps(&third),
        vec![ramp(1, 5000, M, db_to_gain(-6.0), 1000)]
    );
}

#[test]
fn a_fade_on_a_group_fades_its_playing_audio_cues() {
    let mut short = sound(4);
    if let CueKind::Audio { levels, .. } = &mut short.kind {
        levels.outputs.truncate(1);
    }
    let fade = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: Some(-6.0),
        output_db: vec![None, Some(-12.0)],
        crosspoints: vec![],
    };
    let mut rig = Rig::new(vec![
        cue(
            1,
            CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Timeline,
                children: vec![sound(2), memo(3), short, sound(5)],
            },
        ),
        fade_to(6, 1, 1.0, FadeCurve::Linear, fade, true),
    ]);
    rig.start(0, 1);
    // Cue 5 has stopped: only playing audio cues are faded.
    rig.stop(10, 5);
    let go = rig.start(100, 6);
    let cues: Vec<(CueId, LevelParam)> = ramps(&go).iter().map(|r| (r.cue, r.param)).collect();
    assert_eq!(
        cues,
        vec![
            (id(2), M),
            (id(2), LevelParam::Output(1)),
            // Cue 4's levels list one output: its output 1 is silent, and a relative fade leaves
            // a silent level alone.
            (id(4), M),
        ]
    );
    assert_eq!(rig.state(2), CueState::Fading);
    assert_eq!(rig.state(4), CueState::Fading);
    assert_eq!(rig.state(1), CueState::Running);
    // Stop target when done stops the group and everything in it (children last first).
    let end = rig.tick(1100);
    assert_eq!(
        voice_stops(&end),
        vec![(id(4), 1100, None), (id(2), 1100, None)]
    );
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_fade_of_a_target_that_is_not_playing_warns_and_keeps_its_timing() {
    let mut rig = Rig::new(vec![
        sound(1),
        timed(
            fade_to(2, 1, 1.0, FadeCurve::Linear, master(SILENCE_DB), true),
            0.0,
            0.0,
            AF,
        ),
        memo(3),
    ]);
    let go = rig.start(0, 2);
    assert_eq!(
        warnings(&go),
        vec![EngineWarning::TargetNotRunning {
            cue: id(2),
            target: id(1)
        }]
    );
    assert!(ramps(&go).is_empty());
    assert_eq!(rig.state(2), CueState::Running);
    let end = rig.tick(1000);
    assert_eq!(changes(&end, 3)[0], (CueState::PreWaiting, 1000));
    assert!(voice_stops(&end).is_empty());
}

#[test]
fn a_fade_of_a_pre_waiting_or_broken_target_does_nothing() {
    let mut rig = Rig::new(vec![
        timed(sound(1), 5.0, 0.0, DNC),
        master_fade(2, 1.0, SILENCE_DB),
    ]);
    rig.start(0, 1);
    let go = rig.start(100, 2);
    assert!(ramps(&go).is_empty());
    assert_eq!(warnings(&go).len(), 1);
    rig.stop(200, 1);
    rig.ws.cue_lists[0].cues[0].pre_wait = 0.0;
    rig.start(300, 1);
    let run = rig.run(1);
    rig.at(
        310,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    rig.tick(2000);
    let go = rig.start(2000, 2);
    assert!(ramps(&go).is_empty());
    assert_eq!(rig.state(1), CueState::Broken);
}

#[test]
fn fade_with_missing_or_wrong_targets_is_broken() {
    let mut rig = Rig::new(vec![
        memo(1),
        master_fade(2, 1.0, 0.0),
        cue(
            3,
            CueKind::Fade {
                picture_effects: Default::default(),
                target: None,
                duration: 1.0,
                curve: FadeCueCurve::like(FadeCurve::Linear),
                levels: master(0.0),
                stop_target_when_done: false,
                mode: Default::default(),
                geometry: Default::default(),
                path: Default::default(),
                patch_levels: Default::default(),
                rate: Default::default(),
                target_patch: None,
                target_type: Default::default(),
                effects: Default::default(),
            },
        ),
        fade_to(4, 99, 1.0, FadeCurve::Linear, master(0.0), true),
    ]);
    assert_eq!(
        rig.engine.problems(id(2)),
        &[CueProblem::TargetWrongKind { target: id(1) }]
    );
    assert_eq!(rig.engine.problems(id(3)), &[CueProblem::NoTarget]);
    assert_eq!(
        rig.engine.problems(id(4)),
        &[CueProblem::TargetMissing { target: id(99) }]
    );
    for n in [2, 3, 4] {
        assert_eq!(
            warnings(&rig.start(0, n)),
            vec![EngineWarning::CueBroken { cue: id(n) }]
        );
        assert_eq!(rig.engine.state(id(n)), CueState::Broken);
    }
}

#[test]
fn a_zero_length_fade_sets_the_levels_at_once() {
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 0.0, FadeCurve::SCurve, master(-6.0), true),
    ]);
    rig.start(0, 1);
    let go = rig.start(100, 2);
    assert_eq!(
        ramps(&go),
        vec![R {
            cue: id(1),
            at: 100,
            param: M,
            gain: db_to_gain(-6.0),
            frames: 0,
            curve: RampCurve::from(FadeCurve::SCurve)
        }]
    );
    assert_eq!(voice_stops(&go), vec![(id(1), 100, None)]);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn muted_outputs_and_crosspoints_are_not_faded() {
    let mut target = sound(1);
    if let CueKind::Audio { levels, .. } = &mut target.kind {
        levels.outputs[1].mute = true;
        levels.crosspoints.push(Crosspoint {
            input: 0,
            output: 0,
            db: 0.0,
            mute: true,
        });
    }
    let fade = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: None,
        output_db: vec![Some(-6.0), Some(-6.0)],
        crosspoints: vec![FadeCrosspoint {
            input: 0,
            output: 0,
            db: -6.0,
        }],
    };
    let mut rig = Rig::new(vec![
        target,
        fade_to(2, 1, 1.0, FadeCurve::Linear, fade, false),
    ]);
    rig.start(0, 1);
    let go = rig.start(0, 2);
    assert_eq!(
        ramps(&go),
        vec![ramp(1, 0, LevelParam::Output(0), db_to_gain(-6.0), 1000)]
    );
}

#[test]
fn a_fade_never_ramps_before_its_targets_voice_exists() {
    // The target's voice is committed for sample 50 (lookahead) when the fade acts at 0: its
    // ramp starts at 50 and still ends on the fade's end.
    let mut rig = Rig::with_lookahead(
        vec![
            timed(sound(1), 0.05, 0.0, DNC),
            master_fade(2, 1.0, SILENCE_DB),
        ],
        100,
    );
    rig.start(0, 1);
    let go = rig.start(0, 2);
    assert_eq!(ramps(&go), vec![ramp(1, 50, M, 0.0, 950)]);
}

#[test]
fn a_late_fade_keeps_its_end_sample() {
    let mut rig = Rig::new(vec![
        sound(1),
        timed(master_fade(2, 1.0, SILENCE_DB), 1.0, 0.0, DNC),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    // The tick comes 200 samples late: the ramp starts now and still ends on 2000.
    let tick = rig.tick(1200);
    assert_eq!(ramps(&tick), vec![ramp(1, 1200, M, 0.0, 800)]);
    assert_eq!(changes(&rig.tick(2000), 2), vec![(CueState::Idle, 2000)]);
}

#[test]
fn pausing_the_target_keeps_the_fade_running() {
    // The fade belongs to the Fade cue; a paused target reports paused while it moves.
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 2.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.pause(500, 1);
    assert_eq!(rig.state(1), CueState::Paused);
    rig.resume(1000, 1);
    assert_eq!(rig.state(1), CueState::Fading);
    rig.tick(2000);
    assert_eq!(rig.state(1), CueState::Running);
}

/// QLab check F3: a Fade that ran while its target was paused is there on the resume. The mixer
/// moves no gain of a paused voice, so the resumed one is given the level, at once.
#[test]
fn a_fade_that_ended_while_its_target_was_paused_is_there_on_the_resume() {
    for (pause, fade) in [(500, 600), (600, 500)] {
        let mut rig = Rig::new(vec![sound(1), master_fade(2, 1.0, SILENCE_DB)]);
        rig.start(0, 1);
        if fade < pause {
            rig.start(fade, 2);
        }
        rig.pause(pause, 1);
        if fade > pause {
            rig.start(fade, 2);
        }
        rig.tick(fade + 1000);
        let resume = rig.resume(3000, 1);
        assert_eq!(ramps(&resume), vec![ramp(1, 3000, M, 0.0, 0)]);
        // It comes after the resume, for the resumed voice.
        let run = rig.run(1);
        let order: Vec<_> = (resume.iter())
            .filter(|a| matches!(a, Action::ResumeVoice { .. } | Action::Ramp { .. }))
            .collect();
        assert!(matches!(order[0], Action::ResumeVoice { .. }));
        assert!(matches!(order[1], Action::Ramp { run: r, .. } if *r == run));
        assert_eq!(rig.level(1, M, 3000), Some(0.0));
        // Paused and resumed again: nothing has moved since.
        rig.pause(4000, 1);
        assert!(ramps(&rig.resume(5000, 1)).is_empty());
    }
}

/// One still moving on the resume goes on from where it has come to by then, to its own end; what
/// the engine tracks is what the mixer is told.
#[test]
fn a_fade_still_running_when_its_target_resumes_goes_on_from_where_it_is() {
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 2.0, FadeCurve::SCurve, master(SILENCE_DB), false),
    ]);
    rig.start(0, 1);
    rig.start(500, 2);
    rig.pause(1000, 1);
    let resume = rig.resume(1500, 1);
    let sent = ramps(&resume);
    let s_curve = RampCurve::from(FadeCurve::SCurve);
    assert_eq!(sent.len(), 2, "{sent:?}");
    let now = sent[0].gain;
    assert!((now - 0.5).abs() < 1e-6, "{now}");
    assert_eq!(sent[0], ramp(1, 1500, M, now, 0));
    let rest = R {
        curve: s_curve.clone(),
        ..ramp(1, 1500, M, 0.0, 1000)
    };
    assert_eq!(sent[1], rest);
    for at in [1500, 1700, 2100, 2499, 2500] {
        let want = s_curve.gain(now, 0.0, at - 1500, 1000);
        assert_eq!(rig.level(1, M, at), Some(want));
    }
    assert_eq!(rig.state(1), CueState::Fading);
    rig.tick(2500);
    assert_eq!(rig.state(1), CueState::Running);
}

/// The levels a Fade of a paused group moves by its dB, on every child in it, in
/// two lots of one date: the values, then the ramps.
#[test]
fn a_group_fade_over_a_pause_is_there_on_every_childs_resume() {
    let mut rig = Rig::new(vec![
        cue(1, group(vec![sound(2), sound(3)])),
        fade_to(4, 1, 2.0, FadeCurve::Linear, master(-20.0), false),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.start(0, 3);
    rig.pause(100, 1);
    rig.start(500, 4);
    let resume = rig.resume(1500, 1);
    let to = db_to_gain(-20.0);
    let now = (1.0 + to) / 2.0;
    for n in [2, 3] {
        let sent: Vec<R> = (ramps(&resume).into_iter())
            .filter(|r| r.cue == id(n))
            .collect();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!((sent[0].gain - now).abs() < 1e-6);
        assert_eq!((sent[0].at, sent[0].frames), (1500, 0));
        assert_eq!((sent[1].gain, sent[1].frames), (to, 1000));
    }
}

/// A Fade that stops its target when done, ended while the target was paused, ends it: a resume
/// then starts nothing. A stop, with a fade or not, and a panic end a paused cue at once.
#[test]
fn a_paused_target_is_stopped_by_its_fades_end_a_stop_or_a_panic() {
    let out = fade_to(2, 1, 1.0, FadeCurve::Linear, master(SILENCE_DB), true);
    let mut rig = Rig::new(vec![sound(1), out]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.pause(500, 1);
    assert_eq!(voice_stops(&rig.tick(1000)), vec![(id(1), 1000, None)]);
    assert_eq!(rig.state(1), CueState::Idle);
    assert!(voice_starts(&rig.resume(2000, 1)).is_empty());

    let fade_out = Some(FadeSpec {
        duration: 1.0,
        curve: FadeCurve::Linear,
    });
    for input in [
        Input::PANIC,
        Input::Stop {
            cue: id(1),
            fade_out,
        },
    ] {
        let mut rig = Rig::new(vec![sound(1), master_fade(2, 1.0, -6.0)]);
        rig.start(0, 1);
        rig.start(0, 2);
        rig.pause(500, 1);
        assert_eq!(voice_stops(&rig.at(700, input)), vec![(id(1), 700, None)]);
        assert_eq!(rig.state(1), CueState::Idle);
    }
}

#[test]
fn second_trigger_on_a_fading_cue_is_ignored() {
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 2.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    assert_eq!(
        warnings(&rig.start(100, 1)),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Fading
        }]
    );
}

#[test]
fn feedback_never_breaks_a_fade_cue() {
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 2.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    let run = rig.run(2);
    rig.at(
        100,
        Input::ActionFailed {
            cue: id(2),
            run,
            reason: BrokenReason::VoiceRejected,
        },
    );
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(rig.state(1), CueState::Fading);
}

#[test]
fn deleting_a_running_fade_holds_its_ramp() {
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 4.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.ws.cue_lists[0].cues.remove(1);
    let tick = rig.tick(2000);
    assert_eq!(ramps(&tick), vec![ramp(1, 2000, M, 0.5, 0)]);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn a_restarted_target_is_not_touched_by_the_old_fade() {
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 4.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.stop(1000, 1);
    rig.start(1100, 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(rig.level(1, M, 1100).is_none());
    assert!(ramps(&rig.pause(1200, 2)).is_empty());
}

#[test]
fn a_fade_that_stops_its_own_group_reports_once() {
    // Regression (proptest): the fade's own end stopped the group around it, which stopped the
    // fade too; it then reported idle a second time.
    let mut rig = Rig::new(vec![cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![
                sound(2),
                fade_to(3, 1, 1.0, FadeCurve::Linear, master(SILENCE_DB), true),
            ],
        },
    )]);
    rig.start(0, 1);
    let end = rig.tick(1000);
    assert_eq!(changes(&end, 3), vec![(CueState::Idle, 1000)]);
    assert_eq!(voice_stops(&end), vec![(id(2), 1000, None)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

// ----- follow-up cases from review -----

#[test]
fn a_fade_taking_over_never_ramps_before_a_committed_ramp() {
    // Fade 2's ramp is committed for 1400 (lookahead); an operator Fade at 1100
    // must not be dated before it, or the mixer would carry out the two the wrong way round.
    let mut f2 = master_fade(2, 1.0, SILENCE_DB);
    f2.pre_wait = 0.4;
    let mut rig = Rig::with_lookahead(vec![sound(1), f2, master_fade(3, 1.0, 0.0)], 500);
    rig.start(0, 1);
    assert_eq!(
        ramps(&rig.start(1000, 2)),
        vec![ramp(1, 1400, M, 0.0, 1000)]
    );
    let take = rig.start(1100, 3);
    // Fade 3 ends on 2100; its ramp starts on 1400 (from Fade 2's start value, 1.0).
    assert_eq!(ramps(&take), vec![ramp(1, 1400, M, 1.0, 700)]);
    assert_eq!(rig.level(1, M, 2100), Some(1.0));
    rig.tick(2600);
    assert_eq!(rig.level(1, M, 2600), Some(1.0));
}

#[test]
fn in_progress_ramps_can_be_read_back_for_a_restart() {
    // What the binary needs to restart a voice mid-fade.
    let mut rig = Rig::new(vec![sound(1), master_fade(2, 4.0, SILENCE_DB)]);
    rig.start(0, 1);
    rig.start(0, 2);
    assert_eq!(
        rig.engine.fade_ramps(id(1), 1000),
        vec![LevelRamp {
            param: M,
            value: 0.75,
            to: 0.0,
            end: 4000,
            curve: RampCurve::from(FadeCurve::Linear),
            turn: None,
            path: None,
        }]
    );
    rig.pause(1000, 2);
    assert_eq!(
        rig.engine.fade_ramps(id(1), 2000),
        vec![LevelRamp {
            param: M,
            value: 0.75,
            to: 0.75,
            end: 1000,
            curve: RampCurve::from(FadeCurve::Linear),
            turn: None,
            path: None,
        }]
    );
    assert!(rig.engine.fade_ramps(id(2), 2000).is_empty());
}

#[test]
fn a_zero_length_fade_is_tracked_as_the_mixer_de_zippers_it() {
    // Regression: a 0-frame Ramp was tracked as an instant change while the mixer
    // moves such a gain linearly over 5 ms (5 samples at 1 kHz), so the tracked level ran ahead
    // of the sound; a voice restarted from `fade_ramps` would then start with the wrong value.
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 0.0, FadeCurve::SCurve, master(-6.0), false),
    ]);
    rig.start(0, 1);
    rig.start(100, 2);
    let target = db_to_gain(-6.0);
    assert_eq!(rig.level(1, M, 100), Some(1.0), "starts from the old level");
    let mid = rig.level(1, M, 102).unwrap();
    assert!(mid < 1.0 && mid > target, "{mid} is still on its way");
    assert_eq!(mid, ramp_gain(1.0, target, 2, 5, FadeCurve::Linear));
    assert_eq!(rig.level(1, M, 105), Some(target));
    let moving = rig.engine.fade_ramps(id(1), 102);
    assert_eq!(moving.len(), 1);
    assert_eq!((moving[0].end, moving[0].to), (105, target));
    assert_eq!(moving[0].curve, RampCurve::from(FadeCurve::Linear));
    assert!(rig.engine.fade_ramps(id(1), 105)[0].end <= 105);
}

#[test]
fn a_zero_length_fade_on_a_resume_sample_is_de_zippered() {
    // A resume re-keys the same mixer voice, so only its original start sample sets
    // a gain at once. A 0-frame Fade dated on the resume sample was tracked as immediate while
    // the mixer moves it over 5 ms.
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 0.0, FadeCurve::SCurve, master(-6.0), false),
    ]);
    rig.start(0, 1);
    rig.pause(50, 1);
    rig.resume(100, 1);
    let go = rig.start(100, 2);
    let sent = ramps(&go);
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].at, sent[0].frames), (100, 0));
    assert_eq!(rig.level(1, M, 100), Some(1.0), "starts from the old level");
    assert_eq!(rig.level(1, M, 105), Some(db_to_gain(-6.0)));
    let moving = rig.engine.fade_ramps(id(1), 102);
    assert_eq!(moving.len(), 1);
    assert_eq!((moving[0].end, &moving[0].curve), (105, &RampCurve::LINEAR));
}

#[test]
fn a_zero_length_fade_on_the_voices_start_sample_is_immediate() {
    // The mixer sets a gain at once when the ramp lands on the voice's own start sample, because
    // nothing has been heard yet.
    // A Fade triggered with the voice's start still ahead is dated on that start.
    let mut rig = Rig::with_lookahead(
        vec![
            timed(sound(1), 1.0, 0.0, ContinueMode::DoNotContinue),
            timed(
                fade_to(2, 1, 0.0, FadeCurve::Linear, master(-6.0), false),
                1.0,
                0.0,
                ContinueMode::DoNotContinue,
            ),
        ],
        16,
    );
    rig.start(0, 1);
    rig.start(0, 2);
    let tick = rig.tick(990);
    assert_eq!(ramps(&tick), vec![ramp(1, 1000, M, db_to_gain(-6.0), 0)]);
    assert_eq!(rig.level(1, M, 1000), Some(db_to_gain(-6.0)));
}

/// A lengthened Fade keeps its rate across a pause too: lengthened while paused, or lengthened
/// while running and then paused, the resume ramps to the Fade's level over what its own curve
/// had left (1 s of the 2 s fade), not over the longer action; the cue completes on the new end.
#[test]
fn a_lengthened_fade_resumed_after_a_pause_keeps_its_rate() {
    for edit_while_paused in [true, false] {
        let case = format!("edited while paused {edit_while_paused}");
        let mut rig = running_fade(false);
        if !edit_while_paused {
            set_duration(&mut rig, 2, 4.0);
            rig.tick(1000);
        }
        let paused = rig.at(1500, Input::Pause { cue: id(2) });
        assert_eq!(ramps(&paused), vec![ramp(1, 1500, M, 0.5, 0)], "{case}");
        if edit_while_paused {
            set_duration(&mut rig, 2, 4.0);
            rig.tick(1600);
        }
        let resumed = rig.at(3000, Input::Resume { cue: id(2) });
        assert_eq!(ramps(&resumed), vec![ramp(1, 3000, M, 0.0, 1000)], "{case}");
        assert_eq!(rig.engine.fade_level(id(1), M, 4000), Some(0.0), "{case}");
        assert!(changes(&rig.tick(5999), 3).is_empty(), "{case}");
        let end = rig.tick(6000);
        assert!(ramps(&end).is_empty(), "{case}: {end:?}");
        assert_eq!(changes(&end, 3)[0], (CueState::PreWaiting, 6000), "{case}");
    }
}

/// A Fade of a cue on a 128-output patch whose levels list two outputs (a cue made before its
/// patch grew): its output 100 exists, silent, and the Fade moves it and a crosspoint to it from
/// silence. An output beyond the patch is still ignored.
#[test]
fn a_fade_moves_an_output_of_the_targets_patch_its_levels_do_not_list() {
    let to_output_100 = || {
        let mut output_db = vec![None; 100];
        output_db[99] = Some(-20.0);
        output_db.push(None);
        FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: None,
            output_db,
            crosspoints: vec![
                FadeCrosspoint {
                    input: 0,
                    output: 99,
                    db: 0.0,
                },
                FadeCrosspoint {
                    input: 0,
                    output: 128,
                    db: 0.0,
                },
            ],
        }
    };
    let fade = || fade_to(2, 1, 1.0, FadeCurve::Linear, to_output_100(), false);
    let mut ws = workspace(vec![sound(1), fade()]);
    ws.patches = vec![patch(1, 128)];
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    rig.start(0, 1);
    let go = rig.start(100, 2);
    let xp = LevelParam::Crosspoint {
        input: 0,
        output: 99,
    };
    assert_eq!(
        ramps(&go),
        vec![
            ramp(1, 100, LevelParam::Output(99), db_to_gain(-20.0), 1000),
            ramp(1, 100, xp, 1.0, 1000),
        ]
    );
    // Both start from silence.
    assert_eq!(rig.level(1, LevelParam::Output(99), 100), Some(0.0));
    assert_eq!(rig.level(1, xp, 100), Some(0.0));
    assert_eq!(
        rig.level(1, LevelParam::Output(99), 1100),
        Some(db_to_gain(-20.0))
    );
    assert_eq!(rig.state(1), CueState::Fading);

    // On a patch of two outputs the same Fade has nothing there to move.
    let mut rig = Rig::new(vec![sound(1), fade()]);
    rig.start(0, 1);
    assert!(ramps(&rig.start(100, 2)).is_empty());
}

// Fade and Reset cues aimed at an output patch (CT-10, CT-15, AUD-07; QLab 5 manual pp.
// 119-121, 198-200, 681).

/// A Fade of patch 1 over `seconds` to `levels`.
fn patch_fade(n: u128, seconds: f64, levels: PatchFadeLevels) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: None,
            duration: seconds,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: None,
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: true,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            target_type: TargetType::Patch,
            target_patch: Some(patch_id(1)),
            patch_levels: Box::new(levels),
            rate: Default::default(),
            effects: Default::default(),
        },
    )
}

fn patch_reset(n: u128) -> Cue {
    cue(
        n,
        CueKind::Reset {
            target: None,
            target_type: TargetType::Patch,
            target_patch: Some(patch_id(1)),
        },
    )
}

fn patch_master(db: f64) -> PatchFadeLevels {
    PatchFadeLevels {
        master_db: Some(db),
        ..Default::default()
    }
}

#[derive(Debug, PartialEq)]
struct P {
    at: SampleTime,
    param: PatchParam,
    gain: Option<f32>,
    frames: SampleTime,
}

fn patch_ramps(actions: &[Action]) -> Vec<P> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::PatchRamp {
                patch,
                at,
                param,
                gain,
                frames,
                ..
            } => {
                assert_eq!(*patch, patch_id(1));
                Some(P {
                    at: *at,
                    param: *param,
                    gain: *gain,
                    frames: *frames,
                })
            }
            _ => None,
        })
        .collect()
}

fn p(at: SampleTime, param: PatchParam, gain: Option<f32>, frames: SampleTime) -> P {
    P {
        at,
        param,
        gain,
        frames,
    }
}

const PM: PatchParam = PatchParam::Master;

#[test]
fn a_fade_aimed_at_a_patch_moves_the_patchs_levels_and_no_cues() {
    let levels = PatchFadeLevels {
        master_db: Some(-6.0),
        // Output 2 is beyond the patch's two: ignored.
        output_db: vec![None, Some(-10.0), Some(-3.0)],
        crosspoints: vec![PatchCrosspoint {
            output: 0,
            device_output: 1,
            db: -3.0,
        }],
        device_output_db: vec![Some(-2.0)],
    };
    let mut rig = Rig::new(vec![sound(1), patch_fade(2, 3.0, levels)]);
    rig.start(0, 1);
    let go = rig.start(1000, 2);
    assert_eq!(ramps(&go), vec![], "no cue's levels move");
    assert_eq!(
        patch_ramps(&go),
        vec![
            p(1000, PM, Some(db_to_gain(-6.0)), 3000),
            p(1000, PatchParam::Output(1), Some(db_to_gain(-10.0)), 3000),
            p(
                1000,
                PatchParam::Crosspoint {
                    output: 0,
                    device_output: 1
                },
                Some(db_to_gain(-3.0)),
                3000
            ),
            p(
                1000,
                PatchParam::DeviceOutput(0),
                Some(db_to_gain(-2.0)),
                3000
            ),
        ]
    );
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(
        rig.state(1),
        CueState::Running,
        "the cue on the patch plays on"
    );
    // Half way the master is half way, linear in gain.
    let half = rig.engine.patch_levels(patch_id(1), 2500);
    let (_, now, to) = half.iter().find(|(q, ..)| *q == PM).copied().unwrap();
    assert!((now - (1.0 + db_to_gain(-6.0)) / 2.0).abs() < 1e-4);
    assert_eq!(to, db_to_gain(-6.0));
    // It ends with its duration and the patch stays at its levels; stop-target-when-done has
    // no cue to stop.
    let end = rig.tick(4000);
    assert_eq!(changes(&end, 2), vec![(CueState::Idle, 4000)]);
    assert_eq!(rig.state(1), CueState::Running);
    let after = rig.engine.patch_levels(patch_id(1), 9000);
    assert_eq!(after.len(), 4);
    assert!(after.iter().all(|(_, now, to)| now == to));
    // The model's patch never changes: nothing is unsaved.
    assert_eq!(rig.ws.patches[0].master_db, 0.0);
}

#[test]
fn pause_stop_and_panic_of_a_patch_fade_hold_its_levels() {
    let mut rig = Rig::panicking(vec![sound(1), patch_fade(2, 4.0, patch_master(SILENCE_DB))]);
    rig.start(0, 1);
    rig.start(1000, 2);
    let paused = rig.pause(2000, 2);
    assert_eq!(patch_ramps(&paused), vec![p(2000, PM, Some(0.75), 0)]);
    assert_eq!(rig.state(2), CueState::Paused);
    let resumed = rig.resume(3000, 2);
    assert_eq!(patch_ramps(&resumed), vec![p(3000, PM, Some(0.0), 3000)]);
    let stopped = rig.stop(4500, 2);
    assert_eq!(patch_ramps(&stopped), vec![p(4500, PM, Some(0.375), 0)]);
    assert_eq!(
        rig.state(1),
        CueState::Running,
        "stopping the Fade stops no cue"
    );

    // A panic stops the Fade like any other: its level held where it is.
    let mut rig = Rig::panicking(vec![sound(1), patch_fade(2, 4.0, patch_master(SILENCE_DB))]);
    rig.start(0, 1);
    rig.start(1000, 2);
    let panic = rig.at(3000, Input::PANIC);
    assert!(patch_ramps(&panic).contains(&p(3000, PM, Some(0.5), 0)));
}

#[test]
fn a_reset_aimed_at_a_patch_puts_its_saved_levels_back_and_stops_nothing() {
    let mut rig = Rig::new(vec![
        sound(1),
        patch_fade(2, 1.0, patch_master(-12.0)),
        patch_reset(3),
    ]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(2000);
    let reset = rig.start(3000, 3);
    assert_eq!(patch_ramps(&reset), vec![p(3000, PM, None, 0)]);
    assert!(rig.engine.patch_levels(patch_id(1), 3000).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    // A Reset of a patch nothing faded does nothing.
    rig.tick(4000);
    assert_eq!(patch_ramps(&rig.start(5000, 3)), vec![]);
}

#[test]
fn a_reset_of_a_patch_mid_fade_takes_its_levels_from_the_fade() {
    let mut rig = Rig::new(vec![
        sound(1),
        patch_fade(2, 4.0, patch_master(-12.0)),
        patch_reset(3),
    ]);
    rig.start(0, 1);
    rig.start(1000, 2);
    assert_eq!(patch_ramps(&rig.start(2000, 3)), vec![p(2000, PM, None, 0)]);
    // The Fade runs on and moves nothing: pausing it sends nothing for the patch.
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(patch_ramps(&rig.pause(2500, 2)), vec![]);
}

#[test]
fn reset_all_puts_every_faded_patch_back() {
    let mut rig = Rig::new(vec![sound(1), patch_fade(2, 1.0, patch_master(-12.0))]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(2000);
    let all = rig.at(3000, Input::ResetAll);
    assert_eq!(patch_ramps(&all), vec![p(3000, PM, None, 0)]);
    assert!(rig.engine.patch_levels(patch_id(1), 3000).is_empty());
}

#[test]
fn an_edit_of_a_faded_patch_level_takes_it_back_and_others_stay() {
    let levels = PatchFadeLevels {
        master_db: Some(-12.0),
        output_db: vec![Some(-6.0)],
        ..Default::default()
    };
    let mut rig = Rig::new(vec![sound(1), patch_fade(2, 1.0, levels)]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(2000);
    rig.ws.patches[0].master_db = -3.0;
    let edit = rig.tick(3000);
    assert_eq!(patch_ramps(&edit), vec![p(3000, PM, None, 0)]);
    let left = rig.engine.patch_levels(patch_id(1), 3000);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, PatchParam::Output(0));
}

#[test]
fn a_removed_patch_loses_its_live_levels() {
    let mut rig = Rig::new(vec![patch_fade(2, 1.0, patch_master(-12.0))]);
    rig.start(100, 2);
    rig.tick(2000);
    rig.ws.patches.clear();
    let gone = rig.tick(3000);
    assert_eq!(patch_ramps(&gone), vec![p(3000, PM, None, 0)]);
    assert_eq!(rig.engine.live_patches().count(), 0);
}

#[test]
fn a_relative_patch_fade_moves_each_level_by_its_db() {
    let mut fade = patch_fade(2, 1.0, patch_master(-6.0));
    if let CueKind::Fade { mode, .. } = &mut fade.kind {
        *mode = FadeMode::Relative;
    }
    let mut rig = Rig::new(vec![fade]);
    rig.ws.patches[0].master_db = -6.0;
    rig.tick(10);
    let go = rig.start(100, 2);
    let gain = patch_ramps(&go)[0].gain.unwrap();
    assert!((gain - db_to_gain(-12.0)).abs() < 1e-6);
}

#[test]
fn a_patch_aimed_cue_shows_the_problems_of_its_patch_only() {
    let mut empty = patch_fade(2, 1.0, PatchFadeLevels::default());
    let mut none = patch_fade(3, 1.0, patch_master(-6.0));
    if let CueKind::Fade { target_patch, .. } = &mut none.kind {
        *target_patch = None;
    }
    let mut missing = patch_reset(4);
    if let CueKind::Reset { target_patch, .. } = &mut missing.kind {
        *target_patch = Some(patch_id(9));
    }
    // The cue it keeps for switching back is not looked at.
    if let CueKind::Fade { target, .. } = &mut empty.kind {
        *target = Some(id(77));
    }
    let mut rig = Rig::new(vec![
        sound(1),
        empty,
        none,
        missing,
        patch_fade(5, 1.0, patch_master(-6.0)),
        patch_reset(6),
    ]);
    rig.tick(1);
    assert_eq!(rig.problems(2), vec![CueProblem::NothingToFade]);
    assert_eq!(rig.problems(3), vec![CueProblem::NoTarget]);
    assert_eq!(
        rig.problems(4),
        vec![CueProblem::PatchMissing { patch: patch_id(9) }]
    );
    assert_eq!(rig.problems(5), vec![]);
    // Its device lost: the Fade on it is broken (as the cues playing through it), the Reset
    // is not (it only puts saved levels back).
    let lost = PatchResolution::DeviceMissing {
        device: "Gone".into(),
    };
    rig.at(
        10,
        Input::PatchStatus {
            patch: patch_id(1),
            resolution: lost.clone(),
        },
    );
    assert_eq!(
        rig.problems(5),
        vec![CueProblem::DeviceUnavailable {
            patch: patch_id(1),
            resolution: lost
        }]
    );
    assert_eq!(rig.problems(6), vec![]);
    assert!(rig.engine.cues_on_patch(patch_id(1)).any(|c| c == id(5)));
}

#[test]
fn switching_a_fade_to_a_patch_and_back_keeps_its_cue_target() {
    let mut kind = fade(1);
    if let CueKind::Fade {
        target_type,
        target_patch,
        ..
    } = &mut kind
    {
        *target_type = TargetType::Patch;
        *target_patch = Some(patch_id(1));
    }
    assert_eq!(kind.target(), None);
    assert_eq!(kind.target_patch(), Some(patch_id(1)));
    assert_eq!(kind.cue_target(), Some(cue_id(1)));
    if let CueKind::Fade { target_type, .. } = &mut kind {
        *target_type = TargetType::Cue;
    }
    assert_eq!(kind.target(), Some(cue_id(1)));
    assert_eq!(kind.target_patch(), None);
}

/// Cue 1 on a three-output patch, every output at 0 dB, and Fade 2 of it over one second
/// (linear) to a main level of -20 dB, output 1 at -3 dB and output 2 at -10 dB.
fn revert_rig() -> Rig {
    let mut target = sound(1);
    if let CueKind::Audio { levels, .. } = &mut target.kind {
        levels.outputs = vec![out(0.0); 3];
    }
    let levels = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: Some(-20.0),
        output_db: vec![Some(-3.0), Some(-10.0)],
        crosspoints: vec![],
    };
    let mut rig = Rig::new(vec![
        target,
        fade_to(2, 1, 1.0, FadeCurve::Linear, levels, false),
    ]);
    rig.ws.patches = vec![patch(1, 3)];
    rig
}

/// Sets cue 1's output `o` to `db` as the operator's edit of a playing cue does, on `now`.
fn edit_output(rig: &mut Rig, now: SampleTime, o: usize, db: f64) -> Vec<Action> {
    if let CueKind::Audio { levels, .. } = &mut rig.find_mut(1).kind {
        levels.outputs.get_mut(o).unwrap().db = db;
    }
    rig.tick(now)
}

fn revert(rig: &mut Rig, now: SampleTime, n: u128) -> Vec<Action> {
    rig.at(now, Input::RevertFade { cue: id(n) })
}

/// Flow "Revert fade action restores only what the Fade changed" (QLab 5 manual pp. 152,
/// 204-205): after the Fade has run, the levels it moved and nobody touched since go back over
/// the edit ramp; one the operator moved since stays at the edit; one it never moved stays at the
/// operator's level. The model is not changed (nothing to undo) and a second revert does nothing.
#[test]
fn revert_fade_action_restores_only_what_the_fade_changed() {
    let mut rig = revert_rig();
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(1100);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, M, 1100), Some(db_to_gain(-20.0)));
    // After the Fade, the operator moves output 3 (never faded) and output 1 (faded) by hand.
    edit_output(&mut rig, 1200, 2, -6.0);
    edit_output(&mut rig, 1210, 0, -9.0);
    let model = rig.ws.clone();
    let back = revert(&mut rig, 1300, 2);
    const EDIT: SampleTime = 10;
    let r = |param, gain| R {
        cue: id(1),
        at: 1300,
        param,
        gain,
        frames: EDIT,
        curve: RampCurve::LINEAR,
    };
    assert_eq!(
        ramps(&back),
        vec![r(M, 1.0), r(LevelParam::Output(1), 1.0)],
        "the main level and output 2 only"
    );
    assert!(warnings(&back).is_empty());
    assert_eq!(rig.level(1, M, 1310), Some(1.0));
    assert_eq!(rig.level(1, LevelParam::Output(1), 1310), Some(1.0));
    assert_eq!(
        rig.level(1, LevelParam::Output(0), 1310),
        None,
        "the edit rules it"
    );
    assert_eq!(
        rig.level(1, LevelParam::Output(2), 1310),
        None,
        "the edit rules it"
    );
    assert_eq!(rig.ws, model, "a revert is not an edit");
    assert_eq!(rig.state(1), CueState::Running);
    assert!(ramps(&revert(&mut rig, 1400, 2)).is_empty(), "once only");
}

/// A Fade still moving its target when reverted stops there (its target plays on) and its levels
/// go back from where it got to; another Fade that took a level over keeps it.
#[test]
fn reverting_a_running_fade_stops_it_and_leaves_what_another_fade_took_over() {
    let mut rig = revert_rig();
    rig.cues_mut()
        .push(fade_to(3, 1, 0.0, FadeCurve::Linear, master(-6.0), false));
    rig.start(0, 1);
    rig.start(100, 2);
    rig.start(300, 3);
    let back = revert(&mut rig, 600, 2);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(1), CueState::Running);
    let moved: Vec<_> = ramps(&back)
        .into_iter()
        .filter(|r| r.frames > 0)
        .map(|r| (r.param, r.gain))
        .collect();
    assert_eq!(
        moved,
        vec![(LevelParam::Output(0), 1.0), (LevelParam::Output(1), 1.0)],
        "the main level is Fade 3's"
    );
    assert_eq!(rig.level(1, M, 700), Some(db_to_gain(-6.0)));
    assert_eq!(rig.level(1, LevelParam::Output(1), 700), Some(1.0));
}

/// Flow "Revert before the Fade has run does nothing": no level moves, no warning; nor on a cue
/// that is not a Fade.
#[test]
fn revert_before_the_fade_has_run_does_nothing() {
    let mut rig = revert_rig();
    rig.start(0, 1);
    for n in [2, 1] {
        let none = revert(&mut rig, 100, n);
        assert!(ramps(&none).is_empty());
        assert!(warnings(&none).is_empty());
    }
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(2), CueState::Idle);
}

/// Flow "Revert applies on a Fade of a playing cue and a stopped one": a target stopped since the
/// Fade ran has nothing to put back (its levels went with its run), and the next time it plays
/// it starts from its stored levels; reverting then changes nothing either.
#[test]
fn revert_applies_on_a_fade_of_a_playing_cue_and_a_stopped_one() {
    let mut rig = revert_rig();
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(1100);
    rig.stop(1200, 1);
    assert!(ramps(&revert(&mut rig, 1300, 2)).is_empty());
    rig.start(1400, 1);
    assert_eq!(rig.level(1, M, 1500), None, "its stored levels");
    assert_eq!(rig.level(1, LevelParam::Output(1), 1500), None);
    assert!(ramps(&revert(&mut rig, 1600, 2)).is_empty());
    // Run again against the playing cue, the Fade's revert puts back what it changed.
    rig.start(1700, 2);
    rig.tick(2700);
    let back = revert(&mut rig, 2800, 2);
    assert_eq!(ramps(&back).len(), 3);
    assert_eq!(rig.level(1, M, 2810), Some(1.0));
}

/// Flow "Gangs on a Fade survive reopen and fade together" (the run): a Fade's two ganged outputs
/// move on the same sample, over the same frames and curve, each to its own level.
#[test]
fn a_fades_ganged_outputs_fade_together() {
    let mut rig = revert_rig();
    if let CueKind::Fade { levels, .. } = &mut rig.find_mut(2).kind {
        levels.master_db = None;
        levels.output_db = vec![Some(-12.0), Some(-6.0)];
        *levels.gangs = vec![vec![0, 1]];
    }
    rig.start(0, 1);
    let go = rig.start(100, 2);
    let r = |param, gain| R {
        cue: id(1),
        at: 100,
        param,
        gain,
        frames: 1000,
        curve: RampCurve::from(FadeCurve::Linear),
    };
    assert_eq!(
        ramps(&go),
        vec![
            r(LevelParam::Output(0), db_to_gain(-12.0)),
            r(LevelParam::Output(1), db_to_gain(-6.0)),
        ]
    );
    assert_eq!(
        rig.level(1, LevelParam::Output(0), 1100),
        Some(db_to_gain(-12.0))
    );
    assert_eq!(
        rig.level(1, LevelParam::Output(1), 1100),
        Some(db_to_gain(-6.0))
    );
}

/// The levels of a Fade that moves only input levels.
fn inputs(db: &[Option<f64>]) -> FadeLevels {
    FadeLevels {
        gangs: Box::default(),
        input_db: Box::new(db.to_vec()),
        master_db: None,
        output_db: vec![],
        crosspoints: vec![],
    }
}

/// Flow "A typed input level fades": input 1 of the playing cue moves from 0 dB to -12 dB over
/// the Fade's 3 s on its curve, input 2 (not set) is left alone, and the model's input levels
/// are untouched. Deactivated (no value), it moves nothing.
#[test]
fn a_fade_moves_the_input_levels_it_sets_and_leaves_the_others() {
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(
            2,
            1,
            3.0,
            FadeCurve::SCurve,
            inputs(&[Some(-12.0), None]),
            false,
        ),
    ]);
    rig.start(0, 1);
    let go = rig.start(1000, 2);
    assert_eq!(
        ramps(&go),
        vec![R {
            curve: RampCurve::from(FadeCurve::SCurve),
            ..ramp(1, 1000, LevelParam::Input(0), db_to_gain(-12.0), 3000)
        }]
    );
    assert_eq!(rig.state(1), CueState::Fading);
    let at = |t| rig.engine.fade_level(id(1), LevelParam::Input(0), t);
    assert_eq!(at(1000), Some(1.0));
    let mid = at(2500).unwrap();
    assert!(mid < 1.0 && mid > db_to_gain(-12.0), "{mid}");
    assert_eq!(at(4000), Some(db_to_gain(-12.0)));
    assert_eq!(
        rig.engine.fade_level(id(1), LevelParam::Input(1), 4000),
        None
    );
    let CueKind::Audio { levels, .. } = &rig.ws.cue_lists[0].cues[0].kind else {
        panic!()
    };
    assert!(levels.input_db.is_empty(), "the cue's own levels stay");

    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 3.0, FadeCurve::Linear, inputs(&[None, None]), false),
    ]);
    assert_eq!(rig.problems(2), vec![CueProblem::NothingToFade]);
    rig.start(0, 1);
    assert!(ramps(&rig.start(1000, 2)).is_empty());
}

/// Flow "Relative fade": the target's input 1 is at -3 dB and the relative Fade's at -6: it ends
/// at -9 dB.
#[test]
fn a_relative_fade_moves_an_input_level_by_its_db() {
    let mut target = sound(1);
    if let CueKind::Audio { levels, .. } = &mut target.kind {
        levels.input_db = vec![-3.0];
    }
    let mut fade = fade_to(2, 1, 1.0, FadeCurve::Linear, inputs(&[Some(-6.0)]), false);
    if let CueKind::Fade { mode, .. } = &mut fade.kind {
        *mode = FadeMode::Relative;
    }
    let mut rig = Rig::new(vec![target, fade]);
    rig.start(0, 1);
    let go = rig.start(1000, 2);
    let want = db_to_gain(-3.0) * db_to_gain(-6.0);
    assert_eq!(
        ramps(&go),
        vec![ramp(1, 1000, LevelParam::Input(0), want, 1000)]
    );
    assert!((20.0 * f64::from(want).log10() + 9.0).abs() < 1e-4);
}

/// Flow "A Group or patch target": a Fade aimed at a Group moves no input level of the cues
/// inside it, and one that sets only input levels has nothing to fade there.
#[test]
fn a_group_fade_moves_no_input_level() {
    let mut levels = inputs(&[Some(-12.0)]);
    levels.master_db = Some(-6.0);
    let group = || {
        cue(
            1,
            CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Timeline,
                children: vec![sound(2)],
            },
        )
    };
    let mut rig = Rig::new(vec![
        group(),
        fade_to(3, 1, 1.0, FadeCurve::Linear, levels, false),
    ]);
    rig.start(0, 1);
    let params: Vec<LevelParam> = ramps(&rig.start(100, 3)).iter().map(|r| r.param).collect();
    assert_eq!(params, vec![M]);

    let rig = Rig::new(vec![
        group(),
        fade_to(3, 1, 1.0, FadeCurve::Linear, inputs(&[Some(-12.0)]), false),
    ]);
    assert_eq!(rig.problems(3), vec![CueProblem::NothingToFade]);
}

/// An edit of an input level a running Fade is moving takes it over, as any level edit does: the
/// Fade completes at once and the input goes to the edited level.
#[test]
fn an_edit_of_an_input_level_a_fade_is_moving_ends_the_fade() {
    let mut rig = Rig::new(vec![
        sound(1),
        fade_to(2, 1, 1.0, FadeCurve::Linear, inputs(&[Some(-12.0)]), false),
    ]);
    rig.start(0, 1);
    rig.start(100, 2);
    let cue = &mut rig.ws.cue_lists[0].cues[0];
    if let CueKind::Audio { levels, .. } = &mut cue.kind {
        levels.input_db = vec![-3.0];
    }
    let out = rig.tick(500);
    assert_eq!(changes(&out, 2), vec![(CueState::Idle, 500)]);
    let edit = ramps(&out);
    assert_eq!(edit.len(), 1);
    assert_eq!(
        (edit[0].param, edit[0].gain),
        (LevelParam::Input(0), db_to_gain(-3.0))
    );
    assert_eq!(
        rig.engine.fade_level(id(1), LevelParam::Input(0), 600),
        None
    );
}

// ---- Effects (AUD-16) ----

const TIME: LevelParam = LevelParam::Effect {
    effect: EffectId(uuid::Uuid::from_u128(1)),
    kind: EffectKind::Delay,
    param: "time",
};

/// A Fade of cue 1 over `seconds` that moves delay 1 to `time` ms and nothing else.
fn delay_fade(n: u128, seconds: f64, time: f64) -> Cue {
    let mut c = master_fade(n, seconds, 0.0);
    if let CueKind::Fade { levels, .. } = &mut c.kind {
        levels.master_db = None;
    }
    set_effects(&mut c.kind, effects(serde_json::json!([delay(1, time)])));
    c
}

/// Flow 8: a changed band glides over the Fade's duration from where it is; what the Fade leaves as
/// it is is not touched, and a switch is set as the Fade starts.
#[test]
fn a_fade_glides_the_ticked_effects_of_its_target() {
    let eq = |on: bool, gain: f64| {
        effects(serde_json::json!([
            { "id": effect_id(1), "kind": "eq", "params": { "band_1": { "on": on, "gain": gain } } },
            { "id": effect_id(2), "kind": "eq", "params": { "output": gain }, "on": false },
        ]))
    };
    let param = |param| LevelParam::Effect {
        effect: effect_id(1),
        kind: EffectKind::Eq,
        param,
    };
    // The same in either mode, and whether the target's effect is on or not.
    for (mode, on) in [(FadeMode::Absolute, true), (FadeMode::Relative, false)] {
        let mut first = sound(1);
        let mut own = serde_json::to_value(eq(false, 2.0)).unwrap();
        own[0]["on"] = on.into();
        set_effects(&mut first.kind, effects(own));
        let mut fade = delay_fade(2, 4.0, 0.0);
        set_effects(&mut fade.kind, eq(true, -10.0));
        if let CueKind::Fade { mode: m, .. } = &mut fade.kind {
            *m = mode;
        }
        let mut rig = Rig::new(vec![first, fade]);
        rig.start(0, 1);
        let go = rig.start(1000, 2);
        assert_eq!(
            ramps(&go),
            vec![
                ramp(1, 1000, param("band_1.on"), 1.0, 0),
                ramp(1, 1000, param("band_1.gain"), -10.0, 4000),
            ]
        );
        assert_eq!(rig.state(1), CueState::Fading);
        assert_eq!(rig.level(1, param("band_1.gain"), 3000), Some(-4.0));
        rig.tick(5000);
        assert_eq!(
            (rig.state(1), rig.state(2)),
            (CueState::Running, CueState::Idle)
        );
        assert_eq!(rig.level(1, param("band_1.gain"), 9000), Some(-10.0));
    }
}

/// Paused it holds the value, resumed it goes on; a later Fade takes it over and the first does no
/// more; stopped it stays; a revert puts it back.
#[test]
fn a_faded_effect_is_held_resumed_taken_over_and_reverted_as_a_level_is() {
    let mut rig = Rig::new(vec![
        echoing(1),
        delay_fade(2, 1.0, 1350.0),
        delay_fade(3, 1.0, 350.0),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    assert_eq!(
        ramps(&rig.pause(500, 2)),
        vec![ramp(1, 500, TIME, 850.0, 0)]
    );
    assert_eq!(
        ramps(&rig.resume(2000, 2)),
        vec![ramp(1, 2000, TIME, 1350.0, 500)]
    );
    // Both on it: the later one has it, also where it is already where that one wants it.
    assert_eq!(
        ramps(&rig.start(2250, 3)),
        vec![ramp(1, 2250, TIME, 350.0, 1000)]
    );
    assert!(ramps(&rig.stop(2300, 2)).is_empty());
    assert_eq!(
        ramps(&rig.stop(2750, 3)),
        vec![ramp(1, 2750, TIME, 725.0, 0)]
    );
    assert_eq!(
        ramps(&revert(&mut rig, 3000, 3)),
        vec![ramp(1, 3000, TIME, 1100.0, 0)]
    );
    // The next run starts from the cue's own.
    rig.stop(3100, 1);
    rig.start(3200, 1);
    assert_eq!(rig.level(1, TIME, 3200), None);
}

/// An effect removed from the target while a Fade moves it: the Fade goes on with the rest, ends on
/// its time and still does what it does then. Moved about, the effect keeps where the Fade has it.
#[test]
fn a_fade_goes_on_when_the_effects_of_its_target_are_moved_or_removed() {
    let mut fade = delay_fade(2, 1.0, 1350.0);
    if let CueKind::Fade {
        levels,
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        levels.master_db = Some(-6.0);
        *stop_target_when_done = true;
    }
    let mut rig = Rig::new(vec![echoing(1), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    let run = rig.run(1);
    let set = |rig: &mut Rig, now, list| {
        set_effects(&mut rig.find_mut(1).kind, effects(list));
        rig.tick(now)
    };
    let moved = serde_json::json!([delay(2, 90.0), delay(1, 350.0)]);
    let a = set(&mut rig, 500, moved.clone());
    assert_eq!(
        a.first(),
        Some(&Action::SetEffects {
            cue: id(1),
            run,
            at: 500,
            list: Medium::Sound,
            effects: effects(moved),
        })
    );
    assert_eq!(
        ramps(&a),
        vec![
            ramp(1, 500, TIME, 850.0, 0),
            ramp(1, 500, TIME, 1350.0, 500)
        ]
    );
    let a = set(&mut rig, 600, serde_json::json!([delay(2, 90.0)]));
    assert!(ramps(&a).is_empty());
    assert_eq!(rig.level(1, TIME, 600), None);
    assert_eq!(
        (rig.state(1), rig.state(2)),
        (CueState::Fading, CueState::Running)
    );
    // Back (an undo), at its own value and nobody's.
    assert!(ramps(&set(&mut rig, 700, serde_json::json!([delay(1, 350.0)]))).is_empty());
    let a = rig.tick(1000);
    assert_eq!(rings(&a), vec![(run, 1000, None, true)]);
    assert_eq!(rig.state(2), CueState::Idle);
}

/// The voice is sent the rest of a curve as a ramp of its own when its effects are laid anew, so a
/// hold after that is where that ramp is, not where the first one would have been.
#[test]
fn a_fade_held_after_its_targets_effects_were_moved_does_not_jump() {
    let mut first = sound(1);
    set_effects(
        &mut first.kind,
        effects(serde_json::json!([delay(1, 100.0)])),
    );
    let mut fade = delay_fade(2, 10.0, 900.0);
    if let CueKind::Fade { curve, .. } = &mut fade.kind {
        *curve = FadeCueCurve::like(FadeCurve::SCurve);
    }
    let mut rig = Rig::new(vec![first, fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    let list = effects(serde_json::json!([delay(2, 90.0), delay(1, 100.0)]));
    set_effects(&mut rig.find_mut(1).kind, list);
    let sent = ramps(&rig.tick(5000));
    assert_eq!((sent[1].gain, sent[1].frames), (900.0, 5000));
    let halfway = sent[1].curve.gain(sent[0].gain, 900.0, 2500, 5000);
    assert!((halfway - 700.0).abs() < 0.01, "{halfway}");
    assert_eq!(ramps(&rig.pause(7500, 2))[0].gain, halfway);
}
