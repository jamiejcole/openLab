// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The show log through the control loop on the offline driver (DX-02): what each kind of
//! event writes, `log_tail`, and the disk side, with a manual wall clock and no real waiting.

use crate::common::env;
use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, LogEntry, LogKind, LogLevel, OkBody, Outcome, Request, ResultData,
    ServerMessage, TransportAction,
};
use openlab_core::{CueKind, CueState};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{ControlConfig, Inbox, ManualClock, OscLogTicket};
use openlab_engine::diag::{LogLimits, LogSink, LogWriter, ShowLog};

const T0: i64 = 1_700_000_000_000;

fn timed(ws: &openlab_core::Workspace) -> (ControlConfig, ManualClock) {
    let clock = ManualClock::new(T0);
    let mut c = config(ws);
    c.clock = clock.clock();
    (c, clock)
}

fn tail(s: &mut OfflineShow, max: Option<u32>) -> (Vec<LogEntry>, u64) {
    let (entries, dropped, _) = tail_seq(s, max);
    (entries, dropped)
}

/// `log_tail`'s entries, `dropped` and `seq`.
fn tail_seq(s: &mut OfflineShow, max: Option<u32>) -> (Vec<LogEntry>, u64, u64) {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::LogTail { max },
    });
    match replies.last() {
        Some(ServerMessage::Result {
            outcome:
                Outcome::Ok(OkBody {
                    data:
                        Some(ResultData::LogTail {
                            entries,
                            dropped,
                            seq,
                        }),
                    ..
                }),
            ..
        }) => (entries.clone(), *dropped, *seq),
        other => panic!("no log tail: {other:?}"),
    }
}

/// The `log_entry` pushes among `msgs`.
fn pushed(msgs: &[ServerMessage]) -> Vec<(u64, LogEntry)> {
    msgs.iter()
        .filter_map(|m| match m {
            ServerMessage::LogEntry { seq, entry } => Some((*seq, entry.clone())),
            _ => None,
        })
        .collect()
}

fn pushing(ws: &openlab_core::Workspace) -> (ControlConfig, ManualClock) {
    let (mut c, clock) = timed(ws);
    c.push_log = true;
    (c, clock)
}

fn note(s: &mut OfflineShow, n: usize) {
    s.deliver(Inbox::Log {
        level: LogLevel::Info,
        message: format!("note {n}"),
    });
}

/// The entries without the engine's own start-up record.
fn events(s: &mut OfflineShow) -> Vec<LogEntry> {
    let (all, _) = tail(s, None);
    all.into_iter()
        .filter(|e| !(e.kind == LogKind::Engine && e.message.starts_with("openlab-engine")))
        .collect()
}

fn kinds(entries: &[LogEntry]) -> Vec<LogKind> {
    entries.iter().map(|e| e.kind).collect()
}

#[test]
fn a_trigger_go_start_and_stop_are_logged_in_order_with_their_fields() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]);
    let (c, clock) = timed(&ws);
    let mut s = show_with(ws, c);
    // The network layer announces an input just before it arrives.
    s.deliver(Inbox::Trigger {
        source: "osc 10.0.0.9".into(),
        detail: "transport go".into(),
    });
    clock.set(T0 + 250);
    go(&mut s);
    run_until_idle(&mut s, id(1), 8000);
    let log = events(&mut s);
    assert_eq!(
        kinds(&log),
        [
            LogKind::Trigger,
            LogKind::Go,
            LogKind::CueStart,
            LogKind::CueStop
        ],
        "{log:#?}"
    );
    assert_eq!(log[0].source.as_deref(), Some("osc 10.0.0.9"));
    assert_eq!(log[0].message, "transport go");
    assert_eq!(log[0].time_ms, T0);
    assert!(
        log[1].message.starts_with("GO: cue 1"),
        "{}",
        log[1].message
    );
    assert_eq!(log[1].cue, Some(id(1)));
    assert_eq!(log[1].time_ms, T0 + 250);
    for e in &log[1..] {
        assert_eq!(e.level, LogLevel::Info);
        assert_eq!(e.cue, Some(id(1)));
    }
    assert!(log[2].message.contains("started"));
    assert!(log[3].message.contains("stopped"));
    // Show time is the audio's: the stop is the 0.1 s file's length after the start.
    let (start, stop) = (log[2].show_time.unwrap(), log[3].show_time.unwrap());
    assert!(
        stop - start >= 0.09 && stop - start < 0.2,
        "{start} -> {stop}"
    );
    assert!(log.iter().all(|e| e.show_time.is_some()));
}

