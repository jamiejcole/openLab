// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Timecode cues (CT-33; QLab 5 manual pp. 378-379) end to end: the cue is played by the real
//! engine on the offline device, and its output channel is decoded as LTC by a reader written
//! here from SMPTE 12M (biphase mark, 80-bit words ending in the sync word).

use crate::show::*;
use openlab_core::protocol::TransportAction;
use openlab_core::{CueKind, TimecodeRate};
use openlab_engine::control::ManualClock;
use openlab_engine::control::offline::OfflineShow;

const R48: u32 = 48_000;
const B: u64 = 256;

fn timecode_cue(
    channel: u16,
    rate: TimecodeRate,
    start: u32,
    end: Option<u32>,
) -> openlab_core::Cue {
    cue(
        1,
        CueKind::Timecode {
            patch: patch_id(),
            channel,
            rate,
            start_frame: start,
            end_frame: end,
        },
    )
}

/// One decoded frame: its label fields, the drop-frame flag and the sample its word started on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Decoded {
    h: u32,
    m: u32,
    s: u32,
    f: u32,
    drop: bool,
    at: usize,
}

/// Reads LTC from `x`: edges by sign change (the signal's first sound counts as one; falling
/// back to silence does not), cells of one bit period (a zero) or two half periods (a one),
/// frames by the sync word. As a hardware reader (libltc), a cell counts only once the edge
/// that closes it is heard, so a signal cut at the end of its last frame loses that frame.
fn decode(x: &[f32], bit_samples: f64) -> Vec<Decoded> {
    let mut edges = Vec::new();
    let mut last = 0.0f32;
    for (i, &v) in x.iter().enumerate() {
        if v.abs() < 0.05 {
            continue;
        }
        if last == 0.0 || (v > 0.0) != (last > 0.0) {
            edges.push(i);
        }
        last = v;
    }
    // Bits with the sample each started on.
    let mut bits: Vec<(u8, usize)> = Vec::new();
    let mut i = 0;
    while i + 1 < edges.len() {
        let d = (edges[i + 1] - edges[i]) as f64;
        if (d - bit_samples).abs() < bit_samples * 0.25 {
            bits.push((0, edges[i]));
            i += 1;
        } else if (d - bit_samples / 2.0).abs() < bit_samples * 0.2 && i + 2 < edges.len() {
            let d2 = (edges[i + 2] - edges[i + 1]) as f64;
            assert!(
                (d2 - bit_samples / 2.0).abs() < bit_samples * 0.2,
                "half cell alone at {}",
                edges[i]
            );
            bits.push((1, edges[i]));
            i += 2;
        } else {
            // The first and last edges of the signal, or the start: resynchronise.
            i += 1;
        }
    }
    let sync = [0u8, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1];
    let mut out = Vec::new();
    let mut k = 64;
    while k + 16 <= bits.len() {
        if bits[k..k + 16].iter().map(|b| b.0).eq(sync.iter().copied()) {
            let w = &bits[k - 64..k];
            let val = |at: usize, n: usize| {
                (0..n).fold(0u32, |acc, j| acc | (u32::from(w[at + j].0) << j))
            };
            out.push(Decoded {
                f: val(0, 4) + 10 * val(8, 2),
                drop: w[10].0 == 1,
                s: val(16, 4) + 10 * val(24, 3),
                m: val(32, 4) + 10 * val(40, 3),
                h: val(48, 4) + 10 * val(56, 2),
                at: w[0].1,
            });
            k += 80;
        } else {
            k += 1;
        }
    }
    out
}

fn label(d: &Decoded, rate: TimecodeRate) -> Option<u32> {
    rate.frame_of(d.h, d.m, d.s, d.f)
}

