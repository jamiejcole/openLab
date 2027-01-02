// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Seek (a click in a cue's waveform moves where it plays, CUE-05 load to time): rendered
//! offline at 8 kHz on a ramp file whose every sample names its frame, so what is heard after a
//! move shows where in the file it comes from.

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, Outcome, Request, RuntimeChange, ServerMessage, TransportAction,
    WireBrokenReason, WireCueState, WireWarning,
};
use openlab_core::{ContinueMode, CueKind, CueState, FadeCurve, FadeSpec, GroupMode, ScrubOf};
use openlab_engine::control::offline::OfflineShow;

/// The crossfade a move plays (10 ms at 8 kHz).
const XFADE: usize = 80;

/// Sends the seek; returns what was broadcast since the last call that took the outbound
/// messages, the seek's own reports included.
fn seek(s: &mut OfflineShow, n: u128, seconds: f64) -> Vec<ServerMessage> {
    s.transport(TransportAction::Seek {
        cue: id(n),
        position: seconds,
    });
    s.take_outbound()
}

/// The file frame a ramp sample names (sample `i` of `ramp` is `(i + 1) / 2^20`); `None` for
/// silence.
fn frame(v: f32) -> Option<f64> {
    (v != 0.0).then(|| f64::from(v) * 1_048_576.0 - 1.0)
}

/// Asserts output samples `from..to` play file frames `first..` one after another, exactly.
fn plays_from(ch: &[f32], from: usize, to: usize, first: f64) {
    for (k, i) in (from..to).enumerate() {
        let got = frame(ch[i]);
        assert!(
            got.is_some_and(|f| (f - (first + k as f64)).abs() < 0.01),
            "sample {i}: heard {got:?}, wanted file frame {}",
            first + k as f64
        );
    }
}

/// Where a move's crossfade begins: the sample before the first one after `from` that does
/// not continue the file (on its first sample the moved voice is still silent).
fn jump(ch: &[f32], from: usize) -> usize {
    (from + 1..ch.len())
        .find(|&i| match (frame(ch[i - 1]), frame(ch[i])) {
            (Some(a), Some(b)) => (b - a - 1.0).abs() > 0.01,
            _ => true,
        })
        .unwrap()
        - 1
}

/// The largest step between two output samples in `from..to`: no click is bigger than the
/// crossfade's share of the jump.
/// [`jump`] for a voice looping its first `len` frames since its first sample: where the move
/// out of the loop's passes begins, at or after `from`.
fn loop_jump(ch: &[f32], from: usize, len: usize) -> usize {
    let first = first_nonzero(ch).unwrap();
    (from..ch.len())
        .find(|&i| {
            let want = ((i - first) % len) as f64;
            frame(ch[i]).is_none_or(|f| (f - want).abs() > 0.01)
        })
        .unwrap()
        - 1
}

fn largest_step(ch: &[f32], from: usize, to: usize) -> f32 {
    ch[from..to]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

fn states_of(msgs: &[ServerMessage], n: u128) -> Vec<WireCueState> {
    states(msgs, id(n)).into_iter().map(|(s, _)| s).collect()
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

#[test]
fn idle_cue_click_loads_at_the_point_and_go_plays_from_there() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    let msgs = seek(&mut s, 1, 0.5);
    assert_eq!(states_of(&msgs, 1), vec![WireCueState::Loaded]);
    s.run(BLOCK * 4);
    assert!(
        s.channel(0).iter().all(|&v| v == 0.0),
        "a load plays nothing"
    );
    let at = start(&mut s, 1) as usize;
    s.run(800);
    let ch = s.channel(0);
    // From the point clicked, on the start sample.
    assert_eq!(first_nonzero(&ch), Some(at));
    plays_from(&ch, at, at + 700, 4000.0);
}

#[test]
fn playing_cue_click_jumps_there_and_plays_on_without_a_stop_or_a_click() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    s.take_outbound();
    let clicked = s.now() as usize;
    let msgs = seek(&mut s, 1, 0.75);
    s.run(1200);
    let msgs = [msgs, s.take_outbound()].concat();
    // No stop, no restart: the cue stays running all along.
    assert!(states_of(&msgs, 1).is_empty(), "{:?}", states_of(&msgs, 1));
    assert_eq!(state(&s, 1), CueState::Running);
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    // The old point played on until the move, at most a couple of blocks after the click.
    plays_from(&ch, at, swap, 0.0);
    assert!(
        swap >= clicked && swap <= clicked + 3 * BLOCK as usize,
        "{swap} {clicked}"
    );
    // After the crossfade the file plays on from the point clicked, sample for sample.
    plays_from(&ch, swap + XFADE, swap + 1000, 6000.0 + XFADE as f64);
    // The crossfade moves at most its share of the jump per sample: no click.
    let leap = (6000.0 - (swap - at) as f32) / 1_048_576.0;
    let step = largest_step(&ch, at, swap + 1000);
    assert!(step <= 2.0 * leap / XFADE as f32, "{step} vs {leap}");
    // The play line is at the point too, and moves on with the sound.
    let items: Vec<(f64, f64)> = msgs
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Progress { items, .. } => {
                items.first().and_then(|i| Some((i.elapsed, i.position?)))
            }
            _ => None,
        })
        .collect();
    let (elapsed, last) = *items.last().unwrap();
    assert!((0.75..0.95).contains(&last), "{items:?}");
    // Elapsed goes on from the point too (no slices: the same as the file position).
    assert!((elapsed - last).abs() < 0.001, "{items:?}");
}

#[test]
fn auto_follow_after_a_click_fires_once_at_the_new_end() {
    let path = wav(&ramp(8000));
    let tone = wav(&dc(4000, 0.5));
    let mut first = audio(1, &path, 0);
    first.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![first, audio(2, &tone, 1)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    seek(&mut s, 1, 0.9);
    s.run(9000);
    let msgs = s.take_outbound();
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    // 800 frames were left from 0.9 s: the next cue starts as the moved sound ends.
    let followed = first_nonzero(&s.channel(1)).unwrap();
    assert_eq!(followed, swap + 800);
    assert_eq!(last_nonzero(&ch), Some(swap + 799));
    // Once: never again at the old end (8000 frames after the start).
    let runs = states_of(&msgs, 2)
        .into_iter()
        .filter(|s| *s == WireCueState::PreWaiting)
        .count();
    assert_eq!(runs, 1);
}

#[test]
fn paused_cue_click_moves_the_point_stays_paused_and_resume_plays_from_there() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    start(&mut s, 1);
    s.run(800);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(400);
    s.take_outbound();
    let msgs = seek(&mut s, 1, 0.5);
    let quiet_from = s.now() as usize;
    s.run(800);
    assert!(states_of(&[msgs, s.take_outbound()].concat(), 1).is_empty());
    assert_eq!(state(&s, 1), CueState::Paused);
    let ch = s.channel(0);
    assert!(
        ch[quiet_from..].iter().all(|&v| v == 0.0),
        "nothing plays while paused"
    );
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(800);
    let ch = s.channel(0);
    // Its first sample is the fade-in's silent one.
    assert_eq!(
        first_nonzero(&ch[resumed..]).map(|i| i + resumed),
        Some(resumed + 1)
    );
    // It fades in over the crossfade from the point, then plays on from there.
    plays_from(&ch, resumed + XFADE, resumed + 700, 4000.0 + XFADE as f64);
    assert!(ch[resumed] < ch[resumed + XFADE - 1]);
}

#[test]
fn click_in_a_later_slice_while_a_slice_loops_plays_from_there() {
    // Loop 0..800 until devamped, then 800..1600 once.
    let path = wav(&ramp(1600));
    let looped = with_slices(audio(1, &path, 0), &[(secs(800), 0)], 1);
    let mut s = show(workspace(vec![looped]));
    start(&mut s, 1);
    s.run(2000);
    let clicked = s.now() as usize;
    seek(&mut s, 1, secs(1200));
    s.run(1200);
    let ch = s.channel(0);
    let swap = loop_jump(&ch, clicked, 800);
    plays_from(&ch, swap + XFADE, swap + 400, 1200.0 + XFADE as f64);
    // It ends at the file's end: the loop it left is not heard again.
    assert_eq!(last_nonzero(&ch), Some(swap + 399));
    assert_eq!(state(&s, 1), CueState::Idle);
}