#[test]
fn other_transport_actions_are_logged_with_the_cue_they_name() {
    let path = wav(&dc(8000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]);
    let (c, _) = timed(&ws);
    let mut s = show_with(ws, c);
    start(&mut s, 2);
    s.run(200);
    s.transport(TransportAction::Pause { cue: id(2) });
    s.transport(TransportAction::Resume { cue: id(2) });
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.transport(TransportAction::Panic);
    let log = events(&mut s);
    let transports: Vec<(&str, Option<_>)> = log
        .iter()
        .filter(|e| e.kind == LogKind::Transport)
        .map(|e| (e.message.as_str(), e.cue))
        .collect();
    assert_eq!(
        transports,
        [
            ("start: cue 2 \"cue 2\"", Some(id(2))),
            ("pause: cue 2 \"cue 2\"", Some(id(2))),
            ("resume: cue 2 \"cue 2\"", Some(id(2))),
            ("stop: cue 2 \"cue 2\"", Some(id(2))),
            ("panic", None),
        ]
    );
    // One start for the cue, not one more for the resume.
    let starts = log.iter().filter(|e| e.kind == LogKind::CueStart).count();
    assert_eq!(starts, 1, "{log:#?}");
}

/// A cue with no name of its own is logged by the name shown for it, or by what else tells it apart.
#[test]
fn a_cue_with_no_name_is_logged_by_its_files_name_its_number_or_its_type() {
    let path = wav(&dc(800, 0.5));
    let mut cues = vec![
        audio(1, &path, 0),
        cue(2, CueKind::Memo),
        cue(3, CueKind::Memo),
        cue(4, CueKind::Memo),
    ];
    for cue in &mut cues {
        cue.name.clear();
    }
    cues[2].number = None;
    cues[3].number = None;
    cues[3].name = "Look".into();
    let ws = workspace(cues);
    let (c, _) = timed(&ws);
    let mut s = show_with(ws, c);
    for n in 1..=4 {
        start(&mut s, n);
    }
    let file = path.file_name().unwrap().to_str().unwrap();
    let logged: Vec<String> = events(&mut s)
        .into_iter()
        .filter(|e| e.kind == LogKind::Transport)
        .map(|e| e.message)
        .collect();
    assert_eq!(
        logged,
        [
            format!("start: cue 1 \"{file}\""),
            "start: cue 2".to_owned(),
            "start: memo cue with no number or name".to_owned(),
            "start: cue \"Look\"".to_owned(),
        ]
    );
}

#[test]
fn a_go_with_nothing_at_the_playhead_says_so() {
    let ws = workspace(vec![]);
    let (c, _) = timed(&ws);
    let mut s = show_with(ws, c);
    go(&mut s);
    let log = events(&mut s);
    // The engine also warns about it.
    assert_eq!(kinds(&log), [LogKind::Go, LogKind::Engine]);
    assert_eq!(log[1].level, LogLevel::Warn);
    assert_eq!(log[0].message, "GO: nothing at the playhead");
    assert_eq!(log[0].cue, None);
}

