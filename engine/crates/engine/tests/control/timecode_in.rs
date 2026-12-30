// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Cue lists following incoming timecode (TRG-04, CUE-09, NFR-22) through the control loop:
//! LTC played into a virtual input's channel a block at a time in step with the offline
//! render, MTC played into a virtual MIDI input, and what the engine does and says: cues
//! started on their frames, the on-start and on-stop choices, jumps, dropouts and returns, a
//! damaged stream, a lost input, edits while following, and the `timecode_input` status. Each
//! test is named after the flow it covers; the apps' parts of those flows are the apps'. Sample
//! time is virtual.

use std::sync::Arc;

use crate::mic::{DEVICE, Rig, Signal, input_id};
use crate::show::*;
use openlab_audio::{LtcSignal, LtcSpec};
use openlab_core::protocol::{
    ClientMessage, LogKind, Outcome, Request, RuntimeChange, ServerMessage, TimecodeInputProblem,
    TimecodeInputState, TimecodeInputStatus, Upsert,
};
use openlab_core::{
    Command, Cue, CueId, CueKind, CueProperty, CueState, GroupMode, Input, TimecodeFormat,
    TimecodeKind, TimecodeRate, TimecodeStart, TimecodeStop, TimecodeSync, TimecodeTrigger,
    TriggerTimeFormat,
};
use openlab_engine::control::guests::GuestConfig;
use openlab_engine::control::midi::{MidiConfig, VirtualMidi};
use openlab_engine::control::{DocSource, ProbeClock};

const SR: u32 = 48_000;
const BL: u64 = 480;
const SECOND: u64 = SR as u64;
/// The input channel the code plays on (0-based): the list reads channel 3.
const CODE_CHANNEL: usize = 2;
const MTC_IN: &str = "Timecode In";

fn split(text: &str) -> [u8; 4] {
    let v: Vec<u8> = text.split([':', ';']).map(|p| p.parse().unwrap()).collect();
    [v[0], v[1], v[2], v[3]]
}

fn trigger(at: &str) -> TimecodeTrigger {
    let [hours, minutes, seconds, fraction] = split(at);
    TimecodeTrigger {
        enabled: true,
        format: TriggerTimeFormat::Timecode,
        hours,
        minutes,
        seconds,
        fraction,
    }
}

/// A Wait cue of `secs` whose timecode trigger is at `at`.
fn timed(n: u128, at: &str, secs: f64) -> Cue {
    let mut c = cue(n, CueKind::Wait { duration: secs });
    c.triggers.timecode = trigger(at);
    c
}

/// Three 30 s cues at 1:00:00:00, 1:00:02:00 and 1:00:04:00.
fn three() -> Vec<Cue> {
    vec![
        timed(1, "1:00:00:00", 30.0),
        timed(2, "1:00:02:00", 30.0),
        timed(3, "1:00:04:00", 30.0),
    ]
}

fn ltc_sync(format: TimecodeFormat) -> TimecodeSync {
    TimecodeSync {
        sync: true,
        kind: TimecodeKind::Ltc,
        format,
        input_patch: Some(input_id(1)),
        channel: 3,
        ..TimecodeSync::default()
    }
}

fn mtc_sync(format: TimecodeFormat) -> TimecodeSync {
    TimecodeSync {
        sync: true,
        kind: TimecodeKind::Mtc,
        format,
        midi_device: Some(MTC_IN.into()),
        ..TimecodeSync::default()
    }
}

/// `secs` of LTC at `rate` from the label `from`.
fn ltc(rate: TimecodeRate, from: &str, secs: f64) -> Vec<f32> {
    let start = rate.parse(from).unwrap();
    let frames = (secs * rate.real_fps()).round() as u32;
    let spec = LtcSpec {
        rate,
        start_frame: start,
        end_frame: Some(start + frames - 1),
        sample_rate: SR,
    };
    let mut out = vec![0.0; usize::try_from(spec.samples()).unwrap()];
    let n = LtcSignal::new(spec).read(&mut out);
    out.truncate(n);
    out
}

fn silence(secs: f64) -> Vec<f32> {
    vec![0.0; (secs * f64::from(SR)) as usize]
}

/// A rig whose list follows `sync`, its input playing `wave` on the code channel.
fn ltc_rig(cues: Vec<Cue>, sync: TimecodeSync, wave: Vec<f32>) -> Rig {
    let mut r = Rig::at(SR, BL, cues, |ws, _| ws.cue_lists[0].timecode = sync);
    r.signal = Signal::Wave {
        channel: CODE_CHANNEL,
        wave: Arc::new(wave),
    };
    r
}

fn run_secs(r: &mut Rig, secs: f64) {
    r.run((secs * SECOND as f64) as u64);
}

/// The cues timecode started, in order, as the show log has them.
fn fired(r: &Rig) -> Vec<CueId> {
    (r.s.control().show_log().tail(1000).into_iter())
        .filter(|e| e.kind == LogKind::Trigger && e.source.as_deref() == Some("timecode"))
        .filter_map(|e| e.cue)
        .collect()
}

