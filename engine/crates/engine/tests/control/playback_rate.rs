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
use crate::video_effects::remote;
use openlab_core::protocol::{ClientMessage, Outcome, ServerMessage, TransportAction, WireWarning};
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
pub(crate) fn set_fields(s: &mut OfflineShow, n: u128, fields: serde_json::Value) {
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
pub(super) fn frame(v: f32) -> f64 {
    f64::from(v) * 1_048_576.0 - 1.0
}

/// Output samples `from..to` play the ramp file from frame `first` on, `rate` frames a sample.
pub(super) fn plays_at(ch: &[f32], from: usize, to: usize, first: f64, rate: f64) {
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
pub(super) fn speed_at(ch: &[f32], at: usize) -> f64 {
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

/// The sample from which the ramp file is heard at `rate`, from sample `from` on.
pub(super) fn heard_at(ch: &[f32], from: usize, rate: f64) -> usize {
    (from..ch.len() - 41)
        .find(|&i| (speed_at(ch, i) - rate).abs() < 0.05)
        .unwrap_or_else(|| panic!("never heard at {rate}"))
}

/// The place in the ramp file never steps from sample `from` to `to`: each sample is at most
/// `fastest` frames on from the one before it, and what a crossfade to it from half that adds.
pub(super) fn no_step(ch: &[f32], from: usize, to: usize, fastest: f64) {
    for i in from..to {
        let on = frame(ch[i + 1]) - frame(ch[i]);
        assert!(
            on > -0.5 && on < 1.5 * fastest + 0.2,
            "at {i}: {on} frames in a sample"
        );
    }
}

/// How soon an edit of the rate is heard: a tenth of a second and a block or two.
const SOON: usize = 1200;

fn undo(s: &mut OfflineShow) {
    let request = s.request_id();
    s.send(ClientMessage::Undo { id: request });
    s.settle_media();
}

/// The latest progress told of cue `n`: its place in the file, elapsed and remaining.
pub(super) fn progress(s: &mut OfflineShow, n: u128) -> (f64, f64, f64) {
    let item = |m: &ServerMessage| match m {
        ServerMessage::Progress { items, .. } => items.iter().find(|i| i.cue == id(n)).cloned(),
        _ => None,
    };
    let p = s.take_outbound().iter().rev().find_map(item).unwrap();
    (p.position.unwrap(), p.elapsed, p.remaining.unwrap())
}

/// Flow "a cue plays; its rate is changed in the Timing & Loops tab": the sound changes speed at
/// once with no stop, gap or step, and the time left, the place on the waveform, the cue's end and
/// its auto-follow go by the new rate; undone, they go back. A seek keeps the rate it has.
#[test]
fn a_rate_edited_while_the_cue_plays_is_heard_at_once_and_its_times_agree() {
    let path = wav(&ramp(10 * RATE as usize));
    let mut first = audio(1, &path, 0);
    first.continue_mode = openlab_core::ContinueMode::AutoFollow;
    let next = wav(&dc(RATE as usize, 0.25));
    let mut s = show(workspace(vec![first, audio(2, &next, 1)]));
    let at = go(&mut s) as usize;
    s.run(SEC);
    let edit = s.now() as usize;
    set_fields(&mut s, 1, serde_json::json!({ "rate": 2.0 }));
    s.run(SEC);
    let ch = s.channel(0);
    let on = heard_at(&ch, edit, 2.0);
    assert!(on - edit < SOON, "heard {} samples later", on - edit);
    no_step(&ch, at + 100, ch.len() - 1, 2.0);
    let here = frame(ch[ch.len() - 1]) / SEC as f64;
    let (place, elapsed, left) = progress(&mut s, 1);
    assert!((place - here).abs() < 0.1, "place {place}, heard {here}");
    assert!((elapsed - 2.0).abs() < 0.1, "{elapsed}");
    assert!((left - (10.0 - place) / 2.0).abs() < 0.02, "{left} left");

    let edit = s.now() as usize;
    undo(&mut s);
    s.run(SEC);
    let ch = s.channel(0);
    let on = heard_at(&ch, edit, 1.0);
    assert!(on - edit < SOON, "undone {} samples later", on - edit);
    no_step(&ch, at + 100, ch.len() - 1, 2.0);
    let (place, _, left) = progress(&mut s, 1);
    assert!((left - (10.0 - place)).abs() < 0.02, "{left} left");

    set_fields(&mut s, 1, serde_json::json!({ "rate": 4.0 }));
    s.run(SEC / 4);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 6.0,
    });
    s.run(SEC / 4);
    let ch = s.channel(0);
    assert!((speed_at(&ch, ch.len() - 100) - 4.0).abs() < 0.02);
    let left = 10.0 - frame(ch[ch.len() - 1]) / SEC as f64;
    let ends = ch.len() as f64 + left / 4.0 * SEC as f64;
    s.run(SEC * 3 / 2);
    assert_eq!(state(&s, 1), CueState::Idle);
    let over = s.channel(0).iter().rposition(|&v| v != 0.0).unwrap();
    let followed = first_nonzero(&s.channel(1)).unwrap();
    assert!((over as f64 - ends).abs() < 50.0, "over at {over}, {ends}");
    assert!(followed.abs_diff(over) < 60, "{followed} after {over}");
    assert_eq!(s.stalls(), 0);
}

/// Flow "keep pitch is switched while the cue plays": the note moves at once, with no click and no
/// gap, and the speed stays. At the rate recorded the switch changes nothing at all.
#[test]
fn keep_pitch_switched_while_the_cue_plays_is_heard_at_once_without_a_click() {
    let path = tone(12.0);
    let mut s = show(workspace(vec![rated(audio(1, &path, 0), 2.0, false)]));
    let at = start(&mut s, 1) as usize;
    s.run(SEC);
    // Twice the step of the fastest note: a click is more.
    let most = 2.0 * 0.5 * (std::f32::consts::TAU * 880.0 / RATE as f32);
    for (keep, note) in [(true, 440.0), (false, 880.0)] {
        let edit = s.now() as usize;
        set_fields(&mut s, 1, serde_json::json!({ "preserve_pitch": keep }));
        s.run(SEC);
        let ch = s.channel(0);
        let heard = hz(&ch[edit + SOON..]);
        assert!((heard - note).abs() < 6.0, "kept {keep}: {heard} Hz");
        for i in edit - 100..ch.len() - 1 {
            assert!((ch[i + 1] - ch[i]).abs() < most, "a click at {i}");
        }
        for w in ch[edit - 100..].as_chunks::<40>().0 {
            assert!(w.iter().any(|v| v.abs() > 0.05), "a gap");
        }
    }
    let end = at as u64 + 6 * SEC;
    s.run(end - s.now() - 4 * BLOCK);
    assert_eq!(state(&s, 1), CueState::Running);
    s.run(8 * BLOCK);
    assert_eq!(state(&s, 1), CueState::Idle, "its length stays");

    let played = |switched: bool| {
        let mut s = show(workspace(vec![audio(1, &path, 0)]));
        go(&mut s);
        s.run(SEC);
        if switched {
            set_fields(&mut s, 1, serde_json::json!({ "preserve_pitch": true }));
        }
        s.run(SEC);
        s.channel(0)
    };
    assert!(played(true) == played(false));
}

/// A number dragged: the sound follows on the way, settles on the last value, and no more than one
/// change waits at a time.
#[test]
fn many_rates_in_a_row_are_followed_on_the_way_and_settle_on_the_last() {
    let path = wav(&ramp(40 * RATE as usize));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let at = start(&mut s, 1) as usize;
    s.run(SEC);
    let first = s.now() as usize;
    let mut most = 0;
    for i in 1..=60 {
        let rate = 1.0 + f64::from(i) / 40.0;
        set_fields(&mut s, 1, serde_json::json!({ "rate": rate }));
        s.run(SEC / 50);
        most = most.max(s.control().open_streams());
    }
    // What plays, what takes over, what still fades out, and the cue's next start primed twice.
    assert!(most <= 5, "{most} streams at once");
    let last = s.now() as usize;
    s.run(SEC);
    let ch = s.channel(0);
    assert!(speed_at(&ch, first + 2 * SOON) > 1.05, "nothing on the way");
    let settled = heard_at(&ch, last - 2 * SOON, 2.5);
    assert!(settled < last + 2 * SOON, "settled at {settled}, {last}");
    plays_at(
        &ch,
        settled + 200,
        ch.len() - 1,
        frame(ch[settled + 200]),
        2.5,
    );
    no_step(&ch, at + 100, ch.len() - 1, 2.5);
}

/// A paused, a loaded and a pre-waiting cue: each is at its new rate from the first sample it
/// plays, from where it was. Undone while paused, it is as if never edited.
#[test]
fn a_rate_edited_while_paused_loaded_or_waiting_is_there_when_the_cue_sounds() {
    let path = wav(&ramp(20 * RATE as usize));
    for undone in [false, true] {
        let mut s = show(workspace(vec![audio(1, &path, 0)]));
        start(&mut s, 1);
        s.run(SEC);
        s.transport(TransportAction::Pause { cue: id(1) });
        s.run(SEC);
        let ch = s.channel(0);
        let held = ch.iter().rposition(|&v| v != 0.0).unwrap();
        set_fields(&mut s, 1, serde_json::json!({ "rate": 3.0 }));
        let want = if undone { 1.0 } else { 3.0 };
        if undone {
            s.run(SEC / 4);
            undo(&mut s);
        }
        s.run(SEC / 4);
        let on = s.now() as usize;
        s.transport(TransportAction::Resume { cue: id(1) });
        s.run(SEC);
        let ch = s.channel(0);
        assert!((speed_at(&ch, on + 130) - want).abs() < 0.05, "{undone}");
        let from = frame(ch[on + 90]) - 90.0 * want;
        assert!((from - frame(ch[held - 90])).abs() < 200.0, "from {from}");
        let (place, _, left) = progress(&mut s, 1);
        assert!((left - (20.0 - place) / want).abs() < 0.02, "{left} left");
    }
    let mut waits = audio(1, &path, 0);
    waits.pre_wait = 1.0;
    let mut s = show(workspace(vec![waits]));
    start(&mut s, 1);
    s.run(SEC / 2);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 3.0 }));
    s.run(SEC);
    let ch = s.channel(0);
    let from = first_nonzero(&ch).unwrap();
    plays_at(&ch, from + 40, ch.len() - 1, frame(ch[from + 40]), 3.0);
    s.transport(TransportAction::StopAll);
    s.run(SEC);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    s.run(BLOCK);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 0.5 }));
    let asked = start(&mut s, 1) as usize;
    s.run(2 * SEC);
    let ch = s.channel(0);
    let from = asked + first_nonzero(&ch[asked..]).unwrap();
    plays_at(&ch, from + 80, ch.len() - 1, frame(ch[from + 80]), 0.5);
}

