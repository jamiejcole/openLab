// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Playing faster and slower, with the pitch following or kept (AUD-13), end to end through
//! disk streams and the offline renderer. Every render runs with allocation forbidden.
#![cfg(not(miri))] // The stretcher is C++.

mod common;
#[path = "common/spin.rs"]
mod spin;

use std::sync::Arc;
use std::time::Duration;

use common::media::*;
use common::*;
use openlab_audio::{
    CommandKind, Curve, DiskStreamer, Event, Fade, FadeEnvelope, Gliding, Media, MixerController,
    OfflineRenderer, Plays, Preloaded, Seeking, Slice, Speed, StreamHandle, StreamRequest,
    StreamerConfig, VoiceId, plan, preload, total_frames,
};
use openlab_core::RateLine;
use proptest::prelude::*;

const SR: u32 = 48_000;
const BLOCK: usize = 256;
const FAILSAFE: Duration = Duration::from_secs(60);
const ID: VoiceId = VoiceId(1);
/// Most a 440 Hz tone at 0.5 bends from one sample to the next two; a click is far above it.
const SMOOTH: f32 = 0.5 * 0.0033;

struct Play {
    ctl: MixerController,
    r: OfflineRenderer,
    h: StreamHandle,
    _d: DiskStreamer,
    done: u64,
}

impl Play {
    fn new(pre: &Arc<Preloaded>, speed: Speed, slices: Vec<Slice>) -> Self {
        Self::tuned(pre, speed, slices, |_| {})
    }

    fn tuned(
        pre: &Arc<Preloaded>,
        speed: Speed,
        slices: Vec<Slice>,
        tune: impl FnOnce(&mut StreamerConfig),
    ) -> Self {
        Self::of(pre, speed, slices, None, tune)
    }

    /// `slices` along a rate that moves.
    fn gliding(pre: &Arc<Preloaded>, keep: bool, slices: Vec<Slice>, gliding: Gliding) -> Self {
        Self::of(pre, Speed::new(1.0, keep), slices, Some(gliding), |_| {})
    }

    fn of(
        pre: &Arc<Preloaded>,
        speed: Speed,
        slices: Vec<Slice>,
        gliding: Option<Gliding>,
        tune: impl FnOnce(&mut StreamerConfig),
    ) -> Self {
        let mut cfg = StreamerConfig::new(SR);
        tune(&mut cfg);
        cfg.buffer_ms = 4_000;
        let mut d = DiskStreamer::new(cfg).unwrap();
        let (mut ctl, r) = setup(config(1));
        let req = StreamRequest {
            media: Media::Preloaded(pre.clone()),
            info: pre.info(),
            seeking: Seeking::Direct,
            speed,
            slices,
        };
        let p = match gliding {
            None => d.prepare(req),
            Some(g) => d.prepare_gliding(req, g, SR),
        };
        let p = p.unwrap();
        assert!(p.handle.wait_primed(FAILSAFE).unwrap());
        let (mut v, h) = p.into_voice(ID, ctl.cue_outputs());
        v.set_crosspoint(0, 0, 1.0);
        send_start(&mut ctl, 0, v);
        Play {
            ctl,
            r,
            h,
            _d: d,
            done: 0,
        }
    }

    /// The next `frames` of output, waiting for the disk stream as a live voice never has to.
    fn render(&mut self, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames];
        for chunk in out.chunks_mut(BLOCK) {
            self.h.wait_cut_seen(FAILSAFE).unwrap();
            self.done += chunk.len() as u64;
            assert!(self.h.wait_fed(self.done, FAILSAFE).unwrap());
            no_alloc(|| self.r.render_into(chunk, &[chunk.len()]));
        }
        assert_eq!(self.ctl.underrun_frames(), 0);
        out
    }
}

/// `x` as a mono 48 kHz file in memory.
fn file(x: &[f32]) -> Arc<Preloaded> {
    let path = temp_file("speed.wav", &wav(x, 1, SR, Pcm::F32));
    preload(Media::Path(path)).unwrap()
}