fn statuses(out: &[ServerMessage]) -> Vec<TimecodeInputStatus> {
    out.iter()
        .filter_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => Some(changes.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|c| match c {
            RuntimeChange::TimecodeInput(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// Each cue's action time in the last progress report that has them all.
fn elapsed(out: &[ServerMessage], cues: &[u128]) -> Vec<f64> {
    out.iter()
        .rev()
        .find_map(|m| match m {
            ServerMessage::Progress { items, .. } => {
                let got: Option<Vec<f64>> = cues
                    .iter()
                    .map(|n| items.iter().find(|i| i.cue == id(*n)).map(|i| i.elapsed))
                    .collect();
                got
            }
            _ => None,
        })
        .expect("a progress report with every cue")
}

/// Play LTC in and see the cues fire: at each format and its video-speed twin, each cue starts
/// on its frame, once, and they keep the code's spacing to within a millisecond (NFR-22).
#[test]
fn play_ltc_in_and_see_the_cues_fire() {
    use TimecodeRate as R;
    for (rate, format) in [
        (R::Fps30Nd, TimecodeFormat::Fps30Nd),
        (R::Fps29_97Nd, TimecodeFormat::Fps30Nd),
        (R::Fps30Df, TimecodeFormat::Fps30Df),
        (R::Fps29_97Df, TimecodeFormat::Fps30Df),
        (R::Fps25, TimecodeFormat::Fps25),
        (R::Fps24_975, TimecodeFormat::Fps25),
        (R::Fps24, TimecodeFormat::Fps24),
        (R::Fps23_976, TimecodeFormat::Fps24),
    ] {
        let mut r = ltc_rig(three(), ltc_sync(format), ltc(rate, "0:59:58:00", 7.0));
        let t0 = r.s.rendered();
        run_secs(&mut r, 1.9);
        assert!(fired(&r).is_empty(), "{rate:?}: nothing before its frame");
        assert_eq!(r.state(1), CueState::Idle, "{rate:?}");
        let seen = statuses(&r.take_out());
        assert!(
            seen.iter().any(|s| s.state == TimecodeInputState::Running
                && s.format_seen == Some(format)
                && s.problem.is_none()),
            "{rate:?}: {seen:?}"
        );
        run_secs(&mut r, 4.6);
        assert_eq!(fired(&r), vec![id(1), id(2), id(3)], "{rate:?}: each once");
        for n in 1..=3 {
            assert_eq!(r.state(n), CueState::Running, "{rate:?}: cue {n}");
        }
        // The cues stand apart by the code's own time between their frames.
        let e = elapsed(&r.take_out(), &[1, 2, 3]);
        let apart = 2.0 * f64::from(rate.nominal_fps()) / rate.real_fps();
        for (a, b) in [(e[0], e[1]), (e[1], e[2])] {
            assert!(
                ((a - b) - apart).abs() < 0.001,
                "{rate:?}: {a} and {b} are not {apart} apart"
            );
        }
        // And with the code: cue 1 has run as long as the code has since its frame, give or
        // take the input's delay.
        let since = (r.s.rendered() - t0) as f64 / f64::from(SR);
        let code = since - apart;
        assert!((e[0] - code).abs() < 0.05, "{rate:?}: {} vs {code}", e[0]);
    }
}

/// Start in the middle: code arriving at 1:00:15:00 starts what each on-start choice names, each
/// from where it would be by then; a cue ahead of the code waits for its frame.
#[test]
fn start_in_the_middle_on_start_rule() {
    // A ends long before, B still runs at 1:00:15:00, C ends at 1:00:14, D lies ahead.
    let cues = || {
        vec![
            timed(1, "0:59:00:00", 2.0),
            timed(2, "1:00:00:00", 20.0),
            timed(3, "1:00:10:00", 4.0),
            timed(4, "1:00:20:00", 5.0),
        ]
    };
    for (choice, lookback, want) in [
        (TimecodeStart::DoNotStart, 5.0, vec![2]),
        (TimecodeStart::RecentMinute, 5.0, vec![2, 3]),
        (TimecodeStart::RecentHour, 5.0, vec![1, 2, 3]),
        (TimecodeStart::Lookback, 8.0, vec![2, 3]),
        (TimecodeStart::Lookback, 0.5, vec![2]),
        (TimecodeStart::AllEarlier, 5.0, vec![1, 2, 3]),
    ] {
        let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
        sync.on_start = choice;
        sync.lookback = lookback;
        let wave = ltc(TimecodeRate::Fps30Nd, "1:00:15:00", 2.0);
        let mut r = ltc_rig(cues(), sync, wave);
        run_secs(&mut r, 1.0);
        let mut got = fired(&r);
        got.sort();
        let want: Vec<CueId> = want.into_iter().map(id).collect();
        assert_eq!(got, want, "{choice:?} {lookback}");
        assert_eq!(r.state(2), CueState::Running, "{choice:?}: B seeks in");
        assert_eq!(r.state(4), CueState::Idle, "{choice:?}: D waits");
        // B started 15 s in, as it would be by now.
        let e = elapsed(&r.take_out(), &[2]);
        assert!(e[0] > 15.0 && e[0] < 16.0, "{choice:?}: B at {}", e[0]);
    }
}

/// Timecode jumps and runs backward: a jump forward starts what the on-start choice names at
/// the new time; a jump back stops nothing and re-arms what lies after it, which starts again
/// when the code reaches it again (a cue still playing then is left playing).
#[test]
fn timecode_jumps_and_runs_backward() {
    let rate = TimecodeRate::Fps30Nd;
    let cues = vec![
        // Ends at 4.8 s, before the code comes back to its frame at 5 s.
        timed(1, "1:00:00:00", 3.8),
        timed(2, "1:00:10:00", 30.0),
        timed(3, "1:00:40:00", 30.0),
    ];
    let mut wave = ltc(rate, "0:59:59:00", 2.0);
    wave.extend(ltc(rate, "1:00:20:00", 2.0));
    wave.extend(ltc(rate, "0:59:59:00", 2.0));
    let mut r = ltc_rig(cues, ltc_sync(TimecodeFormat::Fps30Nd), wave);
    run_secs(&mut r, 1.9);
    assert_eq!(fired(&r), vec![id(1)]);
    // Forward past cue 2: the default choice starts it from where it would be.
    run_secs(&mut r, 2.0);
    assert_eq!(fired(&r), vec![id(1), id(2)]);
    assert_eq!(r.state(2), CueState::Running);
    let e = elapsed(&r.take_out(), &[2]);
    assert!(e[0] > 10.0 && e[0] < 12.0, "cue 2 at {}", e[0]);
    // Back before cue 1: nothing stops; cue 1, ended by then, starts again on its frame.
    run_secs(&mut r, 0.5);
    assert_eq!(r.state(1), CueState::Running);
    assert_eq!(r.state(2), CueState::Running, "no hidden stop");
    run_secs(&mut r, 1.5);
    assert_eq!(fired(&r), vec![id(1), id(2), id(1)]);
    assert_eq!(r.state(3), CueState::Idle);
}

/// Timecode stops: the list freewheels for its time (shown, counting down), code back inside
/// it changes nothing, and past it the cues it started pause, stop or are left, by the on-stop
/// choice; with no freewheel the choice applies at once.
#[test]
fn timecode_stops_freewheel_and_on_stop() {
    let rate = TimecodeRate::Fps30Nd;
    for (on_stop, freewheel, after) in [
        (TimecodeStop::Pause, 0.25, CueState::Paused),
        (TimecodeStop::Stop, 0.25, CueState::Idle),
        (TimecodeStop::Nothing, 0.25, CueState::Running),
        (TimecodeStop::Pause, 0.0, CueState::Paused),
    ] {
        let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
        sync.on_stop = on_stop;
        sync.freewheel = freewheel;
        // A dropout of 0.2 s, then the code ends.
        let mut wave = ltc(rate, "0:59:59:00", 1.5);
        wave.extend(silence(0.2));
        wave.extend(ltc(rate, "1:00:00:21", 1.0));
        let mut r = ltc_rig(vec![timed(1, "1:00:00:00", 30.0)], sync, wave);
        run_secs(&mut r, 1.4);
        assert_eq!(r.state(1), CueState::Running, "{on_stop:?}");
        r.take_out();
        // The short dropout is ridden through (or, with no freewheel, is the stop).
        run_secs(&mut r, 0.5);
        let seen = statuses(&r.take_out());
        if freewheel > 0.0 {
            assert_eq!(
                r.state(1),
                CueState::Running,
                "{on_stop:?}: dropout ignored"
            );
            assert_eq!(fired(&r), vec![id(1)], "{on_stop:?}: nothing restarted");
            let left: Vec<f64> = (seen.iter())
                .filter(|s| s.state == TimecodeInputState::Freewheel)
                .filter_map(|s| s.freewheel_left)
                .collect();
            assert!(
                left.first().is_some_and(|l| *l > 0.0 && *l <= freewheel),
                "{on_stop:?}: {seen:?}"
            );
        } else {
            assert!(
                !seen
                    .iter()
                    .any(|s| s.state == TimecodeInputState::Freewheel),
                "{seen:?}"
            );
        }
        // The code ends: the choice, then waiting.
        run_secs(&mut r, 1.5);
        assert_eq!(r.state(1), after, "{on_stop:?} {freewheel}");
        let last = statuses(&r.take_out()).pop().unwrap();
        assert_eq!(last.state, TimecodeInputState::Waiting, "{on_stop:?}");
        assert_eq!(last.frame, None);
    }
}

/// A cue being auditioned is no cue of the show (PB-09): its frame starts it there as any other's,
/// and the code's end stops or pauses what plays in the show, never the audition.
#[test]
fn timecode_starts_stops_and_pauses_the_show_whatever_auditions() {
    let rate = TimecodeRate::Fps30Nd;
    let audition = |r: &mut Rig, n| r.s.feed_cue_engine(&Input::AuditionStart { cue: id(n) });
    let wave = ltc(rate, "0:59:59:00", 5.5);
    let mut r = ltc_rig(three(), ltc_sync(TimecodeFormat::Fps30Nd), wave);
    audition(&mut r, 2);
    run_secs(&mut r, 5.4);
    assert_eq!(fired(&r), vec![id(1), id(2), id(3)]);
    assert_eq!(r.state(2), CueState::Running);
    for on_stop in [TimecodeStop::Stop, TimecodeStop::Pause] {
        let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
        sync.on_stop = on_stop;
        sync.freewheel = 0.0;
        let wave = ltc(rate, "0:59:59:00", 1.5);
        // A playlist started by the code, its second cue tried meanwhile.
        let mut list = timed(1, "1:00:00:00", 0.0);
        list.kind = CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: [11, 12]
                .map(|n| cue(n, CueKind::Wait { duration: 30.0 }))
                .to_vec(),
        };
        let mut r = ltc_rig(vec![list], sync, wave);
        run_secs(&mut r, 1.4);
        assert_eq!(r.state(11), CueState::Running);
        audition(&mut r, 12);
        run_secs(&mut r, 1.0);
        assert_ne!(r.state(11), CueState::Running, "{on_stop:?}");
        let tried = r.s.control().engine().audition_state(id(12));
        assert_eq!(tried, CueState::Running, "{on_stop:?}");
    }
}

/// Timecode returns after a stop: back at the same time the paused cue resumes; at another
/// time it is stopped and the on-start choice starts it from there; a stopped cue is not
/// resumed.
#[test]
fn timecode_returns_after_a_stop() {
    let rate = TimecodeRate::Fps30Nd;
    // Paused at about 1:00:01:00, then back where it stopped.
    let mut same = ltc(rate, "0:59:59:00", 2.0);
    same.extend(silence(1.0));
    same.extend(ltc(rate, "1:00:01:00", 1.0));
    let mut r = ltc_rig(
        vec![timed(1, "1:00:00:00", 30.0)],
        ltc_sync(TimecodeFormat::Fps30Nd),
        same,
    );
    run_secs(&mut r, 2.8);
    assert_eq!(r.state(1), CueState::Paused);
    run_secs(&mut r, 1.0);
    assert_eq!(r.state(1), CueState::Running, "resumed");
    assert_eq!(fired(&r), vec![id(1)], "resumed, not started again");

    // Back at another time: started again from there.
    let mut other = ltc(rate, "0:59:59:00", 2.0);
    other.extend(silence(1.0));
    other.extend(ltc(rate, "1:00:20:00", 1.0));
    let mut r = ltc_rig(
        vec![timed(1, "1:00:00:00", 30.0)],
        ltc_sync(TimecodeFormat::Fps30Nd),
        other,
    );
    run_secs(&mut r, 2.8);
    assert_eq!(r.state(1), CueState::Paused);
    run_secs(&mut r, 1.0);
    assert_eq!(r.state(1), CueState::Running);
    assert_eq!(fired(&r), vec![id(1), id(1)]);
    let e = elapsed(&r.take_out(), &[1]);
    assert!(
        e[0] > 20.0 && e[0] < 21.0,
        "from where it would be: {}",
        e[0]
    );

    // On-stop "stop": a stopped cue stays stopped when the code comes back at its time.
    let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
    sync.on_stop = TimecodeStop::Stop;
    let mut back = ltc(rate, "0:59:59:00", 2.0);
    back.extend(silence(1.0));
    back.extend(ltc(rate, "1:00:01:00", 1.0));
    let mut r = ltc_rig(vec![timed(1, "1:00:00:00", 30.0)], sync, back);
    run_secs(&mut r, 2.8);
    assert_eq!(r.state(1), CueState::Idle);
    run_secs(&mut r, 1.0);
    // Its trigger lies behind the code: the on-start choice starts it from there.
    assert_eq!(fired(&r), vec![id(1), id(1)]);
}

/// Show Mode and the engine under stress, for LTC: noise and code played backwards never lock
/// or start a cue, and the list says why.
#[test]
fn a_damaged_ltc_stream_never_starts_a_cue_and_says_why() {
    let mut state = 0x1234_5678u32;
    let noise: Vec<f32> = (0..3 * SECOND)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 / u32::MAX as f32) * 1.6 - 0.8
        })
        .collect();
    let mut backwards = ltc(TimecodeRate::Fps30Nd, "1:00:00:00", 3.0);
    backwards.reverse();
    for (wave, why) in [
        (noise, TimecodeInputProblem::Unreadable),
        (backwards, TimecodeInputProblem::Backwards),
    ] {
        let mut r = ltc_rig(
            vec![timed(1, "0:00:00:00", 30.0), timed(2, "1:00:01:00", 30.0)],
            ltc_sync(TimecodeFormat::Fps30Nd),
            wave,
        );
        run_secs(&mut r, 2.5);
        assert!(fired(&r).is_empty(), "{why:?}");
        let seen = statuses(&r.take_out());
        assert!(
            seen.iter().all(|s| s.state == TimecodeInputState::Waiting),
            "{seen:?}"
        );
        // Once said, it stays said while the stream lasts.
        let from = seen.iter().position(|s| s.problem == Some(why));
        assert!(from.is_some(), "{seen:?}");
        assert!(
            seen[from.unwrap()..].iter().all(|s| s.problem == Some(why)),
            "{why:?}: {seen:?}"
        );
    }
}

