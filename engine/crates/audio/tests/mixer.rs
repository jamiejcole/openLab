// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(clippy::indexing_slicing)]

//! Sample-level behaviour of the mixer through the offline renderer: timing, fades, trims,
//! routing, levels, scheduling and block-size invariance.

mod common;

use common::*;
use openlab_audio::{
    CommandKind, Curve, Event, Fade, FadeShape, FinishReason, GainTarget, MAX_GAIN, MixerConfig,
    MixerController, OfflineRenderer, PatchRamp, RAMP_TOLERANCE, RejectReason, SILENCE_DB,
    ShapeDomain, ShapeKind, ShapeSide, ShapedRamp, VoiceId, VoiceStart, db_to_linear, ramp_value,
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
    ctl.send(192, stop(1, Fade::NONE));
    let mut out = Vec::new();
    for _ in 0..10 {
        ctl.pump();
        out.extend(r.render(64, &[64]));
    }
    assert_eq!(events(&mut ctl), [finished(1, 192, FinishReason::Stopped)]);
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
