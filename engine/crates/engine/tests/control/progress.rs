// SPDX-License-Identifier: GPL-3.0-or-later

//! `progress` for cues without a voice: pre-wait and post-wait countdowns in `waits`,
//! silent actions (Wait cues) in `items`, at the existing rate, per doc, and nothing when idle
//! (docs/protocol.md section 4). Offline render driver at [`RATE`].

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, DocId, ProgressItem, ServerMessage, TransportAction, WaitProgress, WireWait,
};
use openlab_core::{Command, ContinueMode, CueKind, CueProperty, GroupMode, WorkspaceId};
use openlab_engine::control::DocSource;
use openlab_engine::control::REPORT_HZ;
use openlab_engine::control::offline::OfflineShow;
use uuid::Uuid;

const SEC: u64 = RATE as u64;

fn timed(mut c: openlab_core::Cue, pre: f64, post: f64) -> openlab_core::Cue {
    c.pre_wait = pre;
    c.post_wait = post;
    c.continue_mode = ContinueMode::AutoContinue;
    c
}

fn wait(n: u128, seconds: f64) -> openlab_core::Cue {
    cue(n, CueKind::Wait { duration: seconds })
}

/// A silent cue that acts for `seconds` with a post-wait of its own: a Fade cue on an idle empty
/// group (it runs its duration and changes nothing). A Wait cue's post-wait is its duration.
fn fade_on_idle(n: u128, target: u128, seconds: f64) -> openlab_core::Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: seconds,
            curve: openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear),
            levels: openlab_core::FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-6.0),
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
    )
}

type Report = (Vec<ProgressItem>, Vec<WaitProgress>);

