// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

//! Sample-level behaviour of the mixer through the offline renderer: timing, fades, trims,
//! routing, levels, scheduling and block-size invariance.

mod common;

use common::*;
use openlab_audio::effects::{Chain, EffectKind, EffectSpec};
use openlab_audio::{
    AdmittedEffects, CommandKind, Curve, EFFECTS_BUDGET, EffectCommand, EffectEvent, EffectParam,
    EffectsRefused, Event, Fade, FadeShape, FinishReason, GUEST_EFFECTS_BUDGET, GainTarget,
    MAX_GAIN, MixerConfig, MixerController, OfflineRenderer, OutputCommand, OutputPlace,
    OutputSide, PatchRamp, Plays, RAMP_TOLERANCE, RejectReason, SILENCE_DB, ShapeDomain, ShapeKind,
    ShapeSide, ShapedRamp, Slice, VoiceEffects, VoiceId, VoiceStart, db_to_linear, ramp_value,
};
use proptest::prelude::*;

const CURVES: [Curve; 5] = [
    Curve::Linear,
    Curve::EqualPower,
    Curve::SCurve,
    Curve::Logarithmic,
    Curve::Exponential,
];

const PATTERNS: &[&[usize]] = &[
    &[1],
    &[2],
    &[3],
    &[7],
    &[13],
    &[64],
    &[127],
    &[256],
    &[257],
    &[1031],
    &[5, 1, 300, 17],
    &[64, 1, 2, 500, 3],
    &[511, 1, 1],
];

fn ramp(voice: u64, target: GainTarget, gain: f32, fade: Fade) -> CommandKind {
    CommandKind::Ramp {
        voice: VoiceId(voice),
        target,
        gain,
        fade,
    }
}

fn stop(voice: u64, fade: Fade) -> CommandKind {
    CommandKind::StopVoice {
        voice: VoiceId(voice),
        fade,
    }
}

fn patch(patch: u16, cue_output: u16, device_output: u16, gain: f32) -> CommandKind {
    CommandKind::SetPatchRouting {
        patch,
        cue_output,
        device_output,
        gain,
    }
}

fn finished(voice: u64, at: u64, reason: FinishReason) -> Event {
    Event::VoiceFinished {
        voice: VoiceId(voice),
        at,
        reason,
    }
}

fn mono_dc(frames: usize) -> rtrb::Consumer<f32> {
    source(&vec![1.0; frames])
}

fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn simultaneous_starts_land_on_the_same_frame() {
    for &blocks in PATTERNS {
        for t in [0u64, 1000, 1001] {
            let (mut ctl, mut r) = setup(config(2));
            start(&mut ctl, t, 1, mono_dc(4000), 1);
            let mut b = VoiceStart::new(VoiceId(2), mono_dc(4000), 1, 2);
            b.set_crosspoint(0, 1, 1.0);
            send_start(&mut ctl, t, b);
            let out = r.render(3000, blocks);
            let (a, b) = (channel(&out, 2, 0), channel(&out, 2, 1));
            assert_eq!(first_nonzero(&a), Some(t as usize), "{blocks:?} t={t}");
            assert_eq!(first_nonzero(&b), Some(t as usize), "{blocks:?} t={t}");
            assert_eq!(a[t as usize], 1.0);
            assert_eq!(b[t as usize], 1.0);
        }
    }
}

/// Review H1 regression: the start and its routing travel together, so a voice is never heard
/// with default routing even if the mixer runs a block between the control thread's sends.
#[test]
fn routing_arrives_with_the_start_so_there_is_no_default_blip() {
    let (mut ctl, mut r) = setup(config(2));
    let mut v = VoiceStart::new(VoiceId(1), mono_dc(4000), 1, 2);
    v.set_crosspoint(0, 1, 0.01);
    send_start(&mut ctl, 256, v);
    let first = r.render(256, &[256]);
    let second = r.render(256, &[256]);
    assert!(first.iter().all(|s| *s == 0.0));
    assert!(channel(&second, 2, 0).iter().all(|s| *s == 0.0));
    assert!(channel(&second, 2, 1).iter().all(|s| *s == 0.01));
}

#[test]
fn a_voice_with_default_routing_is_silent() {
    let (mut ctl, mut r) = setup(config(2));
    send_start(
        &mut ctl,
        0,
        VoiceStart::new(VoiceId(1), mono_dc(4000), 1, 2),
    );
    assert!(r.render(1000, &[64]).iter().all(|s| *s == 0.0));
}

#[test]
fn immediate_stop_cuts_on_the_exact_sample() {
    for &blocks in PATTERNS {
        let (mut ctl, mut r) = setup(config(1));
        start(&mut ctl, 10, 1, mono_dc(4000), 1);
        ctl.send(777, stop(1, Fade::NONE));
        let out = r.render(1000, blocks);
        assert!(out[10..777].iter().all(|s| *s == 1.0), "{blocks:?}");
        assert!(out[777..].iter().all(|s| *s == 0.0), "{blocks:?}");
        assert_eq!(events(&mut ctl), [finished(1, 777, FinishReason::Stopped)]);
    }
}

#[test]
fn stop_with_fade_ends_at_zero_and_finishes() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, mono_dc(4000), 1);
    ctl.send(500, stop(1, Fade::new(100, Curve::Linear)));
    let out = r.render(1000, &[64]);
    for k in 0..=100 {
        let want = ramp_value(1.0, 0.0, k as u64, 100, Curve::Linear);
        assert!(
            f64::from((out[500 + k] - want).abs()) <= RAMP_TOLERANCE,
            "k={k}: {} vs {want}",
            out[500 + k]
        );
    }
    assert!(out[600..].iter().all(|s| *s == 0.0));
    assert_eq!(events(&mut ctl), [finished(1, 600, FinishReason::Stopped)]);
}

/// Review L1 regression: audio after a stop fade ends is not read or counted as underrun.
#[test]
fn no_underrun_is_reported_after_a_stop_fade_ends() {
    for &blocks in PATTERNS {
        let (mut ctl, mut r) = setup(config(1));
        let (_tx, rx) = open_source(1000, &[1.0; 150]);
        start(&mut ctl, 0, 1, rx, 1);
        ctl.send(0, stop(1, Fade::new(100, Curve::Linear)));
        r.render(256, blocks);
        assert_eq!(
            events(&mut ctl),
            [finished(1, 100, FinishReason::Stopped)],
            "{blocks:?}"
        );
        assert_eq!(ctl.underrun_frames(), 0);
    }
}

#[test]
fn ramp_mid_block_starts_on_the_exact_sample() {
    for curve in CURVES {
        let (mut ctl, mut r) = setup(config(1));
        start(&mut ctl, 100, 1, mono_dc(4000), 1);
        let at = 100 + 64 * 3 + 37;
        ctl.send(
            at as u64,
            ramp(1, GainTarget::Master, 0.0, Fade::new(200, curve)),
        );
        let out = r.render(1000, &[64]);
        assert!(out[100..at].iter().all(|s| *s == 1.0));
        for k in 0..=200 {
            let want = ramp_value(1.0, 0.0, k as u64, 200, curve);
            assert!(
                f64::from((out[at + k] - want).abs()) <= RAMP_TOLERANCE,
                "{curve:?} k={k}: {} vs {want}",
                out[at + k]
            );
        }
        assert_eq!(out[at], 1.0, "{curve:?}");
        assert!(out[at + 1] < 1.0, "{curve:?}");
        assert!(out[at + 200..].iter().all(|s| *s == 0.0), "{curve:?}");
    }
}

#[test]
fn ramp_reaches_midpoint_gain_from_curve_formula() {
    for curve in CURVES {
        let (mut ctl, mut r) = setup(config(1));
        let mut v = voice(&ctl, 1, mono_dc(4000), 1);
        v.gain = 0.0;
        send_start(&mut ctl, 0, v);
        ctl.send(
            1000,
            ramp(1, GainTarget::Master, 1.0, Fade::new(1000, curve)),
        );
        let out = r.render(2500, &[100]);
        assert!(
            (f64::from(out[1500]) - curve.shape(0.5)).abs() < 1e-6,
            "{curve:?}"
        );
        assert_eq!(out[1000], 0.0);
        assert_eq!(out[2000], 1.0);
    }
}

#[test]
fn integrated_fade_in_starts_at_exact_zero() {
    for curve in CURVES {
        for &blocks in PATTERNS {
            let (mut ctl, mut r) = setup(config(1));
            let mut v = voice(&ctl, 1, mono_dc(4000), 1);
            v.fade_in = Fade::new(100, curve);
            send_start(&mut ctl, 300, v);
            let out = r.render(600, blocks);
            assert!(out[..=300].iter().all(|s| *s == 0.0));
            for k in 0..=100 {
                assert_eq!(
                    out[300 + k],
                    ramp_value(0.0, 1.0, k as u64, 100, curve),
                    "{curve:?} k={k}"
                );
            }
            assert!(out[301] > 0.0);
            assert!(out[400..].iter().all(|s| *s == 1.0));
        }
    }
}

/// The mixer evaluates curves by recurrence between exact knots: long ramps,
/// fade-ins and fade-outs stay within `RAMP_TOLERANCE` of `ramp_value`, land exactly, and do
/// not depend on the block size.
#[test]
fn long_curved_ramps_and_fades_are_within_tolerance_and_block_size_independent() {
    const FADE: u64 = 3001;
    for curve in CURVES {
        let mut first: Option<Vec<f32>> = None;
        for &blocks in PATTERNS {
            let (mut ctl, mut r) = setup(config(1));
            let mut v = voice(&ctl, 1, mono_dc(20_000), 1);
            v.gain = 4.0;
            v.fade_in = Fade::new(FADE, curve);
            v.fade_out = Fade::new(FADE, curve);
            v.play_frames = Some(15_000);
            send_start(&mut ctl, 0, v);
            ctl.send(
                5000,
                ramp(1, GainTarget::Master, 0.25, Fade::new(FADE, curve)),
            );
            let out = r.render(16_000, blocks);
            let near = |k: usize, want: f32, scale: f32| {
                let err = (f64::from(out[k]) - f64::from(want)).abs();
                assert!(
                    err <= RAMP_TOLERANCE * f64::from(scale),
                    "{curve:?} {blocks:?} frame {k}: {} vs {want}",
                    out[k]
                );
            };
            for k in 0..=FADE as usize {
                near(k, 4.0 * ramp_value(0.0, 1.0, k as u64, FADE, curve), 4.0);
                near(5000 + k, ramp_value(4.0, 0.25, k as u64, FADE, curve), 4.0);
                near(
                    11_998 + k,
                    0.25 * ramp_value(1.0, 0.0, k as u64, FADE, curve),
                    0.25,
                );
            }
            assert_eq!(out[0], 0.0);
            assert_eq!(
                out[5000 + FADE as usize],
                0.25,
                "{curve:?} lands on the target"
            );
            assert_eq!(out[14_999], 0.0, "{curve:?} last frame is silent");
            match &first {
                None => first = Some(out),
                Some(f) => assert!(
                    f.iter().zip(&out).all(|(a, b)| a.to_bits() == b.to_bits()),
                    "{curve:?} {blocks:?} differs from {:?}",
                    PATTERNS[0]
                ),
            }
        }
    }
}

#[test]
fn integrated_fade_out_ends_at_exact_zero_on_last_frame() {
    for curve in CURVES {
        for &blocks in PATTERNS {
            let (mut ctl, mut r) = setup(config(1));
            let mut v = voice(&ctl, 1, mono_dc(4000), 1);
            v.play_frames = Some(1000);
            v.fade_out = Fade::new(100, curve);
            send_start(&mut ctl, 300, v);
            let out = r.render(1500, blocks);
            assert!(out[300..=1199].iter().all(|s| *s == 1.0), "{curve:?}");
            for k in 0..=100 {
                assert_eq!(
                    out[1199 + k],
                    ramp_value(1.0, 0.0, k as u64, 100, curve),
                    "{curve:?} k={k}"
                );
            }
            assert_eq!(out[1299], 0.0, "last played frame");
            assert!(out[1298] > 0.0);
            assert_eq!(
                events(&mut ctl),
                [finished(1, 1300, FinishReason::OutPoint)]
            );
        }
    }
}

/// Review L6: a fade-out with no out point is an engine bug; make it visible.
#[test]
fn fade_out_without_out_point_is_rejected() {
    let (mut ctl, mut r) = setup(config(1));
    let mut v = voice(&ctl, 1, mono_dc(4000), 1);
    v.fade_out = Fade::new(100, Curve::Linear);
    send_start(&mut ctl, 0, v);
    assert!(r.render(100, &[64]).iter().all(|s| *s == 0.0));
    assert_eq!(
        events(&mut ctl),
        [Event::VoiceRejected {
            voice: VoiceId(1),
            at: 0,
            reason: RejectReason::BadFade
        }]
    );
}

#[test]
fn trims_play_exact_in_and_out_points() {
    let ramp_src: Vec<f32> = (0..1000).map(|i| i as f32).collect();
    for &blocks in PATTERNS {
        let (mut ctl, mut r) = setup(config(1));
        let mut v = voice(&ctl, 1, source(&ramp_src), 1);
        v.skip_frames = 100;
        v.play_frames = Some(50);
        send_start(&mut ctl, 20, v);
        let out = r.render(200, blocks);
        assert!(out[..20].iter().all(|s| *s == 0.0));
        for k in 0..50 {
            assert_eq!(out[20 + k], (100 + k) as f32, "{blocks:?}");
        }
        assert!(out[70..].iter().all(|s| *s == 0.0));
        assert_eq!(events(&mut ctl), [finished(1, 70, FinishReason::OutPoint)]);
    }
}

#[test]
fn end_of_stream_finishes_voice_on_the_next_sample() {
    for &blocks in PATTERNS {
        let (mut ctl, mut r) = setup(config(1));
        start(&mut ctl, 5, 1, mono_dc(500), 1);
        let out = r.render(1000, blocks);
        assert!(out[5..505].iter().all(|s| *s == 1.0));
        assert!(out[505..].iter().all(|s| *s == 0.0));
        assert_eq!(
            events(&mut ctl),
            [finished(1, 505, FinishReason::EndOfStream)]
        );
        assert_eq!(ctl.collect_returns(), 1);
    }
}

#[test]
fn crosspoints_cue_outputs_and_voice_master() {
    let (mut ctl, mut r) = setup(config(3));
    let stereo: Vec<f32> = (0..2000).flat_map(|_| [1.0, 0.5]).collect();
    let mut v = VoiceStart::new(VoiceId(1), source(&stereo), 2, 3);
    v.gain = 0.8;
    v.set_crosspoint(0, 0, 0.5);
    v.set_crosspoint(0, 1, 0.25);
    v.set_crosspoint(1, 1, 1.0);
    v.set_crosspoint(1, 2, 1.0);
    v.cue_outputs[2] = 0.5;
    send_start(&mut ctl, 0, v);
    let out = r.render(100, &[64]);
    let frame = &out[50 * 3..51 * 3];
    let expect = [
        1.0 * 0.5 * 0.8,
        (1.0 * 0.25 + 0.5 * 1.0) * 0.8,
        0.5 * 0.5 * 0.8,
    ];
    for (got, want) in frame.iter().zip(expect) {
        assert!((got - want).abs() < 1e-6, "{frame:?} vs {expect:?}");
    }
    // The same gains remain rampable after the start.
    ctl.send(
        200,
        ramp(
            1,
            GainTarget::Crosspoint {
                input: 0,
                output: 0,
            },
            1.0,
            Fade::new(10, Curve::Linear),
        ),
    );
    let out = r.render(200, &[64]);
    assert!((out[150 * 3] - 0.8).abs() < 1e-6);
}

/// An input level scales its channel before every crosspoint of its row; the cue's trim and
/// each output's trim come after the master and the output's level. Unlisted ones are unity.
#[test]
fn input_levels_and_trims_scale_their_own_stage_of_the_signal_path() {
    let (mut ctl, mut r) = setup(config(3));
    let stereo: Vec<f32> = (0..2000).flat_map(|_| [1.0, 0.5]).collect();
    let mut v = VoiceStart::new(VoiceId(1), source(&stereo), 2, 3);
    v.gain = 0.8;
    v.set_crosspoint(0, 0, 0.5);
    v.set_crosspoint(0, 1, 0.25);
    v.set_crosspoint(1, 1, 1.0);
    v.set_crosspoint(1, 2, 1.0);
    v.inputs = vec![0.5];
    v.trim = 0.5;
    v.output_trims = vec![1.0, 0.25];
    send_start(&mut ctl, 0, v);
    let out = r.render(100, &[64]);
    let frame = &out[50 * 3..51 * 3];
    let expect = [
        1.0 * 0.5 * 0.5 * 0.8 * 0.5,
        (1.0 * 0.5 * 0.25 + 0.5 * 1.0) * 0.8 * 0.5 * 0.25,
        0.5 * 1.0 * 0.8 * 0.5,
    ];
    for (got, want) in frame.iter().zip(expect) {
        assert!((got - want).abs() < 1e-6, "{frame:?} vs {expect:?}");
    }
}

/// A trim changed while a ramp moves the master glides over the de-zipper and leaves the ramp
/// running: the output is the master's ramp times the new trim, with no step.
#[test]
fn a_trim_edit_glides_and_leaves_a_running_level_ramp_alone() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, mono_dc(5000), 1);
    ctl.send(
        0,
        ramp(1, GainTarget::Master, 0.1, Fade::new(4000, Curve::Linear)),
    );
    ctl.send(1000, ramp(1, GainTarget::Trim, 0.5, Fade::NONE));
    let out = r.render(4500, &[64, 1, 333]);
    assert!(max_step(&out) < 0.01, "no click: {}", max_step(&out));
    for at in [1500u64, 3000, 4000, 4400] {
        let master = ramp_value(1.0, 0.1, at.min(4000), 4000, Curve::Linear);
        let got = out[at as usize];
        assert!(
            (got - master * 0.5).abs() < 1e-5,
            "{at}: {got} vs {}",
            master * 0.5
        );
    }
}

/// An output's trim scales that output only; an input level ramped down moves that channel on
/// every output and leaves the other channel alone.
#[test]
fn an_output_trim_and_an_input_level_move_only_their_own_signals() {
    let (mut ctl, mut r) = setup(config(2));
    let stereo: Vec<f32> = (0..6000).flat_map(|_| [1.0, 0.25]).collect();
    let mut v = VoiceStart::new(VoiceId(1), source(&stereo), 2, 2);
    for (i, o) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        v.set_crosspoint(i, o, 1.0);
    }
    send_start(&mut ctl, 0, v);
    ctl.send(
        1000,
        ramp(1, GainTarget::CueOutputTrim(1), 0.25, Fade::NONE),
    );
    ctl.send(
        2000,
        ramp(1, GainTarget::Input(0), 0.5, Fade::new(100, Curve::Linear)),
    );
    let out = r.render(3000, &[128]);
    let left = channel(&out, 2, 0);
    let right = channel(&out, 2, 1);
    assert!((left[1500] - 1.25).abs() < 1e-6 && (right[1500] - 1.25 * 0.25).abs() < 1e-6);
    assert!((left[2500] - 0.75).abs() < 1e-6 && (right[2500] - 0.75 * 0.25).abs() < 1e-6);
    assert!(max_step(&left) < 0.01 && max_step(&right) < 0.01);
}

/// A Fade cue's input level follows the Fade's own curve on that channel alone, on every
/// output, with no allocation; the other channel and the trims are untouched.
#[test]
fn an_input_level_follows_a_fade_cues_own_curve() {
    let (mut ctl, mut r) = setup(config(2));
    let stereo: Vec<f32> = (0..6000).flat_map(|_| [1.0, 0.25]).collect();
    let mut v = VoiceStart::new(VoiceId(1), source(&stereo), 2, 2);
    for (i, o) in [(0, 0), (1, 1)] {
        v.set_crosspoint(i, o, 1.0);
    }
    send_start(&mut ctl, 0, v);
    // A bent falling side: 0.9 of the way down at half time, not a straight line.
    let side = |a: f64, m: f64, b: f64| {
        ShapeSide::new(ShapeKind::Linear, 1.0, &[0.0, 0.5, 1.0], &[a, m, b]).unwrap()
    };
    let shape = FadeShape::new(
        ShapeDomain::Linear,
        -60.0,
        side(0.0, 0.1, 1.0),
        side(1.0, 0.1, 0.0),
    );
    ctl.send(
        1000,
        CommandKind::ShapedRamp(Box::new(ShapedRamp {
            voice: VoiceId(1),
            gains: vec![(GainTarget::Input(0), 0.25)].into(),
            frames: 2000,
            shape,
        })),
    );
    let mut out = vec![0.0; 2 * 4000];
    no_alloc(|| r.render_into(&mut out, &[128]));
    let left = channel(&out, 2, 0);
    let right = channel(&out, 2, 1);
    for at in [1000usize, 1500, 2000, 2500, 3000] {
        let want = shape.value(1.0, 0.25, (at - 1000) as u64, 2000);
        assert!(
            (left[at] - want).abs() < 1e-4,
            "{at}: {} vs {want}",
            left[at]
        );
    }
    assert!(
        left[2000] < 0.4,
        "the curve is not a straight line: {}",
        left[2000]
    );
    assert_eq!(left[3999], 0.25);
    assert!(right.iter().all(|s| *s == 0.25), "input 2 is untouched");
    assert!(max_step(&left) < 0.01);
    assert_eq!(ctl.shapeless_ramps(), 0);
}