/// Show Mode and the engine under stress: an unlockable LTC input (a steady level, noise)
/// shows a warning and not a cue start. Once the input has delivered half a second of sound
/// with no locked code the list says it is unreadable, whatever the input's callback size
/// (most wakes then see nothing new), and it clears when code locks. Silence is no signal,
/// not unreadable.
#[test]
fn an_unlockable_ltc_input_shows_a_warning_and_not_a_cue_start() {
    let mut state = 0x9e37_79b9u32;
    let noise: Vec<f32> = (0..SECOND)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 / u32::MAX as f32) * 0.6 - 0.3
        })
        .collect();
    let steady = vec![0.25; SECOND as usize];
    for callback in [BL as usize, 4096] {
        for (what, head) in [("steady", &steady), ("noise", &noise)] {
            let mut wave = head.clone();
            wave.extend(ltc(TimecodeRate::Fps30Nd, "1:00:00:00", 2.0));
            let mut r = ltc_rig(
                vec![timed(2, "1:00:01:00", 30.0)],
                ltc_sync(TimecodeFormat::Fps30Nd),
                wave,
            );
            r.clock.insert(DEVICE.to_owned(), (0, callback));
            run_secs(&mut r, 0.4);
            let seen = statuses(&r.take_out());
            assert!(
                (seen.iter()).all(|s| s.problem != Some(TimecodeInputProblem::Unreadable)),
                "{what} {callback}: not yet: {seen:?}"
            );
            run_secs(&mut r, 0.5);
            assert!(fired(&r).is_empty(), "{what} {callback}");
            let seen = statuses(&r.take_out());
            assert_eq!(
                seen.last().map(|s| (s.state, s.problem)),
                Some((
                    TimecodeInputState::Waiting,
                    Some(TimecodeInputProblem::Unreadable)
                )),
                "{what} {callback}: {seen:?}"
            );
            // Code arrives: it locks, the cue on its frame starts and the warning clears.
            run_secs(&mut r, 1.5);
            assert_eq!(fired(&r), vec![id(2)], "{what} {callback}");
            let last = statuses(&r.take_out()).pop().unwrap();
            assert_eq!(last.state, TimecodeInputState::Running, "{what} {callback}");
            assert_eq!(last.problem, None, "{what} {callback}");
        }
        let mut r = ltc_rig(three(), ltc_sync(TimecodeFormat::Fps30Nd), silence(2.0));
        r.clock.insert(DEVICE.to_owned(), (0, callback));
        run_secs(&mut r, 2.0);
        let seen = statuses(&r.take_out());
        assert!(
            seen.iter().all(|s| s.state == TimecodeInputState::Waiting
                && s.problem != Some(TimecodeInputProblem::Unreadable)),
            "silence {callback}: {seen:?}"
        );
        assert_eq!(
            seen.last().map(|s| s.problem),
            Some(None),
            "silence {callback}"
        );
    }
}