fn reports(msgs: &[ServerMessage]) -> Vec<Report> {
    msgs.iter()
        .filter_map(|m| match m {
            ServerMessage::Progress { items, waits, .. } => Some((items.clone(), waits.clone())),
            _ => None,
        })
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// Pre-wait 1 s, a 2 s silent action, post-wait 3 s (auto-continue to a memo).
fn timed_show() -> OfflineShow {
    show(workspace(vec![
        timed(fade_on_idle(1, 3, 2.0), 1.0, 3.0),
        cue(2, CueKind::Memo),
        cue(
            3,
            CueKind::Group {
                crossfade: Default::default(),
                mode: openlab_core::GroupMode::Timeline,
                children: vec![],
            },
        ),
    ]))
}

#[test]
fn pre_wait_wait_cue_and_post_wait_count_in_progress_at_the_report_rate() {
    let mut s = timed_show();
    s.take_outbound();
    let at = start(&mut s, 1);
    s.run(SEC * 5);
    let msgs = s.take_outbound();
    for m in &msgs {
        check_wire(m);
    }
    let r = reports(&msgs);
    // About 30 Hz over the 4 s the cue counts (at most 30 Hz; ticks every block).
    let limit = (5 * REPORT_HZ + 1) as usize;
    assert!(r.len() <= limit && r.len() >= 4 * 25, "{}", r.len());

    // While pre-waiting: one pre-wait countdown, no action.
    let pre: Vec<&WaitProgress> = r
        .iter()
        .filter(|(i, _)| i.is_empty())
        .filter_map(|(_, w)| w.first())
        .filter(|w| w.wait == WireWait::PreWait)
        .collect();
    assert!(pre.len() >= 20, "{}", pre.len());
    for w in &pre {
        assert_eq!(w.cue, id(1));
        assert!(close(w.elapsed + w.remaining, 1.0), "{w:?}");
    }
    assert!(pre.last().unwrap().elapsed > pre.first().unwrap().elapsed);

    // While the Wait cue's action runs: its action in `items`, its post-wait in `waits`.
    let action: Vec<&Report> = r.iter().filter(|(i, _)| !i.is_empty()).collect();
    assert!(action.len() >= 50, "{}", action.len());
    for (items, waits) in &action {
        let [item] = items.as_slice() else {
            panic!("{items:?}")
        };
        assert_eq!(item.cue, id(1));
        assert!(
            close(item.elapsed + item.remaining.unwrap(), 2.0),
            "{item:?}"
        );
        let [post] = waits.as_slice() else {
            panic!("{waits:?}")
        };
        assert_eq!(post.wait, WireWait::PostWait);
        // The post-wait counts from the action start, as the action does.
        assert!(close(post.elapsed, item.elapsed), "{post:?} {item:?}");
        assert!(close(post.elapsed + post.remaining, 3.0), "{post:?}");
    }

    // After the action, the post-wait alone; then nothing once the memo is triggered.
    let post_only = r
        .iter()
        .filter(|(i, w)| i.is_empty() && w.iter().any(|w| w.wait == WireWait::PostWait))
        .count();
    assert!(post_only >= 20, "{post_only}");
    assert!(s.rendered() > at + 4 * SEC);
    s.run(SEC);
    assert!(reports(&s.take_outbound()).is_empty());
}

#[test]
fn paused_timers_report_frozen_values() {
    let mut s = timed_show();
    start(&mut s, 1);
    s.run(SEC * 2);
    s.transport(TransportAction::PauseAll);
    s.run(SEC / 10);
    s.take_outbound();
    s.run(SEC);
    let r = reports(&s.take_outbound());
    assert!(r.len() >= 25, "{}", r.len());
    assert!(r.iter().all(|x| *x == r[0]), "{r:?}");
    let (items, waits) = &r[0];
    assert_eq!(items.len(), 1);
    assert_eq!(waits.len(), 1);
    assert!(
        items[0].elapsed > 0.9 && items[0].elapsed < 1.2,
        "{items:?}"
    );
    // Resumed, they count on from there.
    s.transport(TransportAction::ResumeAll);
    s.run(SEC / 2);
    let after = reports(&s.take_outbound());
    assert!(after.last().unwrap().0[0].elapsed > items[0].elapsed + 0.4);
}

#[test]
fn panic_and_stop_end_the_progress_messages() {
    for panic in [true, false] {
        let mut s = timed_show();
        start(&mut s, 1);
        s.run(SEC * 2);
        assert!(!reports(&s.take_outbound()).is_empty());
        if panic {
            s.transport(TransportAction::PANIC);
        } else {
            s.transport(TransportAction::StopAll);
        }
        // Silent cues stop at once; the panic window lasts 0.1 s.
        s.run(SEC / 5);
        s.take_outbound();
        s.run(SEC);
        assert!(reports(&s.take_outbound()).is_empty(), "panic {panic}");
    }
}

#[test]
fn no_progress_is_sent_while_nothing_counts() {
    let mut s = timed_show();
    s.take_outbound();
    s.run(SEC * 2);
    assert!(reports(&s.take_outbound()).is_empty());
    // A loaded cue does not count either.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.5,
    });
    s.run(SEC);
    assert!(reports(&s.take_outbound()).is_empty());
}

#[test]
fn a_docs_timers_go_to_that_doc_only() {
    let mut s = timed_show();
    let mut other = workspace(vec![timed(wait(1, 2.0), 1.0, 0.0)]);
    other.id = WorkspaceId(Uuid::from_u128(200));
    let doc = s.open_doc(DocSource::Workspace(Box::new(other))).unwrap();
    s.settle_media();
    s.take_outbound_tagged();
    s.transport_doc(
        doc,
        TransportAction::Start {
            cue: id(1),
            audition: false,
        },
    );
    s.run(SEC / 2);
    let tagged = s.take_outbound_tagged();
    let docs: Vec<Option<DocId>> = tagged
        .iter()
        .filter(|o| matches!(o.message, ServerMessage::Progress { .. }))
        .map(|o| o.doc)
        .collect();
    assert!(docs.len() >= 10, "{}", docs.len());
    assert!(docs.iter().all(|d| *d == Some(doc)), "{docs:?}");
}