#[test]
fn click_inside_a_looping_slice_plays_from_there_and_keeps_looping() {
    let path = wav(&ramp(1600));
    let looped = with_slices(audio(1, &path, 0), &[(secs(800), 0)], 1);
    let mut s = show(workspace(vec![looped]));
    start(&mut s, 1);
    s.run(1000);
    let clicked = s.now() as usize;
    seek(&mut s, 1, secs(400));
    s.run(3000);
    let ch = s.channel(0);
    let swap = loop_jump(&ch, clicked, 800);
    plays_from(&ch, swap + XFADE, swap + 400, 400.0 + XFADE as f64);
    // Then the loop again, from its start, every pass: never once only.
    plays_from(&ch, swap + 400, swap + 1200, 0.0);
    plays_from(&ch, swap + 1200, swap + 2000, 0.0);
    assert_eq!(state(&s, 1), CueState::Running);
}

#[test]
fn click_inside_a_slice_played_three_times_plays_that_pass_then_the_other_two() {
    // 0..800 three times, then 800..1600 once.
    let path = wav(&ramp(1600));
    let sliced = with_slices(audio(1, &path, 0), &[(secs(800), 3)], 1);
    let mut s = show(workspace(vec![sliced]));
    s.run(BLOCK);
    seek(&mut s, 1, secs(400));
    let at = start(&mut s, 1) as usize;
    s.run(4000);
    let ch = s.channel(0);
    plays_from(&ch, at, at + 400, 400.0);
    plays_from(&ch, at + 400, at + 1200, 0.0);
    plays_from(&ch, at + 1200, at + 2000, 0.0);
    plays_from(&ch, at + 2000, at + 2800, 800.0);
    assert_eq!(last_nonzero(&ch), Some(at + 2799));
}

#[test]
fn click_outside_the_trims_plays_from_the_nearest_trim() {
    let path = wav(&ramp(8000));
    let mut c = audio(1, &path, 0);
    if let CueKind::Audio {
        start_time,
        end_time,
        ..
    } = &mut c.kind
    {
        *start_time = 0.1;
        *end_time = Some(0.5);
    }
    let mut s = show(workspace(vec![c]));
    // Before the start trim: loaded at the start trim.
    seek(&mut s, 1, 0.05);
    let at = start(&mut s, 1) as usize;
    s.run(800);
    plays_from(&s.channel(0), at, at + 700, 800.0);
    // Past the end trim while playing: nothing is left, so the sound fades out and the cue
    // ends there.
    seek(&mut s, 1, 0.9);
    s.run(800);
    assert_eq!(state(&s, 1), CueState::Idle);
    let ch = s.channel(0);
    let end = last_nonzero(&ch).unwrap();
    assert!(end < at + 800 + 3 * BLOCK as usize + XFADE, "{end}");
}

#[test]
fn pre_wait_click_ends_the_pre_wait_and_starts_from_the_point_now() {
    let path = wav(&ramp(8000));
    let mut c = audio(1, &path, 0);
    c.pre_wait = 1.0;
    let mut s = show(workspace(vec![c]));
    start(&mut s, 1);
    s.run(800);
    assert_eq!(state(&s, 1), CueState::PreWaiting);
    let clicked = s.now() as usize;
    seek(&mut s, 1, 0.5);
    s.run(800);
    assert_eq!(state(&s, 1), CueState::Running);
    let ch = s.channel(0);
    let heard = first_nonzero(&ch).unwrap();
    assert!(
        heard >= clicked && heard <= clicked + 2 * BLOCK as usize,
        "{heard}"
    );
    plays_from(&ch, heard, heard + 600, 4000.0);
}

#[test]
fn a_fade_on_the_cue_carries_on_on_the_moved_voice() {
    // A steady tone so the level is what is heard; the Fade takes it to silence over 1 s.
    let tone = wav(&dc(16000, 0.5));
    let fader = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 1.0,
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: openlab_core::FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-40.0),
                output_db: vec![],
                crosspoints: vec![],
            },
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
    );
    let mut s = show(workspace(vec![audio(1, &tone, 0), fader]));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(4000);
    let before = s.channel(0)[s.rendered() as usize - 1];
    seek(&mut s, 1, 0.25);
    s.run(800);
    let ch = s.channel(0);
    let after = &ch[ch.len() - 400..];
    // Not back at the model's 0 dB: still on the fade's way down, lower than before the move.
    assert!(
        after.iter().all(|&v| v > 0.0 && v < before),
        "{before} {after:?}"
    );
    s.run(8000);
    let ch = s.channel(0);
    let end = ch[ch.len() - 1];
    assert!((f64::from(end) - 0.5 * 0.01).abs() < 1e-4, "{end}");
}

#[test]
fn a_group_child_moved_while_its_group_runs_leaves_its_sibling_alone() {
    let a = wav(&ramp(8000));
    let b = wav(&ramp(8000));
    let group = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: openlab_core::GroupMode::Timeline,
            children: vec![audio(1, &a, 0), audio(2, &b, 1)],
        },
    );
    let mut s = show(workspace(vec![group]));
    let at = start(&mut s, 10) as usize;
    s.run(800);
    seek(&mut s, 1, 0.5);
    s.run(800);
    assert_eq!(state(&s, 10), CueState::Running);
    assert_eq!(state(&s, 2), CueState::Running);
    // The sibling played on untouched, sample for sample.
    let other = s.channel(1);
    let from = first_nonzero(&other).unwrap();
    assert_eq!(from, at);
    plays_from(&other, from, s.rendered() as usize, 0.0);
}

#[test]
fn previewing_cue_click_jumps_the_preview_and_does_not_end_it() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(800);
    seek(&mut s, 1, 0.5);
    s.run(800);
    assert!(s.control().engine().is_previewing(id(1)));
    let ch = s.channel(0);
    let at = first_nonzero(&ch).unwrap();
    let swap = jump(&ch, at);
    plays_from(&ch, swap + XFADE, swap + 600, 4000.0 + XFADE as f64);
}

#[test]
fn stopping_a_cue_while_its_move_waits_silences_the_old_point() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    start(&mut s, 1);
    s.run(800);
    // The click and the stop in the same wake: the move is still waiting for its stream.
    seek(&mut s, 1, 0.5);
    s.transport(TransportAction::HardStop { cue: id(1) });
    let stopped = s.now() as usize;
    s.run(800);
    assert_eq!(state(&s, 1), CueState::Idle);
    let ch = s.channel(0);
    assert!(
        ch[stopped..].iter().all(|&v| v == 0.0),
        "the old point plays on"
    );
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_burst_of_clicks_never_piles_up_streams_or_voices() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    start(&mut s, 1);
    s.run(400);
    // Hundreds in one wake, then one per block (a hostile client, a stuck key).
    for k in 0..300u32 {
        seek(&mut s, 1, f64::from(k % 50) / 100.0);
    }
    for k in 0..60u32 {
        seek(&mut s, 1, f64::from(k) / 200.0);
        s.step();
        assert!(
            s.control().live_voices() <= 3,
            "{}",
            s.control().live_voices()
        );
        // The streams the loop holds (the disk workers let go of a dropped one on their own
        // time): the playing one, one fading out, one waiting.
        assert!(
            s.control().held_streams() <= 3,
            "{}",
            s.control().held_streams()
        );
    }
    let msgs = s.take_outbound();
    assert!(warnings(&msgs).is_empty(), "{:?}", warnings(&msgs));
    assert_eq!(state(&s, 1), CueState::Running);
    // It settles on the last point clicked and plays on from there.
    seek(&mut s, 1, 0.6);
    s.run(1200);
    let ch = s.channel(0);
    let n = ch.len();
    let tail = frame(ch[n - 1]).unwrap();
    plays_from(&ch, n - 200, n, tail - 199.0);
    assert!(tail > 4800.0 && tail < 6000.0, "{tail}");
}