/// Flow "a looping slice": edited in its loop, the cue wraps at its markers at the new rate, plays
/// the passes its count has left, and a Devamp leaves its endless loop at the end of the pass.
#[test]
fn a_rate_edited_in_a_loop_keeps_its_markers_its_count_and_its_devamp() {
    let path = wav(&ramp(3 * RATE as usize));
    // 0-1 s four times, 1-2 s until devamped, 2-3 s once.
    let looped = with_counts(
        audio(1, &path, 0),
        &[
            (1.0, openlab_core::PlayCount::from_stored(4)),
            (2.0, openlab_core::PlayCount::Endless),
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
    let mut s = show(workspace(vec![looped, devamp]));
    let at = start(&mut s, 1) as usize;
    // In the second pass.
    s.run(SEC * 3 / 2);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 2.0 }));
    // The rest of that pass, two more and two and a half of the second loop.
    s.run(SEC * 5 / 2 + SEC / 4);
    start(&mut s, 2);
    s.run(SEC);
    let ch = s.channel(0);
    let over = ch.iter().rposition(|&v| v != 0.0).unwrap();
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
    assert_eq!(jumps, [1, 1, 1, 2, 2]);
    assert!((frame(ch[over - 40]) - 23_920.0).abs() < 80.0, "to the end");
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// Two stems edited in one go stay together to the sample.
#[test]
fn stems_whose_rate_is_edited_together_stay_together() {
    let files: Vec<_> = (0..2).map(|_| wav(&ramp(10 * RATE as usize))).collect();
    let mut s = show(workspace(vec![
        audio(1, &files[0], 0),
        audio(2, &files[1], 1),
    ]));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(SEC);
    let edit = |n| Command::SetCueProperty {
        id: id(n),
        property: CueProperty::KindFields {
            value: serde_json::json!({ "rate": 1.5 })
                .as_object()
                .cloned()
                .unwrap(),
        },
    };
    let request = s.request_id();
    s.send(ClientMessage::Command {
        id: request,
        command: Box::new(Command::Transaction {
            commands: vec![edit(1), edit(2)],
        }),
        coalesce: None,
    });
    s.run(SEC);
    let (a, b) = (s.channel(0), s.channel(1));
    assert!((speed_at(&a, a.len() - 100) - 1.5).abs() < 0.02);
    assert!(a == b);
}