/// An input that delivers in big callbacks, its clock off the outputs' both ways, is followed
/// without a dropout even with no freewheel, and its cues keep the code's spacing.
#[test]
fn an_input_with_big_callbacks_and_its_own_clock_is_followed_without_a_dropout() {
    let rate = TimecodeRate::Fps30Nd;
    for ppm in [150, -150] {
        let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
        sync.freewheel = 0.0;
        let mut r = ltc_rig(three(), sync, ltc(rate, "0:59:58:00", 7.0));
        r.clock.insert(DEVICE.to_owned(), (ppm, 4096));
        run_secs(&mut r, 6.5);
        assert_eq!(fired(&r), vec![id(1), id(2), id(3)], "{ppm}");
        let out = r.take_out();
        assert!(
            !statuses(&out)
                .iter()
                .skip_while(|s| s.state != TimecodeInputState::Running)
                .any(|s| s.state != TimecodeInputState::Running),
            "{ppm}: no dropout"
        );
        for n in 1..=3 {
            assert_eq!(r.state(n), CueState::Running, "{ppm}: cue {n}");
        }
        let e = elapsed(&out, &[1, 2, 3]);
        // A callback is 85 ms: the frames in one are dated by where they lie in it.
        for (a, b) in [(e[0], e[1]), (e[1], e[2])] {
            assert!(((a - b) - 2.0).abs() < 0.002, "{ppm}: {a} and {b}");
        }
    }
}

/// The clock's frame in the last status before now, frames of 30 a second after `from`.
fn clock_since(r: &mut Rig, from: &str) -> Option<f64> {
    let last = statuses(&r.take_out()).pop()?;
    let from = TimecodeRate::Fps30Nd.parse(from).unwrap();
    Some((f64::from(last.frame?) - f64::from(from)) / 30.0)
}

/// Input callbacks missed while locked, without a word from the device (an overloaded
/// computer): the frames after them are dated by when they came, so the clock keeps to the
/// code, and each cue starts once, on its frame, those due during the gap and the correction
/// included.
#[test]
fn missed_input_callbacks_do_not_move_the_clock() {
    let rate = TimecodeRate::Fps30Nd;
    for (missed, callback) in [(4, 480), (20, 480), (50, 480), (6, 4096)] {
        let what = format!("{missed} callbacks of {callback}");
        // In the gap, just after it, while the clock was off by it, and long after.
        let cues = vec![
            timed(1, "1:00:02:03", 30.0),
            timed(2, "1:00:02:20", 30.0),
            timed(3, "1:00:03:05", 30.0),
            timed(4, "1:00:05:00", 30.0),
            // Over at once, so that a second start would show.
            timed(5, "1:00:02:21", 0.02),
            timed(6, "1:00:03:06", 0.02),
        ];
        let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
        sync.freewheel = 2.0;
        let mut r = ltc_rig(cues, sync, ltc(rate, "0:59:59:00", 9.0));
        r.clock.insert(DEVICE.to_owned(), (0, callback));
        let t0 = r.s.rendered();
        run_secs(&mut r, 3.0);
        r.missed.insert(DEVICE.to_owned(), missed);
        for _ in 0..40 {
            run_secs(&mut r, 0.1);
            let code = (r.s.rendered() - t0) as f64 / f64::from(SR) - 1.0;
            // The status goes out each 0.1 s; a big callback is dated as late as it comes.
            if let Some(clock) = clock_since(&mut r, "1:00:00:00") {
                assert!(clock < code + 0.04, "{what}: {clock} is ahead of {code}");
                assert!(clock > code - 0.25, "{what}: {clock} is behind {code}");
            }
        }
        assert_eq!(fired(&r), [1, 2, 5, 3, 6, 4].map(id), "{what}");
        run_secs(&mut r, 0.1);
        let e = elapsed(&r.take_out(), &[1, 2, 3, 4]);
        for (n, apart) in [(1, 17.0), (2, 32.0), (3, 87.0)] {
            let got = e[0] - e[n];
            assert!((got - apart / 30.0).abs() < 0.02, "{what}: cue {n}: {got}");
        }
    }
}

/// One to several callbacks missed on a list's own settings: the code is there again before it
/// counts as stopped, so nothing the list plays is paused, stopped or started again while the
/// clock is set right.
#[test]
fn a_short_gap_in_the_input_stops_nothing_on_default_settings() {
    for (missed, callback) in [(1, 4096), (5, 2048), (11, 1024), (4, 480), (20, 480)] {
        for on_stop in [TimecodeStop::Pause, TimecodeStop::Stop] {
            let what = format!("{missed} callbacks of {callback}, {on_stop:?}");
            let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
            sync.on_stop = on_stop;
            let wave = ltc(TimecodeRate::Fps30Nd, "0:59:59:00", 6.0);
            let mut r = ltc_rig(vec![timed(1, "1:00:00:00", 30.0)], sync, wave);
            r.clock.insert(DEVICE.to_owned(), (0, callback));
            run_secs(&mut r, 2.0);
            assert_eq!(r.state(1), CueState::Running, "{what}");
            r.missed.insert(DEVICE.to_owned(), missed);
            for _ in 0..200 {
                r.run(BL);
                assert_eq!(r.state(1), CueState::Running, "{what}");
            }
            assert_eq!(fired(&r), vec![id(1)], "{what}");
            // The code ends 6 s in: that is still noticed, in the freewheel's time.
            run_secs(&mut r, 2.6);
            assert_ne!(r.state(1), CueState::Running, "{what}: the end");
        }
    }
}

/// Code that stops in, or right after, a gap in the input is a stop all the same: noticed no
/// later than the time a gap takes to be told from a late delivery, whether the input goes on
/// with silence or delivers nothing more.
#[test]
fn code_that_stops_at_a_gap_in_the_input_is_noticed() {
    for silent_input in [true, false] {
        let sync = ltc_sync(TimecodeFormat::Fps30Nd);
        // The gap is 2.0 to 2.2 s; the code goes on for 0.05 s after it.
        let wave = ltc(TimecodeRate::Fps30Nd, "0:59:59:00", 2.25);
        let mut r = ltc_rig(vec![timed(1, "1:00:00:00", 30.0)], sync, wave);
        run_secs(&mut r, 2.0);
        r.missed.insert(DEVICE.to_owned(), 20);
        run_secs(&mut r, 0.25);
        assert_eq!(r.state(1), CueState::Running, "{silent_input}");
        if !silent_input {
            r.missed.insert(DEVICE.to_owned(), 1000);
        }
        run_secs(&mut r, 0.6);
        assert_eq!(r.state(1), CueState::Paused, "{silent_input}");
        assert_eq!(fired(&r), vec![id(1)], "{silent_input}");
    }
}

/// Input device lost while locked: the list freewheels and its on-stop choice applies; it says
/// its source is missing; once the device is back and code plays, it follows again.
#[test]
fn the_input_device_lost_while_locked() {
    let rate = TimecodeRate::Fps30Nd;
    let mut wave = ltc(rate, "0:59:59:00", 1.5);
    wave.extend(ltc(rate, "1:00:00:15", 30.0));
    let mut r = ltc_rig(
        vec![timed(1, "1:00:00:00", 30.0), timed(2, "1:00:20:00", 30.0)],
        ltc_sync(TimecodeFormat::Fps30Nd),
        wave,
    );
    run_secs(&mut r, 1.5);
    assert_eq!(r.state(1), CueState::Running);
    r.unplug(DEVICE);
    run_secs(&mut r, 1.0);
    assert_eq!(r.state(1), CueState::Paused, "the on-stop choice");
    let seen = statuses(&r.take_out());
    let last = seen.last().unwrap();
    assert_eq!(last.state, TimecodeInputState::Waiting);
    assert_eq!(last.problem, Some(TimecodeInputProblem::SourceMissing));
    r.plug(DEVICE, 4);
    // Past the reopen's backoff, with code playing.
    r.inputs.advance(std::time::Duration::from_secs(5));
    r.settle();
    run_secs(&mut r, 1.0);
    // Back at another time than it paused at: stopped and started again from there.
    assert_eq!(r.state(1), CueState::Running);
    assert_eq!(fired(&r).first(), Some(&id(1)));
    let seen = statuses(&r.take_out());
    assert!(
        seen.iter()
            .any(|s| s.state == TimecodeInputState::Running && s.problem.is_none()),
        "{seen:?}"
    );
}

fn command(r: &mut Rig, command: Command) -> Vec<ServerMessage> {
    let rid = r.s.request_id();
    let replies = r.s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(command),
        coalesce: None,
    });
    r.settle();
    replies
}

fn refused(replies: &[ServerMessage]) -> bool {
    replies.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )
    })
}

