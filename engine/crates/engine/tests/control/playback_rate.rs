// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The playback rate of Audio cues (AUD-13): the pitch that follows it or is kept, the lengths
//! told, slices, loops, fades and seeks at a rate, and which edits of it a running cue hears.
//! Rendered offline at 8 kHz; a ramp file's samples name their frame, so what is heard shows
//! where in the file it comes from.

use crate::devices::{DEV2_NAME, map_patch, on_both, two_device_show};
use crate::show::device::DeviceShow;
use crate::show::*;
use openlab_core::protocol::{ClientMessage, Outcome, ServerMessage, TransportAction};
use openlab_core::{Command, Cue, CueKind, CueProperty, CueState, DevampMode, FadeCurve, FadeSpec};
use openlab_engine::control::offline::OfflineShow;

const SEC: u64 = RATE as u64;

/// `seconds` of a 440 Hz sine at half level.
fn tone(seconds: f64) -> std::path::PathBuf {
    let frames = (seconds * f64::from(RATE)) as usize;
    let step = std::f64::consts::TAU * 440.0 / f64::from(RATE);
    wav(&(0..frames)
        .map(|i| ((i as f64 * step).sin() * 0.5) as f32)
        .collect::<Vec<f32>>())
}

/// `c` at `rate`, keeping its pitch or not.
fn rated(mut c: Cue, rate: f64, keep: bool) -> Cue {
    if let CueKind::Audio {
        rate: r,
        preserve_pitch: p,
        ..
    } = &mut c.kind
    {
        (*r, *p) = (rate, keep);
    }
    c
}

/// `KindFields` of cue `n`, as the Time & Loops tab sends them.
fn set_fields(s: &mut OfflineShow, n: u128, fields: serde_json::Value) {
    let command = Command::SetCueProperty {
        id: id(n),
        property: CueProperty::KindFields {
            value: fields.as_object().cloned().unwrap(),
        },
    };
    let request = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id: request,
        command: Box::new(command),
        coalesce: None,
    });
    assert!(
        (replies.iter()).all(|r| !matches!(
            r,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )),
        "{replies:?}"
    );
    s.settle_media();
}

/// The frequency of the middle of `x`, from its rising zero crossings.
fn hz(x: &[f32]) -> f64 {
    let ups: Vec<f64> = (1..x.len())
        .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
        .map(|i| i as f64 - f64::from(x[i]) / f64::from(x[i] - x[i - 1]))
        .collect();
    (ups.len() - 1) as f64 * f64::from(RATE) / (ups.last().unwrap() - ups[0])
}

/// The file frame a ramp sample names (sample `i` of `ramp` is `(i + 1) / 2^20`).
fn frame(v: f32) -> f64 {
    f64::from(v) * 1_048_576.0 - 1.0
}

/// Output samples `from..to` play the ramp file from frame `first` on, `rate` frames a sample.
fn plays_at(ch: &[f32], from: usize, to: usize, first: f64, rate: f64) {
    for (i, v) in ch[from..to].iter().enumerate() {
        let (got, want) = (frame(*v), first + i as f64 * rate);
        assert!(
            (got - want).abs() < 0.5,
            "sample {}: heard file frame {got}, wanted {want}",
            from + i
        );
    }
}