#[test]
fn a_cue_that_fails_is_logged_as_an_error_with_its_reason() {
    let path = wav(&dc(2000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (mut c, _) = timed(&ws);
    // No prime, so the stream is opened at the GO, after the file changed.
    c.prime_cues = 0;
    let mut s = show_with(ws, c);
    changed_rate(&path);
    go(&mut s);
    s.run(1500);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    let log = events(&mut s);
    let fail = log
        .iter()
        .find(|e| e.kind == LogKind::CueFail)
        .unwrap_or_else(|| panic!("{log:#?}"));
    assert_eq!(fail.level, LogLevel::Error);
    assert_eq!(fail.cue, Some(id(1)));
    assert!(fail.message.contains("stream_failed"), "{}", fail.message);
    assert_eq!(
        log.iter().filter(|e| e.kind == LogKind::CueFail).count(),
        1,
        "once"
    );
}

#[test]
fn a_go_on_a_broken_cue_is_logged_as_a_sentence_naming_the_cue() {
    let path = wav(&dc(2000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (mut c, _) = timed(&ws);
    c.prime_cues = 0;
    let mut s = show_with(ws, c);
    std::fs::remove_file(&path).unwrap();
    go(&mut s);
    s.run(1500);
    // Starting it again: a broken cue is not started, and the engine warns.
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let log = events(&mut s);
    let warn = log
        .iter()
        .find(|e| e.level == LogLevel::Warn && e.kind == LogKind::Engine)
        .unwrap_or_else(|| panic!("{log:#?}"));
    assert_eq!(warn.cue, Some(id(1)));
    assert_eq!(
        warn.message,
        "cue 1 \"cue 1\" is broken and was not started"
    );
}

#[test]
fn engine_warnings_and_errors_are_logged_and_still_broadcast() {
    let ws = workspace(vec![]);
    let (c, _) = timed(&ws);
    let mut s = show_with(ws, c);
    s.take_outbound();
    // A start for a cue that does not exist: the engine warns.
    s.transport(TransportAction::Start {
        cue: id(99),
        audition: false,
    });
    // An error from another thread (the network layer).
    s.deliver(Inbox::Log {
        level: LogLevel::Error,
        message: "something broke".into(),
    });
    let log = events(&mut s);
    let warn = log
        .iter()
        .find(|e| e.level == LogLevel::Warn)
        .unwrap_or_else(|| panic!("{log:#?}"));
    assert_eq!(warn.kind, LogKind::Engine);
    assert_eq!(warn.cue, Some(id(99)));
    assert!(warn.message.contains("unknown_cue"), "{}", warn.message);
    let error = log.iter().find(|e| e.level == LogLevel::Error).unwrap();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (LogKind::Engine, "something broke")
    );
    // The clients' `log` message is unchanged.
    assert!(s.take_outbound().iter().any(|m| matches!(
        m,
        ServerMessage::Log { level: LogLevel::Error, message } if message == "something broke"
    )));
}

#[test]
fn saving_and_opening_are_logged_as_document_events() {
    let e = env();
    let path = e.show_path();
    let ws = workspace(vec![]);
    let (mut c, _) = timed(&ws);
    c.app_dirs = Some(e.dirs.clone());
    let mut s = show_with(ws, c);
    // Saved, closed (an open show is `already_open`), opened again.
    let save_as = Request::SaveAs {
        path: path.to_string_lossy().into_owned(),
    };
    let id = s.request_id();
    s.send(ClientMessage::Request {
        id,
        request: save_as,
    });
    let id = s.request_id();
    s.send(ClientMessage::Close {
        id,
        doc: None,
        discard_changes: false,
    });
    let open = Request::Open {
        path: path.to_string_lossy().into_owned(),
        recovery: None,
        standby: None,
    };
    let id = s.request_id();
    s.send(ClientMessage::Request { id, request: open });
    let log = events(&mut s);
    let docs: Vec<&str> = log
        .iter()
        .filter(|e| e.kind == LogKind::Document)
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(
        docs,
        [
            format!("saved {}", path.display()),
            format!("workspace closed: {}", path.display()),
            format!("workspace opened: {}", path.display())
        ]
    );
}

#[test]
fn log_tail_answers_the_newest_entries_oldest_first_and_all_without_a_limit() {
    let ws = workspace(vec![]);
    let (c, clock) = timed(&ws);
    let mut s = show_with(ws, c);
    for n in 0..5 {
        clock.set(T0 + n);
        s.deliver(Inbox::Trigger {
            source: "ui".into(),
            detail: format!("t{n}"),
        });
    }
    let (two, dropped) = tail(&mut s, Some(2));
    assert_eq!(dropped, 0);
    assert_eq!(
        two.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(),
        ["t3", "t4"]
    );
    let (all, _) = tail(&mut s, None);
    assert_eq!(all.len(), 6, "start-up record and five triggers");
    assert_eq!(tail(&mut s, Some(0)).0.len(), 0);
    // The ring is bounded: a flood keeps the newest.
    for n in 0..2500 {
        // A new rate-limit window each time, so every one is recorded.
        clock.set(T0 + 100_000 + n * 20_000);
        s.deliver(Inbox::Trigger {
            source: "ui".into(),
            detail: format!("flood{n}"),
        });
    }
    let (all, _) = tail(&mut s, None);
    assert_eq!(all.len(), openlab_engine::diag::log::RING_CAPACITY);
    assert_eq!(all.last().unwrap().message, "flood2499");
}

#[test]
fn a_stuck_disk_writer_drops_and_counts_while_control_keeps_running() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (mut c, clock) = timed(&ws);
    // A writer that never reads: two lines fit, the rest are lost.
    let (sink, _stuck) = LogSink::detached(2);
    c.show_log = ShowLog::new(Some(sink));
    let mut s = show_with(ws, c);
    s.take_outbound();
    let at = go(&mut s) as usize;
    for n in 0..50 {
        // A new rate-limit window each time, so every one is recorded.
        clock.set(T0 + n * 20_000);
        s.deliver(Inbox::Trigger {
            source: "ui".into(),
            detail: format!("t{n}"),
        });
    }
    s.run(1000);
    // Control went on: the cue played its sound on its exact sample.
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    let (entries, dropped) = tail(&mut s, None);
    assert!(dropped >= 50, "{dropped}");
    // Nothing was lost from the in-memory log.
    assert!(
        entries
            .iter()
            .filter(|e| e.kind == LogKind::Trigger)
            .count()
            == 50
    );
    // And the loss is reported, to the clients and in the log.
    assert!(s.take_outbound().iter().any(|m| matches!(
        m,
        ServerMessage::Log { level: LogLevel::Warn, message } if message.contains("fell behind")
    )));
    assert!(entries.iter().any(|e| e.message.contains("fell behind")));
}

#[test]
fn a_flood_of_triggers_from_one_source_is_bounded_and_summarised_and_gos_are_kept() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]);
    let (c, clock) = timed(&ws);
    let mut s = show_with(ws, c);
    for n in 0..500 {
        s.deliver(Inbox::Trigger {
            source: "osc 10.0.0.9".into(),
            detail: format!("transport go {n}"),
        });
    }
    // Another source is not held back by the first one's flood.
    s.deliver(Inbox::Trigger {
        source: "ui".into(),
        detail: "transport go".into(),
    });
    go(&mut s);
    let from = |log: &[LogEntry], who: &str| {
        log.iter()
            .filter(|e| e.kind == LogKind::Trigger && e.source.as_deref() == Some(who))
            .count()
    };
    let log = events(&mut s);
    assert_eq!(from(&log, "osc 10.0.0.9"), 5, "the first few, no more");
    assert_eq!(from(&log, "ui"), 1);
    assert!(
        log.iter().any(|e| e.kind == LogKind::Go),
        "GO is not limited"
    );
    // The window ends: the next input from the source says how many were left out.
    clock.advance(10_000);
    s.deliver(Inbox::Trigger {
        source: "osc 10.0.0.9".into(),
        detail: "transport go".into(),
    });
    let log = events(&mut s);
    let summary = log
        .iter()
        .find(|e| e.message.contains("495 more input(s) not logged"))
        .unwrap_or_else(|| panic!("{log:#?}"));
    assert_eq!(summary.source.as_deref(), Some("osc 10.0.0.9"));
    assert_eq!(from(&log, "osc 10.0.0.9"), 5 + 1 + 1);
}