fn history(r: &mut Rig, undo: bool) {
    let id = r.s.request_id();
    let replies = r.s.send(if undo {
        ClientMessage::Undo { id }
    } else {
        ClientMessage::Redo { id }
    });
    assert!(!refused(&replies), "{replies:?}");
    r.settle();
}

/// The list's timecode settings as the last `cue_list` upsert carried them.
fn list_upsert(out: &[ServerMessage]) -> Option<TimecodeSync> {
    out.iter().rev().find_map(|m| match m {
        ServerMessage::ModelChanged { upserts, .. } => upserts.iter().find_map(|u| match u {
            Upsert::CueList { timecode, .. } => Some(timecode.clone()),
            _ => None,
        }),
        _ => None,
    })
}

/// Turn on sync for a cue list: the list follows its source and says "waiting" until code
/// comes (here its source is missing, and it says so); a value out of range is refused; undo
/// and redo put the settings back and forth, and the list stops and starts following with them.
#[test]
fn turn_on_sync_for_a_cue_list() {
    let mut r = Rig::at(SR, BL, three(), |_, _| {});
    r.take_out();
    let mut sync = ltc_sync(TimecodeFormat::Fps25);
    sync.input_patch = Some(input_id(2));
    let replies = command(
        &mut r,
        Command::SetCueListTimecode {
            id: list_id(),
            timecode: sync.clone(),
        },
    );
    assert!(!refused(&replies), "{replies:?}");
    run_secs(&mut r, 0.1);
    let out = r.take_out();
    assert_eq!(list_upsert(&out), Some(sync.clone()));
    let last = statuses(&out).pop().unwrap();
    assert_eq!(last.state, TimecodeInputState::Waiting);
    assert_eq!(last.problem, Some(TimecodeInputProblem::SourceMissing));
    assert_eq!(r.s.control().workspace().cue_lists[0].timecode, sync);

    let mut bad = sync.clone();
    bad.freewheel = 3.0;
    let replies = command(
        &mut r,
        Command::SetCueListTimecode {
            id: list_id(),
            timecode: bad,
        },
    );
    assert!(refused(&replies), "{replies:?}");
    assert_eq!(r.s.control().workspace().cue_lists[0].timecode, sync);

    history(&mut r, true);
    run_secs(&mut r, 0.1);
    let out = r.take_out();
    assert_eq!(list_upsert(&out), Some(TimecodeSync::default()));
    assert_eq!(statuses(&out).pop().unwrap().state, TimecodeInputState::Off);
    history(&mut r, false);
    run_secs(&mut r, 0.1);
    let out = r.take_out();
    assert_eq!(list_upsert(&out), Some(sync));
    assert_eq!(
        statuses(&out).pop().unwrap().state,
        TimecodeInputState::Waiting
    );
}

/// Set a timecode trigger on a cue: the cue carries it to the clients, a time out of range is
/// refused and the old one kept, and undo and redo put it back and forth.
#[test]
fn set_a_timecode_trigger_on_a_cue() {
    let mut r = Rig::at(SR, BL, vec![cue(1, CueKind::Memo)], |_, _| {});
    let triggers = |r: &Rig| {
        r.s.control().workspace().cue_lists[0].cues[0]
            .triggers
            .clone()
    };
    let mut set = triggers(&r);
    set.timecode = trigger("1:00:10:12");
    let replies = command(
        &mut r,
        Command::SetCueProperty {
            id: id(1),
            property: CueProperty::Triggers { value: set.clone() },
        },
    );
    assert!(!refused(&replies), "{replies:?}");
    assert_eq!(triggers(&r).timecode, set.timecode);
    let mut bad = set.clone();
    bad.timecode.minutes = 60;
    let replies = command(
        &mut r,
        Command::SetCueProperty {
            id: id(1),
            property: CueProperty::Triggers { value: bad },
        },
    );
    assert!(refused(&replies), "{replies:?}");
    assert_eq!(triggers(&r).timecode, set.timecode);
    history(&mut r, true);
    assert_eq!(triggers(&r).timecode, TimecodeTrigger::default());
    history(&mut r, false);
    assert_eq!(triggers(&r).timecode, set.timecode);
}

/// An edit while following: a trigger set while code runs counts from the next start (QLab 5
/// manual p. 129); a change of the list's format starts the list over.
#[test]
fn an_edit_while_following_counts_from_the_next_start() {
    let rate = TimecodeRate::Fps30Nd;
    let mut wave = ltc(rate, "0:59:59:00", 3.0);
    wave.extend(silence(1.0));
    wave.extend(ltc(rate, "1:00:02:00", 1.0));
    let mut r = ltc_rig(
        vec![
            timed(1, "1:00:00:00", 30.0),
            cue(2, CueKind::Wait { duration: 30.0 }),
        ],
        ltc_sync(TimecodeFormat::Fps30Nd),
        wave,
    );
    run_secs(&mut r, 1.2);
    assert_eq!(fired(&r), vec![id(1)]);
    let mut set = r.s.control().workspace().cue_lists[0].cues[1]
        .triggers
        .clone();
    set.timecode = trigger("1:00:01:00");
    let replies = command(
        &mut r,
        Command::SetCueProperty {
            id: id(2),
            property: CueProperty::Triggers { value: set },
        },
    );
    assert!(!refused(&replies));
    run_secs(&mut r, 1.0);
    assert_eq!(fired(&r), vec![id(1)], "not this pass");
    assert_eq!(r.state(2), CueState::Idle);
    // The code stops and comes back past it: now it counts.
    run_secs(&mut r, 2.5);
    assert!(fired(&r).contains(&id(2)), "{:?}", fired(&r));

    // A format change starts over: the list waits until it locks at the new labels.
    r.take_out();
    let mut sync = ltc_sync(TimecodeFormat::Fps25);
    sync.on_start = TimecodeStart::DoNotStart;
    let replies = command(
        &mut r,
        Command::SetCueListTimecode {
            id: list_id(),
            timecode: sync,
        },
    );
    assert!(!refused(&replies));
    run_secs(&mut r, 0.05);
    assert_eq!(
        statuses(&r.take_out()).first().map(|s| s.state),
        Some(TimecodeInputState::Waiting)
    );
}

/// The four data bytes of a quarter-frame set's pieces for a label, at MTC rate bits `rate`.
fn quarters(label: [u8; 4], rate: u8) -> [u8; 8] {
    let [h, m, s, f] = label;
    let nib = [
        f & 0xF,
        f >> 4,
        s & 0xF,
        s >> 4,
        m & 0xF,
        m >> 4,
        h & 0xF,
        (h >> 4) | (rate << 1),
    ];
    let mut out = [0u8; 8];
    for (i, n) in nib.iter().enumerate() {
        out[i] = ((i as u8) << 4) | n;
    }
    out
}

/// MTC from `from` at `rate` (labels) for `secs`, sent into `midi` a quarter frame at its time
/// as the rig renders; a full frame first when `full`.
fn play_mtc(
    r: &mut Rig,
    midi: &VirtualMidi,
    rate: TimecodeRate,
    from: &str,
    secs: f64,
    full: bool,
) {
    let bits = match (rate.nominal_fps(), rate.drop_frame()) {
        (24, _) => 0,
        (25, _) => 1,
        (_, true) => 2,
        _ => 3,
    };
    let start = rate.parse(from).unwrap();
    let qf = f64::from(SR) / rate.real_fps() / 4.0;
    if full {
        let [h, m, s, f] = split(&rate.label(start));
        assert!(midi.receive(
            MTC_IN,
            &[0xF0, 0x7F, 0x7F, 0x01, 0x01, h | (bits << 5), m, s, f, 0xF7]
        ));
    }
    let t0 = r.s.rendered() as f64;
    let total = (secs * rate.real_fps() * 4.0) as u64;
    let mut k = 0u64;
    while k < total {
        while k < total && t0 + k as f64 * qf <= r.s.rendered() as f64 {
            let set = k / 8;
            let label = split(&rate.label(start + (set * 2) as u32));
            let piece = (k % 8) as usize;
            assert!(midi.receive(MTC_IN, &[0xF1, quarters(label, bits)[piece]]));
            k += 1;
        }
        r.run(BL);
    }
}