/// An edit takes the rate over from a Fade cue that moves it: the Fade is over, its "stop target
/// when done" left undone, and the cue plays on at the rate typed. The pitch switched meanwhile
/// leaves the rate to the Fade.
#[test]
fn a_rate_edited_during_a_rate_fade_takes_it_over_and_the_pitch_switch_does_not() {
    let path = wav(&ramp(30 * RATE as usize));
    let mut s = show(workspace(vec![
        audio(1, &path, 0),
        rate_fade(2, 2.0, 4.0, true),
    ]));
    start(&mut s, 1);
    s.run(SEC / 2);
    start(&mut s, 2);
    s.run(SEC);
    set_fields(&mut s, 1, serde_json::json!({ "preserve_pitch": true }));
    s.run(SEC);
    assert_eq!(state(&s, 2), CueState::Running);
    let (one, _, _) = progress(&mut s, 1);
    s.run(SEC / 2);
    let (two, _, _) = progress(&mut s, 1);
    let speed = (two - one) * 2.0;
    assert!((speed - 1.55).abs() < 0.1, "the fade goes on: {speed}");
    let edit = s.now() as usize;
    set_fields(
        &mut s,
        1,
        serde_json::json!({ "rate": 0.5, "preserve_pitch": false }),
    );
    s.run(3 * SEC);
    assert_eq!(state(&s, 2), CueState::Idle);
    assert_eq!(state(&s, 1), CueState::Running);
    let ch = s.channel(0);
    plays_at(&ch, edit + SOON, ch.len() - 1, frame(ch[edit + SOON]), 0.5);
}

