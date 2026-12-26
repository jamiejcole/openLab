// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

//! The effect chain by itself (AUD-16), offline: what each effect does to a signal, that nothing
//! clicks or depends on the block size, and that no value or sample can upset it.

mod common;

use std::f64::consts::PI;

use common::no_alloc;
use openlab_audio::effects::{
    BuildError, Chain, EffectKind, EffectSpec, MAX_EFFECTS, OUTPUT_LIMIT, TICK_FRAMES,
};

const RATE: u32 = 48_000;

fn param(kind: EffectKind, name: &str) -> usize {
    kind.param(name).unwrap_or_else(|| panic!("no {name}"))
}

fn spec(kind: EffectKind, values: &[(&str, f32)]) -> EffectSpec {
    let mut s = EffectSpec::new(kind);
    for (name, v) in values {
        assert!(s.set(param(kind, name), *v));
    }
    s
}

fn chain(rate: u32, channels: usize, kind: EffectKind, values: &[(&str, f32)]) -> Chain {
    Chain::new(rate, channels, &[spec(kind, values)]).unwrap()
}

/// Processes planar channels (one after another in `data`) in blocks of the given sizes, over and over.
fn run_in(chain: &mut Chain, data: &mut [f32], blocks: &[usize]) {
    let channels = chain.channels();
    let frames = data.len() / channels;
    let mut block = vec![0.0; channels * blocks.iter().max().unwrap()];
    let mut at = 0;
    for size in blocks.iter().cycle() {
        if at == frames {
            return;
        }
        let n = (*size).min(frames - at);
        for c in 0..channels {
            block[c * size..][..n].copy_from_slice(&data[c * frames + at..][..n]);
        }
        no_alloc(|| chain.process(&mut block[..channels * size], *size, n));
        for c in 0..channels {
            data[c * frames + at..][..n].copy_from_slice(&block[c * size..][..n]);
        }
        at += n;
    }
}

fn run(chain: &mut Chain, data: &[f32]) -> Vec<f32> {
    let mut out = data.to_vec();
    run_in(chain, &mut out, &[512]);
    out
}

fn sine(rate: u32, freq: f64, level: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| level * (2.0 * PI * freq * i as f64 / f64::from(rate)).sin() as f32)
        .collect()
}

/// Repeatable noise in ±`level`.
fn noise(level: f32, frames: usize) -> Vec<f32> {
    let mut x = 0x2545_f491_4f6c_dd1du64;
    (0..frames)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            level * ((x >> 40) as f32 / (1u32 << 23) as f32 - 1.0)
        })
        .collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, x| m.max(x.abs()))
}

fn largest_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// The level of the `freq` part of `x`, through a Hann window (so it need not be whole periods).
fn level_at(x: &[f32], rate: u32, freq: f64) -> f64 {
    let (mut re, mut im, mut sum) = (0.0, 0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let w = 1.0 - (2.0 * PI * i as f64 / x.len() as f64).cos();
        let a = 2.0 * PI * freq * i as f64 / f64::from(rate);
        re += w * f64::from(*v) * a.cos();
        im += w * f64::from(*v) * a.sin();
        sum += w;
    }
    2.0 * re.hypot(im) / sum
}

/// The gain in dB of a settled chain for a quiet sine.
fn gain_at(chain: &mut Chain, rate: u32, freq: f64) -> f64 {
    let x = sine(rate, freq, 0.01, rate as usize / 2);
    let y = run(chain, &x);
    db(level_at(&y[y.len() / 2..], rate, freq) / 0.01)
}

/// |(b0 + b1·s + b2·s²) / (a0 + a1·s + a2·s²)| in dB at `s = j·w`: the analogue filters the
/// equaliser's stages stand for.
fn ideal(b: [f64; 3], a: [f64; 3], w: f64) -> f64 {
    let size = |c: [f64; 3]| (c[0] - c[2] * w * w).hypot(c[1] * w);
    db(size(b) / size(a))
}

#[test]
fn eq_gains_match_the_ideal_at_every_rate() {
    let root2 = 2f64.sqrt();
    for rate in [44_100, 48_000, 96_000, 192_000] {
        let check = |values: &[(&str, f32)], freq: f64, want: f64| {
            let got = gain_at(&mut chain(rate, 1, EffectKind::Eq, values), rate, freq);
            assert!(
                (got - want).abs() < 0.5,
                "{values:?} at {freq} Hz, rate {rate}: {got} dB, not {want}"
            );
        };
        for (band, freq, gain, q) in [
            ("band_1", 200.0f32, 24.0f32, 18.0f32),
            ("band_2", 800.0, -12.0, 1.0),
            ("band_3", 2_500.0, 6.0, 0.5),
            ("band_4", 12_000.0, -24.0, 2.0),
        ] {
            let [on, f, g, width] = ["on", "freq", "gain", "q"].map(|p| format!("{band}.{p}"));
            let values = [
                (on.as_str(), 1.0),
                (f.as_str(), freq),
                (g.as_str(), gain),
                (width.as_str(), q),
            ];
            check(&values, freq.into(), gain.into());
            // Beside the centre, where the digital filter's frequencies are not yet squeezed.
            if freq < 5_000.0 {
                let a = 10f64.powf(f64::from(gain) / 40.0);
                let q = f64::from(q);
                for w in [0.5, 1.5] {
                    let want = ideal([1.0, a / q, 1.0], [1.0, 1.0 / (a * q), 1.0], w);
                    check(&values, f64::from(freq) * w, want);
                }
            }
        }
        for gain in [-18.0f32, 9.0] {
            let a = 10f64.powf(f64::from(gain) / 40.0);
            let slope = a.sqrt() * root2;
            let low = [
                ("low_shelf.on", 1.0),
                ("low_shelf.freq", 300.0),
                ("low_shelf.gain", gain),
            ];
            let high = [
                ("high_shelf.on", 1.0),
                ("high_shelf.freq", 1_000.0),
                ("high_shelf.gain", gain),
            ];
            for w in [0.1, 1.0, 5.0] {
                let want = ideal([a * a, a * slope, a], [1.0, slope, a], w);
                check(&low, 300.0 * w, want);
                let want = ideal([a, a * slope, a * a], [a, slope, 1.0], w);
                check(&high, 1_000.0 * w, want);
            }
        }
        for (slope, order) in [(12.0f32, 2), (24.0, 4)] {
            // A Butterworth filter of that order: 3 dB down at the cut, then the slope.
            let want = |w: f64| -10.0 * (1.0 + w.powi(2 * order)).log10();
            for (w, freq) in [(1.0, 80.0), (2.0, 40.0), (0.25, 320.0)] {
                let values = [("high_pass.on", 1.0), ("high_pass.slope", slope)];
                check(&values, freq, want(w));
            }
            for (cut, w) in [(12_000.0f32, 1.0), (1_000.0, 2.0), (1_000.0, 0.25)] {
                let values = [
                    ("low_pass.on", 1.0),
                    ("low_pass.freq", cut),
                    ("low_pass.slope", slope),
                ];
                check(&values, f64::from(cut) * w, want(w));
            }
        }
        check(&[("output", -7.0)], 1_000.0, -7.0);
    }
}