/// Plays a Timecode cue on output 2 and returns the device's two channels and its start sample.
fn play(rate: TimecodeRate, start: u32, end: Option<u32>, run: u64) -> (Vec<f32>, Vec<f32>, usize) {
    let ws = workspace(vec![timecode_cue(2, rate, start, end)]);
    let mut s = show_at(ws, R48, B);
    // GO on the playhead, which stands on it.
    let at = go(&mut s) as usize;
    s.run(run);
    (s.channel(0), s.channel(1), at)
}

#[test]
fn flow_2_the_output_carries_ltc_from_the_start_frame_advancing_at_the_rate() {
    let rate = TimecodeRate::Fps25;
    let start = rate.parse("1:00:00:00").unwrap();
    let (left, right, at) = play(rate, start, Some(start + 25), R48 as u64 * 3 / 2);
    // Output 1 carries nothing; output 2 the code, from the cue's start sample.
    assert!(left.iter().all(|v| *v == 0.0), "other channel silent");
    let first = first_nonzero(&right).unwrap();
    assert!(first >= at && first < at + B as usize, "{first} vs {at}");
    let frames = decode(&right, f64::from(R48) / (80.0 * 25.0));
    assert_eq!(frames.len(), 25, "every frame to the end");
    assert_eq!(label(&frames[0], rate), Some(start), "{:?}", frames[0]);
    assert!(!frames[0].drop);
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(label(f, rate), Some(start + i as u32), "{f:?}");
        // One frame every 1/25 s, to the sample: 1920 samples apart.
        assert_eq!(f.at - frames[0].at, i * 1920, "{f:?}");
    }
    // Flow 3: it stops by itself at its end frame (1 s) and the edge closing it (one bit,
    // 24 samples), and nothing follows.
    let last = last_nonzero(&right).unwrap();
    assert!(
        (last as i64 - (first as i64 + R48 as i64 + 24)).abs() <= 2,
        "{last} vs {first}"
    );
    let peak = right.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!((peak - openlab_audio::LTC_LEVEL).abs() < 1e-3, "{peak}");
}

#[test]
fn flow_4_a_drop_frame_rate_skips_the_dropped_labels_and_sets_its_flag() {
    let rate = TimecodeRate::Fps29_97Df;
    let start = rate.parse("0:00:59;20").unwrap();
    let (_, right, _) = play(rate, start, Some(start + 20), R48 as u64);
    let frames = decode(&right, f64::from(R48) * 1001.0 / (80.0 * 30_000.0));
    assert_eq!(frames.len(), 20, "every frame to the end");
    let labels: Vec<String> = frames
        .iter()
        .map(|f| rate.label(label(f, rate).unwrap()))
        .collect();
    assert_eq!(labels[0], "0:00:59;20");
    assert_eq!(labels[9], "0:00:59;29");
    assert_eq!(labels[10], "0:01:00;02");
    assert!(frames.iter().all(|f| f.drop));
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(label(f, rate), Some(start + i as u32));
    }
}

#[test]
fn flow_6_stop_and_panic_silence_the_code_at_once() {
    for panic in [false, true] {
        let rate = TimecodeRate::Fps30Nd;
        let ws = workspace(vec![timecode_cue(1, rate, 0, None)]);
        let mut s = show_at(ws, R48, B);
        crate::show::start(&mut s, 1);
        s.run(R48 as u64 / 2);
        let stop_at = s.now() as usize;
        if panic {
            s.panic_all();
        } else {
            s.transport(TransportAction::StopAll);
        }
        s.run(R48 as u64 / 2);
        let left = s.channel(0);
        assert!(left[..stop_at].iter().any(|v| *v != 0.0));
        let last = last_nonzero(&left).unwrap();
        // Within a block and a short declick: well under 10 ms.
        assert!(last < stop_at + 480, "panic {panic}: {last} vs {stop_at}");
        assert!(s.channel(1).iter().all(|v| *v == 0.0));
    }
}