/// A disk that does not answer: the cue plays on at its old rate, untouched, with a notice, and
/// takes the new one up once its file can be read again.
#[test]
fn a_rate_edited_with_a_disk_that_hangs_plays_on_as_it_was_and_follows_later() {
    let path = wav(&ramp(30 * RATE as usize));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    let at = start(&mut s, 1) as usize;
    s.run(SEC / 2);
    gate(&path);
    s.take_outbound();
    set_fields(&mut s, 1, serde_json::json!({ "rate": 2.0 }));
    s.run_holding_prepared(SEC);
    let ch = s.channel(0);
    plays_at(&ch, at, ch.len(), 0.0, 1.0);
    let told = warnings(&s.take_outbound()).iter().any(|w| {
        matches!(w, WireWarning::Notice { code, message, .. }
            if code == "move_delayed" && message.contains("rate"))
    });
    assert!(told, "nothing said");
    release(&path);
    s.run(6 * SEC);
    let ch = s.channel(0);
    assert!((speed_at(&ch, ch.len() - 100) - 2.0).abs() < 0.02);
    no_step(&ch, at + 100, ch.len() - 1, 2.0);
}

/// A preview, playing or paused, follows its cue's rate as the show's run does.
#[test]
fn a_preview_follows_its_cues_rate() {
    let path = wav(&ramp(20 * RATE as usize));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(SEC / 2);
    let edit = s.now() as usize;
    set_fields(&mut s, 1, serde_json::json!({ "rate": 2.0 }));
    s.run(SEC / 2);
    let ch = s.channel(0);
    assert!(heard_at(&ch, edit, 2.0) - edit < SOON);
    no_step(&ch, edit, ch.len() - 1, 2.0);
    s.transport(TransportAction::PauseAll);
    s.run(SEC / 2);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 3.0 }));
    s.run(SEC / 4);
    s.transport(TransportAction::ResumeAll);
    let on = s.now() as usize;
    s.run(SEC / 2);
    let ch = s.channel(0);
    assert!((speed_at(&ch, on + 200) - 3.0).abs() < 0.05);
    s.transport(TransportAction::StopPreview { cue: Some(id(1)) });
    s.run(SEC / 2);
    assert_eq!(s.channel(0).last(), Some(&0.0), "it stops");
}