#[test]
fn effects_that_do_nothing_change_no_bit() {
    let mut x = noise(1.0, 6_000);
    // Exact zeros of both signs and a subnormal too.
    x[7] = -0.0;
    x[8] = 0.0;
    x[9] = 1e-40;
    let idle = [
        spec(EffectKind::Eq, &[("band_1.gain", 12.0)]),
        spec(EffectKind::Eq, &[("band_1.on", 1.0), ("low_shelf.on", 1.0)]),
        spec(
            EffectKind::Compressor,
            &[("ratio", 1.0), ("threshold", -60.0)],
        ),
        spec(EffectKind::Delay, &[("mix", 0.0)]),
        spec(EffectKind::Reverb, &[("mix", 0.0)]),
    ];
    let bits = |x: &[f32]| x.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    for channels in [1, 2] {
        let mut chain = Chain::new(RATE, channels, &idle).unwrap();
        assert_eq!(bits(&run(&mut chain, &x)), bits(&x));
        let mut empty = Chain::new(RATE, channels, &[]).unwrap();
        assert_eq!(bits(&run(&mut empty, &x)), bits(&x));
    }
    // Effects that are switched off, whatever they are set to.
    let mut off = [spec(EffectKind::Reverb, &[("mix", 100.0)]); 2];
    off.iter_mut().for_each(|s| s.on = false);
    let mut chain = Chain::new(RATE, 2, &off).unwrap();
    assert_eq!(bits(&run(&mut chain, &x)), bits(&x));
}

/// The reduction the compressor's curve asks for, `x` dB in: the textbook soft knee.
fn compressed(x: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
    let over = x - threshold;
    if 2.0 * over.abs() <= knee && knee > 0.0 {
        x + (1.0 / ratio - 1.0) * (over + knee / 2.0).powi(2) / (2.0 * knee)
    } else if over > 0.0 {
        threshold + over / ratio
    } else {
        x
    }
}

#[test]
fn compressor_settles_on_its_curve_with_one_gain_for_all_channels() {
    for (ratio, knee, makeup) in [(3.0f32, 6.0f32, 0.0f32), (20.0, 0.0, 6.0), (2.0, 24.0, 0.0)] {
        for level in [-40.0f64, -20.0, -18.0, -16.0, -6.0, 0.0] {
            let values = [("ratio", ratio), ("knee", knee), ("makeup", makeup)];
            let mut c = chain(RATE, 2, EffectKind::Compressor, &values);
            let frames = RATE as usize / 2;
            let left = sine(RATE, 1_000.0, 10f64.powf(level / 20.0) as f32, frames);
            // The right is 20 dB lower, and turned down by as much.
            let right: Vec<f32> = left.iter().map(|x| x * 0.1).collect();
            let y = run(&mut c, &[left, right].concat());
            let want = compressed(level, -18.0, ratio.into(), knee.into()) + f64::from(makeup);
            let tail = frames / 2;
            let got = db(level_at(&y[tail..frames], RATE, 1_000.0));
            assert!((got - want).abs() < 0.2, "{level} dB in: {got}, not {want}");
            let got = db(level_at(&y[frames + tail..], RATE, 1_000.0));
            assert!((got - want + 20.0).abs() < 0.2, "right: {got}");
        }
    }
}

#[test]
fn compressor_attack_and_release_take_their_times() {
    let values = [
        ("ratio", 20.0),
        ("knee", 0.0),
        ("attack", 20.0),
        ("release", 200.0),
    ];
    let mut c = chain(RATE, 1, EffectKind::Compressor, &values);
    let half = RATE as usize;
    // Steady levels, so the output shows the gain: full scale, then under the threshold.
    let mut x = vec![1.0f32; half];
    x.resize(2 * half, 0.1);
    let y = run(&mut c, &x);
    let reduction = |i: usize| -db(f64::from(y[i] / x[i]));
    let full = 18.0 * 0.95;
    assert!((reduction(half - 1) - full).abs() < 0.01);
    let ms = |frames: usize| frames as f64 / f64::from(RATE) * 1000.0;
    let done = 1.0 - (-1.0f64).exp();
    let attack = ms((0..half).position(|i| reduction(i) >= full * done).unwrap());
    let release = ms((half..2 * half)
        .position(|i| reduction(i) <= full * (1.0 - done))
        .unwrap());
    assert!((attack - 20.0).abs() < 0.5, "attack {attack} ms");
    assert!((release - 200.0).abs() < 2.0, "release {release} ms");
}