#[test]
fn a_source_that_goes_quiet_still_gets_its_suppressed_summary() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (c, clock) = timed(&ws);
    let mut s = show_with(ws, c);
    for _ in 0..8 {
        s.deliver(Inbox::Trigger {
            source: "osc 10.0.0.9".into(),
            detail: "transport go".into(),
        });
    }
    clock.advance(10_000);
    s.tick();
    let log = events(&mut s);
    assert!(
        log.iter()
            .any(|e| e.message.contains("3 more input(s) not logged")),
        "{log:#?}"
    );
}

/// The "fell behind" notice is itself a record a full queue refuses: it must not feed itself.
#[test]
fn the_fell_behind_notice_does_not_repeat_itself_while_the_writer_is_stuck() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (mut c, clock) = timed(&ws);
    let (sink, _stuck) = LogSink::detached(2);
    c.show_log = ShowLog::new(Some(sink));
    let mut s = show_with(ws, c);
    s.take_outbound();
    let notices = |s: &mut OfflineShow| {
        s.take_outbound()
            .iter()
            .filter(|m| {
                matches!(m, ServerMessage::Log { message, .. } if message.contains("fell behind"))
            })
            .count()
    };
    for n in 0..10 {
        s.deliver(Inbox::Trigger {
            source: "ui".into(),
            detail: format!("t{n}"),
        });
    }
    // Many control ticks with the queue still full: one notice, not one per tick.
    s.run(48_000 * 5);
    assert_eq!(notices(&mut s), 1);
    // Ten seconds later, still stuck and still losing records: one more, not a stream.
    clock.advance(11_000);
    s.deliver(Inbox::Trigger {
        source: "ui".into(),
        detail: "again".into(),
    });
    s.run(48_000 * 5);
    assert_eq!(notices(&mut s), 1);
    let (entries, _) = tail(&mut s, None);
    let in_ring = entries
        .iter()
        .filter(|e| e.message.contains("fell behind"))
        .count();
    assert_eq!(
        in_ring, 2,
        "the ring keeps the history, not a flood of notices"
    );
}