/// Paused in the middle of a shaped ramp of input 1, a voice's pause tail goes on from the level
/// the Fade's own curve had reached: no step where the tail starts.
#[test]
fn a_voice_paused_while_a_fade_moves_its_input_level_has_no_step_into_its_tail() {
    let (mut ctl, mut r) = setup(config(2));
    let stereo: Vec<f32> = (0..6000).flat_map(|_| [1.0, 0.25]).collect();
    let mut v = VoiceStart::new(VoiceId(1), source(&stereo), 2, 2);
    for (i, o) in [(0, 0), (1, 1)] {
        v.set_crosspoint(i, o, 1.0);
    }
    send_start(&mut ctl, 0, v);
    let side = |a: f64, m: f64, b: f64| {
        ShapeSide::new(ShapeKind::Linear, 1.0, &[0.0, 0.5, 1.0], &[a, m, b]).unwrap()
    };
    let shape = FadeShape::new(
        ShapeDomain::Linear,
        -60.0,
        side(0.0, 0.1, 1.0),
        side(1.0, 0.1, 0.0),
    );
    ctl.send(
        1000,
        CommandKind::ShapedRamp(Box::new(ShapedRamp {
            voice: VoiceId(1),
            gains: vec![(GainTarget::Input(0), 0.25)].into(),
            frames: 2000,
            shape,
        })),
    );
    ctl.send(2000, CommandKind::PauseVoice { voice: VoiceId(1) });
    let mut out = vec![0.0; 2 * 4000];
    no_alloc(|| r.render_into(&mut out, &[128]));
    let left = channel(&out, 2, 0);
    let at_pause = shape.value(1.0, 0.25, 1000, 2000);
    assert!(
        (left[1999] - at_pause).abs() < 1e-3,
        "on the curve at the pause: {} vs {at_pause}",
        left[1999]
    );
    assert!(max_step(&left[1500..2500]) < 0.01, "a step into the tail");
    assert!(
        left[2500..].iter().all(|s| *s == 0.0),
        "silent once the tail ends"
    );
    assert_eq!(ctl.shapeless_ramps(), 0);
}

/// A trim for a cue output past the voice's width does not widen it (nothing plays there), and
/// the next voice of the slot starts with that trim back at unity.
#[test]
fn an_output_trim_past_the_width_is_kept_quiet_and_reset_by_the_next_start() {
    let (mut ctl, mut r) = setup(MixerConfig {
        max_voices: 1,
        ..config(2)
    });
    let v = VoiceStart::new(VoiceId(1), mono_dc(500), 1, 1);
    let mut v = v;
    v.set_crosspoint(0, 0, 1.0);
    send_start(&mut ctl, 0, v);
    ctl.send(100, ramp(1, GainTarget::CueOutputTrim(1), 0.0, Fade::NONE));
    ctl.send(200, ramp(1, GainTarget::CueOutput(1), 1.0, Fade::NONE));
    ctl.send(
        200,
        ramp(
            1,
            GainTarget::Crosspoint {
                input: 0,
                output: 1,
            },
            1.0,
            Fade::NONE,
        ),
    );
    let out = r.render(600, &[64]);
    assert_eq!(
        out[400 * 2 + 1],
        0.0,
        "the trim on output 2 holds it silent"
    );
    let mut v = VoiceStart::new(VoiceId(2), mono_dc(500), 1, 2);
    v.set_crosspoint(0, 1, 1.0);
    send_start(&mut ctl, 700, v);
    let out = r.render(300, &[64]);
    assert_eq!(out[200 * 2 + 1], 1.0, "a new voice's output trim is unity");
}

/// A start sets only the inputs the last voice of its slot had: none keeps a level or a route from the
/// voice before, also after a narrower one between them.
#[test]
fn a_wide_voice_after_a_narrow_one_keeps_no_input_level_or_route_of_the_wide_one_before() {
    let (mut ctl, mut r) = setup(MixerConfig {
        max_voices: 1,
        ..config(2)
    });
    let pair = |id, routes: &[(u16, u16)]| {
        let mut v = VoiceStart::new(VoiceId(id), source(&vec![1.0; 2 * 400]), 2, 2);
        for &(i, o) in routes {
            v.set_crosspoint(usize::from(i), usize::from(o), 1.0);
        }
        v
    };
    send_start(&mut ctl, 0, pair(1, &[(0, 0), (1, 1)]));
    ctl.send(50, ramp(1, GainTarget::Input(1), 0.25, Fade::NONE));
    assert_eq!(r.render(500, &[64])[350 * 2..351 * 2], [1.0, 0.25]);
    let mut narrow = VoiceStart::new(VoiceId(2), mono_dc(400), 1, 2);
    narrow.set_crosspoint(0, 0, 1.0);
    send_start(&mut ctl, 500, narrow);
    assert_eq!(r.render(500, &[64])[300 * 2..301 * 2], [1.0, 0.0]);
    // Its second input goes nowhere at first, then at full level.
    send_start(&mut ctl, 1_000, pair(3, &[(0, 0)]));
    let (input, output) = (1, 0);
    let to = GainTarget::Crosspoint { input, output };
    ctl.send(1_050, ramp(3, to, 1.0, Fade::NONE));
    let out = r.render(500, &[64]);
    assert_eq!(out[20 * 2..21 * 2], [1.0, 0.0], "no route is left");
    assert_eq!(out[350 * 2..351 * 2], [2.0, 0.0], "no level is left");
}

/// Commands find their voice by its id whatever its slot held before: an ended voice's id reaches
/// nobody, also not the voice now there, and the same id may play again in another slot.
#[test]
fn a_command_finds_its_voice_after_slots_and_ids_were_used_again() {
    let (mut ctl, mut r) = setup(MixerConfig {
        max_voices: 20,
        ..config(1)
    });
    for id in 0..20 {
        start(&mut ctl, 0, id, mono_dc(if id < 9 { 50 } else { 5_000 }), 1);
    }
    r.render(100, &[64]);
    // Voice 12 ends too; then the slots of 0 to 8 and 12 hold other voices, one of them named 12.
    ctl.send(100, stop(12, Fade::NONE));
    start(&mut ctl, 200, 12, mono_dc(5_000), 1);
    for id in 30..39 {
        start(&mut ctl, 200, id, mono_dc(5_000), 1);
    }
    let full = r.render(400, &[64])[399];
    assert_eq!(full, 20.0);
    ctl.send(500, stop(3, Fade::NONE));
    assert_eq!(r.render(100, &[64])[99], 20.0, "an ended voice's id");
    for (k, id) in [12, 38, 19, 30].into_iter().enumerate() {
        let at = 600 + 100 * k as u64;
        ctl.send(at, stop(id, Fade::NONE));
        assert_eq!(r.render(100, &[64])[99], 19.0 - k as f32, "voice {id}");
    }
}

#[test]
fn patch_routing_maps_cue_outputs_to_device_outputs() {
    let (mut ctl, mut r) = setup(config(2));
    ctl.send(0, patch(0, 0, 0, 0.0));
    ctl.send(0, patch(0, 0, 1, 0.5));
    start(&mut ctl, 1000, 1, mono_dc(2000), 1);
    let out = r.render(1100, &[64]);
    assert_eq!(&out[1050 * 2..1051 * 2], &[0.0, 0.5]);
}

/// A mixer with 128 cue outputs on a 2-output device: a patch matrix has 128 rows (QLab 5: a
/// patch has 1 to 128 cue outputs). A voice using all 128 is heard through every row routed to
/// a device output; one asking for 129 is refused.
#[test]
fn a_voice_on_all_128_cue_outputs_is_heard_through_each_routed_row() {
    let cfg = MixerConfig {
        cue_outputs: 128,
        ..config(2)
    };
    let (mut ctl, mut r) = setup(cfg);
    assert_eq!(ctl.cue_outputs(), 128);
    // Rows 0 and 1 are identity; row 64 also to device 0, row 127 to device 1.
    ctl.send(0, patch(0, 64, 0, 0.25));
    ctl.send(0, patch(0, 127, 1, 0.5));
    let mut v = VoiceStart::new(VoiceId(1), mono_dc(2000), 1, 128);
    for o in [0, 64, 127] {
        v.set_crosspoint(0, o, 1.0);
    }
    send_start(&mut ctl, 1000, v);
    let wide = VoiceStart::new(VoiceId(2), mono_dc(2000), 1, 129);
    send_start(&mut ctl, 1000, wide);
    let out = r.render(1100, &[64]);
    assert_eq!(&out[1050 * 2..1051 * 2], &[1.25, 0.5]);
    assert_eq!(
        events(&mut ctl),
        [Event::VoiceRejected {
            voice: VoiceId(2),
            at: 1000,
            reason: RejectReason::BadRouting
        }]
    );
    let peaks = ctl.voice_meters();
    assert_eq!(peaks.len(), 1);
    assert_eq!(peaks[0].1.len(), 128);
    let lit: Vec<usize> = (0..128).filter(|&o| peaks[0].1[o] > 0.0).collect();
    assert_eq!(lit, vec![0, 64, 127]);
}

/// A voice started on 2 cue outputs (its patch's) costs 2: a ramp naming a later cue output
/// widens it, and that output is heard from then on through its row, at the ramp's gain. An
/// earlier, wider voice of the same pool slot leaves nothing behind in those rows.
#[test]
fn a_narrow_voice_widens_when_a_ramp_names_a_later_cue_output() {
    let cfg = MixerConfig {
        cue_outputs: 128,
        max_voices: 1,
        ..config(2)
    };
    let (mut ctl, mut r) = setup(cfg);
    ctl.send(0, patch(0, 100, 1, 1.0));
    // A first voice routes input 0 to cue output 100, then ends.
    let mut first = VoiceStart::new(VoiceId(1), mono_dc(100), 1, 128);
    first.set_crosspoint(0, 100, 1.0);
    send_start(&mut ctl, 0, first);
    r.render(200, &[64]);
    // The next one in the same slot uses 2 outputs, then is widened to 101 by a cue-output
    // ramp: the crosspoint the first voice left there is gone (silent).
    let mut v = VoiceStart::new(VoiceId(2), mono_dc(4000), 1, 2);
    v.set_crosspoint(0, 0, 1.0);
    send_start(&mut ctl, 200, v);
    let up = |target| CommandKind::Ramp {
        voice: VoiceId(2),
        target,
        gain: 0.5,
        fade: Fade::NONE,
    };
    ctl.send(500, up(GainTarget::CueOutput(100)));
    let out = r.render(1000, &[64]);
    assert!(
        channel(&out, 2, 1).iter().all(|&x| x == 0.0),
        "no stale route"
    );
    // The crosspoint to it, set now, is heard after the de-zipper.
    ctl.send(
        1200,
        up(GainTarget::Crosspoint {
            input: 0,
            output: 100,
        }),
    );
    let out = r.render(1000, &[64]);
    let ch1 = channel(&out, 2, 1);
    assert_eq!(ch1[0], 0.0);
    assert_eq!(*ch1.last().unwrap(), 0.25);
    assert_eq!(channel(&out, 2, 0).last(), Some(&1.0));
    let peaks = ctl.voice_meters();
    assert_eq!(peaks[0].1[100], 0.25);
}

/// A routing change in a row no voice writes to still ramps to its end while other rows of the
/// patch play: a voice reaching that row later hears the final gain, not a ramp frozen part way.
#[test]
fn a_patch_ramp_in_an_unused_row_completes_while_other_rows_play() {
    let cfg = MixerConfig {
        cue_outputs: 128,
        ..config(2)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 1, mono_dc(8000), 1);
    // Row 90 → device 1, faded in over the de-zipper while voice 1 plays rows 0..1.
    ctl.send(100, patch(0, 90, 1, 0.5));
    r.render(2000, &[64]);
    let mut v = VoiceStart::new(VoiceId(2), mono_dc(4000), 1, 91);
    v.set_crosspoint(0, 90, 1.0);
    send_start(&mut ctl, 2000, v);
    let out = r.render(100, &[64]);
    assert!(
        channel(&out, 2, 1).iter().all(|&x| x == 0.5),
        "{:?}",
        channel(&out, 2, 1)
    );
}

/// Each voice goes through its own patch.
#[test]
fn voices_route_through_their_own_patch() {
    let (mut ctl, mut r) = setup(config(2));
    ctl.send(0, patch(1, 0, 0, 0.0));
    ctl.send(0, patch(1, 0, 1, 0.25));
    start(&mut ctl, 1000, 1, mono_dc(2000), 1);
    let mut b = voice(&ctl, 2, mono_dc(2000), 1);
    b.patch = 1;
    send_start(&mut ctl, 1000, b);
    let mut bad = voice(&ctl, 3, mono_dc(2000), 1);
    bad.patch = 99;
    send_start(&mut ctl, 1000, bad);
    let out = r.render(1100, &[64]);
    assert_eq!(&out[1050 * 2..1051 * 2], &[1.0, 0.25]);
    assert_eq!(
        events(&mut ctl),
        [Event::VoiceRejected {
            voice: VoiceId(3),
            at: 1000,
            reason: RejectReason::BadRouting
        }]
    );
}

#[test]
fn global_master_scales_every_output() {
    let (mut ctl, mut r) = setup(config(2));
    ctl.send(0, CommandKind::SetMaster { gain: 0.25 });
    start(&mut ctl, 1000, 1, source(&vec![1.0; 2 * 2000]), 2);
    let out = r.render(1100, &[64]);
    assert_eq!(&out[1050 * 2..1051 * 2], &[0.25, 0.25]);
}

#[test]
fn gang_moves_members_by_the_same_db_on_the_same_sample() {
    let (mut ctl, mut r) = setup(config(3));
    let mut v = voice(&ctl, 1, source(&vec![1.0; 3 * 4000]), 3);
    v.cue_outputs[1] = db_to_linear(-6.0);
    v.cue_outputs[2] = 0.0;
    send_start(&mut ctl, 0, v);
    let members = [
        (GainTarget::CueOutput(0), 0.0),
        (GainTarget::CueOutput(1), -6.0),
        (GainTarget::CueOutput(2), SILENCE_DB),
    ];
    ctl.ramp_gang(
        1000,
        VoiceId(1),
        &members,
        -6.0,
        Fade::new(100, Curve::Linear),
    )
    .unwrap();
    let out = r.render(1200, &[64]);
    // Both audible members start moving on sample 1001 (ramp step 1).
    assert_eq!(out[1000 * 3], 1.0);
    assert!(out[1001 * 3] < 1.0 && out[1001 * 3 + 1] < db_to_linear(-6.0));
    let end = &out[1150 * 3..1151 * 3];
    assert!((end[0] - db_to_linear(-6.0)).abs() < 1e-6);
    assert!((end[1] - db_to_linear(-12.0)).abs() < 1e-6);
    assert_eq!(end[2], 0.0);
}

#[test]
fn gang_is_released_whole_when_the_queue_is_nearly_full() {
    let (mut ctl, mut r) = setup(config(2));
    start(&mut ctl, 0, 1, source(&vec![1.0; 2 * 4000]), 2);
    for _ in 0..openlab_audio::COMMAND_CAPACITY - 2 {
        ctl.send(0, CommandKind::SetMaster { gain: 1.0 });
    }
    let members = [
        (GainTarget::CueOutput(0), 0.0),
        (GainTarget::CueOutput(1), 0.0),
    ];
    // One slot free: the two-command gang waits whole on the control thread.
    ctl.ramp_gang(0, VoiceId(1), &members, -6.0, Fade::new(64, Curve::Linear))
        .unwrap();
    assert_eq!(ctl.held(), 2);
    r.render(64, &[64]);
    assert_eq!(ctl.pump(), 2);
    let out = r.render(200, &[64]);
    // Released late (at the next block), but both members move together on the same sample.
    assert_eq!(&out[..2], &[1.0, 1.0]);
    assert_eq!(out[2], out[3]);
    assert!(out[2] < 1.0);
    assert!((out[150 * 2] - db_to_linear(-6.0)).abs() < 1e-6);
    let too_big: Vec<_> = (0..openlab_audio::COMMAND_CAPACITY + 1)
        .map(|_| (0, CommandKind::SetMaster { gain: 1.0 }))
        .collect();
    assert!(ctl.send_batch(too_big).is_err());
}

#[test]
fn far_future_commands_wait_on_the_control_thread_and_never_delay_a_stop() {
    let cfg = MixerConfig {
        lookahead_ms: 10,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 1, mono_dc(20_000), 1);
    for i in 0..5000u64 {
        ctl.send(10_000_000 + i, CommandKind::SetMaster { gain: 1.0 });
    }
    ctl.send(
        5000,
        ramp(1, GainTarget::Master, 0.5, Fade::new(1, Curve::Linear)),
    );
    assert_eq!(ctl.held(), 5001, "beyond the 480-frame lookahead");
    ctl.send(256, stop(1, Fade::NONE));
    // Released as the clock advances; the ramp lands on its exact sample.
    let mut out = Vec::new();
    for _ in 0..40 {
        ctl.pump();
        out.extend(r.render(128, &[128]));
    }
    assert!(out[..256].iter().all(|s| *s == 1.0));
    assert!(out[256..].iter().all(|s| *s == 0.0));
    assert_eq!(events(&mut ctl), [finished(1, 256, FinishReason::Stopped)]);
    assert_eq!(ctl.held(), 5000);
}

/// #291: a stop sent just after more ramps than the queue holds (more than four queues' worth,
/// and a ramp set) is not released behind them: it cuts on its own sample, and the ramps still
/// all apply.
#[test]
fn a_stop_overtakes_a_large_batch_of_ramps_queued_ahead_of_it() {
    let (mut ctl, mut r) = setup(config(1));
    // Silent, for the sound looked at below.
    start(&mut ctl, 0, 3, source(&[0.0; 20_000]), 1);
    start(&mut ctl, 0, 1, mono_dc(20_000), 1);
    start(&mut ctl, 0, 2, mono_dc(20_000), 1);
    r.render(64, &[64]);
    let mut left = 1 + 64 + 4096;
    while left > 0 {
        let n = left.min(openlab_audio::COMMAND_CAPACITY);
        let batch = (0..n)
            .map(|_| (64, ramp(2, GainTarget::Master, 0.5, Fade::NONE)))
            .collect();
        ctl.send_batch(batch).unwrap();
        left -= n;
    }
    ctl.send(
        64,
        CommandKind::RampSet {
            voice: VoiceId(2),
            gains: vec![(GainTarget::Master, 0.5); 2].into(),
            fade: Fade::NONE,
        },
    );
    // Changes to effects are ramps too, and letting a voice go is a stop.
    let set = EffectCommand::Set {
        voice: VoiceId(2),
        values: Box::new([]),
    };
    ctl.send_effects(64, set);
    ctl.send(192, stop(1, Fade::NONE));
    ctl.send_effects(192, release(3, 0));
    let mut out = Vec::new();
    for _ in 0..10 {
        ctl.pump();
        out.extend(r.render(64, &[64]));
    }
    assert_eq!(
        events(&mut ctl),
        [
            finished(1, 192, FinishReason::Stopped),
            finished(3, 192 + D, FinishReason::Stopped)
        ]
    );
    assert_eq!(ctl.held(), 0);
    assert!(out[640 - 64..].iter().all(|s| (*s - 0.5).abs() < 1e-6));
}