#[test]
fn limiter_never_passes_its_ceiling() {
    for ceiling in [-24.0f32, -1.0, 0.0] {
        let values = [
            ("limiter_on", 1.0),
            ("ceiling", ceiling),
            ("makeup", 24.0),
            ("attack", 200.0),
        ];
        let mut c = chain(RATE, 2, EffectKind::Compressor, &values);
        let mut x = noise(1.0, 20_000);
        // Bursts out of silence, and samples far over full scale.
        x[4_000..6_000].fill(0.0);
        x[6_000] = -16.0;
        x[17_000] = 16.0;
        let y = run(&mut c, &x);
        let most = 10f32.powf(ceiling / 20.0) * (1.0 + 1e-6);
        assert!(peak(&y) <= most, "{} over {most}", peak(&y));
        assert!(peak(&y) > most * 0.99);
    }
}

#[test]
fn delay_echoes_come_on_time_and_at_their_level() {
    // 10 ms of 1 kHz, then nothing; the cut is far above it.
    let time = 4_800;
    let burst = sine(RATE, 1_000.0, 0.5, 480);
    let values = [
        ("time", 100.0),
        ("feedback", 50.0),
        ("high_cut", 20_000.0),
        ("mix", 50.0),
    ];
    let mut x = burst.clone();
    x.resize(5 * time, 0.0);
    let y = run(&mut chain(RATE, 1, EffectKind::Delay, &values), &x);
    assert_eq!(y[..480], burst, "the dry sound stays full");
    for echo in 1..5 {
        let start = echo * time;
        assert_eq!(peak(&y[start - time + 600..=start]), 0.0, "early");
        assert_ne!(y[start + 1], 0.0, "late");
        let got = level_at(&y[start..start + 480], RATE, 1_000.0) / 0.5;
        let want = 0.5f64.powi(echo as i32 - 1);
        assert!(db(got / want).abs() < 0.1, "echo {echo}: {got}");
    }

    // Ping-pong: the left input's echoes alternate, left first, from the middle of the input.
    let mut pair = x.clone();
    pair.extend(vec![0.0; x.len()]);
    let values = [&values[..], &[("ping_pong", 1.0)]].concat();
    let y = run(&mut chain(RATE, 2, EffectKind::Delay, &values), &pair);
    let (left, right) = y.split_at(x.len());
    for echo in 1..5 {
        let at = echo * time..echo * time + 480;
        let (heard, silent) = if echo % 2 == 1 {
            (left, right)
        } else {
            (right, left)
        };
        let got = level_at(&heard[at.clone()], RATE, 1_000.0) / 0.5;
        assert!(db(got / 0.5f64.powi(echo as i32)).abs() < 0.1, "{got}");
        assert_eq!(peak(&silent[at]), 0.0);
    }
}

#[test]
fn delay_cuts_the_highs_a_little_more_each_time() {
    let mut x = sine(RATE, 4_000.0, 0.5, 2_400);
    x.resize(20_000, 0.0);
    let values = [
        ("time", 100.0),
        ("feedback", 95.0),
        ("high_cut", 4_000.0),
        ("mix", 100.0),
    ];
    let y = run(&mut chain(RATE, 1, EffectKind::Delay, &values), &x);
    assert_eq!(peak(&y[..4_800]), 0.0, "a mix of 100 % has no dry sound");
    let echo = |n: usize| level_at(&y[n * 4_800..][..2_400], RATE, 4_000.0) / 0.5;
    assert!((db(echo(1)) + 3.0).abs() < 0.2, "3 dB down at the cut");
    assert!((db(echo(2) / echo(1) / 0.95) + 3.0).abs() < 0.2);
}

/// The time to lose 60 dB, from the slope of the energy still to come (Schroeder) between 5 and
/// 35 dB down.
fn decay_time(x: &[f32], rate: u32) -> f64 {
    let mut left: Vec<f64> = x.iter().map(|x| f64::from(*x).powi(2)).collect();
    for i in (0..left.len() - 1).rev() {
        left[i] += left[i + 1];
    }
    let below = |db: f64| {
        let least = left[0] * 10f64.powf(-db / 10.0);
        left.iter().position(|e| *e < least).unwrap() as f64
    };
    (below(35.0) - below(5.0)) * 2.0 / f64::from(rate)
}

/// Lets the octave around `freq` through.
fn octave(freq: f32) -> EffectSpec {
    let root2 = 2f32.sqrt();
    let values = [
        ("high_pass.on", 1.0),
        ("high_pass.freq", freq / root2),
        ("high_pass.slope", 24.0),
        ("low_pass.on", 1.0),
        ("low_pass.freq", freq * root2),
        ("low_pass.slope", 24.0),
    ];
    spec(EffectKind::Eq, &values)
}

#[test]
fn reverb_dies_away_in_its_decay_time() {
    for (rate, decay, size, damping) in [
        (48_000, 2.0f32, 50.0f32, 50.0f32),
        (44_100, 0.5, 0.0, 0.0),
        (48_000, 1.0, 100.0, 100.0),
        (48_000, 6.0, 100.0, 50.0),
        (192_000, 1.0, 50.0, 50.0),
    ] {
        let values = [
            ("decay", decay),
            ("size", size),
            ("damping", damping),
            ("mix", 100.0),
        ];
        // Decay times are stated around 500 Hz.
        let octave = octave(500.0);
        let reverb = spec(EffectKind::Reverb, &values);
        let mut c = Chain::new(rate, 2, &[reverb, octave]).unwrap();
        let frames = (decay * 1.2 * rate as f32) as usize;
        let mut x = vec![0.0; 2 * frames];
        x[0] = 1.0;
        let y = run(&mut c, &x);
        for y in y.chunks(frames) {
            let got = decay_time(y, rate) / f64::from(decay);
            assert!((got - 1.0).abs() < 0.15, "{values:?} at {rate}: {got}");
        }
    }
}

#[test]
fn reverb_damping_shortens_the_highs() {
    let mut x = vec![0.0; 2 * RATE as usize];
    x[0] = 1.0;
    let mut last = f64::INFINITY;
    for (damping, want) in [(0.0f32, 2.0), (50.0, 1.1), (100.0, 0.5)] {
        let reverb = spec(EffectKind::Reverb, &[("damping", damping), ("mix", 100.0)]);
        let mut c = Chain::new(RATE, 1, &[reverb, octave(5_000.0)]).unwrap();
        let got = decay_time(&run(&mut c, &x), RATE);
        assert!(
            got < last && (got / want - 1.0).abs() < 0.25,
            "{damping} %: {got} s"
        );
        last = got;
    }
}