#[test]
fn records_reach_the_log_file_as_json_lines_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("Logs");
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (mut c, clock) = timed(&ws);
    let (sink, writer) =
        LogWriter::start(logs.clone(), LogLimits::default(), clock.clock()).unwrap();
    c.show_log = ShowLog::new(Some(sink));
    let mut s = show_with(ws, c);
    s.deliver(Inbox::Trigger {
        source: "ui".into(),
        detail: "transport go".into(),
    });
    go(&mut s);
    run_until_idle(&mut s, id(1), 8000);
    let (in_memory, dropped) = tail(&mut s, None);
    assert_eq!(dropped, 0);
    // Stopping the control loop ends the writer after it has written what is queued.
    drop(s);
    assert!(writer.finish(std::time::Duration::from_secs(30)));
    let text = std::fs::read_to_string(logs.join("openlab.log")).unwrap();
    let on_disk: Vec<LogEntry> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(on_disk, in_memory);
    assert!(on_disk.len() >= 5, "{text}");
}

#[test]
fn records_are_pushed_live_only_when_the_host_asks() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (c, _clock) = timed(&ws);
    let mut s = show_with(ws, c);
    go(&mut s);
    run_until_idle(&mut s, id(1), 8000);
    assert!(pushed(&s.take_outbound()).is_empty());
}

#[test]
fn each_record_is_pushed_as_a_log_entry_with_a_rising_seq_matching_log_tail() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let (c, _clock) = pushing(&ws);
    let mut s = show_with(ws, c);
    let mut msgs = s.take_outbound();
    s.deliver(Inbox::Trigger {
        source: "osc 192.0.2.7".into(),
        detail: "transport go".into(),
    });
    go(&mut s);
    run_until_idle(&mut s, id(1), 8000);
    msgs.extend(s.take_outbound());
    let live = pushed(&msgs);
    let (all, _, seq) = tail_seq(&mut s, None);
    // Every record so far was pushed, in order, numbered from 1, and equals the stored one.
    assert_eq!(live.len(), all.len(), "{live:#?}");
    assert_eq!(
        live.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        (1..=all.len() as u64).collect::<Vec<_>>()
    );
    assert_eq!(live.iter().map(|(_, e)| e.clone()).collect::<Vec<_>>(), all);
    assert_eq!(seq, all.len() as u64, "log_tail says where it ends");
    let kinds = kinds(&all);
    for k in [
        LogKind::Trigger,
        LogKind::Go,
        LogKind::CueStart,
        LogKind::CueStop,
    ] {
        assert!(kinds.contains(&k), "{kinds:?}");
    }
    for m in &msgs {
        check_wire(m);
    }
}