/// As the ramp test above, for Fade cue ramps: a stop is not held up behind shaped ramps either.
#[test]
#[allow(clippy::unwrap_used)]
fn a_stop_overtakes_a_large_batch_of_shaped_ramps_queued_ahead_of_it() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, mono_dc(20_000), 1);
    start(&mut ctl, 0, 2, mono_dc(20_000), 1);
    r.render(64, &[64]);
    let side =
        |a: f64, b: f64| ShapeSide::new(ShapeKind::Linear, 1.0, &[0.0, 1.0], &[a, b]).unwrap();
    let shape = FadeShape::new(ShapeDomain::Linear, -60.0, side(0.0, 1.0), side(1.0, 0.0));
    let mut left = 4161;
    while left > 0 {
        let n = left.min(openlab_audio::COMMAND_CAPACITY);
        let batch = (0..n)
            .map(|_| {
                (
                    64,
                    CommandKind::ShapedRamp(Box::new(ShapedRamp {
                        voice: VoiceId(2),
                        gains: vec![(GainTarget::Master, 0.5)].into(),
                        frames: 0,
                        shape,
                    })),
                )
            })
            .collect();
        ctl.send_batch(batch).unwrap();
        left -= n;
    }
    ctl.send(192, stop(1, Fade::NONE));
    for _ in 0..10 {
        ctl.pump();
        r.render(64, &[64]);
    }
    assert_eq!(events(&mut ctl), [finished(1, 192, FinishReason::Stopped)]);
    assert_eq!(ctl.held(), 0);
}

/// #377: a whole-matrix edit of a 64x64 cue (1 + 64 + 4096 gains) is one command. Released at
/// once, it starts every gain on one sample, so no block renders part of it, and a start sent
/// right after it plays on its own sample.
#[test]
fn a_whole_matrix_ramp_set_moves_every_gain_on_one_sample() {
    const OUTS: usize = 64;
    const FRAMES: usize = 64 * 8;
    const AT: usize = 128;
    const LEN: usize = 16;
    let (mut ctl, mut r) = setup(MixerConfig {
        output_channels: OUTS,
        max_voice_channels: OUTS,
        max_block_frames: 64,
        max_voices: 4,
        ..MixerConfig::default()
    });
    let mut v = VoiceStart::new(
        VoiceId(1),
        source(&vec![1.0; OUTS * FRAMES]),
        OUTS as u16,
        OUTS,
    );
    v.crosspoints.fill(0.5);
    send_start(&mut ctl, 0, v);

    let mut gains = vec![(GainTarget::Master, 0.5)];
    for o in 0..OUTS as u16 {
        gains.push((GainTarget::CueOutput(o), 0.5));
        for i in 0..OUTS as u16 {
            let target = GainTarget::Crosspoint {
                input: i,
                output: o,
            };
            gains.push((target, 0.25));
        }
    }
    assert_eq!(gains.len(), 1 + 64 + 4096);
    let set = CommandKind::RampSet {
        voice: VoiceId(1),
        gains: gains.into(),
        fade: Fade::new(LEN as u64, Curve::Linear),
    };
    ctl.send(AT as u64, set);
    let mut next = VoiceStart::new(VoiceId(2), source(&[1.0]), 1, OUTS);
    next.play_frames = Some(1);
    send_start(&mut ctl, AT as u64, next);
    assert_eq!(ctl.held(), 0, "the edit waits for no later block");

    let mut out = vec![0.0; OUTS * FRAMES];
    no_alloc(|| r.render_into(&mut out, &[64]));
    let (old, new) = (32.0, 4.0);
    for frame in out.chunks(OUTS) {
        assert!(
            frame.iter().all(|s| *s == frame[0]),
            "the outputs differ: {frame:?}"
        );
    }
    let first = channel(&out, OUTS, 0);
    assert!(first[..=AT].iter().all(|s| *s == old));
    assert!(first[AT..AT + LEN].windows(2).all(|w| w[1] < w[0]));
    assert!(first[AT + LEN..].iter().all(|s| *s == new));
    assert_eq!(
        events(&mut ctl),
        [finished(2, AT as u64 + 1, FinishReason::OutPoint)]
    );
    // The edit's list and the second voice's start.
    assert_eq!(ctl.collect_returns(), 2);
}

/// #377: a ramp set that finds the queue full waits on the control thread, whole, and lands whole
/// when there is room: late, but no block renders part of it.
#[test]
fn a_ramp_set_that_finds_the_queue_full_waits_whole_and_lands_on_one_sample() {
    let (mut ctl, mut r) = setup(config(2));
    let mut v = voice(&ctl, 1, mono_dc(1000), 1);
    v.set_crosspoint(0, 1, 1.0);
    send_start(&mut ctl, 0, v);
    r.render(64, &[64]);
    let batch = (0..openlab_audio::COMMAND_CAPACITY)
        .map(|_| (64, ramp(9, GainTarget::Master, 0.5, Fade::NONE)))
        .collect();
    ctl.send_batch(batch).unwrap();
    let crosspoint = |output| GainTarget::Crosspoint { input: 0, output };
    ctl.send(
        64,
        CommandKind::RampSet {
            voice: VoiceId(1),
            gains: vec![(crosspoint(0), 0.5), (crosspoint(1), 0.5)].into(),
            fade: Fade::new(1, Curve::Linear),
        },
    );
    assert_eq!(ctl.held(), 1, "the queue has no room");
    let mut out = r.render(64, &[64]);
    assert_eq!(ctl.pump(), 1);
    assert_eq!(ctl.held(), 0);
    out.extend(r.render(64, &[64]));
    // Dated sample 64, due again at the start of the block after it reached the queue (128).
    for ch in 0..2 {
        let x = channel(&out, 2, ch);
        assert!(x[..=64].iter().all(|s| *s == 1.0), "channel {ch}: {x:?}");
        assert!(x[65..].iter().all(|s| *s == 0.5), "channel {ch}: {x:?}");
    }
}

/// Only ramps are overtaken: a stop queued behind its voice's start (behind ramps too) still
/// reaches the mixer after it, so the voice does not play on.
#[test]
fn a_stop_never_overtakes_the_start_of_its_voice() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 2, mono_dc(20_000), 1);
    r.render(64, &[64]);
    for _ in 0..2 {
        let batch = (0..openlab_audio::COMMAND_CAPACITY)
            .map(|_| (64, ramp(2, GainTarget::Master, 0.5, Fade::NONE)))
            .collect();
        ctl.send_batch(batch).unwrap();
    }
    start(&mut ctl, 64, 3, mono_dc(20_000), 1);
    ctl.send(128, stop(3, Fade::NONE));
    for _ in 0..6 {
        ctl.pump();
        r.render(64, &[64]);
    }
    let stopped: Vec<_> = events(&mut ctl)
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                Event::VoiceFinished {
                    voice: VoiceId(3),
                    reason: FinishReason::Stopped,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(stopped.len(), 1);
    assert_eq!(ctl.held(), 0);
}

#[test]
fn held_commands_land_on_their_exact_sample_when_pumped() {
    let cfg = MixerConfig {
        lookahead_ms: 10,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 1, mono_dc(20_000), 1);
    ctl.send(
        5000,
        ramp(1, GainTarget::Master, 0.5, Fade::new(1, Curve::Linear)),
    );
    let mut out = Vec::new();
    for _ in 0..50 {
        ctl.pump();
        out.extend(r.render(128, &[128]));
    }
    assert_eq!(out[5000], 1.0);
    assert!(out[5001..].iter().all(|s| *s == 0.5));
}

/// Review 2 M4 (probe `order`): equal-`at` commands apply in send order even when one was held
/// and a later one travelled in an earlier-keyed batch.
#[test]
fn equal_time_commands_apply_in_send_order_across_batches_and_held_commands() {
    let cfg = MixerConfig {
        lookahead_ms: 10,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 1, mono_dc(20_000), 1);
    ctl.send(5000, CommandKind::SetMaster { gain: 0.5 });
    ctl.send_batch(vec![
        (0, CommandKind::SetMaster { gain: 1.0 }),
        (5000, CommandKind::SetMaster { gain: 0.2 }),
    ])
    .unwrap();
    let mut out = Vec::new();
    for _ in 0..40 {
        ctl.pump();
        out.extend(r.render(256, &[256]));
    }
    assert!((out[9000] - 0.2).abs() < 1e-6, "{}", out[9000]);
}

#[test]
fn instant_changes_are_dezippered() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, mono_dc(12_000), 1);
    ctl.send(1000, ramp(1, GainTarget::Master, 0.0, Fade::NONE));
    ctl.send(2000, ramp(1, GainTarget::Master, 1.0, Fade::NONE));
    ctl.send(3000, patch(0, 0, 0, -1.0));
    ctl.send(4000, patch(0, 0, 0, 1.0));
    ctl.send(5000, patch(0, 0, 0, 0.0));
    ctl.send(6000, patch(0, 0, 0, 1.0));
    ctl.send(7000, CommandKind::SetMaster { gain: 0.1 });
    ctl.send(8000, CommandKind::SetMaster { gain: 1.0 });
    ctl.send(9000, patch(0, 0, 0, 0.0));
    let out = r.render(10_000, &[100, 37]);
    // 5 ms at 48 kHz = 240 samples; a polarity flip covers 2.0 in that time.
    assert!(
        max_step(&out) <= 2.0 / 240.0 + 1e-6,
        "step {}",
        max_step(&out)
    );
    assert_eq!(out[1240], 0.0);
    assert_eq!(out[2240], 1.0);
    assert_eq!(out[3240], -1.0);
    assert_eq!(out[5240], 0.0);
    assert!((out[7240] - 0.1).abs() < 1e-6);
    assert_eq!(out[9240], 0.0);
}

#[test]
fn late_and_out_of_order_commands() {
    let (mut ctl, mut r) = setup(config(1));
    // A future ramp queued before the start it applies to.
    ctl.send(
        2000,
        ramp(1, GainTarget::Master, 0.5, Fade::new(1, Curve::Linear)),
    );
    start(&mut ctl, 1000, 1, mono_dc(4000), 1);
    let out = r.render(2100, &[256]);
    assert_eq!(first_nonzero(&out), Some(1000));
    assert_eq!(out[2001], 0.5);

    // A command for a time already rendered applies at the start of the next block.
    start(&mut ctl, 0, 2, mono_dc(4000), 1);
    let out = r.render(100, &[50]);
    assert_eq!(out[0], 0.5 + 1.0);
}

#[test]
fn nan_gain_is_silence() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, mono_dc(4000), 1);
    ctl.send(0, ramp(1, GainTarget::Master, f32::NAN, Fade::NONE));
    assert!(r.render(1000, &[64]).iter().all(|s| *s == 0.0));
}

/// Review M4: every gain is capped at +24 dB, at both ends of the range.
#[test]
fn gains_are_capped_at_the_ceiling() {
    let (mut ctl, mut r) = setup(config(3));
    let mut v = voice(&ctl, 1, source(&vec![0.01; 3 * 4000]), 3);
    v.set_crosspoint(2, 2, -1e10);
    send_start(&mut ctl, 0, v);
    ctl.ramp_gang(
        0,
        VoiceId(1),
        &[(GainTarget::CueOutput(0), 0.0)],
        200.0,
        Fade::NONE,
    )
    .unwrap();
    ctl.send(
        0,
        ramp(1, GainTarget::CueOutput(1), f32::INFINITY, Fade::NONE),
    );
    let out = r.render(100, &[64]);
    let frame = &out[50 * 3..51 * 3];
    for (got, want) in frame
        .iter()
        .zip([0.01 * MAX_GAIN, 0.01 * MAX_GAIN, -0.01 * MAX_GAIN])
    {
        assert!((got - want).abs() < 1e-6, "{frame:?}");
    }

    // Review 2 M1: a NaN level or offset in a gang move is silence, not the ceiling.
    let (mut ctl, mut r) = setup(config(2));
    let v = voice(&ctl, 1, source(&vec![0.01; 2 * 4000]), 2);
    send_start(&mut ctl, 0, v);
    ctl.ramp_gang(
        0,
        VoiceId(1),
        &[(GainTarget::CueOutput(0), f64::NAN)],
        0.0,
        Fade::NONE,
    )
    .unwrap();
    ctl.ramp_gang(
        0,
        VoiceId(1),
        &[(GainTarget::CueOutput(1), 0.0)],
        f64::NAN,
        Fade::NONE,
    )
    .unwrap();
    let out = r.render(100, &[64]);
    assert!(out.iter().all(|s| *s == 0.0), "{:?}", &out[..4]);

    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, source(&vec![0.01; 4000]), 1);
    ctl.send(0, CommandKind::SetMaster { gain: 1e10 });
    let out = r.render(1000, &[64]);
    assert!((out[900] - 0.01 * MAX_GAIN).abs() < 1e-6);
}

#[test]
fn clock_and_short_buffers() {
    let (ctl, mut r) = setup(config(2));
    let mut buf = vec![0.0; 20];
    r.mixer_mut().process(&mut buf, 100);
    assert_eq!(ctl.samples_rendered(), 10);
    r.render(1000, &[3, 0]);
    assert_eq!(ctl.samples_rendered(), 1010);
    assert_eq!(r.mixer_mut().now(), 1010);
}

/// A scripted show: voices with fades/trims/patches, ramps, stops, patch and master changes.
#[derive(Clone, Debug)]
struct Script {
    starts: Vec<(u64, u64, u64, Option<u64>, u64, usize)>,
    ramps: Vec<(u64, u64, u8, f32, u64, usize)>,
    stops: Vec<(u64, u64, u64, usize)>,
    patches: Vec<(u64, u16, u16, u16, f32)>,
    masters: Vec<(u64, f32)>,
}

fn script() -> impl Strategy<Value = Script> {
    let start = (
        0u64..3000,
        0u64..300,
        0u64..200,
        prop::option::of(1u64..2500),
        0u64..400,
        0usize..5,
    );
    let ramp = (0u64..4000, 0u64..4, 0u8..5, 0f32..1.5, 0u64..800, 0usize..5);
    let stop = (0u64..4000, 0u64..4, 0u64..500, 0usize..5);
    let patch = (0u64..4000, 0u16..2, 0u16..2, 0u16..2, 0f32..1.5);
    (
        prop::collection::vec(start, 1..5),
        prop::collection::vec(ramp, 0..12),
        prop::collection::vec(stop, 0..3),
        prop::collection::vec(patch, 0..4),
        prop::collection::vec((0u64..4000, 0f32..1.5), 0..3),
    )
        .prop_map(|(starts, ramps, stops, patches, masters)| Script {
            starts,
            ramps,
            stops,
            patches,
            masters,
        })
}

fn render_script(s: &Script, blocks: &[usize]) -> Vec<f32> {
    let (mut ctl, mut r) = setup(config(2));
    for (id, &(at, skip, fade_in, play, fade_out, curve)) in s.starts.iter().enumerate() {
        let data: Vec<f32> = (0..3000u32)
            .flat_map(|i| {
                [
                    (i as f32 * 0.01).sin(),
                    (i as f32 * 0.003 + id as f32).cos(),
                ]
            })
            .collect();
        let mut v = voice(&ctl, id as u64, source(&data), 2);
        v.patch = (id % 2) as u16;
        v.skip_frames = skip;
        v.fade_in = Fade::new(fade_in, CURVES[curve]);
        v.play_frames = play;
        if play.is_some() {
            v.fade_out = Fade::new(fade_out, CURVES[(curve + 1) % 5]);
        }
        send_start(&mut ctl, at, v);
    }
    for &(at, voice, target, gain, frames, curve) in &s.ramps {
        let target = match target {
            0 => GainTarget::Master,
            1 => GainTarget::CueOutput(1),
            2 => GainTarget::Crosspoint {
                input: 0,
                output: 1,
            },
            3 => GainTarget::Crosspoint {
                input: 1,
                output: 1,
            },
            _ => GainTarget::CueOutput(0),
        };
        ctl.send(
            at,
            ramp(voice, target, gain, Fade::new(frames, CURVES[curve])),
        );
    }
    for &(at, voice, frames, curve) in &s.stops {
        ctl.send(at, stop(voice, Fade::new(frames, CURVES[curve])));
    }
    for &(at, p, o, d, gain) in &s.patches {
        ctl.send(at, patch(p, o, d, gain));
    }
    for &(at, gain) in &s.masters {
        ctl.send(at, CommandKind::SetMaster { gain });
    }
    let mut out = r.render(4500, blocks);
    // Events must also match. Within one block they come in voice-slot order, so sort by time.
    let mut done: Vec<(u64, u64)> = events(&mut ctl)
        .into_iter()
        .filter_map(|e| match e {
            Event::VoiceFinished { voice, at, .. } => Some((at, voice.0)),
            _ => None,
        })
        .collect();
    done.sort_unstable();
    out.extend(done.into_iter().flat_map(|(at, v)| [at as f32, v as f32]));
    out
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn output_is_independent_of_block_sizes(s in script(), blocks in prop::collection::vec(1usize..700, 1..8)) {
        let reference = render_script(&s, &[4500]);
        let varied = render_script(&s, &blocks);
        prop_assert!(reference == varied, "block pattern {:?} changed the output", blocks);
    }

    /// A voice moved to another patch while its pause tail sounds, and resumed after the tail:
    /// the move is over on the sample the tail ends, so the output and the events are the same
    /// for any block sizes.
    #[test]
    fn a_move_inside_a_pause_tail_is_independent_of_block_sizes(
        pause in 300u64..1500,
        moved_after in 0u64..240,
        resumed_after in 241u64..900,
        blocks in prop::collection::vec(1usize..700, 1..8),
    ) {
        let run = |blocks: &[usize]| {
            let (mut ctl, mut r) = two_patches(8000);
            ctl.send(pause, CommandKind::PauseVoice { voice: VoiceId(1) });
            ctl.send(pause + moved_after, move_voice(1, 1));
            let resume = CommandKind::ResumeVoice { voice: VoiceId(1), new_id: VoiceId(2) };
            ctl.send(pause + resumed_after, resume);
            (r.render(4000, blocks), events(&mut ctl))
        };
        let (out, ev) = run(&[4000]);
        prop_assert_eq!(&ev, &vec![moved(1, pause + 240, 1)]);
        let (o, e) = run(&blocks);
        prop_assert!(o == out, "block pattern {:?} changed the output", blocks);
        prop_assert_eq!(e, ev);
    }
}

/// A voice's ramps cut up that voice alone, wherever in a block they fall. The same show frame by
/// frame, where each has a block of its own, sounds the same: more ramps than a segment holds, a
/// voice that ends, moves, widens or pauses among its own, and other commands between them.
#[test]
fn ramps_of_many_voices_within_a_block_sound_as_in_blocks_of_one_frame() {
    let run = |blocks: &[usize]| {
        let (mut ctl, mut r) = setup(MixerConfig {
            cue_outputs: 4,
            max_block_frames: 1024,
            ..config(2)
        });
        for p in 0..2 {
            for (row, gain) in [(2, 0.4), (3, 0.3)] {
                ctl.send(0, patch(p, row, p, gain));
            }
        }
        for id in 0..6u64 {
            let data: Vec<f32> = (0..4000)
                .map(|i| (i as f32 * (0.01 + id as f32 * 0.003)).sin())
                .collect();
            let mut v = voice(&ctl, id, source(&data), 1);
            v.patch = (id % 2) as u16;
            v.play_frames = (id == 1).then_some(1300);
            send_start(&mut ctl, id * 3, v);
        }
        // The first 1800 over all the voices and one that never plays, whose ramps end segments; then
        // five a frame on one voice with nothing between them, far more than a segment holds.
        for i in 0..3800u64 {
            let (at, id) = match i {
                0..1800 => (1000 + i * 7 / 20, i % 7),
                _ => (2000 + (i - 1800) / 5, 0),
            };
            let gain = 0.2 + (i * 37 % 100) as f32 / 100.0;
            let target = [
                GainTarget::Master,
                GainTarget::CueOutput((i % 4) as u16),
                GainTarget::Input(0),
                GainTarget::Crosspoint {
                    input: 0,
                    output: (i / 7 % 4) as u16,
                },
            ][i as usize % 4];
            let fade = Fade::new([0, 5, 300][i as usize % 3], CURVES[i as usize % 5]);
            let kind = if i % 5 == 0 {
                CommandKind::RampSet {
                    voice: VoiceId(id),
                    gains: vec![
                        (target, gain),
                        (GainTarget::Duck, 1.0 - gain / 4.0),
                        (GainTarget::PlaylistRise, 1.0 - gain / 5.0),
                    ]
                    .into(),
                    fade,
                }
            } else {
                ramp(id, target, gain, fade)
            };
            ctl.send(at, kind);
        }
        ctl.send(1100, move_voice(2, 1));
        ctl.send(1200, CommandKind::PauseVoice { voice: VoiceId(3) });
        ctl.send(1400, CommandKind::SetMaster { gain: 0.7 });
        ctl.send(1450, stop(4, Fade::new(64, Curve::Linear)));
        let resume = CommandKind::ResumeVoice {
            voice: VoiceId(3),
            new_id: VoiceId(33),
        };
        ctl.send(1500, resume);
        let mut out = vec![0.0; 2 * 3000];
        // More commands than the queue takes at once: it is filled again while nothing is due.
        let (before, ramps) = out.split_at_mut(2 * 900);
        for part in before.chunks_mut(2 * 100) {
            ctl.pump();
            no_alloc(|| r.render_into(part, blocks));
        }
        ctl.pump();
        assert_eq!(ctl.held(), 0);
        no_alloc(|| r.render_into(ramps, blocks));
        let mut ev = events(&mut ctl);
        ev.sort_by_key(|e| match e {
            Event::VoiceFinished { voice, at, .. } | Event::MoveEnded { voice, at, .. } => {
                (*at, voice.0)
            }
            other => panic!("{other:?}"),
        });
        ctl.collect_returns();
        assert_eq!((ctl.faults(), ctl.leaked_returns()), (0, 0));
        (out, ev)
    };
    let reference = run(&[1]);
    assert!(
        reference
            .1
            .contains(&finished(1, 1303, FinishReason::OutPoint))
    );
    for blocks in [&[1024][..], &[512], &[700, 13]] {
        let other = run(blocks);
        let differs = reference.0.iter().zip(&other.0).position(|(a, b)| a != b);
        assert_eq!(
            differs.map(|i| i / 2),
            None,
            "first frame that differs, {blocks:?}"
        );
        assert_eq!(reference.1, other.1, "{blocks:?}");
    }
}