/// One pass and the whole action of cue `n`, as clients are told (seconds).
fn lengths(s: &OfflineShow, n: u128) -> (Option<f64>, Option<f64>) {
    let all = s.control().snapshot().media_durations;
    let d = all.iter().find(|d| d.cue == id(n)).expect("no lengths");
    (d.trimmed, d.duration)
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

/// Flows "faster and slower, the pitch follows" and "preserve pitch keeps the note": a 1 s
/// 440 Hz tone at 2 is over in half the time, at 0.5 in twice, the cue ending with it; the note
/// moves an octave, or stays with preserve pitch. At 1 (pitch kept or not) it is the file, bit
/// for bit.
#[test]
fn faster_and_slower_change_the_length_and_the_pitch_or_keep_the_note() {
    let path = tone(1.0);
    for (rate, keep, note) in [
        (2.0, false, 880.0),
        (0.5, false, 220.0),
        (2.0, true, 440.0),
        (0.5, true, 440.0),
    ] {
        let what = format!("rate {rate}, pitch kept {keep}");
        let mut s = show(workspace(vec![rated(audio(1, &path, 0), rate, keep)]));
        let at = go(&mut s) as usize;
        let len = (SEC as f64 / rate) as usize;
        s.run(len as u64 - 8 * BLOCK);
        assert_eq!(state(&s, 1), CueState::Running, "{what}");
        s.run(BLOCK * 16);
        assert_eq!(state(&s, 1), CueState::Idle, "{what}");
        let ch = s.channel(0);
        let heard = hz(&ch[at + len / 4..at + len * 3 / 4]);
        assert!((heard - note).abs() < 2.0, "{what}: heard {heard} Hz");
        assert!(ch[at + len..].iter().all(|&v| v == 0.0), "{what}: over");
        let tail = &ch[at + len - 200..at + len];
        assert!(tail.iter().any(|v| v.abs() > 0.2), "{what}: to the end");
        assert_eq!(s.stalls(), 0, "{what}");
    }
    let plain = |c: Cue| {
        let mut s = show(workspace(vec![c]));
        go(&mut s);
        s.run(SEC + 4 * BLOCK);
        s.channel(0)
    };
    let today = plain(audio(1, &path, 0));
    assert!(today == plain(rated(audio(1, &path, 0), 1.0, true)));
}

/// Flow "the list shows the real length": the lengths told are the file's, the trimmed range's
/// and the plays' over the rate, and undo and redo bring rate and length back together.
#[test]
fn the_lengths_told_are_the_action_at_the_rate() {
    let path = wav(&dc(10 * RATE as usize, 0.25));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let told = |s: &OfflineShow| lengths(s, 1);
    assert_eq!(told(&s), (Some(10.0), Some(10.0)));
    for (rate, long) in [(2.0, 5.0), (0.5, 20.0)] {
        set_fields(&mut s, 1, serde_json::json!({ "rate": rate }));
        assert_eq!(told(&s), (Some(long), Some(long)));
    }
    let request = s.request_id();
    s.send(ClientMessage::Undo { id: request });
    s.settle_media();
    assert_eq!(told(&s).1, Some(5.0), "undone");
    let request = s.request_id();
    s.send(ClientMessage::Redo { id: request });
    s.settle_media();
    assert_eq!(told(&s).1, Some(20.0), "redone");
    set_fields(
        &mut s,
        1,
        serde_json::json!({ "rate": 2.0, "last_slice_play_count": 3 }),
    );
    assert_eq!(told(&s), (Some(5.0), Some(15.0)));
    set_fields(
        &mut s,
        1,
        serde_json::json!({ "end_time": 4.0, "start_time": 1.0, "last_slice_play_count": 1 }),
    );
    assert_eq!(told(&s), (Some(1.5), Some(1.5)));
}

/// Flows "slices and loops at the rate" and "devamp": the markers stay in the file's time, each
/// pass of the loop is the same stretch of the file played twice as fast, and the Devamp leaves
/// it at the end of the pass under way.
#[test]
fn a_loop_at_double_speed_is_left_by_a_devamp_at_the_end_of_its_pass() {
    let path = wav(&ramp(2 * RATE as usize));
    // 0–0.5 s once, 0.5–1 s until devamped, 1–2 s once.
    let c = with_counts(
        audio(1, &path, 0),
        &[
            (0.5, openlab_core::PlayCount::ONCE),
            (1.0, openlab_core::PlayCount::Endless),
        ],
        openlab_core::PlayCount::ONCE,
    );
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    let mut s = show(workspace(vec![rated(c, 2.0, false), devamp]));
    assert_eq!(lengths(&s, 1).1, None, "it loops for ever");
    let at = start(&mut s, 1) as usize;
    // Into the second pass (each 0.25 s).
    s.run(SEC * 5 / 8);
    start(&mut s, 2);
    s.run(SEC);
    let ch = s.channel(0);
    // Clear of the seams by the resampler's reach.
    let seg = |from: usize, len: usize, first: f64| {
        plays_at(&ch, at + from + 40, at + from + len - 40, first + 80.0, 2.0);
    };
    seg(0, 2000, 0.0);
    seg(2000, 2000, 4000.0);
    seg(4000, 2000, 4000.0);
    seg(6000, 4000, 8000.0);
    assert!(ch[at + 10_000..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// A running cue keeps the rate it started at, through an edit of the rate and a seek after
/// it; its next GO takes the edit, and so does a cue loaded before it.
#[test]
fn a_rate_edited_while_the_cue_plays_is_heard_from_its_next_start() {
    let path = wav(&ramp(4 * RATE as usize));
    let mut s = show(workspace(vec![rated(audio(1, &path, 0), 2.0, false)]));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 0.5 }));
    s.run(1600);
    plays_at(&s.channel(0), at + 40, at + 3000, 80.0, 2.0);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 2.0,
    });
    let sought = s.now() as usize;
    s.run(1600);
    let ch = s.channel(0);
    let from = sought + 400;
    plays_at(&ch, from, from + 1000, frame(ch[from]), 2.0);
    assert!((frame(ch[from]) - (16_000.0 + 800.0)).abs() < 200.0);
    s.run(SEC);
    assert_eq!(state(&s, 1), CueState::Idle);
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    plays_at(&s.channel(0), at + 80, at + 1500, 40.0, 0.5);
    s.transport(TransportAction::StopAll);
    s.run(SEC);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    s.run(BLOCK);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 4.0 }));
    let at = start(&mut s, 1) as usize;
    s.run(1600);
    plays_at(&s.channel(0), at + 40, at + 1500, 160.0, 4.0);
}