/// What the voice's output was playing, as a file frame, at the sample `elapsed` seconds into the
/// cue (the ramp file's sample `i` is `(i + 1) / 2^20`).
fn heard_frame(ch: &[f32], first: usize, elapsed: f64) -> Option<f64> {
    let at = first + (elapsed * f64::from(RATE)).round() as usize;
    ch.get(at).map(|v| f64::from(*v) * 1_048_576.0 - 1.0)
}

fn item_positions(msgs: &[ServerMessage], cue: u128) -> Vec<(f64, f64)> {
    reports(msgs)
        .iter()
        .flat_map(|(items, _)| items.iter())
        .filter(|i| i.cue == id(cue))
        .filter_map(|i| i.position.map(|p| (i.elapsed, p)))
        .collect()
}

fn frames_of(seconds: f64) -> f64 {
    seconds * f64::from(RATE)
}

#[test]
fn a_looping_slice_reports_file_positions_inside_the_slice_on_every_pass() {
    // 1600 frames cut at 800: the first slice plays three times, then the rest once.
    let path = wav(&ramp(1600));
    let c = with_slices(audio(1, &path, 0), &[(secs(800), 3)], 1);
    let mut s = show(workspace(vec![c]));
    s.take_outbound();
    start(&mut s, 1);
    s.run(3200);
    let msgs = s.take_outbound();
    let ch = s.channel(0);
    let first = first_nonzero(&ch).unwrap();
    let pos = item_positions(&msgs, 1);
    assert!(pos.len() >= 8, "{}", pos.len());
    let wraps = pos.windows(2).filter(|w| w[1].1 < w[0].1).count();
    // Three passes of the slice: it returned to the start twice, then moved on to the rest.
    assert_eq!(wraps, 2, "{pos:?}");
    for &(elapsed, p) in &pos {
        if frames_of(elapsed) < 2400.0 - 200.0 {
            assert!(
                (0.0..800.0).contains(&frames_of(p)),
                "{elapsed} {}",
                frames_of(p)
            );
        }
        // It is where the audio is.
        if let Some(heard) = heard_frame(&ch, first, elapsed) {
            assert!(
                (heard - frames_of(p)).abs() <= 1.0,
                "{elapsed}: {heard} vs {}",
                frames_of(p)
            );
        }
    }
    assert!(pos.iter().any(|(_, p)| frames_of(*p) >= 800.0));
    for m in &msgs {
        check_wire(m);
    }
}

/// A skipped slice is never where the cue is: the reported file position (the play line in the
/// waveform) goes from the end of the slice before it to the start of the one after, and is
/// where the audio is.
#[test]
fn the_file_position_jumps_over_a_skipped_slice() {
    // 2400 frames cut at 800 and 1600, the middle slice skipped.
    let path = wav(&ramp(2400));
    let c = with_counts(
        audio(1, &path, 0),
        &[
            (secs(800), openlab_core::PlayCount::ONCE),
            (secs(1600), openlab_core::PlayCount::Skip),
        ],
        openlab_core::PlayCount::ONCE,
    );
    let mut s = show(workspace(vec![c]));
    s.take_outbound();
    start(&mut s, 1);
    s.run(2400);
    let msgs = s.take_outbound();
    let ch = s.channel(0);
    let first = first_nonzero(&ch).unwrap();
    let pos = item_positions(&msgs, 1);
    assert!(pos.len() >= 4, "{pos:?}");
    assert!(
        pos.iter()
            .all(|(_, p)| !(800.0..1600.0).contains(&frames_of(*p))),
        "never inside the skipped slice: {pos:?}"
    );
    assert!(pos.iter().any(|(_, p)| frames_of(*p) < 800.0), "{pos:?}");
    assert!(pos.iter().any(|(_, p)| frames_of(*p) >= 1600.0), "{pos:?}");
    for &(elapsed, p) in &pos {
        if let Some(heard) = heard_frame(&ch, first, elapsed) {
            assert!(
                (heard - frames_of(p)).abs() <= 1.0,
                "{elapsed}: {heard} vs {}",
                frames_of(p)
            );
        }
    }
    // What is left is counted on what plays: 1600 frames in all.
    assert_eq!(last_nonzero(&ch), Some(first + 1599));
}