#[test]
fn clicks_while_the_file_is_still_being_read_warn_nothing_and_go_plays_from_the_last() {
    let path = wav(&ramp(8000));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut config = config(&ws);
    config.probe = gated_probe;
    gate(&path);
    let mut s = OfflineShow::new(ws, mixer_config(), config).unwrap();
    s.run(BLOCK * 2);
    assert_eq!(s.control().probes_pending(), 1);
    let mut msgs = Vec::new();
    for k in 0..50u32 {
        msgs.extend(seek(&mut s, 1, f64::from(k) / 100.0));
        s.step();
    }
    msgs.extend(s.take_outbound());
    assert!(warnings(&msgs).is_empty(), "{:?}", warnings(&msgs));
    assert_eq!(state(&s, 1), CueState::Loaded);
    assert!(s.control().open_streams() <= 1);
    release(&path);
    s.settle_media();
    let at = start(&mut s, 1) as usize;
    s.run(800);
    plays_from(&s.channel(0), at, at + 600, 3920.0);
}

#[test]
fn broken_cue_click_loads_and_sounds_nothing() {
    let missing = fresh_path("wav");
    let mut s = show(workspace(vec![audio(1, &missing, 0)]));
    assert_eq!(state(&s, 1), CueState::Broken);
    s.take_outbound();
    let msgs = seek(&mut s, 1, 0.5);
    assert!(
        warnings(&msgs).contains(&WireWarning::CueBroken { cue: id(1) }),
        "{msgs:?}"
    );
    start(&mut s, 1);
    s.run(800);
    assert_eq!(state(&s, 1), CueState::Broken);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
    assert!(!changes(&msgs).iter().any(|c| matches!(
        c,
        RuntimeChange::CueState {
            state: WireCueState::Loaded,
            ..
        }
    )));
}

#[test]
fn a_stop_with_a_fade_while_the_move_waits_fades_the_old_point() {
    let tone = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![audio(1, &tone, 0)]));
    start(&mut s, 1);
    s.run(800);
    seek(&mut s, 1, 1.0);
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: Some(FadeSpec {
            duration: 0.1,
            curve: FadeCurve::Linear,
        }),
    });
    let from = s.now() as usize;
    s.run(2000);
    let ch = s.channel(0);
    // Faded, not cut: the level falls over the 800 frames.
    assert!(
        ch[from + 400] > 0.1 && ch[from + 400] < 0.4,
        "{}",
        ch[from + 400]
    );
    assert!(ch[from + 900..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// A click whose new point is on a volume that hangs: the old point plays on for the wait
/// (0.25 s), then the move is made anyway, silent; the stream start limit then breaks the cue
/// rather than letting it play late if the volume ever answers.
#[test]
fn a_click_whose_new_point_never_opens_breaks_the_cue_instead_of_playing_late() {
    let path = wav(&dc(10 * RATE as usize, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    start(&mut s, 1);
    s.run(800);
    gate(&path);
    let clicked = s.now() as usize;
    seek(&mut s, 1, 2.0);
    s.run_unsettled(u64::from(RATE));
    let ch = s.channel(0);
    // The old point played on through the wait, then the move faded it out.
    let wait = RATE as usize / 4;
    assert!(
        ch[clicked..clicked + wait - BLOCK as usize]
            .iter()
            .all(|&v| v == 0.5)
    );
    let quiet = last_nonzero(&ch).unwrap();
    assert!(
        quiet < clicked + wait + 3 * BLOCK as usize + XFADE,
        "{quiet}"
    );
    assert_eq!(state(&s, 1), CueState::Running);
    s.run_unsettled(5 * u64::from(RATE));
    assert_eq!(state(&s, 1), CueState::Broken);
    release(&path);
    s.run(BLOCK * 8);
    assert_eq!(last_nonzero(&s.channel(0)), Some(quiet));
    assert_eq!(state(&s, 1), CueState::Broken);
}

/// A Fade on cue 1 to -40 dB over `secs`, stopping it when done.
fn fade_and_stop(secs: f64) -> openlab_core::Cue {
    cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: secs,
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: openlab_core::FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-40.0),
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
    )
}

/// What happens around a click while the new point's stream is held back (its open gated for
/// 1200 frames, inside the 0.25 s wait): a steady tone in cue 1, `before` run first (it may
/// start cue 2 or 3), `during` sent right after the click (or with no click: the same timeline
/// without the seek). Returns channel 0 once cue 1 is idle.
fn held_click(
    others: Vec<openlab_core::Cue>,
    click: bool,
    before: impl FnOnce(&mut OfflineShow),
    during: impl FnOnce(&mut OfflineShow),
) -> Vec<f32> {
    let tone = wav(&dc(8 * RATE as usize, 0.5));
    let mut cues = vec![audio(1, &tone, 0)];
    cues.extend(others);
    let ws = workspace(cues);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    start(&mut s, 1);
    s.run(800);
    before(&mut s);
    gate(&tone);
    if click {
        seek(&mut s, 1, 3.0);
    }
    during(&mut s);
    s.run_unsettled(1200);
    release(&tone);
    run_until_idle(&mut s, id(1), 8 * u64::from(RATE));
    s.run(BLOCK * 4);
    s.channel(0)
}

/// The level a stopped voice was cut from, and the largest step between two samples: a cut
/// above the level the fade planned there is a click.
fn cut_and_step(ch: &[f32]) -> (f32, f32) {
    let first = first_nonzero(ch).unwrap();
    let last = last_nonzero(ch).unwrap();
    // From the first sample on: the cue starts with no fade-in of its own.
    let step = ch[first..=last + 1]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    (ch[last], step)
}

#[test]
fn a_fade_fired_while_a_move_waits_is_heard_at_once_and_stops_its_target_where_planned() {
    let run = |click| {
        held_click(
            vec![fade_and_stop(0.5)],
            click,
            |_| {},
            |s| {
                start(s, 2);
            },
        )
    };
    let (plain, moved) = (run(false), run(true));
    let (want, _) = cut_and_step(&plain);
    let (got, step) = cut_and_step(&moved);
    // Stopped where the fade ends, at its level (0.005), not well above it.
    assert!((got - want).abs() < 0.002, "{got} vs {want}");
    // The fade is heard from its start: 400 frames in, both are well on their way down.
    let at = first_nonzero(&plain).unwrap() + 800 + 400;
    assert!(plain[at] < 0.46, "{}", plain[at]);
    assert!(
        (moved[at] - plain[at]).abs() < 0.005,
        "{} {}",
        moved[at],
        plain[at]
    );
    // No click: no step beyond what a 10 ms crossfade of a 0.5 tone makes.
    assert!(step <= 0.5 / XFADE as f32 * 2.0, "{step}");
}

#[test]
fn a_click_during_a_running_fade_and_stop_still_stops_at_the_planned_level() {
    let run = |click| {
        held_click(
            vec![fade_and_stop(1.0)],
            click,
            |s| {
                start(s, 2);
                s.run(2000);
            },
            |_| {},
        )
    };
    let (plain, moved) = (run(false), run(true));
    let (want, _) = cut_and_step(&plain);
    let (got, step) = cut_and_step(&moved);
    assert!((got - want).abs() < 0.002, "{got} vs {want}");
    assert_eq!(last_nonzero(&moved), last_nonzero(&plain));
    assert!(step <= 0.5 / XFADE as f32 * 2.0, "{step}");
}

#[test]
fn a_duck_that_starts_while_a_move_waits_is_heard_at_once_and_after_the_move() {
    let mut ducker = audio(3, &wav(&dc(8 * RATE as usize, 0.25)), 1);
    ducker.duck_others = openlab_core::DuckOthers {
        enabled: true,
        db: -20.0,
        duration: 0.05,
    };
    let run = |click| {
        let tone = wav(&dc(8 * RATE as usize, 0.5));
        let mut first = audio(1, &tone, 0);
        first.continue_mode = ContinueMode::DoNotContinue;
        let ws = workspace(vec![first, ducker.clone()]);
        let mut c = config(&ws);
        c.prime_cues = 0;
        c.streamer.before_open = gated_open;
        let mut s = show_with(ws, c);
        start(&mut s, 1);
        s.run(800);
        gate(&tone);
        if click {
            seek(&mut s, 1, 3.0);
        }
        start(&mut s, 3);
        s.run_unsettled(1200);
        release(&tone);
        s.run(2000);
        s.channel(0)
    };
    let (plain, moved) = (run(false), run(true));
    let ducked = 0.5 * 0.1;
    // Ducked within its 50 ms while the old point still plays, and still after the move.
    let during = first_nonzero(&plain).unwrap() + 800 + 800;
    assert!((moved[during] - ducked).abs() < 0.002, "{}", moved[during]);
    let end = moved.len() - 1;
    assert!((moved[end] - ducked).abs() < 0.002, "{}", moved[end]);
    assert!((plain[end] - ducked).abs() < 0.002, "{}", plain[end]);
}

/// Cue 1 on `path` trimmed to 0.1..0.5 s (frames 800..4000), its one slice played `count`
/// times (0: until devamped).
fn trimmed(path: &std::path::Path, count: u32) -> openlab_core::Cue {
    let mut c = with_slices(audio(1, path, 0), &[], count);
    if let CueKind::Audio {
        start_time,
        end_time,
        ..
    } = &mut c.kind
    {
        *start_time = 0.1;
        *end_time = Some(0.5);
    }
    c
}

#[test]
fn click_past_the_end_trim_of_a_looping_cue_while_playing_loops_on_from_its_start() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![trimmed(&path, 0)]));
    let at = start(&mut s, 1) as usize;
    s.run(1200);
    seek(&mut s, 1, 0.9);
    s.run(8000);
    assert_eq!(state(&s, 1), CueState::Running);
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    // At the end trim: the end of a pass, so the next pass, from the start trim, and on.
    plays_from(&ch, swap + XFADE, swap + 3200, 800.0 + XFADE as f64);
    plays_from(&ch, swap + 3200, swap + 6400, 800.0);
}