/// The built-in fades lie on the file, so at double speed they take half as long.
#[test]
fn built_in_fades_are_squeezed_with_the_file() {
    let path = wav(&dc(2 * RATE as usize, 0.5));
    let mut c = rated(audio(1, &path, 0), 2.0, false);
    if let CueKind::Audio {
        fade_in, fade_out, ..
    } = &mut c.kind
    {
        *fade_in = FadeSpec {
            duration: 0.5,
            curve: FadeCurve::Linear,
        };
        *fade_out = *fade_in;
    }
    let mut s = show(workspace(vec![c]));
    let at = start(&mut s, 1) as usize;
    s.run(SEC + 4 * BLOCK);
    let ch = s.channel(0);
    for (i, want) in [(500, 0.125), (1000, 0.25), (1500, 0.375), (2000, 0.5)] {
        assert!((ch[at + i] - want).abs() < 0.002, "in {i}: {}", ch[at + i]);
        let out = ch[at + 8000 - i];
        assert!((out - want).abs() < 0.002, "out {i}: {out}");
    }
}

/// The progress told at a rate: elapsed and remaining are time as it passes, the play line's
/// place is the file's; a click in the waveform names the file's time too.
#[test]
fn progress_counts_time_and_shows_the_files_place() {
    let path = wav(&ramp(4 * RATE as usize));
    let mut s = show(workspace(vec![rated(audio(1, &path, 0), 2.0, true)]));
    let last = |s: &mut OfflineShow| {
        s.run(SEC / 2);
        let item = |m: &ServerMessage| match m {
            ServerMessage::Progress { items, .. } => items.first().cloned(),
            _ => None,
        };
        s.take_outbound().iter().rev().find_map(item).unwrap()
    };
    start(&mut s, 1);
    let p = last(&mut s);
    let (place, left) = (p.position.unwrap(), p.remaining.unwrap());
    assert!((place - 2.0 * p.elapsed).abs() < 1e-3, "{p:?}");
    assert!((left + p.elapsed - 2.0).abs() < 1e-3, "{p:?}");
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 3.0,
    });
    s.run(SEC / 4);
    s.take_outbound();
    let ch = s.channel(0);
    assert!(frame(ch[ch.len() - 1]) > 3.0 * SEC as f64);
}

/// Cue `n`, a Fade of cue 1's rate to `to` over `seconds`.
pub(super) fn rate_fade(n: u128, to: f64, seconds: f64, stop: bool) -> Cue {
    let kind = CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(id(1)),
        duration: seconds,
        curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
        levels: openlab_core::FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: None,
            output_db: vec![None],
            crosspoints: vec![],
        },
        stop_target_when_done: stop,
        mode: Default::default(),
        geometry: Default::default(),
        path: Default::default(),
        patch_levels: Default::default(),
        rate: Box::new(openlab_core::FadeRate { on: true, to }),
        target_patch: None,
        target_type: Default::default(),
        effects: Default::default(),
    };
    cue(n, kind)
}

/// Frames of the ramp file played per sample around sample `at`.
fn speed_at(ch: &[f32], at: usize) -> f64 {
    (frame(ch[at + 40]) - frame(ch[at - 40])) / 80.0
}