fn devamp_cue(n: u128, target: u128, stop: bool) -> openlab_core::Cue {
    cue(
        n,
        CueKind::Devamp {
            target: Some(id(target)),
            start_next_cue: false,
            stop_target_when_slice_ends: stop,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    )
}

#[test]
fn after_a_devamp_the_file_position_moves_on_to_the_next_slice() {
    // Loop 0..800 until devamped, then 800..1600 once.
    let path = wav(&ramp(1600));
    let looped = with_slices(audio(1, &path, 0), &[(secs(800), 0)], 1);
    let mut s = show(workspace(vec![looped, devamp_cue(2, 1, false)]));
    s.take_outbound();
    start(&mut s, 1);
    s.run(2000);
    let looping = item_positions(&s.take_outbound(), 1);
    assert!(
        looping.iter().all(|(_, p)| frames_of(*p) < 800.0),
        "{looping:?}"
    );
    start(&mut s, 2);
    s.run(2400);
    let msgs = s.take_outbound();
    let ch = s.channel(0);
    let first = first_nonzero(&ch).unwrap();
    let after = item_positions(&msgs, 1);
    let moved = after
        .iter()
        .position(|(_, p)| frames_of(*p) >= 800.0)
        .unwrap_or_else(|| panic!("it moved on to the next slice: {after:?}"));
    // It never goes back once it has moved on, and it is where the audio is.
    for w in after[moved..].windows(2) {
        assert!(w[1].1 >= w[0].1, "{after:?}");
    }
    for &(elapsed, p) in &after {
        if let Some(heard) = heard_frame(&ch, first, elapsed) {
            assert!(
                (heard - frames_of(p)).abs() <= 1.0,
                "{elapsed}: {heard} vs {}",
                frames_of(p)
            );
        }
    }
}

#[test]
fn a_devamp_stop_keeps_the_position_inside_the_loop() {
    let path = wav(&ramp(1600));
    let looped = with_slices(audio(1, &path, 0), &[(secs(800), 0)], 1);
    let mut s = show(workspace(vec![looped, devamp_cue(2, 1, true)]));
    start(&mut s, 1);
    s.run(1000);
    start(&mut s, 2);
    s.take_outbound();
    s.run(2400);
    let pos = item_positions(&s.take_outbound(), 1);
    assert!(!pos.is_empty());
    assert!(pos.iter().all(|(_, p)| frames_of(*p) < 800.0), "{pos:?}");
}

/// A previewed cue counts as a play does (elapsed, remaining and where its voice is in the file),
/// so the cue list's Duration cell and the Time & Loops tab's play line follow it; once the preview
/// stops one more message goes out without it.
#[test]
fn a_previewed_cue_reports_its_progress_and_the_report_stops_with_it() {
    let path = wav(&ramp(1600));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(800);
    let msgs = s.take_outbound();
    let items: Vec<ProgressItem> = reports(&msgs)
        .into_iter()
        .flat_map(|(items, _)| items)
        .filter(|i| i.cue == id(1))
        .collect();
    assert!(items.len() >= 3, "{items:?}");
    assert!(
        items.windows(2).all(|w| w[1].elapsed > w[0].elapsed),
        "counts: {items:?}"
    );
    let total = frames_of(1600.0 / f64::from(RATE));
    for i in &items {
        let left = i.remaining.map(frames_of).unwrap_or(-1.0);
        assert!(
            (frames_of(i.elapsed) + left - total).abs() < 2.0,
            "ends with the file: {i:?}"
        );
        let at = i.position.map(frames_of).unwrap_or(-1.0);
        assert!(
            (at - frames_of(i.elapsed)).abs() < 2.0,
            "the file position: {i:?}"
        );
    }
    let last = items.last().map(|i| frames_of(i.elapsed)).unwrap_or(0.0);
    assert!((500.0..=800.0).contains(&last), "{last}");
    s.transport(TransportAction::StopPreview { cue: Some(id(1)) });
    s.run(u64::from(RATE) / 2);
    let after = s.take_outbound();
    let withdrawn = reports(&after)
        .iter()
        .rev()
        .find(|(items, _)| items.iter().all(|i| i.cue != id(1)))
        .is_some();
    assert!(withdrawn, "a message without the cue follows the stop");
    s.take_outbound();
    s.run(u64::from(RATE) / 2);
    assert!(
        reports(&s.take_outbound()).is_empty(),
        "nothing more once it is gone"
    );
    for m in &msgs {
        check_wire(m);
    }
}

/// A loaded cue previewed has one item in each message, the preview's, not the point it was
/// loaded at; when the preview stops its loaded point comes back.
#[test]
fn a_loaded_cue_previewed_reports_the_preview_then_its_loaded_point_again() {
    let path = wav(&ramp(4800));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let loaded_at = 3600.0 / f64::from(RATE);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: loaded_at,
    });
    s.run(400);
    s.take_outbound();
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(1200);
    let during = reports(&s.take_outbound());
    assert!(!during.is_empty());
    for (items, _) in &during {
        let mine: Vec<&ProgressItem> = items.iter().filter(|i| i.cue == id(1)).collect();
        assert_eq!(mine.len(), 1, "one item per message: {items:?}");
        let at = mine[0].position.map(frames_of).unwrap_or(-1.0);
        assert!(
            at < 1300.0,
            "the preview's place, from the cue's start: {:?}",
            mine[0]
        );
    }
    s.transport(TransportAction::StopPreview { cue: Some(id(1)) });
    s.run(u64::from(RATE) / 2);
    let back = reports(&s.take_outbound());
    let last = back
        .last()
        .and_then(|(items, _)| items.iter().find(|i| i.cue == id(1)).cloned());
    let at = last.and_then(|i| i.position).unwrap_or(-1.0);
    assert!(
        (at - loaded_at).abs() < 1e-3,
        "the loaded point again: {at}"
    );
}