#[test]
fn click_past_the_end_trim_of_a_paused_looping_cue_resumes_from_its_start() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![trimmed(&path, 0)]));
    start(&mut s, 1);
    s.run(1200);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(400);
    seek(&mut s, 1, 0.9);
    s.run(400);
    assert_eq!(state(&s, 1), CueState::Paused);
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(4000);
    assert_eq!(state(&s, 1), CueState::Running);
    let ch = s.channel(0);
    plays_from(&ch, resumed + XFADE, resumed + 3200, 800.0 + XFADE as f64);
    plays_from(&ch, resumed + 3200, resumed + 3600, 800.0);
}

#[test]
fn click_past_the_end_trim_of_an_idle_looping_cue_then_go_loops_from_its_start() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![trimmed(&path, 0)]));
    seek(&mut s, 1, 0.9);
    assert_eq!(state(&s, 1), CueState::Loaded);
    let at = start(&mut s, 1) as usize;
    s.run(4000);
    assert_eq!(state(&s, 1), CueState::Running);
    let ch = s.channel(0);
    plays_from(&ch, at, at + 3200, 800.0);
    plays_from(&ch, at + 3200, at + 3600, 800.0);
}

#[test]
fn click_past_the_end_trim_of_a_cue_played_three_times_plays_its_other_two_passes() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![trimmed(&path, 3)]));
    let at = start(&mut s, 1) as usize;
    s.run(1200);
    s.take_outbound();
    let mut msgs = seek(&mut s, 1, 0.9);
    s.run(8000);
    msgs.extend(s.take_outbound());
    assert_eq!(state(&s, 1), CueState::Idle);
    // From the move on, the time shown and the time left make the cue's length (three passes
    // of 0.4 s): it stands at the end of the first pass, two to come.
    let items: Vec<(f64, f64)> = msgs
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Progress { items, .. } => items
                .iter()
                .find(|i| i.cue == id(1))
                .and_then(|i| Some((i.elapsed, i.remaining?))),
            _ => None,
        })
        .collect();
    assert!(items.len() > 4, "{items:?}");
    for &(elapsed, left) in &items {
        assert!((elapsed + left - 1.2).abs() < 0.01, "{items:?}");
    }
    assert!((items[0].0 - 0.4).abs() < 0.02, "{items:?}");
    assert!((items[items.len() - 1].0 - 1.2).abs() < 0.05, "{items:?}");
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    plays_from(&ch, swap + XFADE, swap + 3200, 800.0 + XFADE as f64);
    plays_from(&ch, swap + 3200, swap + 6400, 800.0);
    assert_eq!(last_nonzero(&ch), Some(swap + 6399));
}

/// Cue 1, once idle, started again: it plays the file it was relinked to (`dc` 0.5).
fn next_start_plays_the_new_file(s: &mut OfflineShow) {
    assert_eq!(state(s, 1), CueState::Idle);
    let at = start(s, 1) as usize;
    s.run(800);
    let ch = s.channel(0);
    let heard: Vec<f32> = ch[at..].iter().copied().filter(|&v| v != 0.0).collect();
    assert!(heard.len() > 700, "{}", heard.len());
    assert!(
        heard.iter().all(|&v| v == 0.5),
        "the next start plays the new file"
    );
}

/// The `code`s of the notices among `msgs`.
fn notices(msgs: &[ServerMessage]) -> Vec<String> {
    warnings(msgs)
        .into_iter()
        .filter_map(|w| match w {
            WireWarning::Notice { code, .. } => Some(code),
            _ => None,
        })
        .collect()
}

/// #902: a cue playing file A is pointed at file B while it plays (a relink), then clicked in
/// its waveform. It jumps within A, sample for sample, and plays A on to its end; its next
/// start plays B.
#[test]
fn a_cue_playing_file_a_relinked_to_file_b_then_clicked_in_its_waveform_jumps_within_a() {
    let a = wav(&ramp(8000));
    let b = wav(&dc(16_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    set_media(&mut s, 1, b.to_str().unwrap());
    s.settle_media();
    s.take_outbound();
    let msgs = seek(&mut s, 1, 0.75);
    s.run(3000);
    let msgs = [msgs, s.take_outbound()].concat();
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    plays_from(&ch, at, swap, 0.0);
    // A from the point clicked, to its end.
    plays_from(&ch, swap + XFADE, swap + 2000, 6000.0 + XFADE as f64);
    assert_eq!(last_nonzero(&ch), Some(swap + 1999));
    assert!(notices(&msgs).is_empty(), "{:?}", notices(&msgs));
    next_start_plays_the_new_file(&mut s);
}

/// #902: the same with a drag in the waveform (a burst of seeks, each replacing the one still
/// waiting): it settles within A at the last point.
#[test]
fn a_cue_playing_file_a_relinked_to_file_b_then_dragged_in_its_waveform_moves_within_a() {
    let a = wav(&ramp(8000));
    let b = wav(&dc(16_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0)]));
    start(&mut s, 1);
    s.run(800);
    set_media(&mut s, 1, b.to_str().unwrap());
    s.settle_media();
    for k in 0..20u32 {
        seek(&mut s, 1, 0.3 + f64::from(k) / 100.0);
        s.step();
    }
    s.run(1200);
    let ch = s.channel(0);
    let n = ch.len();
    // Within A on from the last point (0.49 s): its frames one after another.
    let tail = frame(ch[n - 1]).unwrap();
    plays_from(&ch, n - 400, n, tail - 399.0);
    assert!(tail > 3920.0 && tail < 5200.0, "{tail}");
    s.run(8000);
    let ch = s.channel(0);
    assert_eq!(last_nonzero(&ch).and_then(|i| frame(ch[i])), Some(7999.0));
    next_start_plays_the_new_file(&mut s);
}