/// Flow "Fade cues fade the rate": the sound speeds up smoothly from 1 to 2, with no step in
/// the place or the speed, and holds there to the file's end, the cue ending with it.
#[test]
fn a_fade_takes_the_rate_up_smoothly_and_it_holds() {
    let path = wav(&ramp(12 * RATE as usize));
    let mut s = show(workspace(vec![
        audio(1, &path, 0),
        rate_fade(2, 2.0, 3.0, false),
    ]));
    let at = start(&mut s, 1) as usize;
    s.run(SEC);
    let fade = start(&mut s, 2) as usize;
    s.run(9 * SEC);
    let ch = s.channel(0);
    // 1 s at 1, 3 s rising and 1.5 of them a second in the mean, then 6.5 s of file at 2.
    let end = at + (1.0 * 8000.0 + 3.0 * 8000.0 + 6.5 * 4000.0) as usize;
    let mut last = speed_at(&ch, at + 100);
    for i in (at + 100..end - 1000).step_by(40) {
        let v = speed_at(&ch, i);
        assert!(v > last - 0.02 && v < last + 0.04, "at {i}: {last} to {v}");
        last = v;
    }
    for (t, want) in [(0.0, 1.0), (1.5, 1.5), (3.2, 2.0), (6.0, 2.0)] {
        let v = speed_at(&ch, fade + (t * 8000.0) as usize + 900);
        assert!((v - want).abs() < 0.02, "{t} s in: {v}");
    }
    let over = ch.iter().rposition(|&v| v != 0.0).unwrap();
    assert!(over.abs_diff(end) < 1200, "over at {over}, about {end}");
    assert!((frame(ch[over - 40]) - 95_920.0).abs() < 80.0);
    assert_eq!(state(&s, 1), CueState::Idle);
    assert_eq!(s.stalls(), 0);
}

/// Likewise with the pitch kept: the note stays through the fade and after it. "Stop target
/// when done" stops the cue at the fade's end.
#[test]
fn a_rate_fade_keeps_the_note_and_stops_its_target_when_done() {
    let path = tone(12.0);
    let mut s = show(workspace(vec![
        rated(audio(1, &path, 0), 1.0, true),
        rate_fade(2, 2.0, 2.0, false),
        rate_fade(3, 0.5, 1.0, true),
    ]));
    start(&mut s, 1);
    s.run(SEC);
    let fade = start(&mut s, 2) as usize;
    s.run(3 * SEC);
    let stop = start(&mut s, 3) as usize;
    s.run(2 * SEC);
    let ch = s.channel(0);
    for t in [0.5, 1.0, 1.5, 2.3] {
        let from = fade + (t * 8000.0) as usize;
        let note = hz(&ch[from..from + 2000]);
        assert!((note - 440.0).abs() < 6.0, "{t} s in: {note}");
    }
    assert!(ch[stop..stop + 7900].iter().any(|v| v.abs() > 0.3));
    assert!(ch[stop + 8200..].iter().all(|&v| v == 0.0), "stopped");
    assert_eq!(state(&s, 1), CueState::Idle);
    // The next GO plays at the cue's own rate.
    let at = start(&mut s, 1) as usize;
    s.run(SEC);
    let ch = s.channel(0);
    assert!((hz(&ch[at + 2000..at + 6000]) - 440.0).abs() < 2.0);
}