/// Flow: Load to Time on a cue without a voice (a Fade, a Wait, a Group) shows the loaded time
/// in its row: the progress message carries how far into its action each one stands, once,
/// and nothing more while they stand there.
#[test]
fn a_cue_without_a_voice_loaded_to_a_time_reports_where_it_stands() {
    // No continues, so no sequence carries one load into the next cue.
    let mut fade = fade_on_idle(1, 3, 6.0);
    fade.pre_wait = 1.0;
    let mut s = show(workspace(vec![
        fade,
        wait(2, 6.0),
        cue(
            3,
            CueKind::Group {
                crossfade: Default::default(),
                mode: openlab_core::GroupMode::Timeline,
                children: vec![],
            },
        ),
    ]));
    s.take_outbound();
    for (cue, at) in [(1, 5.0), (2, 4.0), (3, 4.0)] {
        s.transport(TransportAction::Load { cue: id(cue), at });
    }
    s.run(SEC);
    let r = reports(&s.take_outbound());
    let (items, _) = r.last().expect("a progress message for the loaded set");
    let stands: Vec<(u128, f64, Option<f64>)> = items
        .iter()
        .map(|i| (i.cue.0.as_u128(), i.elapsed, i.position))
        .collect();
    // The Fade's 1 s pre-wait is behind it: 4 s into its action.
    assert_eq!(
        stands,
        vec![(1, 4.0, None), (2, 4.0, None), (3, 4.0, None)],
        "{r:?}"
    );
    s.run(SEC);
    assert!(reports(&s.take_outbound()).is_empty());
}