/// Ring wraps that split a frame (a capacity that is not a whole number of frames) and ones that
/// do not both deliver every channel's samples in order.
#[test]
fn rings_wrapping_mid_frame_deliver_every_channel_in_order() {
    const CH: usize = 3;
    const FRAMES: usize = 600;
    let data: Vec<f32> = (0..FRAMES * CH)
        .map(|i| (i / CH) as f32 * 1e-3 + (i % CH) as f32 * 0.25)
        .collect();
    for capacity in [7, 8, 10, 12, 31, 3000] {
        let (mut ctl, mut r) = setup(config(CH));
        let (mut tx, rx) = rtrb::RingBuffer::new(capacity);
        start(&mut ctl, 0, 1, rx, CH as u16);
        let mut fed = 0;
        let mut out = Vec::new();
        while out.len() < FRAMES * CH {
            let n = tx.slots().min(data.len() - fed);
            tx.push_entire_slice(&data[fed..fed + n]).unwrap();
            fed += n;
            // Fewer frames than the ring holds, so reads start at every offset in it.
            let frames = (capacity / CH).clamp(1, 3);
            out.extend(r.render(frames, &[frames]));
        }
        assert_eq!(ctl.underrun_frames(), 0, "capacity {capacity}");
        for (i, (got, want)) in out.iter().zip(&data).enumerate() {
            assert_eq!(
                got.to_bits(),
                want.to_bits(),
                "capacity {capacity} sample {i}"
            );
        }
    }
}

fn move_voice(voice: u64, to: u16) -> CommandKind {
    CommandKind::MoveVoice {
        voice: VoiceId(voice),
        patch: to,
    }
}

/// Two outputs; patch 0 routes cue output 0 to device output 0 (as it starts), patch 1 to
/// device output 1. A mono DC voice on patch 0.
fn two_patches(frames: usize) -> (MixerController, OfflineRenderer) {
    let (mut ctl, r) = setup(config(2));
    ctl.send(0, patch(1, 0, 0, 0.0));
    ctl.send(0, patch(1, 0, 1, 1.0));
    start(&mut ctl, 0, 1, mono_dc(frames), 1);
    (ctl, r)
}

/// #293: a voice moved to another patch (its cue's patch changed) crossfades from the old
/// patch's outputs to the new one's over the de-zipper (240 frames at 48 kHz), whatever the
/// block sizes: no step larger than the crossfade's, and the two always add up to the signal.
#[test]
fn a_moved_voice_crossfades_from_its_old_patch_to_its_new_one() {
    for blocks in PATTERNS {
        let (mut ctl, mut r) = two_patches(4000);
        ctl.send(1000, move_voice(1, 1));
        let out = r.render(3000, blocks);
        let (a, b) = (channel(&out, 2, 0), channel(&out, 2, 1));
        assert_eq!((a[999], b[999]), (1.0, 0.0), "{blocks:?}");
        assert_eq!(
            (a[1000], b[1000]),
            (1.0, 0.0),
            "the crossfade starts on its sample"
        );
        assert!((a[1120] - 0.5).abs() < 1e-6 && (b[1120] - 0.5).abs() < 1e-6);
        assert_eq!((a[1240], b[1240]), (0.0, 1.0), "{blocks:?}");
        assert_eq!((a[2999], b[2999]), (0.0, 1.0));
        for (x, y) in a.iter().zip(&b) {
            assert!((x + y - 1.0).abs() < 1e-6, "{x} + {y}");
        }
        assert!(max_step(&a) <= 1.0 / 240.0 + 1e-6, "{blocks:?}");
        assert!(max_step(&b) <= 1.0 / 240.0 + 1e-6, "{blocks:?}");
    }
}

/// A move for an unknown voice or patch, or to the patch the voice is on, changes nothing.
#[test]
fn a_move_to_nowhere_or_of_nobody_is_ignored() {
    let (mut ctl, mut r) = two_patches(4000);
    ctl.send(500, move_voice(9, 1));
    ctl.send(600, move_voice(1, 99));
    ctl.send(700, move_voice(1, 0));
    let out = r.render(2000, &[64]);
    assert!(channel(&out, 2, 0).iter().all(|s| *s == 1.0));
    assert!(channel(&out, 2, 1).iter().all(|s| *s == 0.0));
    // The voice's moves are counted and it is reported settled on each (nothing to wait for).
    assert_eq!(
        events(&mut ctl),
        [moved(1, 600, 1), moved(1, 700, 2)],
        "none for a voice it does not have"
    );
}

fn moved(voice: u64, at: u64, moves: u32) -> Event {
    Event::MoveEnded {
        voice: VoiceId(voice),
        at,
        moves,
    }
}

/// A voice not heard yet (moved on its start sample) or paused past its declick tail moves at
/// once: there is nothing to crossfade.
#[test]
fn a_voice_not_heard_moves_at_once() {
    let (mut ctl, mut r) = setup(config(2));
    ctl.send(0, patch(1, 0, 0, 0.0));
    ctl.send(0, patch(1, 0, 1, 1.0));
    start(&mut ctl, 1000, 1, mono_dc(4000), 1);
    ctl.send(1000, move_voice(1, 1));
    ctl.send(2000, CommandKind::PauseVoice { voice: VoiceId(1) });
    ctl.send(2500, move_voice(1, 0));
    ctl.send(
        3000,
        CommandKind::ResumeVoice {
            voice: VoiceId(1),
            new_id: VoiceId(2),
        },
    );
    let out = r.render(4000, &[64]);
    let (a, b) = (channel(&out, 2, 0), channel(&out, 2, 1));
    assert_eq!((a[1000], b[1000]), (0.0, 1.0));
    assert_eq!((a[1999], b[1999]), (0.0, 1.0));
    // Paused, then resumed on patch 0 with the resume's declick only.
    assert!(b[2500..].iter().all(|s| *s == 0.0));
    assert_eq!(a[3240], 1.0);
    // Each move is reported settled on its own sample; the resumed voice's count goes on.
    let ev: Vec<_> = events(&mut ctl)
        .into_iter()
        .filter(|e| matches!(e, Event::MoveEnded { .. }))
        .collect();
    assert_eq!(ev, [moved(1, 1000, 1), moved(1, 2500, 2)]);

    // A move made during a pause's declick tail is over when the tail ends (nothing left to
    // crossfade): reported settled on the first block after it.
    let (mut ctl, mut r) = setup(config(2));
    ctl.send(0, patch(1, 0, 0, 0.0));
    ctl.send(0, patch(1, 0, 1, 1.0));
    start(&mut ctl, 0, 1, mono_dc(4000), 1);
    ctl.send(2000, CommandKind::PauseVoice { voice: VoiceId(1) });
    ctl.send(2100, move_voice(1, 1));
    r.render(3000, &[64]);
    let ev: Vec<_> = events(&mut ctl)
        .into_iter()
        .filter(|e| matches!(e, Event::MoveEnded { .. }))
        .collect();
    assert_eq!(ev, [moved(1, 2240, 1)]);
}

/// A move asked for during a move's crossfade waits for it (to the end of the block it ends
/// in), then crossfades in turn: the output never jumps, and the voice ends on the patch asked
/// for last.
#[test]
fn a_move_during_a_move_waits_for_it() {
    let (mut ctl, mut r) = two_patches(4000);
    ctl.send(1000, move_voice(1, 1));
    ctl.send(1100, move_voice(1, 0));
    let out = r.render(2000, &[100, 37]);
    let (a, b) = (channel(&out, 2, 0), channel(&out, 2, 1));
    assert_eq!((a[1240], b[1240]), (0.0, 1.0), "the first move ends first");
    // From the end of the block the first ended in (at most a block later).
    assert_eq!(
        (a[1480 + 100], b[1480 + 100]),
        (1.0, 0.0),
        "then the second"
    );
    for (x, y) in a.iter().zip(&b) {
        assert!((x + y - 1.0).abs() < 1e-6, "{x} + {y}");
    }
    assert!(max_step(&a) <= 1.0 / 240.0 + 1e-6);
    assert!(max_step(&b) <= 1.0 / 240.0 + 1e-6);
    // #346: one report, after both moves, from the end of the block the second crossfade ends
    // in: the voice is wholly on patch 0 from then on, so the control thread may reuse patch 1.
    let ev = events(&mut ctl);
    let [Event::MoveEnded { voice, at, moves }] = ev[..] else {
        panic!("{ev:?}");
    };
    assert_eq!((voice, moves), (VoiceId(1), 2));
    let at = usize::try_from(at).unwrap();
    assert!(b[at - 100] > 0.0, "reported a block late at most");
    assert!(
        a[at..].iter().all(|s| *s == 1.0),
        "reported before it ended"
    );
}

/// Moving voices renders without allocating (the real-time rule).
#[test]
fn moving_a_voice_does_not_allocate() {
    let (mut ctl, mut r) = two_patches(8000);
    ctl.send(100, move_voice(1, 1));
    ctl.send(200, move_voice(1, 0));
    ctl.send(1000, move_voice(1, 1));
    let mut out = vec![0.0; 2 * 2000];
    no_alloc(|| r.render_into(&mut out, &[64, 7]));
    assert_eq!(channel(&out, 2, 1)[1999], 1.0);
}

/// #95: `SnapPatch` makes a patch's routing ramps end on their targets on the sample it
/// applies (here a block boundary, and in the middle of the de-zipper), ignores a patch the
/// mixer does not have, and does not allocate.
#[test]
fn snap_patch_ends_the_routing_ramps_on_their_targets() {
    let (mut ctl, mut r) = setup(config(2));
    start(&mut ctl, 0, 1, mono_dc(8000), 1);
    // Patch 0 starts as identity; route cue output 0 to device output 1 at half gain.
    ctl.send(1000, patch(0, 0, 0, 0.0));
    ctl.send(1000, patch(0, 0, 1, 0.5));
    ctl.send(1024, CommandKind::SnapPatch { patch: 0 });
    ctl.send(1024, CommandKind::SnapPatch { patch: 99 });
    // A second change, snapped half-way through its de-zipper.
    ctl.send(2000, patch(0, 0, 1, 1.0));
    ctl.send(2120, CommandKind::SnapPatch { patch: 0 });
    let mut out = vec![0.0; 2 * 3000];
    no_alloc(|| r.render_into(&mut out, &[256]));
    let (a, b) = (channel(&out, 2, 0), channel(&out, 2, 1));
    // Ramping before the snap (the de-zipper runs 240 frames).
    assert!(a[1023] > 0.0 && a[1023] < 1.0, "{}", a[1023]);
    assert!(b[1023] > 0.0 && b[1023] < 0.5, "{}", b[1023]);
    assert_eq!(
        (a[1024], b[1024]),
        (0.0, 0.5),
        "on its targets from the snap"
    );
    assert_eq!((a[1999], b[1999]), (0.0, 0.5));
    assert!(b[2119] > 0.5 && b[2119] < 1.0, "{}", b[2119]);
    assert_eq!(b[2120], 1.0);
    assert_eq!(b[2999], 1.0);
    assert!(events(&mut ctl).is_empty(), "an unknown patch is ignored");
}

/// A Fade cue aimed at a patch: `RampPatch` moves the named matrix gains together from where
/// they are over its frames, on its curve or on its own Fade cue curve, without allocating;
/// other patches and gains are left alone, entries past the matrix and an unknown patch are
/// ignored, and a routing change during it starts from where the ramp has got to.
#[test]
fn a_patch_ramp_moves_its_matrix_gains_over_its_frames() {
    let (mut ctl, mut r) = setup(config(2));
    start(&mut ctl, 0, 1, mono_dc(8000), 1);
    let ramp = |gains: Vec<(u16, u16, f32)>, frames, shape| {
        CommandKind::RampPatch(Box::new(PatchRamp {
            patch: 0,
            gains: gains.into(),
            frames,
            curve: Curve::Linear,
            shape,
        }))
    };
    // Identity: cue output 0 on device output 0 at 1. Down to 0.5 over 1000 frames, with an
    // entry past the matrix and one of a patch the mixer lacks.
    ctl.send(
        1000,
        ramp(vec![(0, 0, 0.5), (9, 0, 1.0), (0, 9, 1.0)], 1000, None),
    );
    ctl.send(
        1000,
        CommandKind::RampPatch(Box::new(PatchRamp {
            patch: 99,
            gains: vec![(0, 0, 0.0)].into(),
            frames: 10,
            curve: Curve::Linear,
            shape: None,
        })),
    );
    // On a shape of its own: up to 1 over 1000 frames from 3000.
    let side =
        |a: f64, b: f64| ShapeSide::new(ShapeKind::Linear, 1.0, &[0.0, 1.0], &[a, b]).unwrap();
    let shape = FadeShape::new(ShapeDomain::Linear, -60.0, side(0.0, 1.0), side(1.0, 0.0));
    ctl.send(3000, ramp(vec![(0, 0, 1.0)], 1000, Some(shape)));
    // Half way, a routing change: it moves on from where the ramp is.
    ctl.send(3500, patch(0, 0, 0, 0.25));
    let mut out = vec![0.0; 2 * 5000];
    no_alloc(|| r.render_into(&mut out, &[256]));
    let a = channel(&out, 2, 0);
    let b = channel(&out, 2, 1);
    assert_eq!(a[999], 1.0);
    assert!((a[1500] - 0.75).abs() < 1e-3, "{}", a[1500]);
    assert_eq!(a[2000], 0.5);
    assert_eq!(a[2999], 0.5);
    assert!((a[3250] - 0.625).abs() < 1e-3, "{}", a[3250]);
    // No step where the routing change takes over (the de-zipper runs from there).
    assert!((a[3500] - a[3499]).abs() < 0.01, "{} {}", a[3499], a[3500]);
    assert_eq!(a[4999], 0.25);
    assert!(
        b.iter().all(|s| *s == 0.0),
        "the other device output is untouched"
    );
    assert_eq!(ctl.shapeless_ramps(), 0);
}

/// A mono source whose every frame holds its own number: what a voice plays tells where in the
/// source it is, and straight-line interpolation between frames reads that exactly.
fn numbered(frames: usize) -> rtrb::Consumer<f32> {
    source(&(0..frames).map(|i| i as f32).collect::<Vec<_>>())
}

/// Slips `frames` (a Video cue's sound following its picture's display): the voice is that much
/// further into its source (or behind) once done, no faster than one frame in `SLIP_EVERY` on
/// average (two slips' spreads may share one such stretch), and between any two samples it moves on by one frame give or take what one segment's
/// stretch allows: never a step, whatever the block pattern.
#[test]
fn a_slipping_voice_moves_through_its_source_evenly_by_the_frames_asked() {
    use openlab_audio::{SLIP_EVERY, SLIP_LEAST_SEGMENT};
    let most = 1.0 / (SLIP_LEAST_SEGMENT - 1) as f32;
    for slip in [25i64, -25] {
        for &blocks in &[&[256usize][..], &[64], &[100, 256, 64, 77]] {
            let (mut ctl, mut r) = setup(config(1));
            start(&mut ctl, 0, 1, numbered(60_000), 1);
            ctl.send(
                1000,
                CommandKind::SlipVoice {
                    voice: VoiceId(1),
                    frames: slip,
                },
            );
            let out = r.render(50_000, blocks);
            let what = format!("slip {slip}, blocks {blocks:?}");
            assert!(
                out[..1000].iter().enumerate().all(|(i, x)| *x == i as f32),
                "{what}"
            );
            for (i, w) in out.windows(2).enumerate() {
                let step = w[1] - w[0];
                assert!(
                    (step - 1.0).abs() <= most + 4e-3,
                    "{what}: frame {i} steps by {step}"
                );
            }
            // Done well before the end at one frame in `SLIP_EVERY`.
            let done = 1000 + (slip.unsigned_abs() + 2) as usize * (SLIP_EVERY as usize + 256);
            assert!(done < 49_000);
            let ahead = |i: usize| f64::from(out[i]) - i as f64;
            assert!(
                (ahead(49_999) - slip as f64).abs() < 1e-3,
                "{what}: {}",
                ahead(49_999)
            );
            assert!(
                (ahead(done) - slip as f64).abs() < 1e-3,
                "{what}: {}",
                ahead(done)
            );
            // Never faster than the bound.
            for i in (1000..40_000).step_by(500) {
                let moved = (ahead(i + SLIP_EVERY as usize) - ahead(i)).abs();
                assert!(
                    moved <= 2.0 + 1e-3,
                    "{what}: {moved} frames in {SLIP_EVERY} at {i}"
                );
                let moved = (ahead(i + 10 * SLIP_EVERY as usize) - ahead(i)).abs();
                assert!(
                    moved <= 11.0 + 1e-3,
                    "{what}: {moved} frames in ten thousand at {i}"
                );
            }
            assert_eq!(ctl.underrun_frames(), 0, "{what}");
        }
    }
}

/// At device blocks far over `SLIP_EVERY` (4096 and 8192 frames) a slip still keeps one frame
/// in `SLIP_EVERY`: each segment slips as many frames as it holds thousands (a few more for
/// the credit before it), spread evenly, so a sound following a display's clock 1000 ppm away
/// keeps up at any buffer size, never stepping.
#[test]
fn a_slip_keeps_one_frame_in_a_thousand_at_large_blocks() {
    use openlab_audio::{SLIP_EVERY, SLIP_LEAST_SEGMENT};
    let most = 1.0 / (SLIP_LEAST_SEGMENT - 1) as f32;
    let slip = 120i64;
    for block in [4096usize, 8192] {
        for frames in [slip, -slip] {
            let mut c = config(1);
            c.max_block_frames = 8192;
            let (mut ctl, mut r) = setup(c);
            start(&mut ctl, 0, 1, numbered(200_000), 1);
            ctl.send(
                1000,
                CommandKind::SlipVoice {
                    voice: VoiceId(1),
                    frames,
                },
            );
            let out = r.render(180_000, &[block]);
            let what = format!("slip {frames}, block {block}");
            for (i, w) in out.windows(2).enumerate() {
                let step = w[1] - w[0];
                assert!(
                    (step - 1.0).abs() <= most + 4e-3,
                    "{what}: frame {i} steps by {step}"
                );
            }
            let ahead = |i: usize| f64::from(out[i]) - i as f64;
            // At one frame in a thousand, give or take a block: done by about 121000 frames.
            let done = 1000 + slip as usize * SLIP_EVERY as usize + 2 * block;
            assert!(
                (ahead(done) - frames as f64).abs() < 1e-3,
                "{what}: {} by {done}",
                ahead(done)
            );
            // And never much faster: over each 16384 frames, at most its thousands and a block's.
            // And at that rate while it slips, never much faster: over each 16384 frames, its
            // thousands give or take a block's.
            let slipping = 1000 + slip as usize * SLIP_EVERY as usize - 2 * block;
            for i in (1000..done - 16_384).step_by(4096) {
                let moved = (ahead(i + 16_384) - ahead(i)).abs();
                assert!(moved <= 16.384 + 10.0, "{what}: {moved} frames at {i}");
                if i + 16_384 < slipping {
                    assert!(moved >= 16.384 - 10.0, "{what}: only {moved} frames at {i}");
                }
            }
            assert_eq!(ctl.underrun_frames(), 0, "{what}");
        }
    }
}