#[test]
fn reverb_is_stable_for_a_minute_at_its_longest() {
    let values = [
        ("size", 100.0),
        ("decay", 20.0),
        ("damping", 0.0),
        ("mix", 100.0),
    ];
    // The lines are as long in time as at any other rate, and a quarter as many frames to run.
    let rate = 12_000;
    let mut c = chain(rate, 1, EffectKind::Reverb, &values);
    let second = rate as usize;
    let mut x = noise(1.0, 20 * second);
    let loud = peak(&run(&mut c, &x));
    assert!(loud < 8.0, "{loud}");
    x.fill(0.0);
    // 3 dB less each second from here on.
    let mut last = f64::INFINITY;
    for _ in 0..4 {
        let y = run(&mut c, &x[..10 * second]);
        let level = y.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
        assert!(level < last * 0.05, "{level} after {last}");
        last = level;
    }
    assert_eq!(c.faults(), 0);
}

#[test]
fn reverb_width_and_pre_delay() {
    let mut x = vec![0.0; 2 * 24_000];
    x[0] = 1.0;
    let echoes = |width: f32, pre_delay: f32| {
        let values = [("width", width), ("pre_delay", pre_delay), ("mix", 100.0)];
        run(&mut chain(RATE, 2, EffectKind::Reverb, &values), &x)
    };
    let (narrow, wide, late) = (echoes(0.0, 0.0), echoes(100.0, 0.0), echoes(100.0, 200.0));
    let (l, r) = narrow.split_at(24_000);
    assert_eq!(l, r, "no width: both sides the same");
    let (l, r) = wide.split_at(24_000);
    let both: f64 = l.iter().zip(r).map(|(l, r)| f64::from(l * r)).sum();
    let each = |x: &[f32]| x.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>();
    let alike = both / (each(l) * each(r)).sqrt();
    assert!(alike.abs() < 0.3, "sides {alike} alike");
    assert!(db((each(l) / each(r)).sqrt()).abs() < 3.0);
    assert_eq!(late[..9_600], [0.0; 9_600]);
    assert_eq!(late[9_600..24_000], wide[..14_400]);
}

/// One of each effect, everything in use.
fn busy() -> [EffectSpec; 4] {
    [
        spec(
            EffectKind::Eq,
            &[
                ("high_pass.on", 1.0),
                ("low_shelf.on", 1.0),
                ("low_shelf.gain", 6.0),
                ("band_2.on", 1.0),
                ("band_2.gain", -9.0),
                ("high_shelf.on", 1.0),
                ("high_shelf.gain", 4.0),
                ("low_pass.on", 1.0),
                ("low_pass.slope", 24.0),
            ],
        ),
        spec(
            EffectKind::Compressor,
            &[("threshold", -30.0), ("makeup", 6.0), ("limiter_on", 1.0)],
        ),
        spec(EffectKind::Delay, &[("time", 11.0), ("ping_pong", 1.0)]),
        spec(EffectKind::Reverb, &[]),
    ]
}

#[test]
fn the_block_size_changes_nothing() {
    // A pair, and a pair with one channel over.
    for channels in [2, 3] {
        let frames = 3_000;
        let play = |blocks: &[usize]| {
            let mut c = Chain::new(RATE, channels, &busy()).unwrap();
            let mut x = noise(0.5, channels * 4 * frames);
            // Changes fall on fixed frames, some inside a tick, and are glided or crossfaded over.
            for (i, part) in x.chunks_mut(channels * frames).enumerate() {
                run_in(&mut c, part, blocks);
                match i {
                    0 => {
                        assert!(c.set(0, param(EffectKind::Eq, "band_2.freq"), 3_000.0));
                        assert!(c.set(1, param(EffectKind::Compressor, "ratio"), 9.0));
                        assert!(c.set(2, param(EffectKind::Delay, "time"), 17.0));
                        assert!(c.set(3, param(EffectKind::Reverb, "size"), 80.0));
                    }
                    1 => assert!(c.set_on(2, false) && c.set_on(0, false)),
                    _ => assert!(c.set_on(2, true)),
                }
            }
            x
        };
        let want = play(&[64]);
        for blocks in [&[1][..], &[63], &[512], &[1, 200, 64, 7, 1_024, 63]] {
            assert_eq!(play(blocks), want, "{channels} channels, blocks {blocks:?}");
        }
    }
}

/// The reverb works on many frames at once, but never on more than its shortest line holds: at the
/// lowest rates that is less than a block, and changes with the room's size.
#[test]
fn a_reverb_at_any_rate_sounds_the_same_in_any_block_size() {
    for rate in [100, 1_000, 8_000, 44_100] {
        let play = |blocks: &[usize]| {
            let mut c = chain(rate, 3, EffectKind::Reverb, &[("mix", 100.0)]);
            let mut x = noise(0.5, 3 * 5 * 4_000);
            for (part, (size, pre_delay)) in x.chunks_mut(3 * 4_000).zip([
                (50.0, 20.0),
                (0.0, 200.0),
                (100.0, 0.0),
                // The other way before it is there.
                (0.0, 100.0),
                (30.0, 7.0),
            ]) {
                assert!(c.set(0, param(EffectKind::Reverb, "size"), size));
                assert!(c.set(0, param(EffectKind::Reverb, "pre_delay"), pre_delay));
                run_in(&mut c, part, blocks);
            }
            assert_eq!(c.faults(), 0);
            x
        };
        let want = play(&[1]);
        assert!(peak(&want) > 0.01, "rate {rate}");
        for blocks in [
            &[2][..],
            &[16],
            &[32],
            &[64],
            &[512],
            &[3, 200, 9, 31, 1_024],
        ] {
            assert!(play(blocks) == want, "rate {rate}, blocks {blocks:?}");
        }
    }
}