/// The Load to Time bar's slider spans the standing-by cue's whole sequence (`sequence_span`):
/// a 1 s pre-wait and 2 s Fade that auto-continues after a 3 s post-wait into a 6 s Wait is
/// 1 + 3 + 6 = 10 s; an unknown cue has none.
#[test]
fn sequence_span_answers_the_length_of_the_cues_sequence() {
    use openlab_core::protocol::{ClientMessage, OkBody, Outcome, Request, ResultData};
    let mut s = show(workspace(vec![
        timed(fade_on_idle(1, 3, 2.0), 1.0, 3.0),
        wait(2, 6.0),
        cue(
            3,
            CueKind::Group {
                crossfade: Default::default(),
                mode: openlab_core::GroupMode::Timeline,
                children: vec![],
            },
        ),
    ]));
    let mut span = |cue: u128| {
        let id = s.request_id();
        s.send(ClientMessage::Request {
            id,
            request: Request::SequenceSpan {
                cue: openlab_core::CueId(Uuid::from_u128(cue)),
            },
        })
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Result {
                outcome:
                    Outcome::Ok(OkBody {
                        data: Some(ResultData::SequenceSpan { span }),
                        ..
                    }),
                ..
            } => Some(span),
            _ => None,
        })
        .expect("sequence_span")
    };
    assert_eq!(span(1), Some(10.0));
    assert_eq!(span(99), None);
}

// ----- groups: progress towards the shown length (the cue list's bar) -----

/// `seconds` of a steady level.
fn tone(n: u128, seconds: u64) -> openlab_core::Cue {
    audio(n, &wav(&dc((seconds * SEC) as usize, 0.25)), 0)
}

fn group(n: u128, mode: GroupMode, children: Vec<openlab_core::Cue>) -> openlab_core::Cue {
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )
}

fn playlist(n: u128, loop_: bool, children: Vec<openlab_core::Cue>) -> openlab_core::Cue {
    let mode = GroupMode::Playlist {
        loop_,
        shuffle: false,
    };
    group(n, mode, children)
}

/// `c`, a playlist, crossfading over `seconds`.
fn crossfading(mut c: openlab_core::Cue, seconds: f64) -> openlab_core::Cue {
    if let CueKind::Group { crossfade, .. } = &mut c.kind {
        crossfade.on = true;
        crossfade.duration = seconds;
    }
    c
}

fn opened(cues: Vec<openlab_core::Cue>) -> OfflineShow {
    let mut s = show(workspace(cues));
    s.settle_media();
    s.take_outbound();
    s
}

/// Cue `n`'s item in the last message of those since the last call, if it has one.
fn last_item(s: &mut OfflineShow, n: u128) -> Option<ProgressItem> {
    let r = reports(&s.take_outbound());
    let (items, _) = r.last()?;
    items.iter().find(|i| i.cue == id(n)).cloned()
}

/// Plays on for `seconds`, then cue `n`'s latest item.
fn after(s: &mut OfflineShow, seconds: f64, n: u128) -> Option<ProgressItem> {
    s.run((seconds * SEC as f64) as u64);
    last_item(s, n)
}

/// The item of cue `n` shows `elapsed` of `length`, within a report's time.
#[track_caller]
#[allow(clippy::expect_used)]
fn counts(item: Option<ProgressItem>, elapsed: f64, length: f64) {
    let item = item.expect("an item");
    assert!((item.elapsed - elapsed).abs() < 0.1, "{item:?}");
    let left = item.remaining.expect("time left, for the bar");
    assert!((item.elapsed + left - length).abs() < 0.01, "{item:?}");
}

/// What clients are told of a shown length.
fn shown(s: &OfflineShow, n: u128) -> Option<f64> {
    let all = s.control().snapshot().shown_times;
    all.iter().find(|t| t.cue == id(n)).and_then(|t| t.length)
}