/// #902: a paused cue playing file A is pointed at file B, then moved to a time (a click in
/// its waveform, a load to a time of a paused cue): it stays paused, and on its resume plays
/// on within A from there; its next start plays B.
#[test]
fn a_paused_cue_relinked_to_file_b_then_moved_to_a_time_resumes_within_a() {
    let a = wav(&ramp(8000));
    let b = wav(&dc(16_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0)]));
    start(&mut s, 1);
    s.run(800);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(400);
    set_media(&mut s, 1, b.to_str().unwrap());
    s.settle_media();
    seek(&mut s, 1, 0.5);
    s.run(800);
    assert_eq!(state(&s, 1), CueState::Paused);
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(5000);
    let ch = s.channel(0);
    plays_from(&ch, resumed + XFADE, resumed + 4000, 4000.0 + XFADE as f64);
    assert_eq!(last_nonzero(&ch), Some(resumed + 3999));
    next_start_plays_the_new_file(&mut s);
}

/// #902: a cue playing file A is relinked to file B (another length), then A is deleted, then
/// the cue is clicked in its waveform. A can no longer be opened, and B is not the same sound:
/// each click is refused (one notice for them all), and the cue plays on in A where it was,
/// never stopped or broken, to its end, sample for sample; the cue it auto-follows into starts
/// on the sample A ends. Its next start plays B.
#[test]
fn a_cue_relinked_then_clicked_after_its_file_was_deleted_plays_on_where_it_was() {
    let a = wav(&ramp(8000));
    let b = wav(&dc(16_000, 0.5));
    let tone = wav(&dc(4000, 0.25));
    let mut first = audio(1, &a, 0);
    first.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![first, audio(2, &tone, 1)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    set_media(&mut s, 1, b.to_str().unwrap());
    s.settle_media();
    std::fs::remove_file(&a).unwrap();
    s.take_outbound();
    let mut msgs = seek(&mut s, 1, 0.25);
    for block in 0..(6000 / BLOCK) {
        // A second click later: refused the same way, told once.
        if block == 20 {
            msgs.extend(seek(&mut s, 1, 0.5));
        }
        s.run(BLOCK);
        msgs.extend(s.take_outbound());
        assert_eq!(state(&s, 1), CueState::Running);
    }
    s.run(4000);
    msgs.extend(s.take_outbound());
    let ch = s.channel(0);
    plays_from(&ch, at, at + 8000, 0.0);
    assert_eq!(last_nonzero(&ch), Some(at + 7999));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at + 8000));
    let refused = notices(&msgs)
        .into_iter()
        .filter(|c| c == "seek_refused")
        .count();
    assert_eq!(refused, 1, "{:?}", notices(&msgs));
    assert!(
        !states_of(&msgs, 1).contains(&WireCueState::Broken),
        "{:?}",
        states_of(&msgs, 1)
    );
    s.run(4000);
    next_start_plays_the_new_file(&mut s);
}

/// #902: a cue's file is moved in Finder while it plays and the cue relinked to it there (the
/// same sound), then clicked in its waveform: the file it played can no longer be opened at its
/// old place, so the click reads the cue's new file and jumps there, sample for sample.
#[test]
fn a_cue_whose_file_was_moved_and_relinked_then_clicked_jumps_within_the_same_sound() {
    let a = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &a, 0)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    let moved = a.with_extension("moved.wav");
    std::fs::rename(&a, &moved).unwrap();
    set_media(&mut s, 1, moved.to_str().unwrap());
    s.settle_media();
    s.take_outbound();
    let msgs = seek(&mut s, 1, 0.75);
    s.run(3000);
    let msgs = [msgs, s.take_outbound()].concat();
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    plays_from(&ch, swap + XFADE, swap + 2000, 6000.0 + XFADE as f64);
    assert_eq!(last_nonzero(&ch), Some(swap + 1999));
    assert!(notices(&msgs).is_empty(), "{:?}", notices(&msgs));
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// #902: a cue playing file A, whose first slice plays twice, is relinked to file B and its
/// slices edited (for B: that slice once), then clicked inside that slice: it goes on within A
/// with the plan it plays (the rest of the pass, the second pass, the last slice), not the
/// edited one, which is B's from its next start.
#[test]
fn a_relinked_cue_clicked_after_its_slices_were_edited_goes_on_with_the_plan_it_plays() {
    // 0..800 twice, then 800..1600 once.
    let a = wav(&ramp(1600));
    let b = wav(&dc(16_000, 0.5));
    let sliced = with_slices(audio(1, &a, 0), &[(secs(800), 2)], 1);
    let mut s = show(workspace(vec![sliced]));
    let at = start(&mut s, 1) as usize;
    s.run(BLOCK * 3);
    set_media(&mut s, 1, b.to_str().unwrap());
    s.settle_media();
    let once = openlab_core::PlayCount::from(1);
    let fields = serde_json::json!({
        "slices": [{ "time": secs(800), "play_count": once }],
        "last_slice_play_count": once,
    });
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(1),
            property: openlab_core::CueProperty::KindFields {
                value: fields.as_object().unwrap().clone(),
            },
        }),
        coalesce: None,
    });
    seek(&mut s, 1, secs(600));
    s.run(4000);
    let ch = s.channel(0);
    let swap = jump(&ch, at);
    plays_from(&ch, swap + XFADE, swap + 200, 600.0 + XFADE as f64);
    plays_from(&ch, swap + 200, swap + 1000, 0.0);
    plays_from(&ch, swap + 1000, swap + 1800, 800.0);
    assert_eq!(last_nonzero(&ch), Some(swap + 1799));
}

/// #902: a paused cue relinked to file B (another length) whose old file was then deleted is
/// moved to a time. The paused voice was let go for the move, so nothing can play its file on:
/// the cue breaks once (its stream failed), as a paused move to another device does, and plays
/// nothing; a reset and GO plays B.
#[test]
fn a_paused_relinked_cue_whose_file_was_deleted_breaks_once_when_moved_to_a_time() {
    let a = wav(&ramp(8000));
    let b = wav(&dc(16_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0)]));
    start(&mut s, 1);
    s.run(800);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(400);
    set_media(&mut s, 1, b.to_str().unwrap());
    s.settle_media();
    std::fs::remove_file(&a).unwrap();
    s.take_outbound();
    let quiet = s.now() as usize;
    let mut msgs = seek(&mut s, 1, 0.5);
    s.run(800);
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(800);
    msgs.extend(s.take_outbound());
    let broken: Vec<_> = (states(&msgs, id(1)).into_iter())
        .filter(|(st, _)| *st == WireCueState::Broken)
        .collect();
    assert_eq!(
        broken,
        vec![(WireCueState::Broken, Some(WireBrokenReason::StreamFailed))],
        "broken once"
    );
    assert!(s.channel(0)[quiet..].iter().all(|&v| v == 0.0));
    s.transport(TransportAction::Reset { cue: id(1) });
    s.run(BLOCK);
    next_start_plays_the_new_file(&mut s);
}

/// A click in the waveform of a cue with a delay: the echoes of what played before it go on under
/// the new place, so a steady sound stays steady; a stop then lets all of it ring, a hard stop
/// none, however soon after the click.
#[test]
fn echoes_go_on_through_a_click_and_belong_to_the_cue_that_was_clicked() {
    for (wait, hard) in [(3000, false), (3000, true), (0, true), (BLOCK, true)] {
        let c = audio(1, &wav(&dc(60_000, 0.25)), 0);
        let c = with_effects(c, &[echo(1, 1600, 0.0)]);
        let mut s = show(workspace(vec![c]));
        start(&mut s, 1);
        s.run(6000);
        let from = s.now() as usize;
        seek(&mut s, 1, 4.0);
        s.run(wait.min(800));
        if wait == 3000 {
            s.run(wait - 800);
            let x = s.channel(0);
            crate::show::assert_level(&x[from - 100..], 0.5, 0.005, "through the click");
        }
        let t = s.now() as usize;
        s.transport(match hard {
            true => TransportAction::HardStop { cue: id(1) },
            false => TransportAction::StopAll,
        });
        s.run(4000);
        let x = s.channel(0);
        let case = format!("stopped {wait} after, hard {hard}");
        if hard {
            crate::show::assert_level(&x[t..], 0.0, 1e-7, &case);
        } else {
            crate::show::assert_level(&x[t + 60..t + 1500], 0.25, 0.005, &case);
        }
        assert!(s.control().is_idle(), "{case}");
    }
}