/// A slip waits for a whole segment within one play: a loop's seam is crossed frame for frame,
/// so the loop's events stay on their samples, and the slip is taken in the plays around it.
#[test]
fn a_slip_never_moves_a_loops_seam() {
    use openlab_audio::{Plays, Slice};
    let (mut ctl, mut r) = setup(config(1));
    // The ring holds what its stream would feed it: the pass, four times.
    let passes: Vec<f32> = (0..4).flat_map(|_| (0..3000).map(|i| i as f32)).collect();
    let mut v = voice(&ctl, 1, source(&passes), 1);
    v.slices = vec![Slice {
        index: 0,
        start: 0,
        frames: 3000,
        plays: Plays::Times(4),
    }];
    send_start(&mut ctl, 0, v);
    ctl.send(
        0,
        CommandKind::SlipVoice {
            voice: VoiceId(1),
            frames: 3,
        },
    );
    let out = r.render(13_000, &[256]);
    // The seams are where the voice's own position wraps: each on the pass's first frame
    // exactly, its loop event on that sample.
    let seams: Vec<u64> = (1..11_990)
        .filter(|&i| out[i] < out[i - 1])
        .map(|i| i as u64)
        .collect();
    assert_eq!(seams.len(), 3);
    for &i in &seams {
        assert_eq!(out[i as usize], 0.0, "seam at {i}");
        assert_eq!(
            out[i as usize - 1],
            2999.0,
            "the pass before ends on its last frame"
        );
    }
    let evs = events(&mut ctl);
    let looped: Vec<u64> = evs
        .iter()
        .filter_map(|e| match e {
            Event::LoopReached { at, .. } => Some(*at),
            _ => None,
        })
        .collect();
    assert_eq!(looped, seams);
    // Three frames ahead by the end: it ends three samples early.
    assert!(
        evs.contains(&finished(1, 11_997, FinishReason::OutPoint)),
        "{evs:?}"
    );
}

// Effects on voices (AUD-16).

/// The de-zipper at 48 kHz.
const D: u64 = 240;

/// Echoes every 1000 frames, the first as loud as the sound itself, then each half the last.
fn echo() -> EffectSpec {
    let values = [
        ("time", 1000.0 / 48.0),
        ("feedback", 50.0),
        ("mix", 50.0),
        ("high_cut", 20_000.0),
    ];
    effect(EffectKind::Delay, &values)
}

fn wet_voice(ctl: &mut MixerController, id: u64, data: &[f32], specs: &[EffectSpec]) -> VoiceStart {
    let mut v = voice(ctl, id, source(data), 1);
    v.effects = Some(admit(ctl, 1, specs).unwrap());
    v
}

fn release(voice: u64, frames: u64) -> EffectCommand {
    EffectCommand::Release {
        voice: VoiceId(voice),
        fade: Fade::new(frames, Curve::Linear),
    }
}

fn replace(voice: u64, effects: Option<Box<AdmittedEffects>>) -> EffectCommand {
    EffectCommand::Replace {
        voice: VoiceId(voice),
        effects,
    }
}

fn tail_ended(voice: u64) -> impl Fn(&EffectEvent) -> Option<u64> {
    move |e| match e {
        EffectEvent::TailEnded { voice: v, at } if v.0 == voice => Some(*at),
        _ => None,
    }
}

/// One output of a mixer that `script` has sent commands to, `frames` long, rendered with
/// allocation forbidden in one block size and in others: sound and events are the same.
fn scene(
    frames: usize,
    script: impl Fn(&mut MixerController),
) -> (Vec<f32>, Vec<Event>, Vec<EffectEvent>) {
    let run = |blocks: &[usize]| {
        let (mut ctl, mut r) = setup(config(1));
        script(&mut ctl);
        let mut out = vec![0.0; frames];
        for part in out.chunks_mut(12_000) {
            ctl.pump();
            no_alloc(|| r.render_into(part, blocks));
        }
        assert_eq!(
            (ctl.faults(), ctl.faulted_effects(), ctl.leaked_returns()),
            (0, 0, 0)
        );
        (out, events(&mut ctl), effect_events(&mut ctl))
    };
    let whole = run(&[256]);
    for blocks in [&[1031][..], &[5, 1, 300, 17]] {
        let other = run(blocks);
        assert!(whole.0 == other.0, "output differs with blocks {blocks:?}");
        assert_eq!((&whole.1, &whole.2), (&other.1, &other.2), "{blocks:?}");
    }
    whole
}

/// `data` through a chain by itself.
fn through(specs: &[EffectSpec], mut data: Vec<f32>) -> Vec<f32> {
    let n = data.len();
    let mut chain = Chain::new(48_000, 1, specs).unwrap();
    chain.process(&mut data, n, n);
    data
}

fn close_to(out: &[f32], want: &[f32]) {
    assert_eq!(out.len(), want.len());
    for (i, (a, b)) in out.iter().zip(want).enumerate() {
        assert!((a - b).abs() < 1e-5, "frame {i}: {a}, wanted {b}");
    }
}