#[test]
fn a_flood_is_cut_to_the_budget_and_the_newest_held_back_goes_out_when_the_window_ends() {
    let ws = workspace(vec![]);
    let (c, clock) = pushing(&ws);
    let mut s = show_with(ws, c);
    s.take_outbound();
    let (_, _, before) = tail_seq(&mut s, Some(0));
    clock.set(T0 + 20_000);
    for n in 0..500 {
        note(&mut s, n);
    }
    let live = pushed(&s.take_outbound());
    // 200 per 10 s window: the first 200 of the flood.
    assert_eq!(live.len(), 200);
    assert_eq!(live[0].0, before + 1);
    assert_eq!(live[199].0, before + 200);
    // Ticks inside the window push nothing more.
    clock.set(T0 + 29_999);
    s.tick();
    assert!(pushed(&s.take_outbound()).is_empty());
    // The window ends: the newest record held back goes out, so a client sees the gap at once
    // and reads `log_tail`.
    clock.set(T0 + 30_000);
    s.tick();
    let [(seq, entry)] = pushed(&s.take_outbound()).try_into().unwrap();
    let (_, _, newest) = tail_seq(&mut s, Some(1));
    assert_eq!(seq, newest);
    assert_eq!(seq, before + 500);
    assert_eq!(entry.message, "note 499");
    // Nothing is held back any more.
    clock.set(T0 + 40_000);
    s.tick();
    assert!(pushed(&s.take_outbound()).is_empty());
}

#[test]
fn a_client_that_does_not_keep_up_loses_pushes_not_state_and_gets_the_newest_later() {
    let ws = workspace(vec![]);
    let (c, clock) = pushing(&ws);
    let mut s = OfflineShow::with_outbound_capacity(ws, mixer_config(), c, 8).unwrap();
    s.take_outbound();
    clock.set(T0 + 20_000);
    // Half the channel is the limit for lossy messages; `log` (a state message) is not lossy,
    // so each note puts a `log` in and leaves room for no push once four are queued.
    for n in 0..6 {
        note(&mut s, n);
    }
    let msgs = s.take_outbound();
    let logs = msgs
        .iter()
        .filter(|m| matches!(m, ServerMessage::Log { .. }))
        .count();
    let live = pushed(&msgs);
    assert!(logs >= 4, "{msgs:#?}");
    assert!(live.len() < 6, "some pushes were dropped: {msgs:#?}");
    // Room again: the next tick delivers the newest record that was dropped.
    s.tick();
    let after = s.take_outbound();
    // Lost pushes are the client's to notice (by `seq`): they do not raise the "not keeping
    // up" notice, which, being a pushed record itself, would otherwise report its own loss.
    assert!(
        !after
            .iter()
            .any(|m| matches!(m, ServerMessage::Log { message, .. } if message.contains("not keeping up"))),
        "{after:#?}"
    );
    let [(seq, entry)] = pushed(&after).try_into().unwrap();
    assert_eq!(entry.message, "note 5");
    let (_, _, newest) = tail_seq(&mut s, Some(0));
    assert_eq!(seq, newest);
}

#[test]
fn retrying_into_a_full_queue_does_not_use_up_the_push_budget() {
    let ws = workspace(vec![]);
    let (c, clock) = pushing(&ws);
    let mut s = OfflineShow::with_outbound_capacity(ws, mixer_config(), c, 8).unwrap();
    s.take_outbound();
    clock.set(T0 + 20_000);
    // Two notes fit with their pushes; the next two leave the queue half full and their
    // pushes are held back.
    for n in 0..4 {
        note(&mut s, n);
    }
    // A client that does not read for longer than the budget has ticks.
    for _ in 0..(2 * 200) {
        s.tick();
    }
    let stuck = pushed(&s.take_outbound());
    assert_eq!(stuck.len(), 2, "{stuck:#?}");
    // It catches up within the same window: the held-back record goes out on the next tick,
    // and new records are pushed as they are made.
    s.tick();
    let [(_, held)] = pushed(&s.take_outbound()).try_into().unwrap();
    assert_eq!(held.message, "note 3");
    note(&mut s, 4);
    let [(_, live)] = pushed(&s.take_outbound()).try_into().unwrap();
    assert_eq!(live.message, "note 4");
}