fn tone_of(frames: usize) -> Arc<Preloaded> {
    file(&sine(frames, SR, 440.0, 0.5))
}

fn whole(pre: &Preloaded, speed: Speed) -> Vec<Slice> {
    plan(0..pre.info().frames_at_speed(SR, speed), &[], &[], 0).unwrap()
}

/// The sharpest bend in `x`.
fn bend(x: &[f32]) -> f32 {
    x.windows(3)
        .map(|w| (w[0] - 2.0 * w[1] + w[2]).abs())
        .fold(0.0, f32::max)
}

fn assert_near(a: f64, b: f64, by: f64, what: &str) {
    assert!((a - b).abs() <= by, "{what}: {a}, expected {b}");
}

/// "Faster and slower, pitch follows" and "Preserve pitch keeps the note": a 1 s tone takes
/// 1 s / rate to the sample, at the pitch the rate makes or at its own, from its first frame.
#[test]
fn a_tone_takes_its_length_over_the_rate_at_its_own_pitch_or_the_rates() {
    let pre = tone_of(48_000);
    for (rate, keep, hz) in [
        (2.0, false, 880.0),
        (0.5, false, 220.0),
        (2.0, true, 440.0),
        (0.5, true, 440.0),
    ] {
        let what = format!("rate {rate}, preserve pitch {keep}");
        let speed = Speed::new(rate, keep);
        let mut p = Play::new(&pre, speed, whole(&pre, speed));
        let len = (48_000.0 / rate) as usize;
        let out = p.render(len + 1_000);
        assert!(
            events(&mut p.ctl)
                .iter()
                .any(|e| matches!(e, Event::VoiceFinished { at, .. } if *at == len as u64))
        );
        assert!(out[len..].iter().all(|x| *x == 0.0), "{what}: goes on");
        let mid = &out[len / 4..len * 3 / 4];
        assert_near(frequency(mid, SR), hz, 2.0, &what);
        assert_near(rms(mid), 0.5 / 2f64.sqrt(), 0.02, &what);
        // Heard from the first frames to the last, nothing swallowed.
        assert!(rms(&out[..1_200]) > 0.2, "{what}: {}", rms(&out[..1_200]));
        assert!(rms(&out[len - 1_200..len]) > 0.2, "{what}");
        // Between the corners a tone cut off by a file's ends has.
        let worst = bend(&out[100..len - 100]);
        assert!(worst < 5.0 * SMOOTH, "{what}: {worst}");
    }
}

/// Resampled frames are where the file has them: frame `n` is file frame `2n`.
#[test]
fn a_resampled_frame_is_the_files_at_that_time() {
    let pre = tone_of(48_000);
    let speed = Speed::new(1.5, false);
    let out = Play::new(&pre, speed, whole(&pre, speed)).render(31_000);
    let want = sine(31_000, SR, 660.0, 0.5);
    let worst = (out.iter().zip(&want))
        .skip(64)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-3, "{worst}");
}

/// A sound part way through a file is heard at its time over the rate, also stretched.
#[test]
fn a_hit_in_the_file_is_heard_at_its_time_over_the_rate() {
    let mut x = vec![0.0; 48_000];
    for (i, s) in x[24_000..26_400].iter_mut().enumerate() {
        *s = (i as f32 * 0.3).sin() * 0.8;
    }
    let pre = file(&x);
    for (rate, keep) in [(2.0, false), (2.0, true), (0.5, true), (8.0, true)] {
        let speed = Speed::new(rate, keep);
        let len = (48_000.0 / rate) as usize;
        let out = Play::new(&pre, speed, whole(&pre, speed)).render(len);
        let peak = out.iter().fold(0f32, |m, x| m.max(x.abs()));
        let loud: Vec<usize> = (0..len).filter(|&i| out[i].abs() > peak / 2.0).collect();
        let middle = (loud[0] + loud[loud.len() - 1]) / 2;
        // Within 10 ms, less than the stretcher's window smears a hit by.
        assert_near(
            middle as f64,
            25_200.0 / rate,
            480.0,
            &format!("rate {rate}, preserve pitch {keep}"),
        );
    }
}