/// A loop while its rate fades wraps at its markers, and a Devamp leaves it at the end of its
/// pass, then and once the fade is over.
#[test]
fn a_loop_is_left_at_the_end_of_its_pass_while_its_rate_fades_and_after() {
    let path = wav(&ramp(3 * RATE as usize));
    let looped = with_counts(
        audio(1, &path, 0),
        &[
            (1.0, openlab_core::PlayCount::Endless),
            (2.0, openlab_core::PlayCount::Endless),
        ],
        openlab_core::PlayCount::ONCE,
    );
    let devamp = cue(
        3,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    let mut s = show(workspace(vec![
        looped,
        rate_fade(2, 2.0, 2.0, false),
        devamp,
    ]));
    let at = start(&mut s, 1) as usize;
    s.run(SEC / 2);
    start(&mut s, 2);
    s.run(SEC * 3 / 2);
    start(&mut s, 3);
    s.run(3 * SEC);
    start(&mut s, 3);
    s.run(3 * SEC);
    let ch = s.channel(0);
    let over = ch.iter().rposition(|&v| v != 0.0).unwrap();
    // Each jump back of the place, from the end of a loop to its start, in slices; seen over 160
    // samples, as the resampler smears the jump itself.
    let place = |i: usize| frame(ch[i]) / 8000.0;
    let mut jumps = Vec::new();
    let mut i = at + 160;
    while i < over {
        if place(i) < place(i - 160) - 0.5 {
            let (from, to) = (place(i - 160), place(i + 80));
            let end = from.ceil();
            assert!(end - from < 0.05 && to - (end - 1.0) < 0.05, "{from} {to}");
            jumps.push(end as u32);
            i += 160;
        }
        i += 1;
    }
    // Slice 0 ends twice before the first Devamp, 2 s in, which leaves it at its next end; slice
    // 1 ends every half second and is left likewise.
    assert_eq!(jumps, [1, 1, 2, 2, 2, 2, 2]);
    assert!((frame(ch[over - 40]) - 23_920.0).abs() < 80.0, "to the end");
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// Moved to another device while a Fade cue glides its rate (its patch's device changed), the
/// cue goes on there along the same fade at once: no step in its place or its speed, the rate
/// the fade has come to and then the one it ends on, to the file's end.
#[test]
fn a_cue_moved_to_another_device_while_its_rate_fades_goes_on_along_the_fade() {
    let path = wav(&ramp(10 * RATE as usize));
    let mut s = two_device_show(vec![audio(1, &path, 0), rate_fade(2, 2.0, 2.0, false)]);
    let start = |s: &mut DeviceShow, n: u128| {
        let at = s.now() as usize;
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
        at
    };
    let at = start(&mut s, 1);
    s.run(SEC / 2);
    let fade = start(&mut s, 2);
    s.run(SEC / 2);
    let moved = s.now() as usize;
    map_patch(&mut s, patch_id(), DEV2_NAME);
    s.run(6 * SEC);
    let both = on_both(&s);
    // In step, the two devices add up to the file's sample through the move's crossfade.
    let ch: Vec<f32> = both.iter().map(|(a, b)| a + b).collect();
    assert!(both[moved + 2_000..].iter().all(|&(a, _)| a == 0.0), "left");
    assert!(
        both[moved + 2_000..].iter().any(|&(_, b)| b != 0.0),
        "moved"
    );
    // 0.5 s at 1, 2 s rising (1.5 a second in the mean), then 6.5 s of file at 2.
    let end = at + (0.5 * 8000.0 + 2.0 * 8000.0 + 6.5 * 4000.0) as usize;
    let mut last = speed_at(&ch, at + 100);
    for i in (at + 100..end - 1000).step_by(40) {
        let v = speed_at(&ch, i);
        assert!(v > last - 0.02 && v < last + 0.04, "at {i}: {last} to {v}");
        last = v;
    }
    // As in the fade's own test, its line begins a lead (900 samples) after its GO.
    for (t, want) in [(0.25, 1.125), (1.0, 1.5), (1.5, 1.75), (3.0, 2.0)] {
        let v = speed_at(&ch, fade + (t * 8000.0) as usize + 900);
        assert!((v - want).abs() < 0.02, "{t} s in: {v}");
    }
    let over = ch.iter().rposition(|&v| v != 0.0).unwrap();
    assert!(over.abs_diff(end) < 1200, "over at {over}, about {end}");
    assert!((frame(ch[over - 40]) - 79_920.0).abs() < 80.0);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
}

/// Paused while its rate fades, the cue goes on from where it was, at the rate the fade has
/// come to; a click in its waveform moves it on at that rate.
#[test]
fn a_pause_and_a_seek_while_the_rate_fades_go_on_at_its_rate() {
    let path = wav(&ramp(20 * RATE as usize));
    let mut s = show(workspace(vec![
        audio(1, &path, 0),
        rate_fade(2, 3.0, 2.0, false),
    ]));
    start(&mut s, 1);
    s.run(SEC / 2);
    start(&mut s, 2);
    s.run(SEC);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(SEC);
    let held = s.channel(0);
    let at = held.iter().rposition(|&v| v != 0.0).unwrap();
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(SEC);
    let ch = s.channel(0);
    let on = held.len() + ch[held.len()..].iter().position(|&v| v != 0.0).unwrap();
    assert!((frame(ch[on + 300]) - frame(ch[at - 200])).abs() < 1500.0);
    assert!((speed_at(&ch, ch.len() - 100) - 3.0).abs() < 0.02);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 10.0,
    });
    s.run(SEC);
    let ch = s.channel(0);
    let v = speed_at(&ch, ch.len() - 100);
    assert!((v - 3.0).abs() < 0.02, "{v}");
    assert!(frame(ch[ch.len() - 1]) > 95_000.0);
}