#[test]
fn status_carries_the_newest_seq_so_a_push_lost_on_the_way_is_noticed() {
    let ws = workspace(vec![]);
    let (mut c, clock) = pushing(&ws);
    c.status = Some(openlab_engine::diag::StatusConfig::default());
    let mut s = show_with(ws, c);
    s.take_outbound();
    note(&mut s, 1);
    let [(seen, _)] = pushed(&s.take_outbound()).try_into().unwrap();
    // The next record's push is lost between the engine and the client (the hub drops lossy
    // messages for a slow client), and the show then stays quiet.
    note(&mut s, 2);
    assert_eq!(pushed(&s.take_outbound()).len(), 1);
    clock.set(T0 + 1000);
    s.tick();
    let status = s
        .take_outbound()
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Status { status } => Some(*status),
            _ => None,
        })
        .expect("a status within a second");
    let (_, _, newest) = tail_seq(&mut s, Some(0));
    assert_eq!(status.log_seq, newest);
    assert_eq!(status.log_seq, seen + 1, "the client learns it missed one");
}

/// `messages` arrived from `source` as the OSC task reports them.
fn received(source: &str, messages: Vec<String>) -> Inbox {
    Inbox::OscReceived {
        source: source.into(),
        messages,
        more: 0,
        ticket: OscLogTicket::default(),
    }
}

/// A workspace whose OSC input log is on (the Logs page's received tick).
fn logging_in(cues: Vec<openlab_core::Cue>) -> openlab_core::Workspace {
    let mut ws = workspace(cues);
    ws.settings.log_osc_in = true;
    ws
}

#[test]
fn received_osc_messages_are_logged_with_address_and_arguments_even_when_unhandled() {
    let ws = logging_in(vec![]);
    let (c, _clock) = timed(&ws);
    let mut s = show_with(ws, c);
    s.deliver(received(
        "osc 10.0.0.9",
        vec!["/go".into(), "/no/such/address 1 2.5 \"x\" true".into()],
    ));
    let log = events(&mut s);
    assert_eq!(kinds(&log), [LogKind::OscIn, LogKind::OscIn], "{log:#?}");
    assert_eq!(log[0].message, "/go");
    assert_eq!(log[1].message, "/no/such/address 1 2.5 \"x\" true");
    assert!(log.iter().all(|e| e.level == LogLevel::Info));
    assert!(
        log.iter()
            .all(|e| e.source.as_deref() == Some("osc 10.0.0.9"))
    );
}

/// QLab 5 records OSC input only while its Logs tab's tick is on (manual p. 165), and starts
/// with it off: a batch that reaches the control thread after the tick went off is not logged.
#[test]
fn received_osc_messages_are_not_logged_while_the_workspace_does_not_log_osc_input() {
    let ws = workspace(vec![]);
    assert!(!ws.settings.log_osc_in, "off in a new workspace");
    let (c, _clock) = timed(&ws);
    let mut s = show_with(ws, c);
    s.deliver(received("osc 10.0.0.9", vec!["/go".into()]));
    assert!(
        !events(&mut s).iter().any(|e| e.kind == LogKind::OscIn),
        "nothing recorded"
    );
}