/// Sends an edit to cue 1 and asserts it was accepted.
fn edit(
    s: &mut openlab_engine::control::offline::OfflineShow,
    property: openlab_core::CueProperty,
) {
    use openlab_core::protocol::{ClientMessage, Outcome, ServerMessage};
    let id = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: crate::show::id(1),
            property,
        }),
        coalesce: None,
    });
    assert!(
        !replies.iter().any(|m| matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )),
        "{replies:?}"
    );
}

#[test]
fn flow_3_an_edited_end_time_or_duration_is_where_the_code_stops() {
    let rate = TimecodeRate::Fps25;
    let start = rate.parse("1:00:00:00").unwrap();
    for by_duration in [false, true] {
        // A new cue's long default end, edited down to half a second.
        let ws = workspace(vec![timecode_cue(1, rate, start, Some(start + 90_000))]);
        let mut s = show_at(ws, R48, B);
        if by_duration {
            edit(&mut s, openlab_core::CueProperty::Duration { value: 0.5 });
        } else {
            let mut value = serde_json::Map::new();
            value.insert("end_frame".into(), serde_json::json!(start + 12));
            edit(&mut s, openlab_core::CueProperty::KindFields { value });
        }
        let at = go(&mut s) as usize;
        s.run(u64::from(R48));
        let left = s.channel(0);
        let frames = decode(&left, f64::from(R48) / (80.0 * 25.0));
        let n = if by_duration { 13 } else { 12 };
        assert_eq!(frames.len(), n, "by duration {by_duration}");
        assert_eq!(label(&frames[n - 1], rate), Some(start + n as u32 - 1));
        let last = last_nonzero(&left).unwrap();
        assert!(last < at + n * 1920 + B as usize, "{last} vs {at}");
    }
}

/// Issue #931: a reader counts a bit only once the edge after it closes it, so the end frame is
/// read only if that edge is sent. After the end frame the code rises (every frame ends low),
/// holds half a bit and falls silent; the cue ends there, a bit after its end frame.
#[test]
fn the_end_frame_is_closed_by_an_edge_so_a_reader_reads_it() {
    let rate = TimecodeRate::Fps25;
    let start = rate.parse("1:00:00:00").unwrap();
    let (_, right, at) = play(rate, start, Some(start + 250), u64::from(R48) * 11);
    let first = first_nonzero(&right).unwrap();
    let frames = decode(&right, f64::from(R48) / (80.0 * 25.0));
    assert_eq!(frames.len(), 250, "every frame, the last included");
    assert_eq!(rate.label(label(&frames[249], rate).unwrap()), "1:00:09:24");
    // The end frame ends low on sample first + 10 s; the closing edge rises there.
    let end = first + 10 * R48 as usize;
    assert!(right[end - 1] < -0.4, "{}", right[end - 1]);
    assert!(
        right[end + 2..end + 12].iter().all(|v| *v > 0.45),
        "{:?}",
        &right[end..end + 12]
    );
    // Then silence within the bit, and nothing after it.
    assert!(right[end + 23].abs() < 1e-3, "{}", right[end + 23]);
    assert!(right[end + 24..].iter().all(|v| *v == 0.0));
    assert!(last_nonzero(&right).unwrap() < at + 10 * R48 as usize + 24 + B as usize);
}

/// The progress items reported for cue 1, as `(elapsed, remaining)` in seconds.
fn progress_of(msgs: &[openlab_core::protocol::ServerMessage]) -> Vec<(f64, Option<f64>)> {
    msgs.iter()
        .filter_map(|m| match m {
            openlab_core::protocol::ServerMessage::Progress { items, .. } => Some(items),
            _ => None,
        })
        .flatten()
        .filter(|i| i.cue == crate::show::id(1))
        .map(|i| (i.elapsed, i.remaining))
        .collect()
}