/// The delay works on many frames at once, but reads none before it is written: a short time is
/// fewer frames than a block, down to two. While the time moves it also reads between frames.
#[test]
fn a_delay_at_any_rate_sounds_the_same_in_any_block_size() {
    for (rate, channels) in [(100, 2), (1_000, 3), (48_000, 1), (48_000, 2)] {
        let play = |blocks: &[usize]| {
            let set = [("mix", 100.0), ("feedback", 90.0), ("time", 1.0)];
            let mut c = chain(rate, channels, EffectKind::Delay, &set);
            let mut x = noise(0.5, channels * 6 * 3_000);
            for (i, (part, time)) in (x.chunks_mut(channels * 3_000))
                .zip([1.0, 3.0, 0.0, 40.0, 1.3, 700.0])
                .enumerate()
            {
                assert!(c.set(0, param(EffectKind::Delay, "time"), time));
                let crossed = f32::from(u8::from(i % 2 == 1));
                assert!(c.set(0, param(EffectKind::Delay, "ping_pong"), crossed));
                run_in(&mut c, part, blocks);
            }
            assert_eq!(c.faults(), 0);
            x
        };
        let want = play(&[1]);
        assert!(peak(&want) > 0.01, "rate {rate}");
        for blocks in [&[2][..], &[16], &[32], &[64], &[3, 200, 9, 31, 1_024]] {
            assert!(play(blocks) == want, "rate {rate}, blocks {blocks:?}");
        }
    }
}

/// The equaliser works on its stages two by two, and leaves out those that do nothing: which other
/// stages are on, and how many, changes nothing about what a stage does.
#[test]
fn an_eq_stage_sounds_the_same_whichever_flat_ones_are_on_beside_it() {
    let x = noise(0.5, 3 * 5_000);
    let play = |flat: &[(&str, f32)]| {
        let mut set = vec![("band_2.on", 1.0), ("band_2.gain", 9.0)];
        set.extend_from_slice(flat);
        let mut c = chain(RATE, 3, EffectKind::Eq, &set);
        let mut y = x.clone();
        run_in(&mut c, &mut y, &[64, 7]);
        y
    };
    let want = play(&[]);
    assert_ne!(want, x);
    let flat = [
        ("low_shelf.on", 1.0),
        ("band_1.on", 1.0),
        ("band_3.on", 1.0),
        ("high_shelf.on", 1.0),
    ];
    for n in 1..=flat.len() {
        assert!(play(&flat[..n]) == want, "{n} flat stages");
    }
}

/// A band set flat still holds sound: it rings out in full, also where the other channels have none
/// left, and is left out only then.
#[test]
fn an_eq_band_set_flat_rings_out_whatever_the_other_channels_hold() {
    let play = |channels: usize| {
        let set = [("freq", 60.0), ("gain", 24.0), ("q", 18.0), ("on", 1.0)]
            .map(|(name, v)| (format!("band_1.{name}"), v));
        let set: Vec<_> = set.iter().map(|(name, v)| (name.as_str(), *v)).collect();
        let mut c = chain(RATE, channels, EffectKind::Eq, &set);
        // Sound in the first channel only, which stops as the band goes flat.
        let mut sound = noise(0.5, 4_000);
        sound.resize(channels * 4_000, 0.0);
        run_in(&mut c, &mut sound, &[64]);
        assert!(c.set(0, param(EffectKind::Eq, "band_1.gain"), 0.0));
        let mut rest = vec![0.0; channels * 8_000];
        run_in(&mut c, &mut rest, &[64]);
        rest.truncate(8_000);
        rest
    };
    let want = play(1);
    assert!(peak(&want[4_000..]) > 1e-4, "it rings");
    for channels in [2, 3] {
        assert!(play(channels) == want, "{channels} channels");
    }
}

/// Sending any parameter from one end to the other, and back, never makes a step between two samples
/// larger than the largest there is with the parameter resting at either end times this...
const STEP_RATIO: f32 = 1.5;
/// ...plus this (the sine itself steps by 0.0144).
const STEP_EXTRA: f32 = 0.01;

#[test]
fn a_gliding_parameter_never_clicks() {
    let x = sine(RATE, 440.0, 0.25, 3 * 14_400);
    for mut base in busy() {
        if base.kind == EffectKind::Eq {
            // Every stage in use.
            for (i, p) in base.kind.params().iter().enumerate() {
                if p.name.ends_with("on") {
                    assert!(base.set(i, 1.0));
                } else if p.name.ends_with("gain") {
                    assert!(base.set(i, -6.0));
                }
            }
        }
        for (i, p) in base.kind.params().iter().enumerate() {
            // The slowest glide, a cut-off going all the way, takes 250 ms; most take 50.
            let slow = p.name.contains("pass") || p.name == "low_cut";
            let frames = if slow { 14_400 } else { 4_800 };
            let x = &x[..3 * frames];
            let at = |v: f32| {
                let mut s = base;
                assert!(s.set(i, v));
                Chain::new(RATE, 1, &[s]).unwrap()
            };
            let resting = [p.min, p.max].map(|v| largest_step(&run(&mut at(v), x)[2_400..]));
            let mut c = at(p.min);
            let mut y = run(&mut c, &x[..frames]);
            assert!(c.set(0, i, p.max));
            y.extend(run(&mut c, &x[frames..2 * frames]));
            assert!(c.set(0, i, p.min));
            y.extend(run(&mut c, &x[2 * frames..]));
            let step = largest_step(&y[2_400..]);
            let most = resting[0].max(resting[1]) * STEP_RATIO + STEP_EXTRA;
            assert!(step <= most, "{}: a step of {step}, over {most}", p.name);
        }
    }
}