/// A rate Fade that runs while its target is paused (QLab check F3): the cue goes on at the rate
/// the Fade has it at by the resume, from its first sample.
#[test]
fn a_rate_fade_over_a_pause_is_there_on_the_resume() {
    let path = wav(&ramp(20 * RATE as usize));
    // Begun while the cue is paused, or gliding already as it is; ended by the resume, or half way.
    for (begun, paused_for, want) in [
        (false, 2 * SEC, 2.0),
        (false, SEC / 2, 1.5),
        (true, 2 * SEC, 2.0),
        (true, SEC / 4, 1.5),
    ] {
        let mut s = show(workspace(vec![
            audio(1, &path, 0),
            rate_fade(2, 2.0, 1.0, false),
        ]));
        start(&mut s, 1);
        s.run(SEC / 4);
        if begun {
            start(&mut s, 2);
        }
        s.run(SEC / 4);
        s.transport(TransportAction::Pause { cue: id(1) });
        if !begun {
            start(&mut s, 2);
        }
        s.run(paused_for);
        let on = s.now() as usize;
        s.transport(TransportAction::Resume { cue: id(1) });
        s.run(2 * SEC);
        let ch = s.channel(0);
        // Once its 10 ms fade-in is over.
        let v = speed_at(&ch, on + 130);
        // A glide begun while it sounded starts a lead (0.1 s) after its GO.
        let by = if begun && want < 2.0 { 0.15 } else { 0.05 };
        assert!((v - want).abs() < by, "resumed at {v}, not {want}");
        assert!((speed_at(&ch, ch.len() - 100) - 2.0).abs() < 0.02);
        // On from the frame it was paused on.
        let first = frame(ch[on + 90]) - 90.0 * want;
        assert!((first - 4000.0).abs() < 200.0, "from {first}");
    }
}

/// Flow "devamp", with the Devamp set to end the whole cue: at a rate, and while the rate fades,
/// the cue stops at the end of the loop's pass under way, nothing after it played.
#[test]
fn a_devamp_that_stops_the_cue_ends_it_with_the_pass_at_a_rate_and_while_it_fades() {
    let path = wav(&ramp(2 * RATE as usize));
    for gliding in [false, true] {
        // 0–1 s until devamped, then 1–2 s once.
        let looped = with_counts(
            audio(1, &path, 0),
            &[(1.0, openlab_core::PlayCount::Endless)],
            openlab_core::PlayCount::ONCE,
        );
        let devamp = cue(
            3,
            CueKind::Devamp {
                target: Some(id(1)),
                start_next_cue: false,
                stop_target_when_slice_ends: true,
                devamp_mode: DevampMode::CurrentSlice,
            },
        );
        let looped = if gliding {
            looped
        } else {
            rated(looped, 2.0, false)
        };
        let mut s = show(workspace(vec![
            looped,
            rate_fade(2, 2.0, 1.0, false),
            devamp,
        ]));
        start(&mut s, 1);
        if gliding {
            s.run(SEC / 4);
            start(&mut s, 2);
            s.run(SEC / 2);
        } else {
            s.run(SEC * 3 / 4);
        }
        start(&mut s, 3);
        s.run(3 * SEC);
        let ch = s.channel(0);
        let over = ch.iter().rposition(|&v| v != 0.0).unwrap();
        let last = frame(ch[over - 40]);
        assert!(last > 7800.0 && last < 8000.0, "gliding {gliding}: {last}");
        assert_eq!(state(&s, 1), CueState::Idle, "gliding {gliding}");
    }
}