/// A click whose new voice has no chain yet waits for it, the sound playing on: neither a gap nor a
/// moment without effects. And a compressor goes on under the new place as far down as it was.
#[test]
fn a_click_waits_for_its_effects_and_a_compressor_goes_on() {
    let squash = serde_json::json!({ "threshold": -40.0, "ratio": 10.0 });
    let squash = effect(1, "compressor", squash);
    let c = with_effects(audio(1, &wav(&dc(60_000, 0.5)), 0), &[squash]);
    let mut s = show(workspace(vec![c]));
    start(&mut s, 1);
    s.run(8000);
    let from = s.now() as usize;
    s.control_mut().hold_chains(true);
    seek(&mut s, 1, 4.0);
    s.run(1200);
    s.control_mut().hold_chains(false);
    s.run(2000);
    let x = s.channel(0);
    let level = x[from - 1];
    assert!(level < 0.03, "held down: {level}");
    assert_level(&x[from..], level, level * 0.1, "through the click");
}

/// Panicked while a click still waits for its new voice, the cue fades out; a hard stop of all in
/// that fade cuts it as it cuts any other.
#[test]
fn a_hard_stop_cuts_the_fade_of_a_cue_panicked_during_a_click() {
    for (wet, preview) in [(false, false), (true, false), (false, true), (true, true)] {
        let c = audio(1, &wav(&dc(60_000, 0.5)), 0);
        let c = with_effects(c, &[trim(1, 0.0)]);
        let mut s = show(workspace(vec![c]));
        s.run(BLOCK * 2);
        // The new voice's chain, and where it is to play dry the first one's, is not built.
        s.control_mut().hold_chains(true);
        if !wet {
            let more = serde_json::json!({ "type": "add", "index": 0, "effect": trim(2, 0.0) });
            crate::show::edit_effects(&mut s, 1, more);
        }
        s.transport(match preview {
            true => TransportAction::Preview {
                cue: id(1),
                audition: false,
            },
            false => TransportAction::Start {
                cue: id(1),
                audition: false,
            },
        });
        s.run(1024);
        seek(&mut s, 1, 4.0);
        s.run(BLOCK);
        s.transport(TransportAction::PANIC);
        s.run(320);
        let t = s.now() as usize;
        s.transport(TransportAction::HardStopAll);
        s.run(1000);
        let x = s.channel(0);
        assert!((0.1..0.4).contains(&x[t - 1]), "in the fade: {}", x[t - 1]);
        crate::show::assert_level(
            &x[t..],
            0.0,
            1e-7,
            &format!("cut, wet {wet}, preview {preview}"),
        );
        assert!(s.control().is_idle());
    }
}

// Scrub: a cue moved by time, as the line of its row among the active cues is let go.

fn scrub_of(s: &mut OfflineShow, n: u128, to: f64, of: ScrubOf) -> Vec<ServerMessage> {
    let replies = s.transport(TransportAction::Scrub { cue: id(n), to, of });
    let refused = |m: &ServerMessage| {
        let outcome = match m {
            ServerMessage::Result { outcome, .. } => outcome,
            _ => return false,
        };
        matches!(outcome, Outcome::Error(_))
    };
    assert!(!replies.iter().any(refused), "{replies:?}");
    s.take_outbound()
}

fn scrub(s: &mut OfflineShow, n: u128, frames: u64) -> Vec<ServerMessage> {
    scrub_of(s, n, secs(frames), ScrubOf::Action)
}

/// What the cue's row last counted, in frames: elapsed and left.
fn row(s: &mut OfflineShow, n: u128) -> (u64, Option<u64>) {
    s.take_outbound();
    s.run(2000);
    let frames = |seconds: f64| (seconds * 8000.0).round() as u64;
    (s.take_outbound().into_iter().rev())
        .find_map(|m| match m {
            ServerMessage::Progress { items, .. } => items.into_iter().find(|i| i.cue == id(n)),
            _ => None,
        })
        .map(|i| (frames(i.elapsed), i.remaining.map(frames)))
        .unwrap()
}

fn ran(msgs: &[ServerMessage], n: u128) -> usize {
    let started = |s: &WireCueState| *s == WireCueState::Running;
    states_of(msgs, n).into_iter().filter(started).count()
}

fn act(s: &mut OfflineShow, action: TransportAction) {
    s.transport(action);
}

#[test]
fn a_dragged_sound_goes_on_from_where_it_is_let_go_without_a_click() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    s.take_outbound();
    for (to, from) in [(6000u64, 0.0), (2000, 6000.0)] {
        let begins = s.now() as usize;
        let quiet = scrub(&mut s, 1, to);
        assert!(states_of(&quiet, 1).is_empty());
        s.run(800);
        let ch = s.channel(0);
        let swap = jump(&ch, begins);
        assert!(swap <= begins + 3 * BLOCK as usize);
        plays_from(&ch, swap + XFADE, swap + 400, to as f64 + XFADE as f64);
        let leap = (from - to as f32 + 2000.0).abs().max(6000.0) / 1_048_576.0;
        assert!(largest_step(&ch, at, swap + 400) < 2.0 * leap / XFADE as f32);
    }
    // Before its start is its start.
    let begins = s.now() as usize;
    scrub(&mut s, 1, 0);
    s.run(800);
    let ch = s.channel(0);
    let swap = jump(&ch, begins);
    plays_from(&ch, swap + XFADE, swap + 400, XFADE as f64);
    // The row counts from there, to the same length.
    let (elapsed, left) = row(&mut s, 1);
    assert_eq!(elapsed + left.unwrap(), 8000);
}

#[test]
fn a_paused_sound_dragged_stays_paused_and_resumes_from_there() {
    let path = wav(&ramp(8000));
    let mut first = audio(1, &path, 0);
    first.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![first, audio(2, &path, 1)]));
    start(&mut s, 1);
    s.run(800);
    act(&mut s, TransportAction::Pause { cue: id(1) });
    s.run(400);
    scrub(&mut s, 1, 4000);
    let quiet = s.now() as usize;
    assert_eq!(row(&mut s, 1), (4000, Some(4000)));
    assert_eq!(state(&s, 1), CueState::Paused);
    assert!(s.channel(0)[quiet..].iter().all(|v| *v == 0.0));
    let resumed = s.now() as usize;
    act(&mut s, TransportAction::Resume { cue: id(1) });
    s.run(800);
    let ch = s.channel(0);
    plays_from(&ch, resumed + XFADE, resumed + 700, 4000.0 + XFADE as f64);
    // At its end, and past it: it stays there, and ends and follows on its resume.
    act(&mut s, TransportAction::Pause { cue: id(1) });
    s.run(400);
    scrub(&mut s, 1, 9000);
    assert_eq!(row(&mut s, 1), (8000, Some(0)));
    assert_eq!(
        (state(&s, 1), state(&s, 2)),
        (CueState::Paused, CueState::Idle)
    );
    act(&mut s, TransportAction::Resume { cue: id(1) });
    s.run(800);
    assert_eq!(
        (state(&s, 1), state(&s, 2)),
        (CueState::Idle, CueState::Running)
    );
}

#[test]
fn an_auto_follow_comes_once_at_the_moved_end_and_a_fired_auto_continue_stays() {
    let path = wav(&ramp(8000));
    let tone = wav(&dc(400, 0.5));
    for (to, left) in [(7000, 1000), (3000, 5000), (8000, 0), (99_000, 0)] {
        let mut first = audio(1, &path, 0);
        first.continue_mode = ContinueMode::AutoFollow;
        let mut s = show(workspace(vec![first, audio(2, &tone, 1)]));
        start(&mut s, 1);
        s.run(1600);
        s.take_outbound();
        let begins = s.now() as usize;
        let mut msgs = scrub(&mut s, 1, to);
        s.run(12_000);
        msgs.extend(s.take_outbound());
        let followed = first_nonzero(&s.channel(1)).unwrap();
        let swapped = followed.saturating_sub(left);
        assert!(
            (begins..begins + 3 * BLOCK as usize).contains(&swapped),
            "{to}: {followed} {begins}"
        );
        assert_eq!(ran(&msgs, 2), 1, "{to}");
        assert_eq!(state(&s, 1), CueState::Idle);
    }
    let mut first = audio(1, &path, 0);
    first.continue_mode = ContinueMode::AutoContinue;
    let mut s = show(workspace(vec![first, audio(2, &path, 1)]));
    start(&mut s, 1);
    s.run(1600);
    s.take_outbound();
    let mut msgs = scrub(&mut s, 1, 400);
    s.run(1600);
    msgs.extend(s.take_outbound());
    assert!(states_of(&msgs, 2).is_empty());
    plays_from(
        &s.channel(1),
        1000,
        3000,
        1000.0 - first_nonzero(&s.channel(1)).unwrap() as f64,
    );
}