/// A loop taken to a rate its frames do not divide by, and back, repeats after as many frames as it
/// did before, to the frame.
#[test]
fn a_loop_taken_to_another_rate_and_back_is_as_long_as_it_was() {
    let path = wav(&ramp(3 * RATE as usize));
    let looped = with_counts(
        audio(1, &path, 0),
        &[(0.93, openlab_core::PlayCount::Endless)],
        openlab_core::PlayCount::ONCE,
    );
    let mut s = show(workspace(vec![looped]));
    start(&mut s, 1);
    s.run(SEC / 2);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 33.0 }));
    s.run(SEC / 2);
    set_fields(&mut s, 1, serde_json::json!({ "rate": 1.0 }));
    s.run(SEC);
    let from = s.rendered() as usize;
    s.run(4 * SEC);
    let ch = s.channel(0);
    let wraps: Vec<usize> = (from + 1..ch.len())
        .filter(|&i| frame(ch[i]) < frame(ch[i - 1]) - 3000.0)
        .collect();
    assert!(wraps.len() > 2);
    for pass in wraps.windows(2) {
        assert_eq!(pass[1] - pass[0], 7440);
    }
}

/// The rate of cue `n` set for the moment.
fn live_rate(s: &mut OfflineShow, n: u128, rate: f64) {
    remote(s.control_mut(), &format!("/cue/{n}/rate/live"), &[rate]);
}

fn load(s: &mut OfflineShow, n: u128, at: f64) {
    s.transport(TransportAction::Load { cue: id(n), at });
}