/// A delay's time is the clock's, whatever the rate of its cue; while a Fade moves that rate, one
/// voice takes over from another and the echoes go on: a steady sound stays steady, and the
/// cue's stop at the end lets them ring.
#[test]
fn effects_go_on_at_any_rate_and_while_it_fades() {
    let click: Vec<f32> = (0..8000)
        .map(|i| if i < 1600 { 0.5 } else { 0.0 })
        .collect();
    for keep in [false, true] {
        let c = rated(audio(1, &wav(&click), 0), 2.0, keep);
        let mut s = show(workspace(vec![with_effects(c, &[echo(1, 1600, 0.0)])]));
        let t0 = go(&mut s) as usize;
        s.run(3000);
        let ch = s.channel(0);
        assert!(
            ch[t0 + 300..t0 + 500].iter().all(|v| *v > 0.3),
            "keep {keep}"
        );
        assert!(
            ch[t0 + 1900..t0 + 2100].iter().all(|v| *v > 0.3),
            "keep {keep}: its echo"
        );
        assert!(
            ch[t0 + 1100..t0 + 1500].iter().all(|v| v.abs() < 0.05),
            "keep {keep}"
        );
    }
    let c = audio(1, &wav(&dc(80_000, 0.25)), 0);
    let c = with_effects(c, &[echo(1, 1600, 0.0)]);
    let mut s = show(workspace(vec![c, rate_fade(2, 1.5, 1.0, true)]));
    start(&mut s, 1);
    s.run(4000);
    let from = s.now() as usize;
    start(&mut s, 2);
    s.run(SEC + 1600);
    let ch = s.channel(0);
    let end = from + SEC as usize;
    assert_level(&ch[from..end], 0.5, 0.01, "while the rate moves");
    assert_level(&ch[end + 100..end + 1400], 0.25, 0.01, "ringing");
    s.run(4000);
    assert!(s.control().is_idle());
}

/// A compressor holds a steady sound as far down through every voice a rate fade hands it to.
#[test]
fn a_compressor_goes_on_while_the_rate_fades() {
    for values in [
        serde_json::json!({}),
        serde_json::json!({ "threshold": -30.0, "ratio": 8.0 }),
    ] {
        let c = audio(1, &wav(&dc(80_000, 0.5)), 0);
        let c = with_effects(c, &[effect(1, "compressor", values.clone())]);
        let mut s = show(workspace(vec![c, rate_fade(2, 1.5, 1.0, false)]));
        start(&mut s, 1);
        s.run(8000);
        let from = s.now() as usize;
        start(&mut s, 2);
        s.run(SEC + 1600);
        let x = s.channel(0);
        let level = x[from - 1];
        assert!(level < 0.4, "held down: {level}");
        // Two thirds of a decibel: what its release lets go within the crossfade.
        assert_level(&x[from..], level, level * 0.08, &values.to_string());
    }
}

/// Two stems of one group with the same rate Fade, resumed half way through it while one of their
/// files opens slowly (a sleeping disk): the sound is there at once, and once both play at the
/// Fade's last rate they are where they would be with a quick disk, not apart for good.
#[test]
fn stems_resumed_during_a_rate_fade_stay_together_when_a_file_opens_late() {
    let apart = |late: u64| {
        let files: Vec<_> = (0..2).map(|_| wav(&ramp(30 * RATE as usize))).collect();
        let fade_of = |n, target| {
            let mut c = rate_fade(n, 2.0, 1.0, false);
            if let CueKind::Fade { target: t, .. } = &mut c.kind {
                *t = Some(id(target));
            }
            c
        };
        let ws = workspace(vec![
            audio(1, &files[0], 0),
            audio(2, &files[1], 1),
            fade_of(3, 1),
            fade_of(4, 2),
        ]);
        let mut c = config(&ws);
        c.prime_cues = 0;
        c.streamer.before_open = gated_open;
        let mut s = show_with(ws, c);
        start(&mut s, 1);
        start(&mut s, 2);
        s.run(SEC / 2);
        s.transport(TransportAction::PauseAll);
        s.run(SEC / 4);
        start(&mut s, 3);
        start(&mut s, 4);
        s.run(SEC / 2);
        let on = s.now() as usize;
        if late > 0 {
            gate(&files[1]);
        }
        s.transport(TransportAction::ResumeAll);
        s.run_holding_prepared(late);
        release(&files[1]);
        s.run(3 * SEC);
        for out in [0, 1] {
            let first = first_nonzero(&s.channel(out)[on..]).unwrap();
            assert!(first < 10, "late {late}: output {out} silent for {first}");
        }
        let at = s.channel(0).len() - 200;
        (frame(s.channel(0)[at]) - frame(s.channel(1)[at])).abs()
    };
    for late in [0, 64, 640] {
        let apart = apart(late);
        assert!(apart < 60.0, "late {late}: {apart} file frames apart");
    }
}