#[test]
fn switching_an_effect_crossfades_and_brings_it_back_empty() {
    let x = sine(RATE, 440.0, 0.25, 14_400);
    // Turned upside down in effect: a mix of 100 % with a delay of about half a period.
    let values = [("time", 1.0), ("mix", 100.0), ("feedback", 0.0)];
    let mut c = chain(RATE, 1, EffectKind::Delay, &values);
    let mut y = run(&mut c, &x[..4_800]);
    assert!(c.set_on(0, false));
    y.extend(run(&mut c, &x[4_800..9_600]));
    assert!(c.set_on(0, true));
    y.extend(run(&mut c, &x[9_600..]));
    assert!(
        largest_step(&y[100..]) < 0.02,
        "{}",
        largest_step(&y[100..])
    );
    // 5 ms is 240 frames.
    assert_ne!(y[4_800 + 230], x[4_800 + 230]);
    assert_eq!(y[4_800 + 240..9_600], x[4_800 + 240..9_600]);

    // An echo held when the effect went out does not come back with it.
    let mut c = chain(RATE, 1, EffectKind::Delay, &[("mix", 100.0)]);
    run(&mut c, &noise(1.0, 4_800));
    let silence = [0.0; 48_000];
    assert!(c.set_on(0, false));
    run(&mut c, &silence[..480]);
    assert!(c.set_on(0, true));
    assert_eq!(peak(&run(&mut c, &silence)), 0.0);
}

#[test]
fn the_tail_ends_when_it_is_quiet_or_after_a_minute() {
    let quiet_after = |c: &mut Chain, most: usize| {
        (0..most / 480).position(|_| {
            run(c, &[0.0; 480]);
            c.is_quiet()
        })
    };
    // A lone echo at 500 ms: silence before it is not the end.
    let mut c = chain(
        RATE,
        1,
        EffectKind::Delay,
        &[("time", 500.0), ("feedback", 0.0), ("mix", 100.0)],
    );
    run(&mut c, &[0.0; 48_000]);
    assert!(!c.is_quiet(), "the input goes on");
    run(&mut c, &noise(1.0, 480));
    c.end_input();
    let after = quiet_after(&mut c, 96_000).unwrap() * 10;
    assert!((1_000..=1_030).contains(&after), "{after} ms");

    // Two delays one after the other hold the sound twice as long.
    let twice = [spec(
        EffectKind::Delay,
        &[("time", 500.0), ("feedback", 0.0), ("mix", 100.0)],
    ); 2];
    let mut c = Chain::new(RATE, 1, &twice).unwrap();
    run(&mut c, &noise(1.0, 480));
    c.end_input();
    let after = quiet_after(&mut c, 144_000).unwrap() * 10;
    assert!(after >= 2_000, "{after} ms");

    // Nothing that holds sound: over at once, or as soon as a filter has rung.
    let mut c = Chain::new(RATE, 1, &[]).unwrap();
    run(&mut c, &noise(1.0, 480));
    c.end_input();
    assert_eq!(quiet_after(&mut c, 4_800), Some(0));

    // Echoes that hardly fade end after a minute; a new start clears it all.
    let values = [
        ("time", 2_000.0),
        ("feedback", 95.0),
        ("high_cut", 20_000.0),
    ];
    let mut c = chain(8_000, 1, EffectKind::Delay, &values);
    run(&mut c, &sine(8_000, 100.0, 1.0, 8_000));
    c.end_input();
    run(&mut c, &vec![0.0; 60 * 8_000 - 1]);
    assert!(!c.is_quiet());
    run(&mut c, &[0.0]);
    assert!(c.is_quiet());
    c.reset();
    assert!(!c.is_quiet());
    assert_eq!(peak(&run(&mut c, &[0.0; 20_000])), 0.0);
}

#[test]
fn after_a_reset_a_chain_plays_as_a_new_one() {
    let x = noise(0.5, 2 * 5_000);
    let mut c = Chain::new(RATE, 2, &busy()).unwrap();
    // Leaves it inside a tick, with a value on its way.
    let size = param(EffectKind::Reverb, "size");
    run(&mut c, &x);
    assert!(c.set(3, size, 70.0));
    run(&mut c, &x[..2 * 77]);
    c.reset();
    let mut specs = busy();
    assert!(specs[3].set(size, 70.0));
    let mut new = Chain::new(RATE, 2, &specs).unwrap();
    assert_eq!(run(&mut c, &x), run(&mut new, &x));
}

#[test]
fn no_value_and_no_sample_upsets_an_effect() {
    let bad = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
    ];
    for kind in EffectKind::ALL {
        for (i, p) in kind.params().iter().enumerate() {
            assert!(p.min <= p.default && p.default <= p.max, "{}", p.name);
            for v in bad.into_iter().chain([p.min, p.max, 0.0, 15.0]) {
                let clean = p.clean(v);
                assert!((p.min..=p.max).contains(&clean), "{} {v}: {clean}", p.name);
            }
            assert_eq!(p.clean(f32::NAN), p.default);
            assert_eq!(p.clean(f32::NEG_INFINITY), p.min);
            assert_eq!(p.clean(f32::INFINITY), p.max);
            assert_eq!(kind.param(p.name), Some(i));
        }
        for channels in [2, 3] {
            for rate in [1, 8_000, 48_000, 384_000] {
                let mut c = Chain::new(rate, channels, &[EffectSpec::new(kind)]).unwrap();
                let mut x = noise(16.0, channels * 128);
                for v in bad.into_iter().chain([0.0]) {
                    // Each parameter alone, then all of them together.
                    for i in 0..kind.params().len() {
                        assert!(c.set(0, i, v));
                        run_in(&mut c, &mut x, &[512]);
                        assert!(peak(&x) <= OUTPUT_LIMIT);
                    }
                    x = noise(16.0, channels * 1_024);
                    run_in(&mut c, &mut x, &[512]);
                    assert!(peak(&x) <= OUTPUT_LIMIT, "{kind:?} at {v}");
                }
                assert_eq!(c.faults(), 0, "{kind:?}");
            }
        }
    }

    // Samples that are not numbers are silence, are counted, and leave nothing behind.
    let mut c = Chain::new(RATE, 2, &busy()).unwrap();
    let mut same = Chain::new(RATE, 2, &busy()).unwrap();
    let mut x = noise(0.5, 2 * 4_800);
    let mut y = x.clone();
    for (i, v) in [(100, f32::NAN), (101, f32::INFINITY), (9_000, f32::NAN)] {
        x[i] = v;
        y[i] = 0.0;
    }
    assert_eq!(run(&mut c, &x), run(&mut same, &y));
    assert_eq!((c.faults(), same.faults()), (3, 0));
    // Loud ones are held to the limit, by a chain with nothing in it too.
    let mut empty = Chain::new(RATE, 1, &[]).unwrap();
    assert_eq!(run(&mut empty, &[1e30, -17.0, 3.0]), [16.0, -16.0, 3.0]);
}