/// Rate 1 is the file as it always played, bit for bit, whatever the pitch switch says.
#[test]
fn rate_1_plays_the_files_own_samples() {
    let data = sine(20_000, SR, 440.0, 0.5);
    let pre = file(&data);
    for keep in [false, true] {
        let speed = Speed::new(1.0, keep);
        let out = Play::new(&pre, speed, whole(&pre, speed)).render(20_000);
        assert!(
            out.iter()
                .zip(&data)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
}

/// "Slices and loops at the rate" and "Devamp exits at the end of the pass": the passes take
/// their file length over the rate, join without a seam, and a devamp leaves the loop on the
/// end of a pass into the next slice without a step, again and again.
#[test]
fn loops_wrap_and_are_left_without_a_seam_at_any_rate() {
    // Whole periods of the tone in each slice, so only a fault of ours makes a step.
    let pre = tone_of(96_000);
    for (rate, keep) in [
        (2.0, false),
        (0.7, false),
        (2.0, true),
        (0.5, true),
        (12.0, true),
    ] {
        let what = format!("rate {rate}, preserve pitch {keep}");
        let speed = Speed::new(rate, keep);
        let at = |file: f64| (file / rate).round() as u64;
        let slices = plan(
            0..at(96_000.0),
            &[at(24_000.0), at(48_000.0), at(72_000.0)],
            &[
                Plays::Times(3),
                Plays::Infinite,
                Plays::Infinite,
                Plays::Times(1),
            ],
            0,
        )
        .unwrap();
        let per = slices[0].frames;
        // At the highest rate each loop is left while the exit of the one before still plays, and
        // without a loop cache, so what the stream holds are its two exits.
        let nested = rate == 12.0;
        let mut p = Play::tuned(&pre, speed, slices, |c| {
            if nested {
                c.loop_cache_bytes = 0;
            }
        });
        if nested {
            let two = 2 * 4 * (12_000 + 240);
            spin::spin_until("both exits are built and the ring is full", || {
                p.h.cache_bytes() >= two && p.h.frames_written() >= 4 * u64::from(SR) - 4_096
            });
        }
        let mut out = p.render((per * 4 + per / 3) as usize);
        for _ in 0..2 {
            let t = p.done;
            p.ctl.send(
                t,
                CommandKind::Devamp {
                    voice: ID,
                    stop: false,
                },
            );
            out.extend(p.render(per as usize));
        }
        out.extend(p.render((per * 2) as usize));
        let at: Vec<u64> = events(&mut p.ctl)
            .iter()
            .filter_map(|e| match e {
                Event::LoopReached { at, .. } | Event::SliceEnded { at, .. } => Some(*at),
                _ => None,
            })
            .collect();
        // 3 plays, 2 of the first vamp, 1 of the second, 1 of the last slice.
        let want: Vec<u64> = (1..=7).map(|k| k * per).collect();
        let off = |(a, b): (&u64, &u64)| a.abs_diff(*b) <= 7;
        assert!(
            at.len() == 7 && at.iter().zip(&want).all(off),
            "{what}: {at:?} {want:?}"
        );
        let end = at[6] as usize;
        let hz = if keep { 440.0 } else { 440.0 * rate };
        assert_near(frequency(&out[..end], SR), hz, 0.02 * hz, &what);
        // The stretcher's own windows leave small corners everywhere; a seam is a step of 0.1
        // and more.
        let limit = if keep {
            0.03
        } else {
            5.0 * SMOOTH * (rate * rate).max(1.0) as f32
        };
        // The tone's own start is a corner.
        let worst = bend(&out[100..end]);
        assert!(worst < limit, "{what}: {worst}");
    }
}

/// The table of a file at a rate ends where the file does: the length is the whole run's over
/// the rate, and the far ends of the range play without a fault.
#[test]
fn the_ends_of_the_range_play_to_the_files_end() {
    let pre = tone_of(9_600);
    for (rate, keep) in [(0.03, false), (0.03, true), (33.0, false), (33.0, true)] {
        let speed = Speed::new(rate, keep);
        let slices = whole(&pre, speed);
        let len = total_frames(&slices).unwrap();
        assert_eq!(len, (9_600.0 / rate).round() as u64);
        let mut p = Play::new(&pre, speed, slices);
        let out = p.render(len as usize);
        assert!(out.iter().all(|x| x.is_finite() && x.abs() < 1.5));
        if rate < 1.0 {
            // So far out the stretcher spreads a tone's phases, which costs it some level.
            let least = if keep { 0.1 } else { 0.3 };
            assert!(rms(&out) > least, "{}", rms(&out));
        }
    }
}

/// A rate that goes from 1 to 2 over a second and stays there.
fn up() -> RateLine {
    RateLine::ramp(1.0, |share| 1.0 + share)
}

fn unfaded(line: RateLine) -> Gliding {
    Gliding {
        line,
        fade_in: Fade::NONE,
        fade_out: Fade::NONE,
        envelope: FadeEnvelope::default(),
    }
}

/// "Fade cues fade the rate": the sound speeds up along the line and holds, each frame the file's
/// at the place the line has reached, and it ends where the file does; with the pitch kept the
/// note stays.
#[test]
fn a_gliding_rate_takes_the_sound_along_its_line() {
    let pre = tone_of(144_000);
    // 3 s of file: 1.5 s of it in the second the rate rises, the rest at 2.
    let len = 48_000 + 36_000;
    let (line, speed) = (up(), Speed::new(1.0, false));
    let mut p = Play::gliding(&pre, false, whole(&pre, speed), unfaded(line.clone()));
    let out = p.render(len + 1_000);
    let ends = events(&mut p.ctl);
    let ends = ends.iter().find_map(|e| match e {
        Event::VoiceFinished { at, .. } => Some(*at),
        _ => None,
    });
    assert_eq!(ends, Some(len as u64));
    let want = |n: usize| {
        let file = line.plan_at(n as f64 / f64::from(SR));
        (0.5 * (std::f64::consts::TAU * 440.0 * file).sin()) as f32
    };
    let worst = (64..len - 64)
        .map(|n| (out[n] - want(n)).abs())
        .fold(0.0, f32::max);
    assert!(worst < 2e-3, "{worst}");

    let mut p = Play::gliding(&pre, true, whole(&pre, speed), unfaded(up()));
    let out = p.render(len);
    for part in [12_000..24_000, 36_000..48_000, 60_000..80_000] {
        assert_near(frequency(&out[part], SR), 440.0, 4.0, "the note");
    }
    let worst = bend(&out[100..len - 100]);
    assert!(worst < 6.0 * SMOOTH, "{worst}");
}

/// Loops wrap without a seam as the rate glides, and the built-in fades stay on the file frames
/// they were on: the fade-out of the last second of the file falls twice as fast at 2.
#[test]
fn a_gliding_rate_plays_the_tables_loops_and_fades() {
    let pre = tone_of(96_000);
    // Two plays of the first second (whole periods), then the last.
    let plays = [Plays::Times(2), Plays::Times(1)];
    let slices = plan(0..96_000, &[48_000], &plays, 0).unwrap();
    let mut g = unfaded(up());
    g.fade_out = Fade::new(48_000, Curve::Linear);
    let len = 84_000;
    let out = Play::gliding(&pre, false, slices, g).render(len);
    let worst = bend(&out[100..len - 100]);
    assert!(worst < 20.0 * SMOOTH, "{worst}");
    // The last second of the file takes the last half second.
    assert_near(
        rms(&out[50_000..59_000]),
        0.3536,
        0.01,
        "before the fade-out",
    );
    assert_near(rms(&out[71_500..72_500]), 0.1768, 0.01, "half way down");
    assert!(rms(&out[len - 400..]) < 0.01);
}

/// Plays `slices` of `pre` at `speed` to the end of the voice: what was heard, and when each pass
/// but the last ended and the voice after it. `cached`: with room for a loop's cache.
fn play_out(
    pre: &Arc<Preloaded>,
    speed: Speed,
    slices: &[Slice],
    cached: bool,
) -> (Vec<f32>, Vec<u64>) {
    let total = total_frames(slices).unwrap();
    let mut p = Play::tuned(pre, speed, slices.to_vec(), |c| {
        if !cached {
            c.loop_cache_bytes = 0;
        }
    });
    let out = p.render(total as usize + 2 * BLOCK);
    assert!(p.h.error().is_none(), "{:?}", p.h.error());
    let at = |e: &Event| match e {
        Event::LoopReached { at, .. } | Event::SliceEnded { at, .. } => Some(*at),
        Event::VoiceFinished { at, .. } => Some(*at),
        _ => None,
    };
    let mut at: Vec<u64> = events(&mut p.ctl).iter().filter_map(at).collect();
    at.dedup();
    (out, at)
}

/// When each pass of `slices` ends.
fn pass_ends(slices: &[Slice]) -> Vec<u64> {
    let mut end = 0;
    let passes = slices.iter().flat_map(|s| {
        let Plays::Times(n) = s.plays else {
            panic!("counted loops only")
        };
        (0..n).map(|_| s.frames)
    });
    passes
        .map(|frames| {
            end += frames;
            end
        })
        .collect()
}

/// A loop played a number of times at a rate plays its last pass whole and ends there: the run
/// looks past the last pass's end, where the loop's cache has nothing, for its filters.
#[test]
fn a_counted_loop_that_ends_the_cue_plays_out_at_any_rate() {
    let pre = tone_of(6_000);
    for keep in [false, true] {
        let speed = Speed::new(1.5, keep);
        let slices = plan(0..4_000, &[], &[Plays::Times(3)], 0).unwrap();
        let (out, at) = play_out(&pre, speed, &slices, true);
        assert_eq!(at, [4_000, 8_000, 12_000], "keep {keep}");
        let last = &out[11_000..11_900];
        assert!(last.iter().any(|x| x.abs() > 0.3), "keep {keep}: cut short");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]

    /// Any table of counted slices at any rate, from any point: every pass ends where the
    /// table's own arithmetic puts it and the voice with the last, and a loop played from its
    /// cache is the file's frames, sample for sample (the stretcher, which keeps the pitch,
    /// makes slightly other samples each time).
    #[test]
    fn counted_slices_play_their_passes_at_any_rate(
        rate in 0.25f64..6.0,
        keep in any::<bool>(),
        cuts in prop::collection::vec((1_200u64..9_000, 1u32..5), 1..4),
        start in 0.0f64..0.9,
    ) {
        let whole: u64 = cuts.iter().map(|c| c.0).sum();
        let noise: Vec<f32> = (0..whole).map(|i| (i as f32 * 0.37).sin() * 0.4).collect();
        let pre = file(&noise);
        let speed = Speed::new(rate, keep);
        let end = pre.info().frames_at_speed(SR, speed);
        let mut marks = Vec::new();
        let mut file_at = 0;
        for (frames, _) in &cuts[..cuts.len() - 1] {
            file_at += frames;
            marks.push((file_at as f64 / rate).round() as u64);
        }
        let plays: Vec<Plays> = cuts.iter().map(|c| Plays::Times(c.1)).collect();
        let slices = plan(0..end, &marks, &plays, (end as f64 * start) as u64).unwrap();
        let (out, at) = play_out(&pre, speed, &slices, true);
        prop_assert_eq!(at, pass_ends(&slices));
        if !keep {
            let (uncached, _) = play_out(&pre, speed, &slices, false);
            let differs = out.iter().zip(&uncached).position(|(a, b)| a != b);
            prop_assert_eq!(differs, None, "first frame that differs");
        }
    }
}