/// Issue #931 (QLab 5 manual p. 379): a cue with no end runs until stopped, so Active Cues has
/// no remaining time or bar for it: the engine reports none, and the cue goes on past midnight,
/// its labels wrapping to 0:00:00:00, until it is stopped.
#[test]
fn a_timecode_cue_with_no_end_reports_no_remaining_time_and_runs_past_midnight() {
    let rate = TimecodeRate::Fps25;
    let start = rate.parse("23:59:59:00").unwrap();
    let ws = workspace(vec![timecode_cue(1, rate, start, None)]);
    let mut s = show_at(ws, R48, B);
    go(&mut s);
    s.take_outbound();
    s.run(u64::from(R48) * 2);
    let shown = progress_of(&s.take_outbound());
    assert!(shown.len() >= 20, "{shown:?}");
    assert!(shown.iter().all(|(_, left)| left.is_none()), "{shown:?}");
    assert!(shown.last().unwrap().0 > 1.9, "{shown:?}");
    assert_eq!(
        s.control().engine().state(crate::show::id(1)),
        openlab_core::CueState::Running
    );
    // The code wraps at midnight and goes on.
    let left = s.channel(0);
    let frames = decode(&left, f64::from(R48) / (80.0 * 25.0));
    assert!(frames.len() >= 49, "{}", frames.len());
    let day = rate.frames_per_day();
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(label(f, rate), Some((start + i as u32) % day), "{f:?}");
    }
    assert_eq!(rate.label(label(&frames[25], rate).unwrap()), "0:00:00:00");
    // Stopped, it ends at once.
    s.transport(TransportAction::StopAll);
    s.run(u64::from(R48) / 10);
    assert_eq!(
        s.control().engine().state(crate::show::id(1)),
        openlab_core::CueState::Idle
    );
}

/// A cue with an end counts down to it: elapsed and remaining add up to its frames and the
/// edge closing them.
#[test]
fn a_timecode_cue_with_an_end_reports_its_remaining_time() {
    let rate = TimecodeRate::Fps25;
    let start = rate.parse("1:00:00:00").unwrap();
    let ws = workspace(vec![timecode_cue(1, rate, start, Some(start + 50))]);
    let mut s = show_at(ws, R48, B);
    go(&mut s);
    s.take_outbound();
    s.run(u64::from(R48));
    let shown = progress_of(&s.take_outbound());
    assert!(shown.len() >= 20, "{shown:?}");
    for (elapsed, left) in &shown {
        let left = left.expect("a remaining time");
        assert!((elapsed + left - 2.0005).abs() < 1e-3, "{elapsed} + {left}");
    }
}

/// Sets both output overrides as the app does (it always sends the pair it shows).
fn overrides(s: &mut OfflineShow, network: bool, timecode: bool) {
    let id = s.request_id();
    s.send(openlab_core::protocol::ClientMessage::Request {
        id,
        request: openlab_core::protocol::Request::SetOutputOverrides {
            midi: Default::default(),
            network_disabled: network,
            network: None,
            timecode_disabled: timecode,
        },
    });
}

/// Flow "Timecode output override stops LTC", "Overrides are independent": the code stops at
/// once, the cue keeps running and keeps its clock, and switching the override off resumes the
/// code at the frame the clock has reached; the network override is not touched by either.
#[test]
fn the_timecode_override_silences_the_code_while_the_cue_runs_and_its_clock_goes_on() {
    let rate = TimecodeRate::Fps25;
    let start = rate.parse("1:00:00:00").unwrap();
    let ws = workspace(vec![timecode_cue(1, rate, start, None)]);
    let mut s = show_at(ws, R48, B);
    go(&mut s);
    s.run(u64::from(R48) / 2);
    overrides(&mut s, true, true);
    s.run(u64::from(R48) / 100);
    let off_at = s.now() as usize;
    s.run(u64::from(R48));
    overrides(&mut s, true, false);
    s.run(u64::from(R48) / 100);
    let on_at = s.now() as usize;
    s.run(u64::from(R48) / 2);
    let out = s.channel(0);
    assert!(
        out[..off_at - 2000].iter().any(|v| *v != 0.0),
        "sounded before"
    );
    let silent = &out[off_at + 480..on_at - 480];
    assert!(
        silent.iter().all(|v| v.abs() < 1e-6),
        "silent while overridden"
    );
    // Still running; the network override stays on and the timecode one is off.
    assert_eq!(
        s.control().engine().state(crate::show::id(1)),
        openlab_core::CueState::Running
    );
    assert!(s.control().network_output_disabled());
    assert!(!s.control().timecode_output_disabled());
    // The code is back and its labels follow the cue's clock (about 2 s after the start).
    // The code comes back mid-word, so a reader starts at the first offset it can lock on.
    let (skip, frames) = (on_at + 4800..on_at + 9600)
        .step_by(97)
        .find_map(|skip| {
            std::panic::catch_unwind(|| decode(&out[skip..], f64::from(R48) / (80.0 * 25.0)))
                .ok()
                .filter(|f| !f.is_empty())
                .map(|f| (skip, f))
        })
        .expect("code resumed");
    let first = frames.first().expect("code resumed");
    let elapsed_frames = label(first, rate).unwrap() - start;
    let expected = ((skip + first.at) as f64 / f64::from(R48) * 25.0) as u32;
    assert!(
        elapsed_frames.abs_diff(expected) <= 40,
        "{elapsed_frames} vs {expected}"
    );
}