#[test]
fn what_cannot_be_built_or_reached_is_refused() {
    let eq = EffectSpec::new(EffectKind::Eq);
    let build = |rate, channels, n| Chain::new(rate, channels, &vec![eq; n]).err();
    let delays = [EffectSpec::new(EffectKind::Delay); MAX_EFFECTS];
    let widest = Chain::new(384_000, 64, &delays).err();
    assert_eq!(widest, Some(BuildError::TooMuchMemory));
    assert!(Chain::new(96_000, 24, &delays).is_ok());
    assert_eq!(build(0, 2, 1), Some(BuildError::SampleRate));
    assert_eq!(build(384_001, 2, 1), Some(BuildError::SampleRate));
    assert_eq!(build(RATE, 0, 1), Some(BuildError::Channels));
    assert_eq!(build(RATE, 65, 1), Some(BuildError::Channels));
    assert_eq!(
        build(RATE, 2, MAX_EFFECTS + 1),
        Some(BuildError::TooManyEffects)
    );
    let mut widest = Chain::new(RATE, 64, &busy()).unwrap();
    assert!(!widest.set(4, 0, 1.0) && !widest.set(0, 29, 1.0) && !widest.set_on(4, true));
    run(&mut widest, &noise(1.0, 64 * 200));
    // Buffers smaller than announced: what is there is processed.
    widest.process(&mut [], 0, 64);
    widest.process(&mut [0.5; 100], 64, 64);
    widest.process(&mut [0.5; 100], 64, 1_000);
    fn sent<T: Send>(_: &T) {}
    sent(&widest);
}

/// Every call the audio thread makes, on every kind of path, without touching the allocator
/// (`run_in` checks `process` everywhere else).
#[test]
fn no_allocation_on_the_audio_thread() {
    let mut c = Chain::new(RATE, 2, &busy()).unwrap();
    let mut x = noise(0.9, 2 * 1_000);
    x[500] = f32::NAN;
    no_alloc(|| {
        c.process(&mut x, 1_000, 1_000);
        for effect in 0..4 {
            c.set(effect, 1, 5.0);
            c.process(&mut x, 1_000, TICK_FRAMES + 1);
            c.set_on(effect, false);
            c.process(&mut x, 1_000, 500);
            c.set_on(effect, true);
        }
        c.process(&mut x, 1_000, 1_000);
        c.end_input();
        c.process(&mut x, 1_000, 1_000);
        c.is_quiet();
        c.reset();
        c.process(&mut x, 1_000, 1_000);
    });
}

/// While an equaliser's parameter moves, and after, the peak stays under this much more than the
/// largest settled one: at the old value, at the new one, and for a frequency that passes the
/// sound's own on its way, there too.
const PEAK_MARGIN: f32 = 1.1;