fn mtc_rig(cues: Vec<Cue>, setup: impl FnOnce(&mut openlab_core::Workspace)) -> (Rig, VirtualMidi) {
    let midi = VirtualMidi::with(&[MTC_IN], &[]);
    let m = midi.clone();
    let mut r = Rig::at_with(
        SR,
        BL,
        cues,
        |ws, _| setup(ws),
        |c| c.midi = MidiConfig::Virtual(m),
    );
    assert!(r.s.wait_for(|c| c.midi_listed().is_some()));
    r.take_out();
    (r, midi)
}

/// Play MTC in and see the cues fire: quarter frames lock and start each cue on its frame; a
/// full frame moves the list at once; a stream whose rate is not the list's is followed at the
/// list's labels and shows the rate it has.
#[test]
fn play_mtc_in_and_see_the_cues_fire() {
    let rate = TimecodeRate::Fps30Nd;
    let (mut r, midi) = mtc_rig(three(), |ws| {
        ws.cue_lists[0].timecode = mtc_sync(TimecodeFormat::Fps30Nd);
    });
    play_mtc(&mut r, &midi, rate, "0:59:59:00", 0.9, true);
    assert!(fired(&r).is_empty());
    play_mtc(&mut r, &midi, rate, "0:59:59:27", 4.5, false);
    assert_eq!(fired(&r), vec![id(1), id(2), id(3)]);
    let e = elapsed(&r.take_out(), &[1, 2, 3]);
    // MTC is dated at the wake that takes it: a block of slack.
    let block = BL as f64 / f64::from(SR);
    assert!(((e[0] - e[1]) - 2.0).abs() < block + 0.001, "{e:?}");
    assert!(((e[1] - e[2]) - 2.0).abs() < block + 0.001, "{e:?}");

    // A full frame back before cue 2 re-arms it at once: stopped by then, it starts again;
    // cue 1, still playing, is left playing.
    r.s.transport(openlab_core::protocol::TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    assert_eq!(r.state(2), CueState::Idle);
    play_mtc(&mut r, &midi, rate, "1:00:01:20", 1.0, true);
    assert_eq!(fired(&r), vec![id(1), id(2), id(3), id(2)]);
    assert_eq!(r.state(1), CueState::Running);

    // 25 frames a second into a list at 30: followed at 30's labels, the rate shown.
    let (mut r, midi) = mtc_rig(three(), |ws| {
        ws.cue_lists[0].timecode = mtc_sync(TimecodeFormat::Fps30Nd);
    });
    play_mtc(&mut r, &midi, TimecodeRate::Fps25, "0:59:59:00", 1.0, true);
    let seen = statuses(&r.take_out());
    assert!(
        seen.iter().any(|s| s.state == TimecodeInputState::Running
            && s.format_seen == Some(TimecodeFormat::Fps25)),
        "{seen:?}"
    );
}

/// Show Mode and the engine under stress, for MTC: a thousand damaged messages start nothing
/// and block nothing; a GO still plays.
#[test]
fn a_flood_of_damaged_mtc_starts_nothing() {
    let (mut r, midi) = mtc_rig(three(), |ws| {
        ws.cue_lists[0].timecode = mtc_sync(TimecodeFormat::Fps30Nd);
    });
    let mut state = 7u32;
    for i in 0..1000u32 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = (state >> 24) as u8;
        let message: Vec<u8> = match i % 4 {
            0 => vec![0xF1, b & 0x7F],
            1 => vec![0xF1],
            2 => vec![0xF0, 0x7F, 0x7F, 0x01, 0x01, 0x7F, 0x7F, 0x7F, 0x7F, 0xF7],
            _ => vec![0xF0, 0x7F, 0x7F, 0x01, 0x01, b & 0x7F],
        };
        midi.receive(MTC_IN, &message);
        if i % 50 == 0 {
            r.run(BL);
        }
    }
    run_secs(&mut r, 0.5);
    assert!(fired(&r).is_empty());
    for n in 1..=3 {
        assert_eq!(r.state(n), CueState::Idle);
    }
    go(&mut r.s);
    r.run(BL * 2);
    assert_eq!(r.state(1), CueState::Running, "GO still plays");
}

/// Two lists, two sources: one follows LTC, the other MTC; each starts its own cues, and the
/// LTC stopping leaves the MTC list running.
#[test]
fn two_lists_two_sources() {
    let rate = TimecodeRate::Fps30Nd;
    let second = openlab_core::CueListId(uuid::Uuid::from_u128(0x2_0000));
    let (mut r, midi) = mtc_rig(vec![timed(1, "1:00:00:00", 30.0)], |ws| {
        ws.cue_lists[0].timecode = ltc_sync(TimecodeFormat::Fps30Nd);
        let mut list = ws.cue_lists[0].clone();
        list.id = second;
        list.name = "Second".into();
        list.cues = vec![timed(2, "2:00:00:00", 30.0)];
        list.timecode = mtc_sync(TimecodeFormat::Fps30Nd);
        ws.cue_lists.push(list);
    });
    let mut wave = ltc(rate, "0:59:59:00", 1.5);
    wave.extend(silence(3.0));
    r.signal = Signal::Wave {
        channel: CODE_CHANNEL,
        wave: Arc::new(wave),
    };
    play_mtc(&mut r, &midi, rate, "1:59:59:00", 1.5, true);
    assert_eq!(fired(&r), vec![id(1), id(2)]);
    // The LTC has stopped: its list pauses its cue; the MTC list runs on.
    play_mtc(&mut r, &midi, rate, "2:00:00:15", 1.5, false);
    assert_eq!(r.state(1), CueState::Paused);
    assert_eq!(r.state(2), CueState::Running);
    let seen = statuses(&r.take_out());
    let of = |list| seen.iter().rev().find(|s| s.list == list).map(|s| s.state);
    assert_eq!(of(list_id()), Some(TimecodeInputState::Waiting));
    assert_eq!(of(second), Some(TimecodeInputState::Running));
}