/// A Timecode cue started while the override is on runs silent, and is heard from the moment
/// the override goes off.
#[test]
fn a_timecode_cue_started_under_the_override_runs_silent() {
    let rate = TimecodeRate::Fps25;
    let ws = workspace(vec![timecode_cue(1, rate, 0, None)]);
    let mut s = show_at(ws, R48, B);
    overrides(&mut s, false, true);
    s.run(u64::from(R48) / 50);
    go(&mut s);
    s.run(u64::from(R48) / 2);
    assert!(s.channel(0).iter().all(|v| v.abs() < 1e-6));
    assert_eq!(
        s.control().engine().state(crate::show::id(1)),
        openlab_core::CueState::Running
    );
    overrides(&mut s, false, false);
    s.run(u64::from(R48) / 2);
    assert!(s.channel(0).iter().any(|v| v.abs() > 0.1));
}

/// The other overrides' request never changes the timecode input switch.
#[test]
fn the_output_override_request_leaves_the_timecode_input_override() {
    let ws = workspace(vec![timecode_cue(1, TimecodeRate::Fps25, 0, None)]);
    let mut s = show_at(ws, R48, B);
    assert!(
        !s.control().timecode_input_disabled(),
        "on in a fresh engine"
    );
    let id = s.request_id();
    s.send(openlab_core::protocol::ClientMessage::Request {
        id,
        request: openlab_core::protocol::Request::SetTimecodeInputOverride { disabled: true },
    });
    overrides(&mut s, false, false);
    assert!(s.control().timecode_input_disabled());
}

/// Flow "Override starts off after relaunch": a fresh engine has both overrides off.
#[test]
fn a_fresh_engine_has_no_timecode_override() {
    let ws = workspace(vec![timecode_cue(1, TimecodeRate::Fps25, 0, None)]);
    let s = show_at(ws, R48, B);
    assert!(!s.control().timecode_output_disabled());
    assert!(!s.control().network_output_disabled());
}

/// A remote flipping switches as fast as it can does not fill the log: a window's worth is
/// logged and the rest counted.
#[test]
fn flipping_an_override_does_not_fill_the_log() {
    let ws = workspace(vec![timecode_cue(1, TimecodeRate::Fps25, 0, None)]);
    let mut c = config_at(&ws, R48, B);
    // Stands still: every flip is in one window.
    c.clock = ManualClock::new(1_700_000_000_000).clock();
    let mut s = show_with(ws, c);
    for n in 0..500 {
        overrides(&mut s, n % 2 == 0, false);
    }
    let logged = (s.control().show_log().tail(1000).into_iter())
        .filter(|e| e.message.starts_with("network output"))
        .count();
    assert!((1..=50).contains(&logged), "{logged}");
}