#[test]
fn a_drag_in_an_endless_loop_stays_in_its_pass_and_the_loop_goes_on() {
    // 0..800 once, 800..2400 until devamped, then 2400..3200.
    let path = wav(&ramp(3200));
    let looped = with_slices(audio(1, &path, 0), &[(secs(800), 1), (secs(2400), 0)], 1);
    let mut s = show(workspace(vec![looped]));
    start(&mut s, 1);
    s.run(3000);
    for to in [1200u64, 400, 1600] {
        let begins = s.now() as usize;
        scrub_of(&mut s, 1, secs(to), ScrubOf::Pass);
        s.run(4000);
        let ch = s.channel(0);
        // The last pass heard ends where the loop does, and the next starts at its top.
        let heard: Vec<f64> = (begins + 400..begins + 3600)
            .map(|i| frame(ch[i]).unwrap())
            .collect();
        assert!(heard.iter().all(|f| (799.9..2400.1).contains(f)), "{to}");
        let top = (heard.iter())
            .position(|f| (f - 800.0).abs() < 0.01)
            .unwrap()
            + begins
            + 400;
        plays_from(&ch, top, top + 1600, 800.0);
        let came = (1600 - to as usize) % 1600 + begins;
        let late = (top - came) % 1600;
        assert!(late <= 3 * BLOCK as usize, "{to}: {late}");
    }
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(row(&mut s, 1).1, None);
    // What counts the action has no length to go by.
    let begins = s.now() as usize;
    scrub(&mut s, 1, 0);
    s.run(800);
    assert!(
        s.channel(0)[begins..]
            .iter()
            .all(|v| frame(*v).unwrap() > 799.0)
    );
}

#[test]
fn a_loop_counted_out_is_dragged_over_its_whole_length_and_a_faster_sound_over_its_own() {
    let path = wav(&ramp(1600));
    let mut s = show(workspace(vec![with_slices(audio(1, &path, 0), &[], 3)]));
    start(&mut s, 1);
    s.run(400);
    // Into the third pass, and back into the second.
    for (to, left) in [(4000u64, 800usize), (2000, 2800)] {
        let begins = s.now() as usize;
        scrub(&mut s, 1, to);
        s.run(400);
        let ch = s.channel(0);
        let heard = frame(ch[begins + 300]).unwrap();
        let want = (to % 1600) as f64 + 300.0;
        assert!(
            (want - 3.0 * BLOCK as f64..=want).contains(&heard),
            "{to}: {heard}"
        );
        if to == 2000 {
            s.run(6000);
            let end = last_nonzero(&s.channel(0)).unwrap();
            assert!((left..left + 3 * BLOCK as usize).contains(&(end + 1 - begins)));
        }
    }
    assert_eq!(state(&s, 1), CueState::Idle);
    let mut fast = audio(1, &wav(&ramp(8000)), 0);
    if let CueKind::Audio { rate, .. } = &mut fast.kind {
        *rate = 2.0;
    }
    let mut s = show(workspace(vec![fast]));
    start(&mut s, 1);
    s.run(400);
    let begins = s.now() as usize;
    scrub(&mut s, 1, 3000);
    s.run(400);
    let heard = frame(s.channel(0)[begins + 300]).unwrap();
    assert!(
        (6000.0 + 600.0 - 6.0 * BLOCK as f64..=6610.0).contains(&heard),
        "{heard}"
    );
    s.run(1600);
    let end = last_nonzero(&s.channel(0)).unwrap();
    assert!((end - begins).abs_diff(1000) <= 3 * BLOCK as usize);
}

#[test]
fn a_dragged_wait_follows_at_its_end_and_a_post_wait_is_dragged_by_itself() {
    let tone = wav(&dc(8000, 0.5));
    let mut first = cue(1, CueKind::Wait { duration: 1.0 });
    first.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![first, audio(2, &tone, 0)]));
    start(&mut s, 1);
    s.run(800);
    let begins = s.now() as usize;
    scrub(&mut s, 1, 7200);
    s.run(1600);
    let followed = first_nonzero(&s.channel(0)).unwrap();
    assert!((followed - begins).abs_diff(800) <= 2 * BLOCK as usize);
    let mut first = cue(1, CueKind::Memo);
    (first.continue_mode, first.post_wait) = (ContinueMode::AutoContinue, 1.0);
    let mut s = show(workspace(vec![first, audio(2, &tone, 0)]));
    start(&mut s, 1);
    s.run(800);
    let begins = s.now() as usize;
    scrub_of(&mut s, 1, 0.9, ScrubOf::PostWait);
    s.run(1600);
    let followed = first_nonzero(&s.channel(0)).unwrap();
    assert!((followed - begins).abs_diff(800) <= 2 * BLOCK as usize);
}

#[test]
fn a_dragged_fade_puts_its_target_at_the_level_of_the_point_and_arrives_on_time() {
    let tone = wav(&dc(40_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &tone, 0), fade_and_stop(1.0)]));
    start(&mut s, 1);
    s.run(400);
    start(&mut s, 2);
    s.run(800);
    let mut ends = 0;
    for (to, back) in [(6000u64, false), (2000, true)] {
        let begins = s.now() as usize;
        let was = *s.channel(0).last().unwrap();
        scrub(&mut s, 2, to);
        s.run(400);
        let ch = s.channel(0);
        assert_eq!(ch[begins + 200] > was, back, "{to}");
        ends = begins + 8000 - to as usize;
    }
    s.run(8000);
    let end = last_nonzero(&s.channel(0)).unwrap();
    assert!(end.abs_diff(ends) <= 3 * BLOCK as usize, "{end} {ends}");
    assert_eq!(state(&s, 1), CueState::Idle);
}

fn group(n: u128, mode: GroupMode, children: Vec<openlab_core::Cue>) -> openlab_core::Cue {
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

#[test]
fn a_dragged_timeline_or_playlist_has_its_children_where_they_are_by_then() {
    let path = wav(&ramp(8000));
    let mut later = audio(12, &path, 1);
    later.pre_wait = 0.5;
    let timeline = group(1, GroupMode::Timeline, vec![audio(11, &path, 0), later]);
    let mut s = show(workspace(vec![timeline]));
    start(&mut s, 1);
    s.run(800);
    let begins = s.now() as usize;
    scrub(&mut s, 1, 6000);
    s.run(800);
    for (ch, from) in [(0, 6000.0), (1, 2000.0)] {
        let heard = frame(s.channel(ch)[begins + 600]).unwrap();
        let want = from + 600.0;
        assert!(
            (want - 3.0 * BLOCK as f64..=want).contains(&heard),
            "{ch}: {heard}"
        );
    }
    let begins = s.now() as usize;
    scrub(&mut s, 1, 2000);
    s.run(3000);
    // Not started yet there, it starts when it is due.
    let second = s.channel(1);
    assert!(
        second[begins + 200..begins + 1900]
            .iter()
            .all(|v| *v == 0.0)
    );
    let heard = first_nonzero(&second[begins + 200..]).unwrap() + 200;
    assert!(heard.abs_diff(2000) <= 2 * BLOCK as usize, "{heard}");
    let children = vec![audio(11, &path, 0), audio(12, &path, 1)];
    let mut s = show(workspace(vec![group(1, ONE_BY_ONE, children)]));
    start(&mut s, 1);
    s.run(800);
    let begins = s.now() as usize;
    scrub(&mut s, 1, 12_000);
    s.run(800);
    assert_eq!(
        (state(&s, 11), state(&s, 12)),
        (CueState::Idle, CueState::Running)
    );
    let heard = frame(s.channel(1)[begins + 600]).unwrap();
    assert!(
        (4600.0 - 3.0 * BLOCK as f64..=4600.0).contains(&heard),
        "{heard}"
    );
}

/// The sound 1 on the first channel, and the group 3 beside it, both started, with the Fade 2 of
/// a second on it half way.
fn faded_beside(
    stop: bool,
    group: impl FnOnce(Vec<openlab_core::Cue>) -> openlab_core::Cue,
) -> OfflineShow {
    let mut fade = fade_and_stop(1.0);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = stop;
    }
    let after = audio(12, &wav(&ramp(32_000)), 1);
    let music = audio(1, &wav(&dc(80_000, 0.5)), 0);
    let mut s = show(workspace(vec![music, group(vec![fade, after])]));
    start(&mut s, 1);
    s.run(800);
    start(&mut s, 3);
    s.run(4000);
    let half = *s.channel(0).last().unwrap();
    assert!((0.1..0.4).contains(&half), "{half}");
    s
}