/// Flows 4 and 5: integrated fades go into the effects, levels come after them, also on the tail,
/// and the voice is finished where its sound ends though its echoes go on.
#[test]
fn a_natural_end_lets_the_effects_ring_under_the_voices_levels() {
    let sound: Vec<f32> = (0..3000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let fade = Fade::new(500, Curve::Linear);
    let down = Fade::new(4000, Curve::Linear);
    let (out, ev, fx) = scene(40_000, |ctl| {
        let mut v = wet_voice(ctl, 1, &sound, &[echo()]);
        v.play_frames = Some(3000);
        v.fade_out = fade;
        v.gain = 0.8;
        v.inputs = vec![0.5];
        send_start(ctl, 100, v);
        ctl.send(2100, ramp(1, GainTarget::Master, 0.2, down));
    });
    let mut input = vec![0.0; 40_000];
    for (i, x) in sound.iter().enumerate() {
        let f = (i as u64 + 1 + 500).saturating_sub(3000);
        input[100 + i] = x * ramp_value(1.0, 0.0, f, 500, Curve::Linear);
    }
    let ended = fx.iter().find_map(tail_ended(1)).unwrap();
    let mut want = vec![0.0; 100];
    want.extend(through(&[echo()], input[100..].to_vec()));
    for (i, x) in want.iter_mut().enumerate() {
        let k = (i as u64).saturating_sub(2100);
        *x *= 0.5 * ramp_value(0.8, 0.2, k, 4000, Curve::Linear);
        if i as u64 >= ended {
            assert!(x.abs() < 1e-4, "cut at frame {i} while it sounds: {x}");
            *x = 0.0;
        }
    }
    close_to(&out, &want);
    assert_eq!(ev, [finished(1, 3100, FinishReason::OutPoint)]);
    // Halved every 1000 frames, to under -90 dB, and quiet for a while after that.
    assert!((15_000..25_000).contains(&ended), "{ended}");
    assert_eq!(fx.len(), 1);
}

/// Two voices of the same sound, one falling as the other rises, are the sound itself; an echo falls
/// with its voice; and a voice told to stay at 1.0 is bit for bit one told nothing.
#[test]
fn a_playlists_rise_and_fall_add_up_and_take_the_echoes_with_them() {
    let sound: Vec<f32> = (0..9000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let fade = |frames| Fade::new(frames, Curve::SCurve);
    let (rise, fall) = (GainTarget::PlaylistRise, GainTarget::PlaylistFall);
    let (out, ..) = scene(9000, |ctl| {
        start(ctl, 0, 1, source(&sound), 1);
        start(ctl, 2000, 2, source(&sound[2000..]), 1);
        ctl.send(2000, ramp(2, rise, 0.0, Fade::NONE));
        ctl.send(2000, ramp(2, rise, 1.0, fade(3000)));
        ctl.send(2000, ramp(1, fall, 0.0, fade(3000)));
    });
    close_to(&out, &sound);

    let wet = |down: bool| {
        scene(12_000, |ctl| {
            let mut v = wet_voice(ctl, 1, &sound[..3000], &[echo()]);
            v.play_frames = Some(3000);
            send_start(ctl, 0, v);
            if down {
                ctl.send(1000, ramp(1, fall, 0.0, fade(5000)));
            }
        })
        .0
    };
    let (still, falling) = (wet(false), wet(true));
    assert!(still[6000..7000].iter().any(|x| x.abs() > 0.01));
    let want: Vec<f32> = (still.iter().enumerate())
        .map(|(i, x)| {
            let k = (i as u64).saturating_sub(1000);
            x * ramp_value(1.0, 0.0, k, 5000, Curve::SCurve)
        })
        .collect();
    close_to(&falling, &want);

    let plain = |told: bool| {
        scene(6000, |ctl| {
            let mut v = voice(ctl, 1, source(&sound), 1);
            v.gain = 0.7;
            send_start(ctl, 10, v);
            ctl.send(500, ramp(1, GainTarget::Master, 0.3, fade(999)));
            if told {
                ctl.send(10, ramp(1, rise, 1.0, Fade::NONE));
                ctl.send(10, ramp(1, fall, 1.0, Fade::NONE));
            }
        })
        .0
    };
    assert!(plain(true) == plain(false));
}

/// While it only rings a voice can be asked for, has meters and holds its budget; then all of it is
/// gone.
#[test]
fn a_ringing_voice_is_told_apart_and_metered_until_its_tail_ends() {
    let (mut ctl, mut r) = setup(config(1));
    let v = wet_voice(&mut ctl, 7, &[0.5; 1000], &[echo()]);
    send_start(&mut ctl, 0, v);
    r.render(900, &[]);
    assert!(!ctl.is_ringing(VoiceId(7)));
    r.render(1000, &[]);
    assert_eq!(
        events(&mut ctl),
        [finished(7, 1000, FinishReason::EndOfStream)]
    );
    assert_eq!(ctl.ringing_voices().collect::<Vec<_>>(), [VoiceId(7)]);
    assert_eq!(ctl.collect_returns(), 1, "its source is let go at once");
    let mut last = 1.0;
    for _ in 0..4 {
        ctl.voice_meters();
        r.render(1000, &[]);
        let [(VoiceId(7), peaks)] = &ctl.voice_meters()[..] else {
            panic!("the meters of voice 7 only")
        };
        assert!(peaks[0] > 0.0 && peaks[0] < last * 0.6, "{peaks:?}");
        last = peaks[0];
    }
    r.render(30_000, &[]);
    assert!(!ctl.is_ringing(VoiceId(7)));
    assert_eq!(ctl.collect_returns(), 1, "its effects");
    assert_eq!(ctl.voice_meters().len(), 1, "its last peaks");
    assert_eq!(ctl.voice_meters().len(), 0);
}

/// Flows 4 and 6: a release rings, a stop does not, and a stop ends what rings; none of them
/// clicks. A voice started over a tail has effects of its own.
#[test]
fn a_release_rings_and_a_stop_silences_the_tail_too() {
    let (out, ev, fx) = scene(9000, |ctl| {
        let mut v = wet_voice(ctl, 1, &[0.5; 8000], &[echo()]);
        v.fade_in = Fade::new(D, Curve::Linear);
        send_start(ctl, 0, v);
        // 0: the de-zipper.
        ctl.send_effects(1500, release(1, 0));
        ctl.send(4000, stop(1, Fade::new(1000, Curve::Linear)));
    });
    assert_eq!(ev, [finished(1, 1500 + D, FinishReason::Stopped)]);
    assert_eq!(
        fx,
        [EffectEvent::TailEnded {
            voice: VoiceId(1),
            at: 5000
        }]
    );
    let step = 0.5 / D as f32;
    assert!(max_step(&out) < step * 2.0, "{}", max_step(&out));
    assert!((out[1400] - 1.0).abs() < 0.01);
    assert!(out[1800] > 0.3, "the echo of the last sound: {}", out[1800]);
    assert!(out[4999] != 0.0 && out[5000..].iter().all(|x| *x == 0.0));

    // The hard stop of a playing voice: nothing after it.
    let hard = |ctl: &mut MixerController| {
        let v = wet_voice(ctl, 1, &[0.5; 8000], &[echo()]);
        send_start(ctl, 0, v);
        ctl.send(1500, stop(1, Fade::new(1000, Curve::Linear)));
    };
    let (out, ev, fx) = scene(4000, hard);
    assert_eq!(ev, [finished(1, 2500, FinishReason::Stopped)]);
    assert!(fx.is_empty());
    assert!(out[2499] != 0.0 && out[2500..].iter().all(|x| *x == 0.0));

    // Both together are the sum of each alone.
    let first = |ctl: &mut MixerController| {
        let v = wet_voice(ctl, 1, &[0.25; 1000], &[echo()]);
        send_start(ctl, 0, v);
    };
    let second = |ctl: &mut MixerController| {
        let v = wet_voice(ctl, 2, &[0.25; 1000], &[echo()]);
        send_start(ctl, 1700, v);
    };
    let (a, b) = (scene(5000, first).0, scene(5000, second).0);
    let sum: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a + b).collect();
    let both = scene(5000, |ctl| {
        first(ctl);
        second(ctl);
    });
    close_to(&both.0, &sum);
}

/// The chain hears a loop as one sound going on, and rings after a devamp has stopped it.
#[test]
fn loops_and_devamps_do_not_disturb_the_effects() {
    let lap: Vec<f32> = (0..700).map(|i| (i as f32 * 0.03).sin() * 0.4).collect();
    let laps: Vec<f32> = lap.iter().copied().cycle().take(7000).collect();
    let (out, ev, _) = scene(8000, |ctl| {
        let mut v = wet_voice(ctl, 1, &laps, &[echo()]);
        v.slices = vec![Slice {
            index: 0,
            start: 0,
            frames: 700,
            plays: Plays::Infinite,
        }];
        send_start(ctl, 0, v);
        let voice = VoiceId(1);
        ctl.send(2500, CommandKind::Devamp { voice, stop: true });
    });
    let mut input = laps[..2800].to_vec();
    input.resize(8000, 0.0);
    close_to(&out, &through(&[echo()], input));
    assert_eq!(
        ev.last(),
        Some(&finished(1, 2800, FinishReason::OutPoint)),
        "{ev:?}"
    );
}

/// Flows 2 and 3: values, bypass, a new order and taking all effects out change a playing voice
/// without a step, and commands reach the chain sent last.
#[test]
fn effects_change_under_a_playing_voice_without_a_click() {
    let sound: Vec<f32> = (0..60_000)
        .map(|i| (i as f32 * 0.02).sin() * 0.25)
        .collect();
    let loud = effect(
        EffectKind::Compressor,
        &[("threshold", 0.0), ("knee", 0.0), ("makeup", 6.0)],
    );
    let makeup = EffectKind::Compressor.param("makeup").unwrap() as u8;
    let voice = VoiceId(1);
    let set = |effect, value| EffectCommand::Set {
        voice,
        values: [EffectParam {
            effect,
            param: makeup,
            value,
        }]
        .into(),
    };
    let level = |out: &[f32], from: usize| {
        let peak = out[from..from + 400]
            .iter()
            .fold(0.0f32, |m, x| m.max(x.abs()));
        20.0 * (peak / 0.25).log10()
    };
    let (out, _, fx) = scene(45_000, |ctl| {
        start(ctl, 0, 1, source(&sound), 1);
        let flat = EffectSpec::new(EffectKind::Eq);
        let a = admit(ctl, 1, &[flat, loud]).unwrap();
        ctl.send_effects(5000, replace(1, Some(a)));
        ctl.send_effects(10_000, set(1, 12.0));
        let on = false;
        ctl.send_effects(
            15_000,
            EffectCommand::SetOn {
                voice,
                effect: 1,
                on,
            },
        );
        // The first is still coming in when two more follow: the last one stays, and hears what is
        // sent after it.
        let b = admit(ctl, 1, &[loud, flat]).unwrap();
        ctl.send_effects(20_000, replace(1, Some(b)));
        let c = admit(ctl, 1, &[flat]).unwrap();
        ctl.send_effects(20_010, replace(1, Some(c)));
        let d = admit(ctl, 1, &[loud]).unwrap();
        ctl.send_effects(20_020, replace(1, Some(d)));
        ctl.send_effects(20_030, set(0, 3.0));
        ctl.send_effects(30_000, replace(1, None));
    });
    for (at, db) in [
        (4000, 0.0),
        (6000, 6.0),
        (13_500, 12.0),
        (16_000, 0.0),
        (24_500, 3.0),
        (31_000, 0.0),
    ] {
        let heard = level(&out, at);
        assert!((heard - db).abs() < 0.1, "at {at}: {heard} dB, not {db}");
    }
    // 12 dB up the sine itself moves by 0.02 a frame, and a crossfade adds 0.75 / 240.
    assert!(max_step(&out) < 0.024, "{}", max_step(&out));
    assert!(fx.is_empty());
}

/// Every effect comes in on a sounding voice, by a new chain, a new order and out of bypass,
/// without a step then or in any echo of it: a line that began to record in the middle of a wave
/// would play that edge back.
#[test]
fn no_effect_that_comes_in_clicks_then_or_in_its_echoes() {
    let sound: Vec<f32> = (0..40_000)
        .map(|i| (i as f32 * 0.02).sin() * 0.25)
        .collect();
    let voice = VoiceId(1);
    let cut = effect(EffectKind::Eq, &[("high_pass.on", 1.0)]);
    let room = effect(
        EffectKind::Reverb,
        &[("pre_delay", 0.0), ("size", 0.0), ("mix", 50.0)],
    );
    for spec in [cut, EffectSpec::new(EffectKind::Compressor), echo(), room] {
        let flat = EffectSpec::new(EffectKind::Eq);
        let (out, ..) = scene(40_000, |ctl| {
            start(ctl, 0, 1, source(&sound), 1);
            // Each near a crest of the wave.
            let new = admit(ctl, 1, &[spec, flat]).unwrap();
            ctl.send_effects(5105, replace(1, Some(new)));
            let turned = admit(ctl, 1, &[flat, spec]).unwrap();
            ctl.send_effects(15_158, replace(1, Some(turned)));
            for (at, on) in [(24_000, false), (25_211, true)] {
                let effect = 1;
                ctl.send_effects(at, EffectCommand::SetOn { voice, effect, on });
            }
        });
        // The sine steps by 0.005, its echoes add up to three times that, and what crossfades is
        // at most 1 apart over 240 frames.
        let step = max_step(&out);
        assert!(step < 0.02, "{:?}: {step}", spec.kind);
    }
}

/// Values sent on the start's sample hold from the first frame.
#[test]
fn values_set_on_the_start_sample_hold_from_the_first_frame() {
    let makeup = EffectKind::Compressor.param("makeup").unwrap() as u8;
    let plain = effect(EffectKind::Compressor, &[("threshold", 0.0), ("knee", 0.0)]);
    let (out, ..) = scene(500, |ctl| {
        let v = wet_voice(ctl, 1, &[0.1; 1000], &[plain]);
        send_start(ctl, 0, v);
        let values = [EffectParam {
            effect: 0,
            param: makeup,
            value: 20.0,
        }];
        let voice = VoiceId(1);
        let values = values.into();
        ctl.send_effects(0, EffectCommand::Set { voice, values });
    });
    assert!(out.iter().all(|x| (x - 1.0).abs() < 1e-3), "{}", out[0]);
}

/// A voice whose effects are on their way plays on without a sound and comes in where it then is:
/// through them once they are there, dry when they are not in time. A pause stops that count.
#[test]
fn a_voice_waits_for_its_effects_in_silence_and_in_its_place() {
    let sound: Vec<f32> = (0..12_000).map(|i| 0.1 + i as f32 * 1e-5).collect();
    let voice = VoiceId(1);
    let half = effect(EffectKind::Eq, &[("output", -6.0)]);
    let low = 10f32.powf(-6.0 / 20.0);
    // Comes in on output frame `at`, playing frame `at - late` of its sound there at `gain`.
    let check = |out: &[f32], at: usize, late: usize, gain: f32, what: &str| {
        assert!(out[..=at].iter().all(|x| *x == 0.0), "{what}: early");
        let heard = &out[at + D as usize..8000];
        let want = sound[at + D as usize - late..].iter().map(|x| x * gain);
        for (i, (x, w)) in heard.iter().zip(want).enumerate() {
            assert!((x - w).abs() < 1e-5, "{what}: frame {i}: {x}, not {w}");
        }
        assert!(max_step(&out[..8000]) < 0.002, "{what}");
    };
    let start = |ctl: &mut MixerController, at| {
        let mut v = common::voice(ctl, 1, source(&sound), 1);
        v.effects_within = 1000;
        send_start(ctl, at, v);
    };
    let (out, ..) = scene(12_000, |ctl| {
        start(ctl, 0);
        let flat = EffectSpec::new(EffectKind::Eq);
        let fx = admit(ctl, 1, &[flat]).unwrap();
        ctl.send_effects(300, replace(1, Some(fx)));
        // The value it was not built with holds from its first frame.
        let values = [EffectParam {
            effect: 0,
            param: EffectKind::Eq.param("output").unwrap() as u8,
            value: -6.0,
        }];
        let values = values.into();
        ctl.send_effects(300, EffectCommand::Set { voice, values });
    });
    check(&out, 300, 0, low, "through them");
    let (out, ..) = scene(12_000, |ctl| start(ctl, 0));
    check(&out, 1000, 0, 1.0, "too late");
    let (out, ..) = scene(12_000, |ctl| {
        start(ctl, 0);
        ctl.send_effects(300, replace(1, None));
    });
    check(&out, 300, 0, 1.0, "none after all");
    let pause = |ctl: &mut MixerController| {
        ctl.send(200, CommandKind::PauseVoice { voice });
        let new_id = voice;
        ctl.send(3000, CommandKind::ResumeVoice { voice, new_id });
    };
    let (out, ..) = scene(12_000, |ctl| {
        start(ctl, 0);
        pause(ctl);
    });
    check(&out, 3800, 2800, 1.0, "paused");
    for at in [210, 2000] {
        let (out, ..) = scene(12_000, |ctl| {
            start(ctl, 0);
            pause(ctl);
            let fx = admit(ctl, 1, &[half]).unwrap();
            ctl.send_effects(at, replace(1, Some(fx)));
        });
        check(&out, 3000, 2800, low, "there in the pause");
    }
}

/// Where one chain follows another in the middle of a sound, on its voice or on one that takes over,
/// its compressor and limiter hold the sound down as the ones before did.
#[test]
fn a_chain_goes_on_from_the_reduction_of_the_one_it_follows() {
    let hard = [("threshold", -30.0), ("ratio", 8.0)];
    let limited = [("limiter_on", 1.0), ("ceiling", -20.0), ("ratio", 1.0)];
    // The limiter lets go a little within a crossfade: the sound goes into it in two halves.
    for (values, most) in [(&hard[..], 0.08), (&limited, 0.2)] {
        let spec = effect(EffectKind::Compressor, values);
        let flat = EffectSpec::new(EffectKind::Eq);
        let built = |ctl: &mut MixerController, specs: &[EffectSpec]| {
            VoiceEffects::new(ctl.sample_rate(), 1, specs).unwrap()
        };
        let (out, ..) = scene(40_000, |ctl| {
            let mut v = wet_voice(ctl, 1, &[0.5; 40_000], &[spec]);
            let first = v.effects.as_ref().unwrap().state();
            v.play_frames = Some(40_000);
            send_start(ctl, 0, v);
            // An effect is put before it: another chain.
            let mut fx = built(ctl, &[flat, spec]);
            let mut places = [None; 8];
            places[1] = Some(0);
            fx.follow(first, places);
            let fx = ctl.admit_effects(fx, 0).unwrap();
            let second = fx.state();
            ctl.send_effects(20_005, replace(1, Some(fx)));
            // Another voice takes over, with a value set as it starts.
            let mut fx = built(ctl, &[flat, spec]);
            places[0] = Some(0);
            places[1] = Some(1);
            fx.follow(second, places);
            let mut v = voice(ctl, 2, source(&[0.5; 20_000]), 1);
            v.effects = Some(ctl.admit_effects(fx, 0).unwrap());
            v.crossfade = Fade::new(D, Curve::Linear);
            send_start(ctl, 30_011, v);
            ctl.send_effects(30_011, release(1, D));
            let values = [EffectParam {
                effect: 0,
                param: 0,
                value: 0.0,
            }];
            let voice = VoiceId(2);
            let values = values.into();
            ctl.send_effects(30_011, EffectCommand::Set { voice, values });
        });
        let level = out[19_999];
        assert!(level < 0.11, "held down: {level}");
        let off = (out[20_000..38_000].iter()).fold(0.0f32, |m, x| m.max((x / level - 1.0).abs()));
        assert!(off < most, "{values:?}: {off}");
    }
}

/// A tail that would go on for minutes is faded out within the longest time one may take.
#[test]
fn no_tail_rings_for_more_than_a_minute() {
    const RATE: usize = 4000;
    let (mut ctl, mut r) = setup(MixerConfig {
        sample_rate: RATE as u32,
        ..config(1)
    });
    let endless = effect(
        EffectKind::Delay,
        &[
            ("time", 2000.0),
            ("feedback", 95.0),
            ("mix", 50.0),
            ("high_cut", 20_000.0),
        ],
    );
    // One smooth swell per echo, so that nothing but the end could step.
    let swell = |i: usize| 0.25 - 0.25 * (i as f32 * std::f32::consts::PI / RATE as f32).cos();
    let sound: Vec<f32> = (0..2 * RATE).map(swell).collect();
    let v = wet_voice(&mut ctl, 1, &sound, &[endless]);
    send_start(&mut ctl, 0, v);
    let out = r.render(64 * RATE, &[]);
    let ended = effect_events(&mut ctl)
        .iter()
        .find_map(tail_ended(1))
        .unwrap() as usize;
    assert!((61 * RATE..=62 * RATE + 64).contains(&ended), "{ended}");
    let late = out[58 * RATE..60 * RATE]
        .iter()
        .fold(0.0, |m: f32, x| m.max(*x));
    assert!(late > 0.05, "it still sounds: {late}");
    let end = &out[60 * RATE..];
    assert!(max_step(end) < 0.0005, "{}", max_step(end));
}

/// The voice limit takes tails first: new voices find room while anything only rings, and tails
/// fade before the last slots are needed.
#[test]
fn tails_make_way_for_new_voices() {
    let (mut ctl, mut r) = setup(MixerConfig {
        max_voices: 8,
        ..config(1)
    });
    for id in 0..8 {
        let v = wet_voice(&mut ctl, id, &[0.1; 1000], &[echo()]);
        send_start(&mut ctl, id, v);
    }
    r.render(1500, &[]);
    assert_eq!(ctl.ringing_voices().count(), 8);
    // The first finds no slot free and cuts a tail; it also makes two more fade out, for the next.
    let data = vec![0.0; 40_000];
    start(&mut ctl, 1500, 10, source(&data), 1);
    r.render(500, &[]);
    let mut gone = effect_events(&mut ctl);
    gone.sort_by_key(|e| match e {
        EffectEvent::TailEnded { voice, at } | EffectEvent::Faulted { voice, at } => (*at, voice.0),
        EffectEvent::OutputFaulted { at, .. } => (*at, 0),
    });
    let ended = |voice, at| EffectEvent::TailEnded {
        voice: VoiceId(voice),
        at,
    };
    assert_eq!(
        gone,
        [ended(0, 1500), ended(1, 1500 + D), ended(2, 1500 + D)],
        "the oldest first"
    );
    for id in 11..18 {
        start(&mut ctl, 2000, id, source(&data), 1);
    }
    start(&mut ctl, 2000, 18, source(&data), 1);
    r.render(500, &[]);
    assert_eq!(ctl.ringing_voices().count(), 0);
    let rejected: Vec<_> = events(&mut ctl)
        .into_iter()
        .filter(|e| matches!(e, Event::VoiceRejected { .. }))
        .collect();
    assert_eq!(
        rejected,
        [Event::VoiceRejected {
            voice: VoiceId(18),
            at: 2000,
            reason: RejectReason::PoolFull
        }],
        "only once all eight play"
    );
}

/// The cost gate: effects past the budget are refused on the control thread, those of voices that
/// only ring make way, and what is freed can be used again.
#[test]
fn effects_past_the_budget_are_refused_and_tails_make_way() {
    let (mut ctl, mut r) = setup(config(1));
    let hall = [EffectSpec::new(EffectKind::Reverb); 8];
    let cost = admit(&mut ctl, 1, &hall).unwrap().cost();
    let fit = EFFECTS_BUDGET / cost;
    let mut all = Vec::new();
    for id in 0..fit {
        let mut v = voice(&ctl, id, source(&[0.5; 1000]), 1);
        v.effects = Some(admit(&mut ctl, 1, &hall).unwrap());
        all.push(v);
    }
    let free = EFFECTS_BUDGET - fit * cost;
    let refused = EffectsRefused::Budget { cost, free };
    assert_eq!(admit(&mut ctl, 1, &hall).unwrap_err(), refused);
    // In place of one of them it fits, and a refusal or a chain never played holds nothing.
    let other = VoiceEffects::new(48_000, 1, &hall).unwrap();
    drop(ctl.admit_effects(other, cost).unwrap());
    let other = VoiceEffects::new(44_100, 1, &hall).unwrap();
    assert_eq!(
        ctl.admit_effects(other, 0).unwrap_err(),
        EffectsRefused::SampleRate
    );
    for v in all {
        let at = v.voice.0;
        send_start(&mut ctl, at, v);
    }
    r.render(900, &[512]);
    assert_eq!(admit(&mut ctl, 1, &hall).unwrap_err(), refused);
    // All of them only ring now.
    r.render(1100, &[512]);
    assert_eq!(ctl.ringing_voices().count() as u64, fit);
    let mut v = voice(&ctl, 100, source(&vec![0.0; 9000]), 1);
    v.effects = Some(admit(&mut ctl, 1, &hall).unwrap());
    send_start(&mut ctl, 2000, v);
    r.render(D as usize + 1, &[]);
    let gone = effect_events(&mut ctl);
    assert_eq!(gone.iter().find_map(tail_ended(0)), Some(2000 + D));
    assert_eq!(gone.len(), 1, "one was enough: {gone:?}");
    // With every voice and tail gone there is as much room as at first, no more.
    ctl.send(ctl.samples_rendered(), stop(100, Fade::NONE));
    for id in 0..fit {
        ctl.send(ctl.samples_rendered(), stop(id, Fade::NONE));
    }
    r.render(D as usize, &[]);
    ctl.collect_returns();
    assert_eq!(ctl.effects_cost(), 0);
    let all: Vec<_> = (0..fit)
        .map(|_| admit(&mut ctl, 1, &hall).unwrap())
        .collect();
    let left = EFFECTS_BUDGET - ctl.effects_cost();
    assert!(left < cost, "{left}");
    assert!(admit(&mut ctl, 1, &hall).is_err());
    drop(all);

    // Short blocks have less of it, as soon as the device asks for them and as long as it does; the
    // short rest of a longer one is no short block.
    for (blocks, thirds) in [
        (&[1024, 6][..], 3),
        (&[64], 3),
        (&[32], 2),
        (&[16], 1),
        (&[256], 3),
    ] {
        r.render(1030, blocks);
        let budget = EFFECTS_BUDGET * thirds / 3;
        assert_eq!(ctl.effects_budget(), budget, "{blocks:?}");
        let all: Vec<_> = std::iter::from_fn(|| admit(&mut ctl, 1, &hall).ok()).collect();
        assert_eq!(all.len() as u64, budget / cost, "{blocks:?}");
        drop(all);
    }
}

/// A device opened again with shorter blocks: the effects that only ring are held to what those
/// blocks have room for when the control thread asks, the oldest fading out over the de-zipper, and
/// do not wait for the next start, which would have to make do with a block too full for it.
#[test]
fn tails_past_the_budget_of_shorter_blocks_fade_out() {
    let (mut ctl, mut r) = setup(config(1));
    let hall = [EffectSpec::new(EffectKind::Reverb); 8];
    let cost = admit(&mut ctl, 1, &hall).unwrap().cost();
    let fit = EFFECTS_BUDGET / cost;
    for id in 0..fit {
        let v = wet_voice(&mut ctl, id, &vec![0.5; 1000 + id as usize], &hall);
        send_start(&mut ctl, 0, v);
    }
    r.render(2048, &[512]);
    assert_eq!(ctl.ringing_voices().count() as u64, fit);
    ctl.expect_blocks(16);
    ctl.fit_tails(false);
    let mut out = vec![0.0; D as usize + 16];
    no_alloc(|| r.render_into(&mut out, &[16]));
    let gone = effect_events(&mut ctl);
    ctl.collect_returns();
    assert!(ctl.effects_cost() <= ctl.effects_budget());
    let left = ctl.effects_budget() / cost;
    assert_eq!(
        ctl.ringing_voices().count() as u64,
        left,
        "no more than need be"
    );
    for id in 0..fit - left {
        let ended = gone.iter().find_map(tail_ended(id));
        assert_eq!(ended, Some(2048 + D), "the oldest, {id}: {gone:?}");
    }
    // Longer blocks again: those left ring on.
    ctl.expect_blocks(512);
    r.render(1024, &[512]);
    assert_eq!(ctl.ringing_voices().count() as u64, left);
}

/// Effects made for other channels or another mixer never reach the sound.
#[test]
fn effects_made_for_another_voice_are_taken_out_and_reported() {
    let (mut ctl, mut r) = setup(config(1));
    let (mut elsewhere, _r) = setup(config(1));
    let wide = admit(&mut ctl, 2, &[echo()]).unwrap();
    let foreign = admit(&mut elsewhere, 1, &[echo()]).unwrap();
    for (id, fx) in [(1, wide), (2, foreign)] {
        let mut v = voice(&ctl, id, source(&[0.25; 1000]), 1);
        v.effects = Some(fx);
        send_start(&mut ctl, 0, v);
    }
    let out = r.render(2000, &[]);
    assert!(out[..1000].iter().all(|x| *x == 0.5));
    assert!(out[1000..].iter().all(|x| *x == 0.0));
    let faulted = |v| EffectEvent::Faulted {
        voice: VoiceId(v),
        at: 0,
    };
    assert_eq!(effect_events(&mut ctl), [faulted(1), faulted(2)]);
    assert_eq!(ctl.faulted_effects(), 2);
}

/// Random shows of voices whose effects come, change, ring and go while they are paused, stopped
/// and pushed out of a small pool: the same in any blocks (but for the last bit, where a
/// voice goes back to its path without effects), each voice is finished once, no tail stays and
/// all of the budget comes back.
#[test]
fn random_shows_with_effects_are_the_same_in_any_blocks() {
    let show = |seed: u64, blocks: &[usize]| {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut rnd = move |m: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % m
        };
        let (mut ctl, mut r) = setup(MixerConfig {
            max_voices: 10,
            ..config(2)
        });
        let hall = effect(EffectKind::Reverb, &[("decay", 0.3)]);
        let cut = effect(EffectKind::Eq, &[("high_pass.on", 1.0)]);
        let chains = [vec![], vec![cut], vec![echo()], vec![hall, echo()]];
        for id in 0..14 {
            let channels = 1 + rnd(2) as u16;
            let len = 2000 + rnd(9000);
            let noise: Vec<f32> = (0..len * u64::from(channels))
                .map(|_| rnd(2001) as f32 / 1000.0 - 1.0)
                .collect();
            let mut v = voice(&ctl, id, source(&noise), channels);
            v.fade_in = Fade::new(rnd(900), Curve::Linear);
            v.play_frames = Some(len - rnd(500));
            v.fade_out = Fade::new(rnd(900), Curve::Linear);
            let chain = &chains[rnd(4) as usize];
            v.effects = Some(admit(&mut ctl, channels, chain).unwrap());
            send_start(&mut ctl, rnd(12_000), v);
        }
        for _ in 0..200 {
            let (at, voice) = (rnd(16_000), VoiceId(rnd(14)));
            let fade = Fade::new(rnd(2) * rnd(1500), Curve::Linear);
            let (effect, on) = (rnd(2) as u8, rnd(2) == 0);
            match rnd(11) {
                0 => ctl.send(at, CommandKind::StopVoice { voice, fade }),
                1 | 2 => ctl.send(at, CommandKind::PauseVoice { voice }),
                3..=5 => {
                    let new_id = voice;
                    ctl.send(at, CommandKind::ResumeVoice { voice, new_id });
                }
                6 => ctl.send_effects(at, EffectCommand::Release { voice, fade }),
                7 | 8 => {
                    // Half of them do not fit the voice: it goes dry.
                    let chain = &chains[rnd(4) as usize];
                    let effects = admit(&mut ctl, 1 + rnd(2) as u16, chain).ok();
                    ctl.send_effects(at, EffectCommand::Replace { voice, effects });
                }
                9 => ctl.send_effects(at, EffectCommand::SetOn { voice, effect, on }),
                _ => ctl.send(at, ramp(voice.0, GainTarget::Master, 0.5, fade)),
            }
        }
        for id in 0..14 {
            ctl.send(24_000, stop(id, Fade::new(100, Curve::Linear)));
        }
        let out: Vec<f32> = [23_900, 1000]
            .into_iter()
            .flat_map(|frames| {
                ctl.pump();
                r.render(frames, blocks)
            })
            .collect();
        let ev = events(&mut ctl);
        let ends =
            |e: &&Event| matches!(e, Event::VoiceFinished { .. } | Event::VoiceRejected { .. });
        assert_eq!(ev.iter().filter(ends).count(), 14, "seed {seed}");
        assert_eq!(ctl.ringing_voices().count(), 0, "seed {seed}");
        ctl.collect_returns();
        assert_eq!((ctl.effects_cost(), ctl.faults()), (0, 0), "seed {seed}");
        let mut told: Vec<String> = ev.iter().map(|e| format!("{e:?}")).collect();
        told.extend(effect_events(&mut ctl).iter().map(|e| format!("{e:?}")));
        told.sort();
        (out, told)
    };
    for seed in 1..=24 {
        let (whole, parts) = (show(seed, &[256]), show(seed, &[64, 1, 200, 37, 5]));
        close_to(&whole.0, &parts.0);
        assert_eq!(whole.1, parts.1, "seed {seed}");
    }
}

/// What guests have is their own: with their part of the pool full and their commands piled up, a
/// voice of the others starts in the slot it has without them and its commands apply on their
/// samples, a guest past the part is refused, and one on the silent patch is heard nowhere, however
/// it is routed.
#[test]
fn guests_take_nothing_of_the_others() {
    let render = |guests: bool| {
        let (mut ctl, mut r) = setup(MixerConfig {
            max_voices: 2,
            patches: 1,
            ..config(2)
        });
        let silent = u16::try_from(ctl.silent_patch()).unwrap();
        let start = |id: u64, guest: bool, patch: u16| {
            let tone: Vec<f32> = (0..4096).map(|k| (k as f32 * 0.37).sin() * 0.3).collect();
            let rx = source(&tone);
            let mut v = VoiceStart::new(VoiceId(id), rx, 1, 2);
            v.set_crosspoint(0, 0, 1.0);
            (v.guest, v.patch) = (guest, patch);
            (0, CommandKind::StartVoice(Box::new(v)))
        };
        if guests {
            let starts = 0..=openlab_audio::GUEST_VOICES as u64;
            ctl.send_guest_batch(starts.map(|k| start(100 + k, true, silent)).collect());
            ctl.send(0, CommandKind::SnapPatch { patch: silent });
            let gain = CommandKind::SetPatchRouting {
                patch: silent,
                cue_output: 0,
                device_output: 0,
                gain: 1.0,
            };
            ctl.send(0, gain);
            let ramp = |_| {
                let (voice, target) = (VoiceId(100), GainTarget::Master);
                let (gain, fade) = (1.0, Fade::NONE);
                let ramp = CommandKind::Ramp {
                    voice,
                    target,
                    gain,
                    fade,
                };
                (0, ramp)
            };
            ctl.send_guest_batch((0..20_000).map(ramp).collect());
        }
        ctl.send_batch(vec![start(1, false, 0), start(2, false, 0)])
            .unwrap();
        ctl.send_batch(vec![start(3, false, 0)]).unwrap();
        let mut out = Vec::new();
        for _ in 0..16 {
            out.extend(r.render(64, &[64]));
            ctl.pump();
        }
        let mut refused = Vec::new();
        while let Some(e) = ctl.poll_event() {
            if let Event::VoiceRejected { voice, reason, .. } = e {
                assert_eq!(reason, RejectReason::PoolFull);
                refused.push(voice.0);
            }
        }
        (out, refused)
    };
    let (alone, refused) = render(false);
    assert_eq!(refused, vec![3]);
    let (beside, mut refused) = render(true);
    refused.sort_unstable();
    assert_eq!(refused, vec![3, 100 + openlab_audio::GUEST_VOICES as u64]);
    assert!(alone.iter().any(|x| *x != 0.0));
    assert!(alone == beside, "the others were changed");
}