/// A live rate holds through a pause, one set in it too, a loop's passes, a seek, and edits of anything but
/// the saved rate, which takes it over. A second trigger that restarts the cue has the saved rate again.
#[test]
fn a_live_rate_holds_until_the_run_or_an_edit_of_the_rate_ends_it() {
    let path = wav(&ramp(4 * RATE as usize));
    let mut c = with_counts(audio(1, &path, 0), &[], openlab_core::PlayCount::Endless);
    c.second_trigger = openlab_core::SecondTrigger::HardStopAndRestart;
    let mut s = show(workspace(vec![c]));
    start(&mut s, 1);
    s.run(SEC / 4);
    live_rate(&mut s, 1, 2.0);
    let speed = |s: &OfflineShow| {
        let ch = s.channel(0);
        speed_at(&ch, ch.len() - 100)
    };
    let hears = |s: &mut OfflineShow, frames, want: f64, why: &str| {
        s.run(frames);
        let heard = speed(s);
        assert!((heard - want).abs() < 0.02, "{why}: {heard}");
    };
    hears(&mut s, SEC / 2, 2.0, "live");
    hears(&mut s, 2 * SEC, 2.0, "the next pass");
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(SEC / 4);
    s.transport(TransportAction::Resume { cue: id(1) });
    hears(&mut s, SEC / 8, 2.0, "resumed");
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(SEC / 4);
    live_rate(&mut s, 1, 1.5);
    s.run(SEC / 4);
    s.transport(TransportAction::Resume { cue: id(1) });
    hears(&mut s, SEC / 8, 1.5, "set while paused");
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 1.0,
    });
    hears(&mut s, SEC / 4, 1.5, "moved in its file");
    set_fields(
        &mut s,
        1,
        serde_json::json!({ "fade_out": { "duration": 0.1, "curve": "linear" } }),
    );
    hears(&mut s, SEC / 4, 1.5, "something else edited");
    set_fields(&mut s, 1, serde_json::json!({ "preserve_pitch": true }));
    s.run(SEC / 4);
    let told = remote(s.control_mut(), "/cue/1/rate/live", &[]);
    assert_eq!(told, Some(serde_json::json!(1.5)), "the pitch switched");
    set_fields(&mut s, 1, serde_json::json!({ "preserve_pitch": false }));
    hears(&mut s, SEC / 4, 1.5, "and back");
    set_fields(&mut s, 1, serde_json::json!({ "rate": 0.5 }));
    hears(&mut s, SEC / 2, 0.5, "the saved rate edited");
    live_rate(&mut s, 1, 3.0);
    hears(&mut s, SEC / 4, 3.0, "live again");
    start(&mut s, 1);
    hears(&mut s, SEC / 4, 0.5, "started again");
    assert_eq!(s.stalls(), 0);
}

/// Loaded to a time, a cue starts that long into its action at the live rate, whichever came first. A live rate
/// set in its pre-wait, or on one loaded into its pre-wait, is there with the first sample; one that is
/// stopped before it sounds leaves no stream behind.
#[test]
fn a_cue_that_waits_starts_where_and_as_its_live_rate_has_it() {
    let path = wav(&ramp(20 * RATE as usize));
    let mut waits = audio(2, &path, 0);
    waits.pre_wait = 0.5;
    let mut s = show(workspace(vec![audio(1, &path, 0), waits]));
    s.run(BLOCK);
    let streams = s.control().open_streams();
    for again in [false, true] {
        load(&mut s, 1, 2.0);
        live_rate(&mut s, 1, 2.0);
        s.run(SEC / 4);
        if again {
            load(&mut s, 1, 3.0);
            s.run(SEC / 4);
        }
        let at = start(&mut s, 1) as usize;
        s.run(SEC / 4);
        let first = if again { 48_000.0 } else { 32_000.0 };
        plays_at(&s.channel(0), at + 40, at + 1_900, first + 80.0, 2.0);
        s.transport(TransportAction::HardStopAll);
        s.run(SEC / 4);
    }
    for loaded in [false, true] {
        if loaded {
            load(&mut s, 2, 0.1);
        }
        let went = start(&mut s, 2) as usize;
        s.run(SEC / 10);
        live_rate(&mut s, 2, 0.5);
        s.run(SEC);
        let at = went + if loaded { 3_200 } else { 4_000 };
        let ch = s.channel(0);
        assert!(ch[went..at].iter().all(|v| *v == 0.0), "{loaded}: early");
        plays_at(&ch, at + 80, ch.len() - 1, 40.0, 0.5);
        s.transport(TransportAction::HardStopAll);
        s.run(SEC / 4);
    }
    start(&mut s, 2);
    live_rate(&mut s, 2, 0.5);
    s.run(SEC / 10);
    s.transport(TransportAction::HardStopAll);
    s.run(SEC);
    assert!(
        s.wait_for(|c| c.open_streams() == streams),
        "a stream is left"
    );
    assert_eq!(s.stalls(), 0);
}