fn run_state(s: &OfflineShow, n: u128) -> openlab_core::CueState {
    s.control().engine().state(id(n))
}

fn edit(s: &mut OfflineShow, n: u128, property: CueProperty) {
    let rid = s.request_id();
    let command = Box::new(Command::SetCueProperty {
        id: id(n),
        property,
    });
    s.send(ClientMessage::Command {
        id: rid,
        command,
        coalesce: None,
    });
}

#[test]
fn a_running_group_counts_with_a_bar() {
    let mut s = opened(vec![
        group(1, GroupMode::Timeline, vec![tone(2, 10), tone(3, 5)]),
        crossfading(
            playlist(10, false, vec![tone(11, 10), tone(12, 5), tone(13, 5)]),
            3.0,
        ),
    ]);
    assert_eq!((shown(&s, 1), shown(&s, 10)), (Some(10.0), Some(14.0)));
    for (n, length) in [(1, 10.0), (10, 14.0)] {
        start(&mut s, n);
        counts(after(&mut s, 2.0, n), 2.0, length);
        s.transport(TransportAction::PauseAll);
        s.run(SEC / 10);
        let paused = after(&mut s, 1.0, n);
        counts(paused, 2.0, length);
        assert_eq!(after(&mut s, 1.0, n), paused, "it stands");
        s.transport(TransportAction::ResumeAll);
        counts(after(&mut s, 1.0, n), 3.0, length);
        s.transport(TransportAction::StopAll);
        s.run(SEC / 2);
        s.take_outbound();
        assert_eq!(after(&mut s, 1.0, n), None);
    }
    // Next by hand: the length stays and the count goes on.
    start(&mut s, 10);
    s.run(SEC * 2);
    s.transport(TransportAction::PlaylistNext { cue: id(10) });
    counts(after(&mut s, 1.0, 10), 3.0, 14.0);
    // An edit while it runs: the new length at once.
    edit(&mut s, 12, CueProperty::PreWait { value: 4.0 });
    counts(after(&mut s, 1.0, 10), 4.0, 18.0);
    s.transport(TransportAction::StopAll);
    s.run(SEC / 2);
    // Loaded to a time: the point, and the rest of the length, which an edit changes too.
    for (n, length) in [(1, 10.0), (10, 18.0)] {
        s.take_outbound();
        s.transport(TransportAction::Load {
            cue: id(n),
            at: 5.0,
        });
        counts(after(&mut s, 1.0, n), 5.0, length);
    }
    edit(&mut s, 2, CueProperty::PreWait { value: 2.0 });
    counts(after(&mut s, 1.0, 1), 5.0, 12.0);
}