/// The guests' effects have what the others leave free, up to a budget of their own: full, it refuses
/// a guest and nobody else, and the others have theirs whatever guests hold. Tails make way only on
/// their own side.
#[test]
fn the_effects_of_guests_take_nothing_of_the_others_budget() {
    let hall = [EffectSpec::new(EffectKind::Reverb); 8];
    let chain = || VoiceEffects::new(48_000, 1, &hall).unwrap();
    let cost = chain().cost();
    let (fit, theirs) = (EFFECTS_BUDGET / cost, GUEST_EFFECTS_BUDGET / cost);
    let (mut ctl, mut r) = setup(config(1));
    let guests: Vec<_> = (0..theirs)
        .map(|_| ctl.admit_guest_effects(chain(), 0).unwrap())
        .collect();
    assert_eq!(ctl.guest_effects_cost(), theirs * cost);
    assert_eq!(ctl.effects_cost(), 0);
    let free = GUEST_EFFECTS_BUDGET - theirs * cost;
    let refused = EffectsRefused::Budget { cost, free };
    assert_eq!(ctl.admit_guest_effects(chain(), 0).unwrap_err(), refused);
    let show: Vec<_> = (0..fit)
        .map(|_| ctl.admit_effects(chain(), 0).unwrap())
        .collect();
    assert!(ctl.admit_effects(chain(), 0).is_err());
    assert_eq!(ctl.guest_effects_budget(), EFFECTS_BUDGET - fit * cost);

    // All ring, then one voice more starts on each side.
    let silent = u16::try_from(ctl.silent_patch()).unwrap();
    let mut starts = Vec::new();
    for (id, fx) in (0..).zip(show) {
        let mut v = voice(&ctl, id, source(&[0.5; 1000]), 1);
        v.effects = Some(fx);
        send_start(&mut ctl, id, v);
    }
    for (id, fx) in (100..).zip(guests) {
        let mut v = voice(&ctl, id, source(&[0.5; 1000]), 1);
        (v.effects, v.guest, v.patch) = (Some(fx), true, silent);
        starts.push((id, CommandKind::StartVoice(Box::new(v))));
    }
    ctl.send_guest_batch(starts);
    r.render(3000, &[512]);
    assert_eq!(ctl.ringing_voices().count() as u64, fit + theirs);
    let mut v = voice(&ctl, 200, source(&vec![0.0; 90_000]), 1);
    v.effects = Some(ctl.admit_guest_effects(chain(), 0).unwrap());
    (v.guest, v.patch) = (true, silent);
    ctl.send_guest_batch(vec![(4000, CommandKind::StartVoice(Box::new(v)))]);
    r.render(3000, &[512]);
    let gone = effect_events(&mut ctl);
    assert_eq!(gone.len(), 1, "one guest made way: {gone:?}");
    assert!(
        gone.iter().any(|e| tail_ended(100)(e).is_some()),
        "{gone:?}"
    );
    let mut v = voice(&ctl, 201, source(&vec![0.0; 90_000]), 1);
    v.effects = Some(ctl.admit_effects(chain(), 0).unwrap());
    send_start(&mut ctl, 7000, v);
    r.render(3000, &[512]);
    let gone = effect_events(&mut ctl);
    assert_eq!(gone.len(), 1, "one of the others made way: {gone:?}");
    assert!(gone.iter().any(|e| tail_ended(0)(e).is_some()), "{gone:?}");
    // A guest's effects are told what to do in the guests' own room for commands.
    let (voice, effects) = (VoiceId(200), None);
    ctl.send_guest_effects(vec![(0, EffectCommand::Replace { voice, effects })]);
    r.render(3000, &[512]);
    ctl.collect_returns();
    assert_eq!(ctl.guest_effects_cost(), (theirs - 1) * cost);
}

// Effects on outputs (AUD-16).

fn cue_out(output: u16, pair: bool) -> OutputPlace {
    OutputPlace {
        patch: 0,
        side: OutputSide::Cue(output),
        pair,
    }
}

fn device_out(output: u16, pair: bool) -> OutputPlace {
    OutputPlace {
        side: OutputSide::Device(output),
        ..cue_out(0, pair)
    }
}

/// Puts `specs` on `output` from `at` on.
fn dress(ctl: &mut MixerController, at: u64, output: OutputPlace, specs: &[EffectSpec]) {
    let effects = Some(admit(ctl, output.channels(), specs).unwrap());
    ctl.send_outputs(at, OutputCommand::Replace { output, effects });
}

fn hush(fade: u64) -> CommandKind {
    CommandKind::SilenceOutputs {
        patch: Some(0),
        show: Some(0),
        fade: Fade::new(fade, Curve::Linear),
    }
}

/// Two voices of `frames` frames, the second 300 later, on output 0 of a mixer of two.
fn two_on_one(ctl: &mut MixerController, frames: usize) {
    for (id, at) in [(1, 0), (2, 300)] {
        let v = voice(ctl, id, source(&vec![0.25; frames]), 1);
        send_start(ctl, at, v);
    }
}

/// Checklist 13: what plays through an output goes through one chain, which rings on after the
/// last of it and then costs nothing; how the frames are cut into blocks changes no sample.
#[test]
fn two_voices_share_the_effects_of_their_output_and_leave_them_ringing() {
    let mut first: Option<Vec<f32>> = None;
    for &blocks in PATTERNS {
        let (mut ctl, mut r) = setup(config(2));
        dress(&mut ctl, 0, cue_out(0, false), &[echo()]);
        two_on_one(&mut ctl, 500);
        let out = r.render(900, blocks);
        assert_eq!(ctl.sounding_patches(), 1, "{blocks:?}");
        let mut out = [out, r.render(40_100, blocks)].concat();
        assert_eq!(ctl.sounding_patches(), 0, "it went quiet: {blocks:?}");
        assert_eq!(events(&mut ctl).len(), 2, "the voices end as ever");
        // Asleep, it wakes on the first sample that sounds, as good as new.
        let v = voice(&ctl, 3, source(&[0.25; 500]), 1);
        send_start(&mut ctl, 41_111, v);
        out.extend(r.render(3000, blocks));
        let l = channel(&out, 2, 0);
        for (at, want) in [(100, 0.25), (400, 0.5), (600, 0.25), (900, 0.0)] {
            assert!((l[at] - want).abs() < 1e-3, "dry at {at}: {}", l[at]);
        }
        for (at, want) in [(1400, 0.5), (1600, 0.25), (2400, 0.25), (1950, 0.0)] {
            assert!((l[at] - want).abs() < 0.02, "echo at {at}: {}", l[at]);
        }
        assert_eq!(l[41_110], 0.0);
        assert!((l[41_111 + 1400] - 0.25).abs() < 0.02);
        assert!(channel(&out, 2, 1).iter().all(|x| *x == 0.0));
        match &first {
            None => first = Some(out),
            Some(first) => assert!(first == &out, "{blocks:?}"),
        }
    }
}

/// Checklist 13: the output's mute is after its effects, on a cue output as on a device output.
#[test]
fn muting_an_output_silences_what_rings_in_it() {
    for output in [cue_out(0, false), device_out(0, false)] {
        let (mut ctl, mut r) = setup(config(2));
        let row = match output.side {
            OutputSide::Cue(_) => 0,
            // The gains of split outputs come after the matrix's rows.
            OutputSide::Device(_) => 2,
        };
        let split = CommandKind::SplitOutput {
            patch: 0,
            device_output: 0,
            gain: 1.0,
        };
        if row == 2 {
            ctl.send(0, split);
        }
        dress(&mut ctl, 0, output, &[echo()]);
        two_on_one(&mut ctl, 500);
        ctl.send(1500, patch(0, row, 0, 0.0));
        let l = channel(&r.render(4000, &[128]), 2, 0);
        assert!((l[1400] - 0.5).abs() < 0.02, "{}", l[1400]);
        assert!(l[1500 + D as usize..].iter().all(|x| *x == 0.0));
        // Unmuted, the rest of the tail is heard: it was only not let out.
        ctl.send(4000, patch(0, row, 0, 1.0));
        let l = channel(&r.render(2000, &[128]), 2, 0);
        assert!(l.iter().any(|x| x.abs() > 0.02), "{output:?}");
    }
}

/// Checklist 14: a pair goes through one chain together, as the chain alone would do it.
#[test]
fn a_pair_of_outputs_is_processed_together() {
    let reverb = EffectSpec::new(EffectKind::Reverb);
    let noise: Vec<f32> = (0..3000)
        .map(|k| ((k * 7919) % 101) as f32 / 400.0)
        .collect();
    let mut alone = Chain::new(48_000, 2, &[reverb]).unwrap();
    let mut want = vec![0.0; 6000];
    want[..3000].copy_from_slice(&noise);
    alone.process(&mut want, 3000, 3000);
    for output in [cue_out(1, true), device_out(1, true)] {
        let (mut ctl, mut r) = setup(config(3));
        dress(&mut ctl, 0, output, &[reverb]);
        // Only its first output is played to.
        let mut v = VoiceStart::new(VoiceId(1), source(&noise), 1, 2);
        v.set_crosspoint(0, 1, 1.0);
        send_start(&mut ctl, 0, v);
        let out = r.render(3000, &[256, 31]);
        assert!(channel(&out, 3, 0).iter().all(|x| *x == 0.0));
        // The noise begins with a 0: it wakes on the next frame.
        let (left, right) = (channel(&out, 3, 1), channel(&out, 3, 2));
        let mut late = Chain::new(48_000, 2, &[reverb]).unwrap();
        let mut want = vec![0.0; 5998];
        want[..2999].copy_from_slice(&noise[1..]);
        late.process(&mut want, 2999, 2999);
        assert_eq!(left[1..], want[..2999], "{output:?}");
        assert_eq!(right[1..], want[2999..], "{output:?}");
        assert!(right.iter().any(|x| x.abs() > 1e-3), "heard in the other");
    }
    // The last output has none to go with.
    let (mut ctl, mut r) = setup(config(3));
    dress(&mut ctl, 0, cue_out(2, true), &[reverb]);
    r.render(10, &[]);
    let output = cue_out(2, true);
    assert_eq!(
        effect_events(&mut ctl),
        [EffectEvent::OutputFaulted { output, at: 0 }]
    );
    ctl.collect_returns();
    assert_eq!(ctl.effects_cost(), 0);
}

/// A patch without effects gives the very samples it gave beside one with them, and after its own
/// slot had some.
#[test]
fn a_patch_without_effects_plays_as_if_there_were_none() {
    let noise: Vec<f32> = (0..8000)
        .map(|k| ((k * 7919) % 103) as f32 / 211.0)
        .collect();
    let render = |dressed: bool| {
        let (mut ctl, mut r) = setup(config(2));
        if dressed {
            dress(&mut ctl, 0, cue_out(0, true), &[echo()]);
            dress(&mut ctl, 0, device_out(1, false), &[echo()]);
            // Another patch, whose slot had effects before.
            let output = OutputPlace {
                patch: 1,
                ..device_out(0, false)
            };
            dress(&mut ctl, 0, output, &[echo()]);
            ctl.send(100, CommandKind::ClearOutputs { patch: 1 });
        }
        for (cue, device, gain) in [(0, 0, 0.3), (0, 1, -0.7), (1, 0, 0.9), (1, 1, 0.123)] {
            ctl.send(100, patch(1, cue, device, gain));
        }
        let mut v = voice(&ctl, 1, source(&noise), 2);
        v.patch = 1;
        send_start(&mut ctl, 200, v);
        r.render(4500, &[97, 256])
    };
    assert!(render(false) == render(true));
}

/// Splitting a device output off the matrix is not heard, in the middle of a ramp either.
#[test]
fn an_output_is_split_without_a_step() {
    for (level, gain) in [(1.0, 1.0), (0.5, 0.5), (0.25, 0.5), (0.0, 0.0)] {
        let (mut ctl, mut r) = setup(config(1));
        ctl.send(0, patch(0, 0, 0, level));
        start(&mut ctl, 400, 1, mono_dc(6000), 1);
        let split = CommandKind::SplitOutput {
            patch: 0,
            device_output: 0,
            gain,
        };
        ctl.send(1000, split);
        // As the control thread does: the matrix without the output's own level.
        let rest = if gain > 0.0 { level / gain } else { 1.0 };
        ctl.send(1000, patch(0, 0, 0, rest));
        ctl.send(1000, patch(0, 1, 0, gain));
        let out = r.render(2000, &[64]);
        assert!(
            out[400..].iter().all(|x| (x - level).abs() < 1e-6),
            "{level} {gain}"
        );
    }
}

/// Effects edited while a cue plays: put on, reordered, switched, taken off, one output made two.
/// No step is larger than the sound's own.
#[test]
fn live_edits_of_an_outputs_effects_neither_click_nor_leave_a_gap() {
    let sine: Vec<f32> = (0..40_000)
        .map(|k| (k as f32 * std::f32::consts::TAU * 100.0 / 48_000.0).sin() * 0.25)
        .collect();
    let eq = effect(EffectKind::Eq, &[("band_1.on", 1.0), ("band_1.gain", 6.0)]);
    let level = effect(EffectKind::Compressor, &[("threshold", 0.0)]);
    for side in [OutputSide::Cue(0), OutputSide::Device(0)] {
        let one = OutputPlace {
            side,
            ..cue_out(0, false)
        };
        let two = OutputPlace { pair: true, ..one };
        let (mut ctl, mut r) = setup(MixerConfig {
            lookahead_ms: 1000,
            ..config(2)
        });
        start(&mut ctl, 0, 1, source(&sine), 1);
        dress(&mut ctl, 5000, one, &[eq, level]);
        dress(&mut ctl, 9000, one, &[level, eq]);
        let off = OutputCommand::SetOn {
            output: one,
            effect: 1,
            on: false,
        };
        ctl.send_outputs(13_000, off);
        let values = vec![EffectParam {
            effect: 0,
            param: EffectKind::Compressor.param("makeup").unwrap() as u8,
            value: 6.0,
        }];
        let set = OutputCommand::Set {
            output: one,
            values: values.into(),
        };
        ctl.send_outputs(17_000, set);
        let out_of = |output| OutputCommand::Replace {
            output,
            effects: None,
        };
        ctl.send_outputs(25_000, out_of(one));
        dress(&mut ctl, 25_000, two, &[eq]);
        ctl.send_outputs(30_000, out_of(two));
        let l = channel(&r.render(36_000, &[256, 7]), 2, 0);
        // At most twice as loud as the sound, whose steps are 0.0033.
        assert!(max_step(&l) < 0.0085, "{side:?}: {}", max_step(&l));
        for (k, part) in l.chunks(480).enumerate().skip(1) {
            let peak = part.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.2, "{side:?}: a gap in part {k}: {peak}");
        }
        assert!(
            (17_000..24_000).any(|k| l[k].abs() > 0.4),
            "{side:?}: louder"
        );
        // Dry again.
        assert_eq!(l[32_000..], sine[32_000..36_000]);
        ctl.collect_returns();
        assert_eq!(ctl.effects_cost(), 0);
        assert_eq!(effect_events(&mut ctl), []);
    }
}

/// A panic fades what rings in an output, and nothing is left in it; a second one cuts it; a cue
/// started meanwhile is heard.
#[test]
fn effects_of_an_output_are_silenced_with_a_fade_or_at_once() {
    let mut endless = echo();
    let feedback = EffectKind::Delay.param("feedback").unwrap();
    assert!(endless.set(feedback, 95.0));
    let mut first: Option<Vec<f32>> = None;
    for blocks in [&[64][..], &[256, 7], &[1]] {
        let (mut ctl, mut r) = setup(config(1));
        dress(&mut ctl, 0, cue_out(0, false), &[endless]);
        start(&mut ctl, 0, 1, mono_dc(1000), 1);
        ctl.send(3000, hush(1000));
        let mut out = r.render(6000, blocks);
        assert!(out[2900] > 0.8 && out[3500] < 0.6 && out[3500] > 0.3);
        assert!(out[4000..].iter().all(|x| *x == 0.0));
        assert_eq!(ctl.sounding_patches(), 0);

        // The second within the fade.
        start(&mut ctl, 6000, 2, mono_dc(1000), 1);
        ctl.send(7500, hush(1000));
        ctl.send(7700, hush(0));
        out.extend(r.render(2000, blocks));
        assert!(out[7699] > 0.5);
        assert!(out[7700..].iter().all(|x| *x == 0.0));

        // GO in the fade: the old sound goes at once, the new one is whole.
        start(&mut ctl, 8000, 3, mono_dc(1000), 1);
        ctl.send(9500, hush(20_000));
        start(&mut ctl, 9600, 4, mono_dc(1000), 1);
        out.extend(r.render(4000, blocks));
        let l = &out[9600 + 2 * D as usize..10_600];
        assert!(l.iter().all(|x| (x - 1.0).abs() < 0.02), "{:?}", &l[..9]);
        assert!(out[10_600 + 300..].iter().any(|x| *x > 0.8), "its echo");
        match &first {
            None => first = Some(out),
            Some(first) => assert!(first == &out, "{blocks:?}"),
        }
    }
}

/// A cut leaves nothing ringing though the declick of a pause just before it still sounds: not in the
/// effects, whichever of the stop and the cut comes first, of a cue output or a device output, for a
/// voice with an echo of its own too. A cue started right after it is heard as if nothing had been.
#[test]
fn a_cut_leaves_no_echo_of_the_declicks_still_sounding() {
    let mut endless = echo();
    let feedback = EffectKind::Delay.param("feedback").unwrap();
    assert!(endless.set(feedback, 95.0));
    for output in [cue_out(0, false), cue_out(0, true), device_out(0, false)] {
        for (own, stop_first, apart, fade) in [
            (false, true, 0, 0),
            (false, false, 0, 0),
            (false, true, 64, 0),
            (true, true, 0, 0),
            (true, false, 64, 0),
            // A panic shorter than the declick.
            (false, true, 0, 20),
        ] {
            let what = format!("{output:?} {own} {stop_first} {apart} {fade}");
            let render = |before: bool, after: bool, blocks: &[usize]| {
                let (mut ctl, mut r) = setup(config(3));
                if matches!(output.side, OutputSide::Device(_)) {
                    let (patch, device_output, gain) = (0, 0, 1.0);
                    ctl.send(
                        0,
                        CommandKind::SplitOutput {
                            patch,
                            device_output,
                            gain,
                        },
                    );
                }
                dress(&mut ctl, 0, output, &[endless]);
                if before {
                    let mut v = voice(&ctl, 1, source(&[0.5; 9000]), 1);
                    v.effects = own.then(|| admit(&mut ctl, 1, &[echo()]).unwrap());
                    v.set_crosspoint(0, 2, 1.0);
                    send_start(&mut ctl, 0, v);
                    let voice = VoiceId(1);
                    ctl.send(3000, CommandKind::PauseVoice { voice });
                    let at = 3000 + apart;
                    let fade = Fade::new(fade, Curve::Linear);
                    if stop_first {
                        ctl.send(at, stop(1, fade));
                    }
                    ctl.send(at, hush(fade.frames));
                    if !stop_first {
                        ctl.send(at, stop(1, fade));
                    }
                }
                if after {
                    start(&mut ctl, 3000 + apart, 2, mono_dc(1000), 1);
                }
                let out = r.render(9000, blocks);
                assert_eq!(ctl.sounding_patches(), u64::from(after), "{what}");
                out
            };
            for blocks in [&[64][..], &[7, 256]] {
                let out = render(true, false, blocks);
                let cut = 3000 + (apart + fade) as usize;
                let l = channel(&out, 3, 0);
                assert!(l[2900] > 0.4);
                assert!(l[cut..].iter().all(|x| *x == 0.0), "{what}");
                // The output without effects still ends softly.
                let beside = channel(&out, 3, 2);
                assert!(own || max_step(&beside[2900..]) < 0.01, "{what}");
                if fade == 0 {
                    let (beside, alone) = (render(true, true, blocks), render(false, true, blocks));
                    let (beside, alone) = (channel(&beside, 3, 0), channel(&alone, 3, 0));
                    assert_eq!(alone[cut], 1.0, "its first sample");
                    assert!(beside[cut..] == alone[cut..], "{what}");
                }
            }
        }
    }
}