/// A mono 32-bit float WAV at the engine's rate (no resampling between file and output).
fn wav_at_engine_rate(samples: &[f32]) -> std::path::PathBuf {
    let path = wav(samples);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[24..28].copy_from_slice(&SR.to_le_bytes());
    bytes[28..32].copy_from_slice(&(SR * 4).to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Code returns after a stop with the on-stop choice "do nothing": an Audio cue still playing
/// plays on. It is not started again, which would be its second trigger (here Stop).
#[test]
fn a_playing_cue_whose_second_trigger_is_stop_plays_on_when_the_code_returns() {
    let rate = TimecodeRate::Fps30Nd;
    let path = wav_at_engine_rate(&dc(10 * SR as usize, 0.25));
    let mut a = audio(1, &path, 0);
    a.triggers.timecode = trigger("1:00:00:00");
    a.second_trigger = openlab_core::SecondTrigger::Stop;
    let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
    sync.on_stop = TimecodeStop::Nothing;
    sync.freewheel = 0.25;
    let mut wave = ltc(rate, "0:59:59:00", 2.0);
    wave.extend(silence(1.0));
    wave.extend(ltc(rate, "1:00:03:00", 1.0));
    let mut r = ltc_rig(vec![a], sync, wave);
    run_secs(&mut r, 2.8);
    assert_eq!(r.state(1), CueState::Running);
    assert!(
        (statuses(&r.take_out()).iter()).any(|s| s.state == TimecodeInputState::Waiting),
        "the code stopped"
    );
    run_secs(&mut r, 1.0);
    assert_eq!(r.state(1), CueState::Running, "still playing");
    assert_eq!(fired(&r), vec![id(1)], "not started again");
}

/// A client that connects (or asks for a snapshot) while nothing about a list changes still
/// sees its status: here a list waiting on a source that is not there.
#[test]
fn a_client_connecting_later_sees_each_lists_timecode_status() {
    let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
    sync.channel = 9;
    let mut r = ltc_rig(three(), sync, silence(1.0));
    run_secs(&mut r, 0.2);
    let seen = statuses(&r.take_out());
    assert_eq!(
        seen.last().map(|s| (s.state, s.problem)),
        Some((
            TimecodeInputState::Waiting,
            Some(TimecodeInputProblem::SourceMissing)
        ))
    );
    run_secs(&mut r, 0.2);
    assert!(statuses(&r.take_out()).is_empty(), "nothing changed");
    let rid = r.s.request_id();
    r.s.send(ClientMessage::Request {
        id: rid,
        request: Request::Snapshot,
    });
    run_secs(&mut r, 0.05);
    let seen = statuses(&r.take_out());
    assert_eq!(
        seen.iter()
            .map(|s| (s.list, s.state, s.problem))
            .collect::<Vec<_>>(),
        vec![(
            list_id(),
            TimecodeInputState::Waiting,
            Some(TimecodeInputProblem::SourceMissing)
        )]
    );
}

/// NFR-22 for an Audio cue: started by timecode at the wake that sees its frame, its sound
/// lines up with the code to within a millisecond, whatever part of a wake the frame fell in.
#[test]
fn an_audio_cue_started_by_timecode_lines_up_with_the_code() {
    let rate = TimecodeRate::Fps30Nd;
    // A ramp: the value says how far into the file the output is.
    let scale = f64::from(1u32 << 18);
    let ramp: Vec<f32> = (0..4 * SR).map(|k| (f64::from(k) / scale) as f32).collect();
    let path = wav_at_engine_rate(&ramp);
    let mut a = audio(1, &path, 0);
    a.triggers.timecode = trigger("1:00:00:00");
    // 67 frames on: 107 200 samples, not a whole number of blocks.
    let mut b = audio(2, &path, 1);
    b.triggers.timecode = trigger("1:00:02:07");
    let wave = ltc(rate, "0:59:59:00", 5.0);
    let mut r = ltc_rig(vec![a, b], ltc_sync(TimecodeFormat::Fps30Nd), wave);
    run_secs(&mut r, 4.5);
    assert_eq!(fired(&r), vec![id(1), id(2)]);
    // Where each output's ramp would be zero: the output sample its file's top lines up with.
    let all = r.s.audio();
    let width = all.len() / usize::try_from(r.s.rendered()).unwrap();
    let top = |ch: usize| {
        let at = |t: usize| f64::from(all[t * width + ch]);
        let (t1, t2) = (all.len() / width - SR as usize / 2, all.len() / width - 1);
        let slope = (at(t2) - at(t1)) / (t2 - t1) as f64;
        assert!(slope > 0.0, "output {ch} plays the ramp");
        t1 as f64 - at(t1) / slope
    };
    let apart = top(1) - top(0);
    let want = 67.0 * f64::from(SR) / 30.0;
    assert!(
        (apart - want).abs() <= f64::from(SR) / 1000.0,
        "{apart} samples apart, the code {want}"
    );
}

/// A list's own timecode trigger is a GO on it when its code reaches the frame, once.
#[test]
fn a_lists_own_timecode_trigger_is_a_go_on_it() {
    let long = |n| cue(n, CueKind::Wait { duration: 60.0 });
    let code = ltc(TimecodeRate::Fps25, "0:59:58:00", 4.0);
    let mut r = ltc_rig(
        vec![long(1), long(2)],
        ltc_sync(TimecodeFormat::Fps25),
        code,
    );
    let mut triggers = r.s.control().workspace().cue_lists[0]
        .settings
        .triggers
        .clone();
    triggers.timecode = trigger("1:00:00:00");
    let set = Command::SetCueListProperty {
        id: list_id(),
        property: CueProperty::Triggers { value: triggers },
    };
    assert!(!refused(&command(&mut r, set)));
    run_secs(&mut r, 1.5);
    assert_eq!(r.state(1), CueState::Idle);
    run_secs(&mut r, 2.0);
    assert_eq!(r.state(1), CueState::Running);
    assert_eq!(r.state(2), CueState::Idle);
}

/// The code reaches the list's trigger right after another computer moved the playhead: the list
/// starts where it stands.
#[test]
fn a_list_started_by_timecode_after_a_guests_move_starts_what_stands_by() {
    let long = |n| cue(n, CueKind::Wait { duration: 60.0 });
    let env = crate::common::env();
    let guests = GuestConfig::new(ProbeClock::system());
    let mut r = Rig::at_with(
        SR,
        BL,
        vec![long(1), long(2), long(3)],
        |ws, _| {
            ws.cue_lists[0].timecode = ltc_sync(TimecodeFormat::Fps25);
            ws.cue_lists[0].settings.triggers.timecode = trigger("1:00:00:00");
        },
        |c| {
            c.guests = Some(guests.clone());
            c.app_dirs = Some(env.dirs.clone());
            c.show_path = Some(env.show_path());
        },
    );
    r.signal = Signal::Wave {
        channel: CODE_CHANNEL,
        wave: Arc::new(ltc(TimecodeRate::Fps25, "0:59:58:00", 4.0)),
    };
    run_secs(&mut r, 1.9);
    crate::guests::a_guest_moves_the_playhead(&mut r.s, &guests, 3);
    run_secs(&mut r, 1.0);
    let runs = [1, 2, 3].map(|n| r.state(n) == CueState::Running);
    assert_eq!(runs, [false, false, true]);
}

/// Code joined after a Stop cue's frame and its target's: the target starts from where it would be.
#[test]
fn joining_late_with_a_stop_cue_due_before_its_target_starts_the_target() {
    let mut stop = timed(1, "1:00:00:00", 1.0);
    stop.kind =
        serde_json::from_value(serde_json::json!({ "type": "stop", "target": id(2) })).unwrap();
    let cues = vec![stop, timed(2, "1:00:01:00", 60.0)];
    let code = ltc(TimecodeRate::Fps25, "1:00:10:00", 2.0);
    let mut r = ltc_rig(cues, ltc_sync(TimecodeFormat::Fps25), code);
    run_secs(&mut r, 1.0);
    assert_eq!(r.state(2), CueState::Running);
}

/// The timecode input switch of Override Controls, as the app and OSC send it.
fn input_override(r: &mut Rig, disabled: bool) {
    let id = r.s.request_id();
    r.s.send(ClientMessage::Request {
        id,
        request: Request::SetTimecodeInputOverride { disabled },
    });
}

/// Switched off while a list chases the code: the playing cue plays on, no later cue starts,
/// the status still shows what arrives, and the code ending does not run the on-stop choice.
#[test]
fn incoming_timecode_switched_off_starts_nothing_and_stops_nothing() {
    let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
    sync.on_stop = TimecodeStop::Stop;
    sync.freewheel = 0.25;
    let wave = ltc(TimecodeRate::Fps30Nd, "0:59:59:00", 5.0);
    let mut r = ltc_rig(three(), sync, wave);
    run_secs(&mut r, 1.5);
    assert_eq!(fired(&r), vec![id(1)]);
    input_override(&mut r, true);
    r.take_out();
    run_secs(&mut r, 2.5);
    assert_eq!(fired(&r), vec![id(1)], "cue 2's time passed");
    assert_eq!(r.state(1), CueState::Running);
    assert_eq!(r.state(2), CueState::Idle);
    let seen = statuses(&r.take_out());
    assert!(
        seen.iter()
            .any(|s| s.state == TimecodeInputState::Running && s.frame.is_some()),
        "{seen:?}"
    );
    run_secs(&mut r, 2.5);
    assert_eq!(r.state(1), CueState::Running, "on stop did not fire");
    let last = statuses(&r.take_out()).pop().unwrap();
    assert_eq!(last.state, TimecodeInputState::Waiting);
}

/// A list's own trigger passed while the switch is off is no GO, then or when it is back on; one still
/// to come is.
#[test]
fn a_lists_own_trigger_passed_with_timecode_input_off_is_never_a_go() {
    let long = |n| cue(n, CueKind::Wait { duration: 60.0 });
    for (off_secs, goes) in [(3.0, false), (0.5, true)] {
        let code = ltc(TimecodeRate::Fps30Nd, "0:59:58:00", 6.0);
        let sync = ltc_sync(TimecodeFormat::Fps30Nd);
        let mut r = ltc_rig(vec![long(1), long(2)], sync, code);
        let mut triggers = r.s.control().workspace().cue_lists[0]
            .settings
            .triggers
            .clone();
        triggers.timecode = trigger("1:00:00:00");
        let set = Command::SetCueListProperty {
            id: list_id(),
            property: CueProperty::Triggers { value: triggers },
        };
        assert!(!refused(&command(&mut r, set)));
        run_secs(&mut r, 1.0);
        input_override(&mut r, true);
        run_secs(&mut r, off_secs);
        assert_eq!(r.state(1), CueState::Idle, "off");
        input_override(&mut r, false);
        run_secs(&mut r, 1.5);
        let want = if goes {
            CueState::Running
        } else {
            CueState::Idle
        };
        assert_eq!(r.state(1), want, "off for {off_secs} s");
        assert_eq!(r.state(2), CueState::Idle);
    }
}

/// Switched on while the code runs: the list's lookback rule judges the cues from the frame it
/// locks on again, as if the code had just begun; later cues start on their frames, and the
/// code's stop then runs the on-stop choice.
#[test]
fn incoming_timecode_switched_on_is_judged_by_the_lookback_from_then() {
    let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
    sync.on_start = TimecodeStart::Lookback;
    sync.lookback = 1.5;
    sync.on_stop = TimecodeStop::Stop;
    sync.freewheel = 0.25;
    let cues = vec![
        timed(1, "1:00:00:00", 0.5),
        timed(2, "1:00:02:00", 30.0),
        timed(3, "1:00:05:00", 30.0),
    ];
    let wave = ltc(TimecodeRate::Fps30Nd, "0:59:59:00", 7.0);
    let mut r = ltc_rig(cues, sync, wave);
    input_override(&mut r, true);
    run_secs(&mut r, 4.0);
    assert!(fired(&r).is_empty());
    input_override(&mut r, false);
    assert!(fired(&r).is_empty(), "not before the code is locked again");
    run_secs(&mut r, 0.5);
    assert_eq!(fired(&r), vec![id(2)], "cue 1 is beyond the lookback");
    run_secs(&mut r, 2.0);
    assert_eq!(fired(&r), vec![id(2), id(3)]);
    run_secs(&mut r, 1.5);
    assert_eq!(r.state(2), CueState::Idle);
    assert_eq!(r.state(3), CueState::Idle);
}

/// Switched on during a freewheel: the code has stopped, so its old clock starts nothing.
#[test]
fn incoming_timecode_switched_on_after_the_code_stopped_starts_nothing() {
    let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
    sync.freewheel = 2.0;
    let wave = ltc(TimecodeRate::Fps30Nd, "0:59:59:00", 2.0);
    let mut r = ltc_rig(three(), sync, wave);
    input_override(&mut r, true);
    run_secs(&mut r, 2.5);
    input_override(&mut r, false);
    run_secs(&mut r, 3.0);
    assert!(fired(&r).is_empty());
}

/// One switch for every workspace, one opened while it is off included.
#[test]
fn incoming_timecode_switched_off_holds_every_workspace() {
    let (mut r, midi) = mtc_rig(three(), |ws| {
        ws.cue_lists[0].timecode = mtc_sync(TimecodeFormat::Fps30Nd);
    });
    input_override(&mut r, true);
    let mut other = workspace(vec![timed(4, "1:00:00:00", 30.0)]);
    other.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(101));
    other.cue_lists[0].timecode = mtc_sync(TimecodeFormat::Fps30Nd);
    r.s.open_doc(DocSource::Workspace(Box::new(other))).unwrap();
    let rate = TimecodeRate::Fps30Nd;
    play_mtc(&mut r, &midi, rate, "0:59:59:00", 1.5, true);
    assert!(fired(&r).is_empty(), "neither workspace");
    input_override(&mut r, false);
    play_mtc(&mut r, &midi, rate, "1:00:00:15", 0.5, false);
    let mut both = fired(&r);
    both.sort_unstable();
    assert_eq!(both, vec![id(1), id(4)]);
}

/// A cue the code's stop paused is still that stop's after the switch goes off and on: the code
/// returning resumes it where it stood, or starts it again from a rewound time.
#[test]
fn the_timecode_input_switch_keeps_a_cue_the_codes_stop_paused() {
    let rate = TimecodeRate::Fps30Nd;
    for back in ["1:00:01:00", "0:59:59:00"] {
        let mut wave = ltc(rate, "0:59:59:00", 2.0);
        wave.extend(silence(1.0));
        wave.extend(ltc(rate, back, 2.0));
        let sync = ltc_sync(TimecodeFormat::Fps30Nd);
        let mut r = ltc_rig(vec![timed(1, "1:00:00:00", 30.0)], sync, wave);
        run_secs(&mut r, 2.8);
        assert_eq!(r.state(1), CueState::Paused, "{back}");
        input_override(&mut r, true);
        input_override(&mut r, false);
        run_secs(&mut r, 2.0);
        assert_eq!(r.state(1), CueState::Running, "{back}");
    }
}

/// Code that ran on unbroken while the switch was off: no cue taken before fires again, ended or
/// stopped by hand, and a cue passed while off follows the list's on-start choice, once.
#[test]
fn switching_timecode_input_off_and_on_fires_no_cue_twice() {
    for (on_start, after) in [
        (TimecodeStart::AllEarlier, vec![1, 2, 3, 4]),
        (TimecodeStart::DoNotStart, vec![1, 2, 3]),
    ] {
        let mut sync = ltc_sync(TimecodeFormat::Fps30Nd);
        sync.on_start = on_start;
        let cues = vec![
            timed(1, "1:00:00:00", 0.5),
            timed(2, "1:00:01:00", 0.5),
            timed(3, "1:00:02:00", 30.0),
            timed(4, "1:00:04:00", 0.2),
        ];
        let wave = ltc(TimecodeRate::Fps30Nd, "0:59:59:00", 8.0);
        let mut r = ltc_rig(cues, sync, wave);
        run_secs(&mut r, 4.5);
        r.s.transport(openlab_core::protocol::TransportAction::Stop {
            cue: id(3),
            fade_out: None,
        });
        input_override(&mut r, true);
        run_secs(&mut r, 1.0);
        input_override(&mut r, false);
        run_secs(&mut r, 1.0);
        let want: Vec<CueId> = after.into_iter().map(id).collect();
        assert_eq!(fired(&r), want, "{on_start:?}");
        assert_eq!(r.state(3), CueState::Idle, "{on_start:?}");
    }
}

/// Code that stopped and started again further back while the switch was off: nothing happens
/// until it is on, then the cues from the rewound time that the code has passed start, once.
#[test]
fn a_rewind_while_timecode_input_is_off_is_taken_when_it_is_on() {
    let rate = TimecodeRate::Fps30Nd;
    let mut wave = ltc(rate, "0:59:59:00", 3.0);
    wave.extend(silence(1.0));
    wave.extend(ltc(rate, "0:59:59:00", 4.0));
    let cues = vec![timed(1, "1:00:00:00", 0.5), timed(2, "1:00:05:00", 30.0)];
    let mut r = ltc_rig(cues, ltc_sync(TimecodeFormat::Fps30Nd), wave);
    run_secs(&mut r, 2.0);
    input_override(&mut r, true);
    run_secs(&mut r, 4.0);
    assert_eq!(fired(&r), vec![id(1)]);
    input_override(&mut r, false);
    run_secs(&mut r, 1.0);
    assert_eq!(fired(&r), vec![id(1), id(1)]);
}