#[test]
fn past_its_length_or_without_one() {
    let endless = |n| {
        let mut c = tone(n, 1);
        if let CueKind::Audio {
            last_slice_play_count,
            ..
        } = &mut c.kind
        {
            *last_slice_play_count = openlab_core::PlayCount::Endless;
        }
        c
    };
    let mut long = tone(32, 6);
    long.armed = false;
    let mut s = opened(vec![
        playlist(1, true, vec![tone(2, 1), tone(3, 1)]),
        group(10, GroupMode::Timeline, vec![tone(11, 2), endless(12)]),
        playlist(20, false, vec![endless(21)]),
        group(30, GroupMode::Timeline, vec![tone(31, 2), long]),
        group(40, GroupMode::StartFirstAndEnter, vec![tone(41, 3)]),
        group(50, GroupMode::StartFirstAndGoToNext, vec![tone(51, 3)]),
        group(60, GroupMode::StartRandom, vec![tone(61, 3)]),
    ]);
    // A loop's second pass, and a timeline with an endless child past one: no time left, so
    // no bar, and the group still runs.
    for (n, length) in [(1, 2.0), (10, 2.0)] {
        assert_eq!(shown(&s, n), Some(length));
        start(&mut s, n);
        counts(after(&mut s, 1.0, n), 1.0, length);
        let past = after(&mut s, 2.0, n).expect("an item");
        assert!(
            past.elapsed > length && past.remaining.is_none(),
            "{past:?}"
        );
        assert_eq!(run_state(&s, n), openlab_core::CueState::Running);
        s.transport(TransportAction::StopAll);
        s.run(SEC / 2);
    }
    // Unknown (zero) and blank (none told): no time left, while their children count as usual.
    for (n, child, length) in [
        (20, 21, Some(0.0)),
        (40, 41, None),
        (50, 51, None),
        (60, 61, None),
    ] {
        assert_eq!(shown(&s, n), length, "{n}");
        s.take_outbound();
        start(&mut s, n);
        s.run(SEC / 2);
        let r = reports(&s.take_outbound());
        let items = &r.last().expect("progress").0;
        let of = |n| items.iter().find(|i| i.cue == id(n)).expect("an item");
        assert_eq!(of(n).remaining, None, "{n}");
        assert!(of(child).elapsed > 0.3, "{child}");
        s.transport(TransportAction::StopAll);
        s.run(SEC / 2);
    }
    // Report only: a timeline shown as long as its disarmed child has no time left to count,
    // and is over when what plays is.
    assert_eq!(shown(&s, 30), Some(6.0));
    s.take_outbound();
    start(&mut s, 30);
    let item = after(&mut s, 1.0, 30).expect("an item");
    assert!(item.elapsed > 0.9 && item.remaining.is_none(), "{item:?}");
    s.run(SEC * 3 / 2);
    assert_eq!(run_state(&s, 30), openlab_core::CueState::Idle);
}

/// What the app draws a playlist child's Post-Wait from: the shown post-wait, the child's own
/// progress item and its falling mark.
#[test]
fn the_time_to_the_join_counts() {
    let mut b = tone(12, 5);
    b.pre_wait = 1.0;
    let mut s = opened(vec![crossfading(
        playlist(10, false, vec![tone(11, 10), b, tone(13, 5)]),
        3.0,
    )]);
    let post = |s: &OfflineShow, n: u128| {
        let all = s.control().snapshot().shown_times;
        all.iter()
            .find(|t| t.cue == id(n))
            .and_then(|t| t.post_wait)
    };
    assert_eq!(
        (post(&s, 11), post(&s, 12), post(&s, 13)),
        (Some(7.0), Some(2.0), Some(0.0))
    );
    start(&mut s, 10);
    let a = after(&mut s, 2.0, 11).expect("A's item");
    assert!((a.elapsed - 2.0).abs() < 0.1, "{a:?}");
    s.transport(TransportAction::PauseAll);
    s.run(SEC / 10);
    let held = after(&mut s, 1.0, 11);
    assert_eq!(after(&mut s, 1.0, 11), held);
    s.transport(TransportAction::ResumeAll);
    // To the join, 7 s into A: A is marked as falling there, and B (in its pre-wait) has no
    // item yet; its count starts with its action.
    s.run(SEC * 9 / 2);
    assert!(!s.control().engine().is_crossfading_out(id(11)));
    s.take_outbound();
    s.run(SEC);
    assert!(s.control().engine().is_crossfading_out(id(11)));
    assert_eq!(last_item(&mut s, 12), None);
    let b = after(&mut s, 1.0, 12).expect("B's item");
    assert!(b.elapsed < 1.0, "{b:?}");
    // Next by hand: the old child is marked as falling, the new one's count starts.
    s.transport(TransportAction::PlaylistNext { cue: id(10) });
    let c = after(&mut s, 0.5, 13).expect("C's item");
    assert!((c.elapsed - 0.5).abs() < 0.1, "{c:?}");
    assert!(s.control().engine().is_crossfading_out(id(12)));
}