#[test]
fn eq_changes_never_burst() {
    let band = |n: usize, freq: f32, gain: f32, q: f32| {
        vec![
            (format!("band_{n}.on"), 1.0),
            (format!("band_{n}.freq"), freq),
            (format!("band_{n}.gain"), gain),
            (format!("band_{n}.q"), q),
        ]
    };
    let group = |name: &str, freq: f32, last: &str, v: f32| {
        vec![
            (format!("{name}.on"), 1.0),
            (format!("{name}.freq"), freq),
            (format!("{name}.{last}"), v),
        ]
    };
    // What is set, the parameter that moves, its two values (tried both ways), and the sound.
    type Case = (Vec<(String, f32)>, String, f32, f32, f32);
    let mut cases: Vec<Case> = Vec::new();
    for (n, f) in [(1, 79.0f32), (2, 789.0), (3, 2_467.0), (4, 5_923.0)] {
        for (gain, q) in [(12.0, 10.0), (24.0, 18.0), (-24.0, 10.0)] {
            cases.push((band(n, f, gain, 1.0), format!("band_{n}.q"), q, 1.0, f));
        }
        cases.push((
            band(n, f, 0.0, 18.0),
            format!("band_{n}.gain"),
            24.0,
            -24.0,
            f,
        ));
        cases.push((
            band(n, f, 0.0, 1.0),
            format!("band_{n}.gain"),
            24.0,
            0.0,
            f * 1.1,
        ));
        cases.push((
            band(n, f, 24.0, 4.0),
            format!("band_{n}.freq"),
            f,
            f * 3.0,
            f,
        ));
        cases.push((band(n, f, 24.0, 18.0), format!("band_{n}.on"), 1.0, 0.0, f));
    }
    for (name, f) in [("low_shelf", 98.7f32), ("high_shelf", 7_901.0)] {
        for sound in [f * 0.5, f, f * 2.0] {
            let gain = format!("{name}.gain");
            cases.push((group(name, f, "gain", 0.0), gain, 24.0, -24.0, sound));
            for level in [24.0, -24.0] {
                let freq = format!("{name}.freq");
                cases.push((
                    group(name, f, "gain", level),
                    freq,
                    f * 0.25,
                    f * 2.0,
                    sound,
                ));
            }
        }
    }
    for (name, f) in [("high_pass", 79.0f32), ("low_pass", 11_839.0)] {
        for sound in [f * 0.5, f, f * 1.5] {
            for slope in [12.0, 24.0] {
                let set = group(name, f, "slope", slope);
                cases.push((set.clone(), format!("{name}.on"), 1.0, 0.0, sound));
                let freq = format!("{name}.freq");
                cases.push((set.clone(), freq.clone(), f * 0.25, f * 1.5, sound));
                cases.push((set, freq, 20.0, 20_000.0, sound));
            }
            let slope = format!("{name}.slope");
            cases.push((group(name, f, "slope", 12.0), slope, 12.0, 24.0, sound));
        }
    }
    // Shared out evenly: a high rate takes four times as long as a low one.
    let all: Vec<_> = [44_100u32, 96_000, 192_000]
        .into_iter()
        .flat_map(|rate| cases.iter().map(move |case| (rate, case)))
        .collect();
    let check = &|share: usize| {
        let mut failed = Vec::new();
        for (rate, (set, moved, a, b, sound)) in all.iter().skip(share).step_by(4) {
            let rate = *rate;
            let i = param(EffectKind::Eq, moved);
            let at = |v: f32| {
                let mut s = EffectSpec::new(EffectKind::Eq);
                for (name, v) in set {
                    assert!(s.set(param(EffectKind::Eq, name), *v));
                }
                assert!(s.set(i, v));
                Chain::new(rate, 1, &[s]).unwrap()
            };
            // Long enough for the narrowest band to settle; the other filters need a third of it.
            let waves = if moved.starts_with("band") {
                30.0
            } else {
                10.0
            };
            let frames = (waves * rate as f32 / sound).max(0.05 * rate as f32) as usize;
            let x = sine(rate, f64::from(*sound), 0.05, 4 * frames);
            let settled = |v: f32| peak(&run(&mut at(v), &x)[2 * frames..]);
            let mut most = settled(*a).max(settled(*b));
            if moved.ends_with("freq") && (a.min(*b)..=a.max(*b)).contains(sound) {
                most = most.max(settled(*sound));
            }
            for (from, to) in [(*a, *b), (*b, *a)] {
                // Set once; dragged there and back over and over; and faded there slowly.
                for way in 0..3 {
                    let mut c = at(from);
                    run(&mut c, &x[..2 * frames]);
                    let mut y = x[2 * frames..].to_vec();
                    if way == 0 {
                        assert!(c.set(0, i, to));
                    }
                    let ticks = y.len() / TICK_FRAMES;
                    for (n, part) in y.chunks_mut(TICK_FRAMES).enumerate() {
                        // Turns round 70 times a second.
                        let turns = n * TICK_FRAMES * 70 / rate as usize;
                        let v = match way {
                            0 => to,
                            1 if turns.is_multiple_of(2) => to,
                            1 => from,
                            _ => from + (to - from) * (n as f32 / ticks as f32),
                        };
                        assert!(c.set(0, i, v));
                        run_in(&mut c, part, &[TICK_FRAMES]);
                    }
                    let got = peak(&y) / most;
                    if got > PEAK_MARGIN {
                        failed.push(format!(
                            "{moved} {from} to {to}, way {way}, {sound} Hz at {rate}: {got:.2}"
                        ));
                    }
                }
            }
        }
        failed
    };
    let failed: Vec<String> = std::thread::scope(|threads| {
        let runs = [0, 1, 2, 3].map(|share| threads.spawn(move || check(share)));
        runs.into_iter().flat_map(|r| r.join().unwrap()).collect()
    });
    assert!(failed.is_empty(), "{}: {failed:#?}", failed.len());
}

/// Switching an effect off, or shortening its delay, takes nothing from the time the effects after it
/// still hold sound for.
#[test]
fn a_tail_goes_on_when_an_earlier_effect_goes_away() {
    let reverb = [("pre_delay", 200.0), ("mix", 100.0)];
    let first = [("time", 1_000.0), ("feedback", 0.0), ("mix", 100.0)];
    let second = [("time", 2_000.0), ("feedback", 0.0), ("mix", 100.0)];
    let second = spec(EffectKind::Delay, &second);
    for (first, off) in [
        (spec(EffectKind::Reverb, &reverb), true),
        (spec(EffectKind::Delay, &first), false),
    ] {
        let mut c = Chain::new(RATE, 1, &[first, second]).unwrap();
        run(&mut c, &noise(0.5, 4_800));
        c.end_input();
        let mut quiet_at = None;
        let mut last_loud = 0;
        for block in 0..1_000 {
            if block == 50 {
                let time = param(EffectKind::Delay, "time");
                assert!(if off {
                    c.set_on(0, false)
                } else {
                    c.set(0, time, 1.0)
                });
            }
            if peak(&run(&mut c, &[0.0; 480])) >= 3.2e-5 {
                last_loud = block;
            }
            if c.is_quiet() && quiet_at.is_none() {
                quiet_at = Some(block);
            }
        }
        let quiet_at = quiet_at.unwrap();
        assert!(
            quiet_at > last_loud,
            "quiet at {quiet_at}0 ms, heard at {last_loud}0 ms"
        );
        assert!(last_loud > 200);
    }
}

/// A new length moves the read position; it never jumps. Heard wet only, where a jump is a step of
/// up to the sound's whole height.
#[test]
fn a_new_delay_or_room_never_jumps() {
    let sound = sine(RATE, 440.0, 0.25, 2 * 48_000);
    for (kind, name, from, to, pitch) in [
        (EffectKind::Delay, "time", 350.0, 100.4, 2.5),
        (EffectKind::Delay, "time", 100.4, 350.0, 2.5),
        (EffectKind::Reverb, "size", 100.0, 0.0, 6.0),
        (EffectKind::Reverb, "size", 0.0, 100.0, 2.5),
    ] {
        let mut c = chain(RATE, 1, kind, &[(name, from), ("mix", 100.0)]);
        // A reverb's tail alone: the room's echoes would add up differently at each size.
        let mut x = sound.clone();
        if kind == EffectKind::Reverb {
            x[48_000..].fill(0.0);
        }
        // The slope of the sound at `pitch` times its own, which moving may give it.
        let mut y = run(&mut c, &x[..48_000]);
        let most = peak(&y) * (2.0 * PI * 440.0 * pitch / f64::from(RATE)) as f32;
        assert!(c.set(0, param(kind, name), to));
        y.extend(run(&mut c, &x[48_000..]));
        let step = largest_step(&y[40_000..]);
        assert!(step <= most, "{name} {from} to {to}: {step}, over {most}");
    }
}
