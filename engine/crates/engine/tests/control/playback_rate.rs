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