/// The disk does not answer as the live rate comes, and then the start: it is on time all the same, on the
/// stream there is, and goes over to the live rate once its file can be read.
#[test]
fn a_start_does_not_wait_for_the_stream_of_a_live_rate() {
    // From the top, some way in, and in its pre-wait with only what stands by for its start.
    for (at, waits) in [(0.0, false), (2.0, false), (0.0, true)] {
        let path = wav(&ramp(30 * RATE as usize));
        let mut first = audio(1, &path, 0);
        first.pre_wait = if waits { 0.2 } else { 0.0 };
        let ws = workspace(vec![first]);
        let mut c = config(&ws);
        c.prime_cues = usize::from(waits);
        c.streamer.before_open = gated_open;
        let mut s = show_with(ws, c);
        s.run(SEC / 10);
        let go = s.now() as usize;
        if waits {
            start(&mut s, 1);
        } else {
            load(&mut s, 1, at);
        }
        s.run(SEC / 10);
        gate(&path);
        live_rate(&mut s, 1, 2.0);
        let went = if waits {
            go + 1_600
        } else {
            s.run_holding_prepared(SEC / 10);
            start(&mut s, 1) as usize
        };
        s.run_holding_prepared(SEC / 4);
        assert_eq!(state(&s, 1), CueState::Running);
        let ch = s.channel(0);
        plays_at(&ch, went, ch.len(), at * f64::from(RATE), 1.0);
        release(&path);
        s.run(3 * SEC);
        let ch = s.channel(0);
        assert!((speed_at(&ch, ch.len() - 100) - 2.0).abs() < 0.02);
        no_step(&ch, went + 100, ch.len() - 1, 2.0);
        s.run(14 * SEC);
        assert_eq!(state(&s, 1), CueState::Idle, "it ends with its file");
        let last = s.channel(0).iter().copied().rfind(|v| *v != 0.0);
        assert!(frame(last.unwrap()) > 239_000.0, "{at}: cut short");
    }
}

/// The file of a loaded cue is gone by the time a live rate comes: the cue still starts on what it has, on
/// time, and plays on at the rate it had.
#[test]
fn a_loaded_cue_whose_live_rate_cannot_be_read_still_plays() {
    for at in [0.0, 2.0] {
        let path = wav(&ramp(30 * RATE as usize));
        let mut s = show(workspace(vec![audio(1, &path, 0)]));
        load(&mut s, 1, at);
        s.run(SEC / 4);
        std::fs::remove_file(&path).unwrap();
        live_rate(&mut s, 1, 2.0);
        s.run(SEC / 4);
        let went = start(&mut s, 1) as usize;
        s.run(SEC);
        assert_eq!(state(&s, 1), CueState::Running, "loaded at {at}");
        let ch = s.channel(0);
        plays_at(&ch, went, ch.len(), at * f64::from(RATE), 1.0);
    }
}

/// A fader's flood on a cue that plays and on one that is loaded: the last is what is heard, with one stream
/// read ahead for each, and a stop in the middle of it leaves neither a sound nor a stream.
#[test]
fn a_flood_of_live_rates_settles_on_the_last_with_one_stream_ahead() {
    let path = wav(&ramp(60 * RATE as usize));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]));
    s.run(SEC / 10);
    let idle = s.control().open_streams();
    for stopped in [
        None,
        Some(TransportAction::StopAll),
        Some(TransportAction::PANIC),
    ] {
        start(&mut s, 1);
        load(&mut s, 2, 0.0);
        s.run(SEC / 4);
        let mut most = 0;
        for i in 1..=100 {
            for n in [1, 2] {
                live_rate(&mut s, n, 1.0 + f64::from(i) / 100.0);
            }
            if i % 3 == 0 {
                s.run(BLOCK);
                most = most.max(s.control().open_streams());
            }
        }
        // What plays, what takes over and what fades out; what is loaded and what is to be; and the
        // cues' next starts primed.
        assert!(most <= 7, "{most} streams at once");
        if let Some(stop) = stopped {
            s.transport(stop);
            s.run(4 * SEC);
            let ch = s.channel(0);
            assert!(ch[ch.len() - 200..].iter().all(|v| *v == 0.0));
        } else {
            let at = start(&mut s, 2) as usize;
            s.run(SEC / 2);
            let (a, b) = (s.channel(0), s.channel(1));
            assert!((speed_at(&a, a.len() - 100) - 2.0).abs() < 0.02);
            assert!((speed_at(&b, b.len() - 100) - 2.0).abs() < 0.02);
            assert!(first_nonzero(&b[at..]).unwrap() < 3, "on time");
            s.transport(TransportAction::HardStopAll);
            s.run(SEC / 4);
        }
        assert!(s.wait_for(|c| c.open_streams() == idle), "a stream is left");
    }
    assert_eq!(s.stalls(), 0);
}