/// An emptied chain is closed to what was sent to start before the cut, however it is dated: started,
/// resumed or paused after it and stopped later still, a guest too, and at the end of a fade as at
/// once. Another show's voice, and one sent after the cut, play through it.
#[test]
fn a_cut_closes_an_outputs_effects_to_what_was_sent_before_it() {
    let mut endless = echo();
    let feedback = EffectKind::Delay.param("feedback").unwrap();
    assert!(endless.set(feedback, 95.0));
    const CUT: u64 = 3000;
    let render = |how: &str, fade: u64, output: OutputPlace, blocks: &[usize]| {
        let (mut ctl, mut r) = setup(config(2));
        if matches!(output.side, OutputSide::Device(_)) {
            let (patch, device_output, gain) = (0, 0, 1.0);
            let split = CommandKind::SplitOutput {
                patch,
                device_output,
                gain,
            };
            ctl.send(0, split);
        }
        dress(&mut ctl, 0, output, &[endless]);
        let closes = CUT + fade;
        let play = |ctl: &mut MixerController, at, show, guest| {
            let mut v = voice(ctl, 1, source(&[0.5; 9000]), 1);
            (v.show, v.guest) = (show, guest);
            let start = CommandKind::StartVoice(Box::new(v));
            if guest {
                ctl.send_guest_batch(vec![(at, start)]);
            } else {
                ctl.send(at, start);
            }
        };
        let (voice, new_id) = (VoiceId(1), VoiceId(2));
        let mut last = 1;
        match how {
            "start" => play(&mut ctl, closes + 50, 0, false),
            "guest" => play(&mut ctl, closes + 50, 0, true),
            "another show" => play(&mut ctl, closes + 50, 9, false),
            "pause" => {
                play(&mut ctl, 0, 0, false);
                ctl.send(closes + 50, CommandKind::PauseVoice { voice });
            }
            "resume" => {
                play(&mut ctl, 0, 0, false);
                ctl.send(CUT - 1000, CommandKind::PauseVoice { voice });
                ctl.send(closes + 50, CommandKind::ResumeVoice { voice, new_id });
                last = 2;
            }
            _ => {}
        }
        let silence = CommandKind::SilenceOutputs {
            patch: Some(0),
            show: Some(0),
            fade: Fade::new(fade, Curve::Linear),
        };
        ctl.send(CUT, silence);
        if how == "after" {
            play(&mut ctl, closes, 0, false);
        }
        ctl.send(closes + 100, stop(last, Fade::NONE));
        let out = channel(&r.render(8000, blocks), 2, 0);
        out[closes as usize..].to_vec()
    };
    for output in [cue_out(0, false), device_out(0, false)] {
        for fade in [0, 500] {
            for blocks in [&[64][..], &[7, 256]] {
                for how in ["start", "guest", "pause", "resume"] {
                    let out = render(how, fade, output, blocks);
                    assert!(out.iter().all(|x| *x == 0.0), "{how} {fade} {output:?}");
                }
                for how in ["after", "another show"] {
                    let out = render(how, fade, output, blocks);
                    let echo = out[150..].iter().fold(0.0f32, |m, x| m.max(*x));
                    assert!(echo > 0.2, "{how} {fade} {output:?}: {echo}");
                }
                assert_eq!(render("after", 0, output, blocks)[0], 0.5, "whole");
            }
        }
    }
    // What starts in the fade but was sent before it does not cut the fade short for the rest.
    let fading = |beside: bool| {
        let (mut ctl, mut r) = setup(config(1));
        dress(&mut ctl, 0, cue_out(0, false), &[endless]);
        start(&mut ctl, 0, 1, mono_dc(1000), 1);
        if beside {
            start(&mut ctl, CUT + 50, 2, source(&[0.0; 3000]), 1);
        }
        ctl.send(CUT, hush(1000));
        r.render(6000, &[64])
    };
    assert!(fading(false)[CUT as usize + 600] > 0.1);
    assert!(fading(true) == fading(false));
}

/// What a panic fades out leaves the effects of an output with their old sound when something new comes
/// in the fade, however it comes: silence is all that is left of it. On an output without effects its
/// fade goes on, or ends without a click where the same cue output feeds one that has some; what
/// comes is whole, its echo too.
#[test]
fn what_a_panic_fades_never_rings_in_effects_revived_early() {
    let mut endless = echo();
    let feedback = EffectKind::Delay.param("feedback").unwrap();
    assert!(endless.set(feedback, 95.0));
    const PANIC: u64 = 3000;
    const FADE: u64 = 2000;
    let (first, second) = (cue_out(0, false), device_out(0, false));
    // Voice 1 plays into the effects and beside them, voice 2 is the GO at `after` frames.
    let render =
        |how: &str, after: u64, output: OutputPlace, old: f32, new: f32, blocks: &[usize]| {
            let (mut ctl, mut r) = setup(config(3));
            if output == second {
                let (patch, device_output, gain) = (0, 0, 1.0);
                let split = CommandKind::SplitOutput {
                    patch,
                    device_output,
                    gain,
                };
                ctl.send(0, split);
                // The same cue output on a device output without effects.
                ctl.send(0, self::patch(0, 0, 1, 1.0));
            }
            dress(&mut ctl, 0, output, &[endless]);
            let go = PANIC + after;
            let play = |ctl: &mut MixerController, at, id, level: f32, show| {
                let mut v = voice(ctl, id, source(&[level; 9000]), 1);
                v.set_crosspoint(0, 2, 1.0);
                v.show = show;
                ctl.send(at, CommandKind::StartVoice(Box::new(v)));
            };
            // Silent as the panic comes, so that the effects may be at rest as they are revived.
            let onset = if how == "at rest" {
                go as usize + 20
            } else {
                0
            };
            let mut sound = vec![old; 9000];
            sound[..onset].fill(0.0);
            let mut v = voice(&ctl, 1, source(&sound), 1);
            v.set_crosspoint(0, 2, 1.0);
            send_start(&mut ctl, 0, v);
            if how == "another patch" {
                let mut v = voice(&ctl, 2, source(&[new; 9000]), 1);
                v.patch = 1;
                // Another show's: the panic is not for it.
                v.show = 9;
                send_start(&mut ctl, 0, v);
            }
            ctl.send(PANIC, stop(1, Fade::new(FADE, Curve::Linear)));
            ctl.send(PANIC, hush(FADE));
            match how {
                "nothing" => {}
                "another patch" => {
                    let (voice, patch) = (VoiceId(2), 0);
                    ctl.send(go, CommandKind::MoveVoice { voice, patch });
                }
                "another show" => play(&mut ctl, go, 2, new, 9),
                _ => play(&mut ctl, go, 2, new, 0),
            }
            match how {
                "two GOs" => play(&mut ctl, go + 100, 3, new, 0),
                // Its declick goes on into the effects as they close.
                "paused" => ctl.send(go, CommandKind::PauseVoice { voice: VoiceId(1) }),
                "resumed" => {
                    let (voice, new_id) = (VoiceId(1), VoiceId(4));
                    ctl.send(go - 50, CommandKind::PauseVoice { voice });
                    ctl.send(go + 100, CommandKind::ResumeVoice { voice, new_id });
                }
                "second panic" => ctl.send(go + 100, hush(FADE)),
                "hard stop" => ctl.send(go + 100, hush(0)),
                _ => {}
            }
            let out = r.render(9000, blocks);
            [0, 1, 2].map(|c| channel(&out, 3, c))
        };
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let hows = [
        "nothing",
        "GO",
        "two GOs",
        "paused",
        "resumed",
        "another show",
        "another patch",
        "second panic",
        "hard stop",
        "at rest",
    ];
    for output in [first, second] {
        for how in hows {
            for after in [100, 400, 1000] {
                let what = format!("{how} +{after} {output:?}");
                let [wet, beside, clean] = render(how, after, output, 0.5, 0.0, &[64]);
                let over = match how {
                    "nothing" => PANIC + FADE,
                    _ => PANIC + after + D,
                };
                let left = peak(&wet[over as usize..]);
                assert!(left == 0.0, "{what}: {left}");
                // An onset is a step of its own, and a hard stop cuts what shares the cue output.
                let from = PANIC as usize - 100;
                let soft = |x: &[f32]| how == "at rest" || max_step(&x[from..]) < 0.01;
                assert!(soft(&clean), "{what}: a click");
                assert!(how == "hard stop" || soft(&beside), "{what}: a click");
                if how == "GO" {
                    let half = (PANIC + FADE / 2) as usize;
                    assert!(clean[half] > 0.2, "{what}: its fade goes on");
                    let again = render(how, after, output, 0.5, 0.0, &[7, 256]);
                    assert!([wet, beside, clean] == again, "{what}: blocks");
                    // With a sound of its own the GO is as if nothing had played before.
                    let new = |old| render(how, after, output, old, 0.25, &[64])[0].clone();
                    let (with, alone) = (new(0.5), new(0.0));
                    let go = (PANIC + after) as usize;
                    assert_eq!(alone[go], 0.25, "{what}: whole");
                    let echo = go + 1000 + 2 * D as usize;
                    for x in [&with, &alone] {
                        assert!(peak(&x[echo..echo + 500]) > 0.45, "{what}: its echo");
                        assert!((x[go + 2 * D as usize + 9] - 0.25).abs() < 1e-3, "{what}");
                    }
                }
            }
        }
    }
}

/// The effects of outputs are counted with those of voices: they never go for a voice, whose tails
/// make way as if the budget were that much smaller.
#[test]
fn effects_on_outputs_take_their_share_of_the_budget_for_good() {
    let (mut ctl, mut r) = setup(MixerConfig {
        max_voices: 64,
        ..config(2)
    });
    let strip = EffectKind::ALL.map(EffectSpec::new);
    dress(&mut ctl, 0, cue_out(0, true), &strip);
    let outputs = ctl.effects_cost();
    let mut id = 0;
    let mut fill = |ctl: &mut MixerController, at| {
        let first = id;
        while let Ok(fx) = admit(ctl, 2, &strip) {
            let mut v = voice(ctl, id, source(&[0.5; 600]), 2);
            v.effects = Some(fx);
            send_start(ctl, at, v);
            id += 1;
        }
        id - first
    };
    let voices = fill(&mut ctl, 0);
    r.render(400, &[]);
    assert_eq!(ctl.ringing_voices().count() as u64, voices);
    assert_eq!(ctl.effects_playing(), outputs);
    // As many again: every tail goes, the output's chain stays.
    assert_eq!(fill(&mut ctl, 400), voices);
    r.render(10 + D as usize, &[]);
    assert_eq!(ctl.ringing_voices().count(), 0);
    ctl.collect_returns();
    assert!(ctl.effects_cost() <= ctl.effects_budget());
    assert!(ctl.effects_cost() > ctl.effects_budget() - outputs);
    r.render(1000, &[]);
    assert_eq!(ctl.sounding_patches(), 1);
}

/// The sweep that ends a hard stop of a show: it cuts every voice of that show started before it
/// on its sample (one playing, one fading out, one paused), and counts those nothing had stopped.
/// Another show's voices, this show's guests, and a voice whose start was sent after it play on.
#[test]
fn a_sweep_cuts_what_is_left_of_its_show_and_counts_what_nobody_stopped() {
    let (mut ctl, mut r) = setup(config(8));
    let begin = |ctl: &mut MixerController, at, id: u64, show, guest| {
        let mut v = VoiceStart::new(VoiceId(id), mono_dc(9000), 1, 8);
        v.set_crosspoint(0, id as usize, 1.0);
        (v.show, v.guest) = (show, guest);
        let start = CommandKind::StartVoice(Box::new(v));
        if guest {
            ctl.send_guest_batch(vec![(at, start)]);
        } else {
            ctl.send(at, start);
        }
    };
    for id in 0..4 {
        begin(&mut ctl, 0, id, 7, false);
    }
    begin(&mut ctl, 0, 4, 8, false);
    begin(&mut ctl, 0, 5, 7, true);
    ctl.send(500, stop(1, Fade::new(5000, Curve::Linear)));
    ctl.send(500, CommandKind::PauseVoice { voice: VoiceId(2) });
    ctl.send(1000, stop(3, Fade::NONE));
    let sweep = |guest| CommandKind::StopShow { show: 7, guest };
    ctl.send(1000, sweep(false));
    // Sent after it, though it starts on the same sample.
    begin(&mut ctl, 1000, 6, 7, false);
    let out = r.render(2000, &[64]);
    for (ch, plays_on) in [
        (0, false),
        (1, false),
        (2, false),
        (3, false),
        (4, true),
        (5, true),
        (6, true),
    ] {
        let after = &channel(&out, 8, ch)[1000..];
        let on = after.iter().all(|&x| x == 1.0);
        assert_eq!(on, plays_on, "voice {ch}");
        assert!(on || after.iter().all(|&x| x == 0.0), "voice {ch}");
    }
    assert_eq!(ctl.stray_voices(), 2, "the playing and the paused one");
    ctl.send_guest_batch(vec![(2000, sweep(true))]);
    let out = r.render(500, &[64]);
    assert!(channel(&out, 8, 5).iter().all(|&x| x == 0.0), "the guest");
    assert!(channel(&out, 8, 6).iter().all(|&x| x == 1.0));
}

/// A stop on the sample a voice starts on, or resumes on from silence, lets nothing of it be heard,
/// through effects too: a release leaves nothing to ring.
#[test]
fn a_stop_on_the_sample_a_voice_starts_or_resumes_on_is_silence() {
    for resumed in [false, true] {
        for ring in [false, true] {
            let (mut ctl, mut r) = setup(config(1));
            let mut v = VoiceStart::new(VoiceId(1), mono_dc(9000), 1, 1);
            v.set_crosspoint(0, 0, 1.0);
            let delay = [EffectSpec::new(EffectKind::Delay)];
            let fx = VoiceEffects::new(ctl.sample_rate(), 1, &delay).unwrap();
            v.effects = Some(ctl.admit_effects(fx, 0).unwrap());
            let at = if resumed { 90_000 } else { 100 };
            send_start(&mut ctl, 100, v);
            let mut id = 1;
            if resumed {
                // Paused as it starts, so nothing is in its effects.
                ctl.send(100, CommandKind::PauseVoice { voice: VoiceId(1) });
                let (voice, new_id) = (VoiceId(1), VoiceId(2));
                ctl.send(at, CommandKind::ResumeVoice { voice, new_id });
                id = 2;
            }
            if ring {
                ctl.send_effects(at, release(id, 0));
            } else {
                ctl.send(at, stop(id, Fade::NONE));
            }
            let mut out = Vec::new();
            for _ in 0..12 {
                out.extend(r.render(9000, &[64]));
            }
            assert!(out.iter().all(|&x| x == 0.0), "{resumed} {ring}");
            assert!(!ctl.is_ringing(VoiceId(id)), "{resumed} {ring}");
        }
    }
}

/// A hush: the voice's sound falls away over the fade and nothing brings it back, whatever is sent
/// meanwhile, and all else (its events, the samples they are on) is as without it.
#[test]
fn a_hushed_voice_goes_on_unheard_as_if_it_were_heard() {
    let lin = |frames| Fade::new(frames, Curve::Linear);
    let voice = VoiceId(1);
    let hush = |fade| CommandKind::HushVoice {
        voice,
        fade,
        ring: false,
    };
    let pause = || CommandKind::PauseVoice { voice };
    let again = |id| CommandKind::ResumeVoice {
        voice,
        new_id: VoiceId(id),
    };
    let louder = || ramp(1, GainTarget::Master, 2.0, lin(100));
    type Sent = Vec<(u64, CommandKind)>;
    // Without the hush, the hush, and the sample from which nothing is to be heard.
    let cases: [(Sent, Sent, usize); 9] = [
        (vec![(1500, louder())], vec![(1000, hush(Fade::NONE))], 1240),
        // Its stop comes while it falls: neither anew nor longer.
        (
            vec![(1500, stop(1, lin(5000)))],
            vec![(1000, hush(lin(2000)))],
            3000,
        ),
        // One that is over sooner takes it along.
        (
            vec![(1500, stop(1, lin(300)))],
            vec![(1000, hush(lin(2000)))],
            1800,
        ),
        (
            vec![(500, stop(1, lin(900)))],
            vec![(1000, hush(lin(2000)))],
            1400,
        ),
        // The second hush brings the end forward, a third does not put it off.
        (
            vec![],
            vec![
                (1000, hush(lin(4000))),
                (1500, hush(Fade::NONE)),
                (1600, hush(lin(4000))),
            ],
            1740,
        ),
        // Silent since a pause: it stays so.
        (
            vec![
                (1500, pause()),
                (2500, again(2)),
                (6000, stop(2, Fade::NONE)),
            ],
            vec![(1000, hush(lin(4000)))],
            1740,
        ),
        (
            vec![(500, pause()), (2500, again(1))],
            vec![(1000, hush(lin(4000)))],
            740,
        ),
        // Resumed before the pause is heard out: that goes on alone.
        (
            vec![(1050, pause()), (1100, again(1)), (4000, louder())],
            vec![(1000, hush(lin(2000)))],
            1290,
        ),
        // On its first sample.
        (vec![], vec![(100, hush(Fade::NONE))], 0),
    ];
    for (case, (sent, hushes, silent)) in cases.into_iter().enumerate() {
        let play = |hushed: bool| {
            let (mut ctl, mut r) = setup(config(1));
            start(&mut ctl, 100, 1, mono_dc(8000), 1);
            let copy = |c: &CommandKind| match *c {
                CommandKind::HushVoice { voice, fade, ring } => {
                    CommandKind::HushVoice { voice, fade, ring }
                }
                CommandKind::StopVoice { voice, fade } => CommandKind::StopVoice { voice, fade },
                CommandKind::PauseVoice { voice } => CommandKind::PauseVoice { voice },
                CommandKind::ResumeVoice { voice, new_id } => {
                    CommandKind::ResumeVoice { voice, new_id }
                }
                _ => louder(),
            };
            let mut all: Vec<_> = sent.iter().map(|(at, c)| (*at, copy(c))).collect();
            if hushed {
                all.extend(hushes.iter().map(|(at, c)| (*at, copy(c))));
            }
            all.sort_by_key(|(at, _)| *at);
            for (at, command) in all {
                ctl.send(at, command);
            }
            let out = r.render(12_000, &[64, 7]);
            (out, events(&mut ctl))
        };
        let ((heard, told), (out, same)) = (play(false), play(true));
        assert_eq!(told, same, "case {case}");
        let from = hushes[0].0 as usize;
        assert!(heard[..from] == out[..from], "case {case}");
        assert!(max_step(&out[from..]) < 0.01, "case {case}: a click");
        let sounds = out.iter().rposition(|&x| x != 0.0).map_or(0, |k| k + 1);
        assert!(sounds <= silent, "case {case}: heard to {sounds}");
        assert!(silent == 0 || sounds + 60 > silent, "case {case}: {sounds}");
        for (k, w) in out[from..].windows(2).enumerate() {
            assert!(w[1] <= w[0] + 1e-6, "case {case}: louder at {}", from + k);
        }
    }
    // One that goes on with a hushed voice is never heard.
    let (mut ctl, mut r) = setup(config(1));
    let mut v = VoiceStart::new(voice, mono_dc(1000), 1, 1);
    v.set_crosspoint(0, 0, 1.0);
    v.hushed = true;
    send_start(&mut ctl, 100, v);
    ctl.send(200, louder());
    assert!(r.render(2000, &[64]).iter().all(|&x| x == 0.0));
    assert_eq!(
        events(&mut ctl),
        [finished(1, 1100, FinishReason::EndOfStream)]
    );
}

/// With `ring` the effects ring on as after the release that follows; without it they fall silent
/// with the voice, also those of one that is paused.
#[test]
fn a_hush_lets_the_effects_ring_or_not() {
    let voice = VoiceId(1);
    let hush = |ring, frames| CommandKind::HushVoice {
        voice,
        fade: Fade::new(frames, Curve::Linear),
        ring,
    };
    let begin = |ctl: &mut MixerController| {
        let v = wet_voice(ctl, 1, &[1.0; 9000], &[echo()]);
        send_start(ctl, 0, v);
    };
    let (released, ..) = scene(20_000, |ctl| {
        begin(ctl);
        ctl.send_effects(3000, release(1, 0));
    });
    let (hushed, ..) = scene(20_000, |ctl| {
        begin(ctl);
        ctl.send(3000, hush(true, 0));
        ctl.send_effects(5000, release(1, 0));
    });
    close_to(&hushed, &released);
    let end = |out: &[f32]| out.iter().rposition(|&x| x != 0.0).unwrap();
    assert!(end(&released) > 6000);
    // What a panic took first is brought to its end.
    let (cut, ..) = scene(20_000, |ctl| {
        begin(ctl);
        ctl.send(3000, hush(false, 4000));
        ctl.send(3500, hush(true, 0));
        ctl.send_effects(5000, release(1, 0));
    });
    assert!((3500..=3740).contains(&end(&cut)), "{}", end(&cut));
    // A stop that lets it ring, as it falls: its sound goes without a click.
    let steps = |out: &[f32]| {
        let steps = out.windows(2).map(|w| (w[1] - w[0]).abs());
        steps.fold(0.0, f32::max)
    };
    let (falling, ..) = scene(20_000, |ctl| {
        begin(ctl);
        ctl.send(3100, hush(false, 9000));
        ctl.send_effects(3500, release(1, 0));
    });
    assert!(steps(&falling[3100..]) < 0.1, "{}", steps(&falling[3100..]));
    let (paused, ..) = scene(20_000, |ctl| {
        begin(ctl);
        ctl.send(3000, CommandKind::PauseVoice { voice });
        ctl.send(3500, hush(false, 1000));
        let new_id = VoiceId(2);
        ctl.send(6000, CommandKind::ResumeVoice { voice, new_id });
    });
    assert!((4300..=4500).contains(&end(&paused)), "{}", end(&paused));
    assert!(steps(&paused[3500..]) < 0.05);
}