#[test]
fn an_osc_flood_is_bounded_per_source_summarised_and_leaves_other_records_alone() {
    let path = wav(&dc(800, 0.5));
    let ws = logging_in(vec![audio(1, &path, 0)]);
    let (c, clock) = timed(&ws);
    let mut s = show_with(ws, c);
    s.deliver(received(
        "osc 10.0.0.9",
        (0..400).map(|n| format!("/fader/{n} 0.5")).collect(),
    ));
    // Messages the OSC task counted but did not list count against the same allowance.
    s.deliver(Inbox::OscReceived {
        source: "osc 10.0.0.9".into(),
        messages: vec![],
        more: 25,
        ticket: OscLogTicket::default(),
    });
    // The same address's trigger records and another source keep their own allowance.
    s.deliver(Inbox::Trigger {
        source: "osc 10.0.0.9".into(),
        detail: "transport go".into(),
    });
    s.deliver(received("osc 10.0.0.10", vec!["/go".into()]));
    go(&mut s);
    let from = |log: &[LogEntry], kind: LogKind, who: &str| {
        log.iter()
            .filter(|e| e.kind == kind && e.source.as_deref() == Some(who))
            .count()
    };
    let log = events(&mut s);
    assert_eq!(from(&log, LogKind::OscIn, "osc 10.0.0.9"), 50);
    assert_eq!(from(&log, LogKind::Trigger, "osc 10.0.0.9"), 1);
    assert_eq!(from(&log, LogKind::OscIn, "osc 10.0.0.10"), 1);
    assert!(
        log.iter().any(|e| e.kind == LogKind::Go),
        "GO is not limited"
    );
    clock.advance(10_000);
    s.tick();
    let log = events(&mut s);
    let summary = log
        .iter()
        .find(|e| e.message.contains("375 more OSC message(s) not logged"))
        .unwrap_or_else(|| panic!("{log:#?}"));
    assert_eq!(summary.kind, LogKind::OscIn);
    assert_eq!(summary.source.as_deref(), Some("osc 10.0.0.9"));
}

/// M4: OSC from hundreds of forged source addresses fills the OSC table only; a console's
/// trigger records keep their own source name instead of being folded into "other sources".
#[test]
fn osc_from_many_forged_sources_does_not_crowd_triggers_out_of_their_own_sources() {
    let ws = logging_in(vec![]);
    let (c, _clock) = timed(&ws);
    let mut s = show_with(ws, c);
    for n in 0..600 {
        s.deliver(received(
            &format!("osc 10.9.{}.{}", n / 256, n % 256),
            vec!["/x".into()],
        ));
    }
    s.deliver(Inbox::Trigger {
        source: "osc 192.0.2.7".into(),
        detail: "transport go".into(),
    });
    let log = events(&mut s);
    let trigger = log
        .iter()
        .find(|e| e.kind == LogKind::Trigger)
        .unwrap_or_else(|| panic!("{log:#?}"));
    assert_eq!(trigger.source.as_deref(), Some("osc 192.0.2.7"));
    // The OSC table itself is still bounded: past 256 sources they share one entry.
    assert!(
        log.iter()
            .any(|e| e.kind == LogKind::OscIn && e.source.as_deref() == Some("other sources"))
    );
}

/// Flow "Debug log level preference": at level 0 (the default) the show log holds no playback
/// lines; set to 2 through the preference, a cue's start and stop add one line each.
#[test]
fn the_debug_log_level_adds_cue_playback_lines_and_level_zero_adds_none() {
    use openlab_core::{CueKind, TimecodeRate};
    let lines = |s: &mut OfflineShow| -> Vec<String> {
        tail(s, None)
            .0
            .into_iter()
            .map(|e| e.message)
            .filter(|m| m.starts_with("playback:"))
            .collect()
    };
    let ws = workspace(vec![cue(
        1,
        CueKind::Timecode {
            patch: patch_id(),
            channel: 1,
            rate: TimecodeRate::Fps25,
            start_frame: 0,
            end_frame: None,
        },
    )]);
    let mut s = show_at(ws, 48_000, 256);
    go(&mut s);
    s.run(24_000);
    s.transport(TransportAction::StopAll);
    s.run(24_000);
    assert!(lines(&mut s).is_empty(), "level 0 adds no line");
    let id = s.request_id();
    s.send(ClientMessage::Request {
        id,
        request: Request::SetPreferences {
            autosave_interval: None,
            log_level: Some(2),
            duplicate_osc_ms: None,
        },
    });
    crate::show::start(&mut s, 1);
    s.run(24_000);
    s.transport(TransportAction::StopAll);
    s.run(24_000);
    let got = lines(&mut s);
    assert!(
        got.iter().any(|l| l.contains("starts playing")) && got.iter().any(|l| l.contains("stops")),
        "{got:?}"
    );
}