const ONE_BY_ONE: GroupMode = GroupMode::Playlist {
    loop_: false,
    shuffle: false,
};

/// Group 3, a playlist of a Fade and a sound, dragged from the middle of the Fade into the sound.
fn dragged_past_a_fade(group: impl FnOnce(Vec<openlab_core::Cue>) -> openlab_core::Cue) {
    let mut s = faded_beside(false, group);
    let begins = s.now() as usize;
    scrub(&mut s, 3, 10_000);
    s.run(4000);
    let music = s.channel(0);
    // To -40 dB at once, never up on the way, and it stays there.
    let was = music[begins - 1];
    assert!(music[begins..].iter().all(|v| *v <= was + 1e-3));
    let after = music[begins + 400];
    assert!((after - 0.005).abs() < 1e-3, "{after}");
    assert!(music[begins + 400..].iter().all(|v| *v == after));
    assert_eq!(state(&s, 1), CueState::Running);
    assert!(s.channel(1)[begins + 400..].iter().all(|v| *v > 0.0));
}

#[test]
fn a_playlist_dragged_past_a_fade_under_way_leaves_its_target_at_the_fades_end() {
    dragged_past_a_fade(|children| group(3, ONE_BY_ONE, children));
}

#[test]
fn a_fade_in_a_nested_group_dragged_past_leaves_its_target_at_its_end() {
    dragged_past_a_fade(|mut children| {
        let after = children.pop().unwrap();
        group(3, ONE_BY_ONE, vec![group(4, ONE_BY_ONE, children), after])
    });
}

#[test]
fn a_fade_and_stop_dragged_past_in_a_running_group_stops_its_target() {
    for mode in [GroupMode::Timeline, ONE_BY_ONE] {
        let mut s = faded_beside(true, |children| group(3, mode, children));
        let begins = s.now() as usize;
        scrub(&mut s, 3, 10_000);
        s.run(2000);
        assert_eq!(state(&s, 1), CueState::Idle, "{mode:?}");
        let last = last_nonzero(&s.channel(0)).unwrap();
        assert!(last < begins + 400, "{mode:?}: {last} {begins}");
    }
}

#[test]
fn a_fade_and_stop_dragged_past_and_back_while_paused_stops_its_target_at_its_own_end() {
    for mode in [GroupMode::Timeline, ONE_BY_ONE] {
        let mut s = faded_beside(true, |children| group(3, mode, children));
        act(&mut s, TransportAction::Pause { cue: id(3) });
        s.run(400);
        scrub(&mut s, 3, 10_000);
        s.run(800);
        assert_eq!(state(&s, 1), CueState::Running, "{mode:?}");
        let low = *s.channel(0).last().unwrap();
        assert!((low - 0.005).abs() < 1e-3, "{mode:?}: {low}");
        scrub(&mut s, 3, 2000);
        s.run(800);
        let back = *s.channel(0).last().unwrap();
        assert!(back > 0.2, "{mode:?}: {back}");
        act(&mut s, TransportAction::Resume { cue: id(3) });
        let resumed = s.now() as usize;
        s.run(8000);
        assert_eq!(state(&s, 1), CueState::Idle, "{mode:?}");
        let last = last_nonzero(&s.channel(0)).unwrap();
        assert!(
            last.abs_diff(resumed + 6000) <= 3 * BLOCK as usize,
            "{mode:?}: {last} {resumed}"
        );
    }
}

#[test]
fn letting_go_of_a_cue_that_ended_or_has_no_time_changes_nothing() {
    let path = wav(&ramp(1600));
    let mut waits = audio(2, &path, 0);
    waits.pre_wait = 5.0;
    let mut s = show(workspace(vec![audio(1, &path, 0), waits]));
    start(&mut s, 1);
    s.run(4000);
    start(&mut s, 2);
    s.run(400);
    s.take_outbound();
    for n in [1, 2, 77] {
        for of in [ScrubOf::Action, ScrubOf::Pass, ScrubOf::PostWait] {
            let msgs = scrub_of(&mut s, n, 0.1, of);
            assert!(states_of(&msgs, n).is_empty() && warnings(&msgs).is_empty());
        }
    }
    s.run(4000);
    assert_eq!(
        (state(&s, 1), state(&s, 2)),
        (CueState::Idle, CueState::PreWaiting)
    );
}

#[test]
fn a_dragged_preview_moves_alone() {
    let path = wav(&ramp(8000));
    for audition in [false, true] {
        let mut s = show(workspace(vec![audio(1, &path, 0)]));
        let cue = id(1);
        act(&mut s, TransportAction::Preview { cue, audition });
        s.run(800);
        let begins = s.now() as usize;
        scrub(&mut s, 1, 4000);
        s.run(800);
        let heard = frame(s.channel(0)[begins + 600]).unwrap();
        assert!(
            (4600.0 - 3.0 * BLOCK as f64..=4600.0).contains(&heard),
            "{audition} {heard}"
        );
        assert_eq!(state(&s, 1), CueState::Idle);
        s.run(4000);
        assert!(s.control().is_idle(), "{audition}: ends by itself");
    }
}

#[test]
fn a_drag_edits_nothing_and_works_in_show_mode() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let (of, request) = (s.request_id(), Request::SetShowMode { on: true });
    s.send(ClientMessage::Request { id: of, request });
    start(&mut s, 1);
    s.run(800);
    s.take_outbound();
    let begins = s.now() as usize;
    let msgs = scrub(&mut s, 1, 4000);
    s.run(400);
    assert!(frame(s.channel(0)[begins + 300]).unwrap() > 4000.0);
    let edits = |m: &ServerMessage| {
        matches!(
            m,
            ServerMessage::ModelChanged { .. } | ServerMessage::Snapshot { .. }
        )
    };
    assert!(!msgs.iter().any(edits), "{msgs:?}");
}

#[test]
fn a_burst_of_drags_never_piles_up_streams_or_voices_and_the_last_wins() {
    let path = wav(&ramp(8000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    start(&mut s, 1);
    s.run(400);
    for k in 0..300u64 {
        scrub(&mut s, 1, k * 20);
    }
    for k in 0..60u64 {
        scrub(&mut s, 1, k * 100);
        s.step();
        let held = (s.control().live_voices(), s.control().held_streams());
        assert!(held.0 <= 3 && held.1 <= 3, "{held:?}");
    }
    let begins = s.now() as usize;
    scrub(&mut s, 1, 5000);
    s.run(1200);
    let msgs = s.take_outbound();
    assert!(warnings(&msgs).is_empty(), "{:?}", warnings(&msgs));
    let heard = frame(s.channel(0)[begins + 1000]).unwrap();
    assert!((5400.0..=6000.0).contains(&heard), "{heard}");
    act(&mut s, TransportAction::StopAll);
    s.run(800);
    assert!(s.control().is_idle());
}