/// Stems set by one pattern stay together to the sample, playing and loaded.
#[test]
fn stems_given_a_live_rate_together_stay_together() {
    let files: Vec<_> = (0..2).map(|_| wav(&ramp(10 * RATE as usize))).collect();
    let stem = |n: usize| audio(n as u128 + 1, &files[n], n as u32);
    for loaded in [false, true] {
        let mode = openlab_core::GroupMode::Timeline;
        let children = vec![stem(0), stem(1)];
        let mut s = show(workspace(vec![cue(
            9,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        )]));
        if loaded {
            load(&mut s, 9, 0.0);
        } else {
            start(&mut s, 9);
        }
        s.run(SEC);
        live_rate(&mut s, 1, 1.5);
        live_rate(&mut s, 2, 1.5);
        s.run(SEC / 4);
        if loaded {
            start(&mut s, 9);
        }
        s.run(SEC);
        let (a, b) = (s.channel(0), s.channel(1));
        assert!((speed_at(&a, a.len() - 100) - 1.5).abs() < 0.02);
        assert!(a == b, "loaded: {loaded}");
    }
}

/// The device of a cue at a live rate changes: the sound goes on on the other at that rate.
#[test]
fn a_cue_at_a_live_rate_keeps_it_on_another_device() {
    let path = wav(&ramp(20 * RATE as usize));
    let mut s = two_device_show(vec![audio(1, &path, 0)]);
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(SEC / 2);
    remote(s.control_mut(), "/cue/1/rate/live", &[1.5]);
    s.run(SEC / 2);
    map_patch(&mut s, patch_id(), DEV2_NAME);
    s.run(SEC);
    let both = on_both(&s);
    let there: Vec<f32> = both.iter().map(|&(_, b)| b).collect();
    let heard = speed_at(&there, there.len() - 100);
    assert!((heard - 1.5).abs() < 0.02, "{heard}");
}

/// A preview has no live rate: it goes on as its cue is saved.
#[test]
fn a_preview_takes_no_live_rate() {
    let path = wav(&ramp(20 * RATE as usize));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(SEC / 4);
    live_rate(&mut s, 1, 2.0);
    s.run(SEC / 2);
    let ch = s.channel(0);
    assert!((speed_at(&ch, ch.len() - 100) - 1.0).abs() < 0.02);
}

/// Many loaded cues given a live rate by one pattern are made ready a few at a time, so a cue started
/// meanwhile has its stream; all are at the rate in the end.
#[test]
fn many_loaded_cues_given_a_live_rate_are_made_ready_a_few_at_a_time() {
    let path = wav(&ramp(20 * RATE as usize));
    let ws = workspace((1..=20).map(|n| audio(n, &path, 0)).collect());
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    for n in 1..=20 {
        load(&mut s, n, 0.0);
    }
    s.run(SEC / 10);
    let loaded = s.control().open_streams();
    gate(&path);
    for n in 1..=20 {
        live_rate(&mut s, n, 2.0);
    }
    s.run_holding_prepared(SEC / 2);
    let beside = s.control().open_streams() - loaded;
    assert!((1..=8).contains(&beside), "{beside} streams beside");
    release(&path);
    s.run(SEC / 2);
    assert!(
        s.wait_for(|c| c.open_streams() == loaded),
        "a stream is left"
    );
    for n in [1, 20] {
        let at = start(&mut s, n) as usize;
        s.run(SEC / 4);
        plays_at(&s.channel(0), at + 40, at + 1_900, 80.0, 2.0);
        s.transport(TransportAction::HardStop { cue: id(n) });
        s.run(SEC / 4);
    }
}
