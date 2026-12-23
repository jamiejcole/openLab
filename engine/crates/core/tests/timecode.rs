// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Timecode cues (CT-33; QLab 5 manual pp. 378-379) in the model: their frame labels, display
//! name, duration and its edit, rate edits, validation and the show file. Timecode input
//! (TRG-04, CUE-09): a list's timecode settings and a cue's trigger in the model, and the
//! follower that starts cues from incoming code.

mod common;

use common::*;
use openlab_core::*;

fn set(id: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: cue_id(id),
        property,
    }
}

fn fields(pairs: &[(&str, serde_json::Value)]) -> CueProperty {
    let mut value = serde_json::Map::new();
    for (k, v) in pairs {
        value.insert((*k).into(), v.clone());
    }
    CueProperty::KindFields { value }
}

/// Rate, start and end of Timecode cue `n`.
fn frames(ws: &Workspace, n: u128) -> (TimecodeRate, u32, Option<u32>) {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } => (*rate, *start_frame, *end_frame),
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_label_of_every_rate_reads_back_to_its_index() {
    for rate in TimecodeRate::ALL {
        let max = rate.max_frame();
        // The first ten minutes frame by frame (every drop-frame minute boundary in them), then
        // a stride over the day and its last frames.
        let samples = (0..=18_100u32)
            .chain((0..max).step_by(7919))
            .chain(max - 100..=max);
        let mut last: Option<String> = None;
        for frame in samples {
            let label = rate.label(frame);
            assert_eq!(rate.parse(&label), Some(frame), "{rate:?} {label}");
            assert_eq!(label.contains(';'), rate.drop_frame(), "{label}");
            if frame > 0 && frame <= 18_100 {
                assert_ne!(last.as_deref(), Some(label.as_str()));
            }
            last = Some(label);
        }
        assert_eq!(rate.parse(&rate.label(max + 1)), Some(max), "clamped");
    }
}

#[test]
fn drop_frame_labels_skip_two_frames_a_minute_but_every_tenth() {
    for rate in [TimecodeRate::Fps29_97Df, TimecodeRate::Fps30Df] {
        let next = |label: &str| rate.label(rate.parse(label).unwrap() + 1);
        assert_eq!(next("0:00:59;29"), "0:01:00;02");
        assert_eq!(next("0:09:59;29"), "0:10:00;00");
        assert_eq!(next("1:00:59;29"), "1:01:00;02");
        assert_eq!(next("0:19:59;29"), "0:20:00;00");
        // A skipped label is not a frame.
        assert_eq!(rate.parse("0:01:00;00"), None);
        assert_eq!(rate.parse("0:01:00;01"), None);
        assert_eq!(rate.parse("0:10:00;00"), Some(17_982));
        assert_eq!(rate.parse("1:00:00;00"), Some(107_892));
        assert_eq!(rate.max_frame(), 2_589_407);
        assert_eq!(rate.label(rate.max_frame()), "23:59:59;29");
    }
}

#[test]
fn labels_out_of_range_or_malformed_are_refused() {
    let r = TimecodeRate::Fps25;
    assert_eq!(r.parse("1:00:00:00"), Some(90_000));
    assert_eq!(r.parse("1:00:00;24"), Some(90_024));
    for bad in [
        "1:00:00:25",
        "24:00:00:00",
        "1:60:00:00",
        "1:00:60:00",
        "1:00:00",
        "1:00:00:00:00",
        "a:00:00:00",
        "",
        "-1:00:00:00",
        "100:00:00:00",
    ] {
        assert_eq!(r.parse(bad), None, "{bad}");
    }
}

#[test]
fn duration_is_the_frames_at_the_real_rate() {
    let r = TimecodeRate::Fps29_97Nd;
    assert!((r.seconds_between(108_000, 216_000) - 3603.6).abs() < 1e-9);
    assert_eq!(r.label(108_000), "1:00:00:00");
    assert_eq!(r.label(216_000), "2:00:00:00");
    assert!((TimecodeRate::Fps25.seconds_between(0, 250) - 10.0).abs() < 1e-12);
    assert!((TimecodeRate::Fps23_976.real_fps() - 24_000.0 / 1001.0).abs() < 1e-12);
    assert!((TimecodeRate::Fps30Df.real_fps() - 30.0).abs() < 1e-12);
    assert_eq!(r.seconds_between(10, 5), 0.0);
    // The code sounds one bit longer: the edge closing the end frame, then silence.
    let f25 = TimecodeRate::Fps25;
    assert!((f25.sounding_seconds(0, 250) - (10.0 + 1.0 / 2000.0)).abs() < 1e-12);
    assert_eq!(f25.sounding_seconds(250, 250), 0.0);
    assert_eq!(f25.sounding_seconds(251, 250), 0.0);
    assert_eq!(r.end_for(108_000, 3603.6), Some(216_000));
    assert_eq!(r.end_for(0, 1e9), Some(r.max_frame()));
    assert_eq!(r.end_for(0, f64::NAN), None);
    assert_eq!(r.end_for(0, -1.0), None);
}

#[test]
fn a_new_timecode_cue_is_named_by_its_start_label() {
    let mut c = cue(1, timecode(0));
    c.name.clear();
    assert_eq!(c.display_name(), "1:00:00:00");
    if let CueKind::Timecode { rate, .. } = &mut c.kind {
        *rate = TimecodeRate::Fps29_97Df;
    }
    assert_eq!(c.display_name(), "1:00:03;18");
    c.name = "Lights TC".into();
    assert_eq!(c.display_name(), "Lights TC");
}

#[test]
fn editing_the_duration_moves_the_end_and_undo_puts_it_back() {
    let mut ws = workspace(vec![cue(1, timecode(1))]);
    let mut history = History::default();
    assert!(
        history
            .execute(&mut ws, set(1, CueProperty::Duration { value: 10.01 }))
            .unwrap()
    );
    // 10.01 s at 29.97: 300 frames.
    assert_eq!(frames(&ws, 1).2, Some(108_300));
    assert_eq!(TimecodeRate::Fps29_97Nd.label(108_300), "1:00:10:00");
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(frames(&ws, 1).2, Some(NEW_TIMECODE_END_FRAME));
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(frames(&ws, 1).2, Some(108_300));
    for bad in [f64::NAN, f64::INFINITY, -1.0, MAX_TIME + 1.0] {
        let before = ws.clone();
        assert!(
            matches!(
                ws.apply(set(1, CueProperty::Duration { value: bad })),
                Err(CommandError::InvalidValue(_))
            ),
            "{bad}"
        );
        assert_eq!(ws, before);
    }
}

#[test]
fn an_end_before_the_start_is_refused_on_every_edit_path() {
    let mut ws = workspace(vec![cue(1, timecode(1))]);
    let before = ws.clone();
    let refused = |r: Result<Inverse, CommandError>| match r {
        Err(CommandError::InvalidCue(issues)) => assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::InvalidValue { field: "end_frame" }),
            "{issues:?}"
        ),
        other => panic!("{other:?}"),
    };
    refused(ws.apply(set(1, fields(&[("end_frame", 100.into())]))));
    refused(ws.apply(set(1, fields(&[("start_frame", 300_000.into())]))));
    let mut whole = timecode(1);
    if let CueKind::Timecode { end_frame, .. } = &mut whole {
        *end_frame = Some(5);
    }
    refused(ws.apply(set(
        1,
        CueProperty::Kind {
            value: whole.clone(),
        },
    )));
    refused(ws.apply(Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cue: cue(2, whole),
        auto_number: false,
    }));
    assert_eq!(ws, before);
    // No end runs until stopped.
    ws.apply(set(1, fields(&[("end_frame", serde_json::Value::Null)])))
        .unwrap();
    assert_eq!(frames(&ws, 1).2, None);
}

#[test]
fn flow_4_a_rate_change_keeps_the_start_and_end_labels() {
    let mut ws = workspace(vec![cue(1, timecode(1))]);
    let labels = |ws: &Workspace| {
        let (rate, start, end) = frames(ws, 1);
        (rate.label(start), end.map(|e| rate.label(e)))
    };
    let rate = |ws: &mut Workspace, r: &str| {
        ws.apply(set(1, fields(&[("rate", r.into())]))).unwrap();
    };
    rate(&mut ws, "fps_25");
    assert_eq!(frames(&ws, 1), (TimecodeRate::Fps25, 90_000, Some(180_000)));
    assert_eq!(
        labels(&ws),
        ("1:00:00:00".into(), Some("2:00:00:00".into()))
    );
    // Frames beyond the new rate's last of a second are that last one.
    rate(&mut ws, "fps_30_nd");
    let r30 = TimecodeRate::Fps30Nd;
    ws.apply(set(
        1,
        fields(&[
            ("start_frame", r30.parse("1:00:59:29").unwrap().into()),
            ("end_frame", r30.parse("1:02:00:27").unwrap().into()),
        ]),
    ))
    .unwrap();
    rate(&mut ws, "fps_25");
    assert_eq!(
        labels(&ws),
        ("1:00:59:24".into(), Some("1:02:00:24".into()))
    );
    // A label a drop-frame rate skips is the next one it has.
    rate(&mut ws, "fps_30_nd");
    ws.apply(set(
        1,
        fields(&[
            ("start_frame", r30.parse("1:01:00:00").unwrap().into()),
            ("end_frame", r30.parse("1:01:00:01").unwrap().into()),
        ]),
    ))
    .unwrap();
    rate(&mut ws, "fps_29_97_df");
    // Both land on 1:01:00;02: an end at its start is no end.
    assert_eq!(labels(&ws), ("1:01:00;02".into(), None));
    // An edit that sets the rate and a frame together keeps the frame it gives.
    ws.apply(set(
        1,
        fields(&[("rate", "fps_24".into()), ("start_frame", 10.into())]),
    ))
    .unwrap();
    assert_eq!(frames(&ws, 1).1, 10);
    // Undo puts the old rate and frames back exactly.
    let mut history = History::default();
    let before = ws.clone();
    assert!(
        history
            .execute(&mut ws, set(1, fields(&[("rate", "fps_25".into())])))
            .unwrap()
    );
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
    let refused = ws.apply(set(1, fields(&[("rate", "fps_48".into())])));
    assert!(
        matches!(refused, Err(CommandError::InvalidValue(_))),
        "{refused:?}"
    );
}

#[test]
fn no_duration_or_an_end_at_the_start_runs_until_stopped() {
    let mut ws = workspace(vec![cue(1, timecode(1))]);
    ws.apply(set(1, CueProperty::Duration { value: 0.0 }))
        .unwrap();
    assert_eq!(frames(&ws, 1).2, None);
    ws.apply(set(1, CueProperty::Duration { value: 1.0 }))
        .unwrap();
    assert_eq!(frames(&ws, 1).2, Some(108_030));
    ws.apply(set(1, fields(&[("end_frame", 108_000.into())])))
        .unwrap();
    assert_eq!(frames(&ws, 1).2, None);
    // A new cue whose end is its start, too.
    let mut c = cue(2, timecode(1));
    if let CueKind::Timecode { end_frame, .. } = &mut c.kind {
        *end_frame = Some(NEW_TIMECODE_START_FRAME);
    }
    ws.apply(Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 1,
        },
        cue: c,
        auto_number: false,
    })
    .unwrap();
    assert_eq!(frames(&ws, 2).2, None);
}

#[test]
fn flow_5_a_show_file_keeps_every_setting_and_repairs_bad_frames_with_warnings() {
    let mut c = cue(1, timecode(2));
    if let CueKind::Timecode {
        rate,
        start_frame,
        end_frame,
        ..
    } = &mut c.kind
    {
        *rate = TimecodeRate::Fps24_975;
        *start_frame = 1234;
        *end_frame = None;
    }
    let ws = workspace(vec![c]);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.workspace, ws);

    let mut bad = ws.clone();
    if let CueKind::Timecode {
        start_frame,
        end_frame,
        ..
    } = &mut bad.cue_lists[0].cues[0].kind
    {
        *start_frame = u32::MAX;
        *end_frame = Some(3);
    }
    let loaded = load_show(&show_text(&bad)).unwrap();
    let max = TimecodeRate::Fps24_975.max_frame();
    assert_eq!(
        frames(&loaded.workspace, 1),
        (TimecodeRate::Fps24_975, max, None)
    );
    let fields: Vec<_> = loaded.warnings.iter().map(|w| w.kind.clone()).collect();
    assert!(fields.contains(&IssueKind::InvalidValue {
        field: "start_frame"
    }));
    assert!(fields.contains(&IssueKind::InvalidValue { field: "end_frame" }));
    // An unknown rate is not a show this version reads.
    let text = show_text(&ws).replace("fps_24_975", "fps_99");
    assert!(load_show(&text).is_err());
}

// ---------------------------------------------------------------------------------------------
// Following incoming timecode (TRG-04, CUE-09): triggers, list settings, the follower.

fn tc_trigger(h: u8, m: u8, s: u8, f: u8) -> TimecodeTrigger {
    TimecodeTrigger {
        enabled: true,
        format: TriggerTimeFormat::Timecode,
        hours: h,
        minutes: m,
        seconds: s,
        fraction: f,
    }
}

fn with_trigger(n: u128, t: TimecodeTrigger) -> Cue {
    let mut c = memo(n);
    c.triggers.timecode = t;
    c
}

fn synced() -> TimecodeSync {
    TimecodeSync {
        sync: true,
        kind: TimecodeKind::Ltc,
        input_patch: Some(input_id(1)),
        ..TimecodeSync::default()
    }
}

#[test]
fn a_timecode_trigger_fires_on_its_label_at_the_list_format_or_on_real_time() {
    let t = tc_trigger(1, 0, 8, 12);
    assert_eq!(t.frame(TimecodeFormat::Fps30Nd), 108_000 + 8 * 30 + 12);
    assert_eq!(t.frame(TimecodeFormat::Fps25), 90_000 + 8 * 25 + 12);
    // Frames past a slower format's last are its last; a label drop-frame skips is the next.
    assert_eq!(tc_trigger(0, 0, 0, 29).frame(TimecodeFormat::Fps24), 23);
    let df = TimecodeFormat::Fps30Df;
    assert_eq!(
        tc_trigger(0, 1, 0, 0).frame(df),
        TimecodeRate::Fps30Df.parse("0:01:00;02").unwrap()
    );
    // Real time: the first frame at or after the time, at the format's real speed.
    let real = TimecodeTrigger {
        format: TriggerTimeFormat::RealTime,
        fraction: 50,
        ..tc_trigger(0, 0, 1, 0)
    };
    assert_eq!(real.frame(TimecodeFormat::Fps25), 38);
    assert_eq!(real.frame(TimecodeFormat::Fps30Nd), 45);
    assert_eq!(real.frame(df), 45);
}

#[test]
fn set_a_timecode_trigger_on_a_cue() {
    // A new cue's trigger is off at 0:00:00:00 and is left out of the file.
    let mut ws = workspace(vec![memo(1)]);
    assert!(
        ws.find_cue(cue_id(1))
            .unwrap()
            .triggers
            .timecode
            .is_default()
    );
    assert!(!save_show(&ws).unwrap().contains("\"timecode\""));
    let mut h = History::new();
    let mut triggers = ws.find_cue(cue_id(1)).unwrap().triggers.clone();
    triggers.timecode = tc_trigger(1, 0, 10, 0);
    let before = ws.clone();
    assert!(
        h.execute(
            &mut ws,
            set(
                1,
                CueProperty::Triggers {
                    value: triggers.clone()
                }
            )
        )
        .unwrap()
    );
    let after = ws.clone();
    // Out of range on any field is refused and the old value stays.
    for bad in [
        tc_trigger(24, 0, 0, 0),
        tc_trigger(0, 60, 0, 0),
        tc_trigger(0, 0, 60, 0),
        tc_trigger(0, 0, 0, 30),
        TimecodeTrigger {
            format: TriggerTimeFormat::RealTime,
            fraction: 100,
            ..tc_trigger(0, 0, 0, 0)
        },
    ] {
        let mut t = triggers.clone();
        t.timecode = bad;
        assert!(
            h.execute(&mut ws, set(1, CueProperty::Triggers { value: t }))
                .is_err()
        );
        assert_eq!(ws, after);
    }
    // Undo and redo.
    h.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    h.redo(&mut ws).unwrap();
    assert_eq!(ws, after);
    // Saved and reopened.
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.workspace, ws);
    // A pasted copy keeps it, as every other trigger: only a new cue starts with it off.
    // A hand-edited file out of range loads with the trigger off and a warning.
    let text = save_show(&ws)
        .unwrap()
        .replace("\"hours\": 1", "\"hours\": 99");
    let loaded = load_show(&text).unwrap();
    let t = loaded
        .workspace
        .find_cue(cue_id(1))
        .unwrap()
        .triggers
        .timecode;
    assert!(!t.enabled);
    assert_eq!(t.hours, 23);
    assert!(loaded.warnings.iter().any(|w| w.kind
        == IssueKind::InvalidValue {
            field: "triggers.timecode"
        }));
}

#[test]
fn turn_on_sync_for_a_cue_list() {
    let mut ws = workspace(vec![memo(1)]);
    let mut h = History::new();
    let before = ws.clone();
    let set_tc = |timecode: TimecodeSync| Command::SetCueListTimecode {
        id: list_id(1),
        timecode,
    };
    // A new list does not follow; its file leaves the settings out.
    assert!(ws.cue_lists[0].timecode.is_default());
    assert!(!ws.cue_lists[0].timecode.follows());
    let tc = synced();
    assert!(h.execute(&mut ws, set_tc(tc.clone())).unwrap());
    assert!(ws.cue_lists[0].timecode.follows());
    // Synced with no source does not follow.
    let none = TimecodeSync {
        input_patch: None,
        ..tc.clone()
    };
    assert!(!none.follows());
    let after = ws.clone();
    // Values load would put right are refused.
    for bad in [
        TimecodeSync {
            channel: 0,
            ..tc.clone()
        },
        TimecodeSync {
            channel: 65,
            ..tc.clone()
        },
        TimecodeSync {
            freewheel: 2.5,
            ..tc.clone()
        },
        TimecodeSync {
            freewheel: f64::NAN,
            ..tc.clone()
        },
        TimecodeSync {
            lookback: -1.0,
            ..tc.clone()
        },
        TimecodeSync {
            midi_device: Some(String::new()),
            ..tc.clone()
        },
    ] {
        assert!(h.execute(&mut ws, set_tc(bad)).is_err());
        assert_eq!(ws, after);
    }
    // The same value again is no edit.
    assert!(!h.execute(&mut ws, set_tc(tc.clone())).unwrap());
    // Two edits of one list coalesce into one step.
    let key = Some("drag");
    h.execute_coalescing(
        &mut ws,
        set_tc(TimecodeSync {
            freewheel: 1.0,
            ..tc.clone()
        }),
        key,
    )
    .unwrap();
    h.execute_coalescing(
        &mut ws,
        set_tc(TimecodeSync {
            freewheel: 2.0,
            ..tc.clone()
        }),
        key,
    )
    .unwrap();
    h.undo(&mut ws).unwrap();
    assert_eq!(ws, after);
    h.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    h.redo(&mut ws).unwrap();
    assert_eq!(ws, after);
    // The model change names the list, carrying the settings.
    let fp = set_tc(tc.clone()).footprint();
    let (upserts, _) = model_changes(&ws, &fp);
    assert!(upserts.iter().any(|u| matches!(u,
        protocol::Upsert::CueList { timecode, .. } if *timecode == tc)));
    // Saved and reopened.
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.workspace, ws);
    // A hand-edited file out of range is put right with a warning per field.
    let mut bad = ws.clone();
    bad.cue_lists[0].timecode.channel = 900;
    bad.cue_lists[0].timecode.freewheel = 9.0;
    let loaded = load_show(&show_text(&bad)).unwrap();
    assert_eq!(loaded.workspace, ws.clone().tap_freewheel(2.0, 64));
    for field in ["timecode.channel", "timecode.freewheel"] {
        assert!(
            loaded
                .warnings
                .iter()
                .any(|w| w.kind == IssueKind::InvalidValue { field }),
            "{field}"
        );
    }
    // An unknown format or choice is not a show this version reads.
    let text = save_show(&ws).unwrap().replace("\"ltc\"", "\"vitc\"");
    assert!(load_show(&text).is_err());
}

trait TapFreewheel {
    fn tap_freewheel(self, freewheel: f64, channel: u16) -> Self;
}

impl TapFreewheel for Workspace {
    fn tap_freewheel(mut self, freewheel: f64, channel: u16) -> Self {
        self.cue_lists[0].timecode.freewheel = freewheel;
        self.cue_lists[0].timecode.channel = channel;
        self
    }
}

#[test]
fn removing_a_synced_list_and_undoing_puts_its_settings_back() {
    let mut ws = workspace(vec![memo(1)]);
    let mut h = History::new();
    h.execute(
        &mut ws,
        Command::AddCueList {
            index: 1,
            id: list_id(2),
            name: "Two".into(),
        },
    )
    .unwrap();
    h.execute(
        &mut ws,
        Command::SetCueListTimecode {
            id: list_id(2),
            timecode: synced(),
        },
    )
    .unwrap();
    let synced_ws = ws.clone();
    h.execute(&mut ws, Command::RemoveCueList { id: list_id(2) })
        .unwrap();
    h.undo(&mut ws).unwrap();
    assert_eq!(ws, synced_ws);
}

// The follower, on readings of a 30 fps stream at 48 kHz.

const SR: u32 = 48_000;
const SPF: f64 = 1600.0;

#[derive(Default)]
struct Cues {
    spans: std::collections::BTreeMap<CueId, f64>,
    active: std::collections::BTreeSet<CueId>,
    paused: std::collections::BTreeSet<CueId>,
}

impl FollowCues for Cues {
    fn span(&self, cue: CueId) -> Option<f64> {
        self.spans.get(&cue).copied()
    }
    fn active(&self, cue: CueId) -> bool {
        self.active.contains(&cue)
    }
    fn paused(&self, cue: CueId) -> bool {
        self.paused.contains(&cue)
    }
}

/// A list synced at 30 non-drop with memos 1, 2, 3 at 1:00:00:00, 1:00:10:00, 1:00:20:00.
fn three() -> CueList {
    let mut ws = workspace(vec![
        with_trigger(1, tc_trigger(1, 0, 0, 0)),
        with_trigger(2, tc_trigger(1, 0, 10, 0)),
        with_trigger(3, tc_trigger(1, 0, 20, 0)),
    ]);
    ws.cue_lists[0].timecode = synced();
    ws.cue_lists.remove(0)
}

fn f30(label: &str) -> u32 {
    TimecodeRate::Fps30Nd.parse(label).unwrap()
}

/// Feeds frames `from..to` one a step (frame `k` at sample `(k - origin) * SPF`), and returns
/// each step's actions with the frame read.
fn run(
    fol: &mut TimecodeFollower,
    list: &CueList,
    cues: &Cues,
    origin: u32,
    from: u32,
    to: u32,
) -> Vec<(u32, FollowAction)> {
    let mut out = Vec::new();
    for k in from..to {
        let at = (f64::from(k - origin) * SPF) as SampleTime;
        let r = TimecodeReading {
            frame: k,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 0,
        };
        for a in fol.step(list, &[r], at, at, SR, cues) {
            out.push((k, a));
        }
    }
    out
}

fn quiet(
    fol: &mut TimecodeFollower,
    list: &CueList,
    cues: &Cues,
    at: SampleTime,
) -> Vec<FollowAction> {
    fol.step(list, &[], at, at, SR, cues)
}

#[test]
fn a_locked_list_starts_each_cue_on_its_frame_once() {
    let list = three();
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let origin = f30("0:59:58:00");
    let got = run(&mut fol, &list, &cues, origin, origin, f30("1:00:25:00"));
    // Locked after five frames, before the first trigger: each cue starts on its frame from
    // its top, once.
    assert_eq!(
        got,
        vec![
            (
                f30("1:00:00:00"),
                FollowAction::Start {
                    cue: cue_id(1),
                    offset: 0.0
                }
            ),
            (
                f30("1:00:10:00"),
                FollowAction::Start {
                    cue: cue_id(2),
                    offset: 0.0
                }
            ),
            (
                f30("1:00:20:00"),
                FollowAction::Start {
                    cue: cue_id(3),
                    offset: 0.0
                }
            ),
        ]
    );
    assert_eq!(fol.state(), FollowState::Running);
    assert!(!fol.mismatch(TimecodeFormat::Fps30Nd));
    assert!(fol.mismatch(TimecodeFormat::Fps25));
    // Between readings the clock runs on the audio clock, and a step late by a fraction of a
    // frame starts a cue that much in.
    let mut fol = TimecodeFollower::new(false);
    run(&mut fol, &list, &cues, origin, origin, f30("0:59:59:29"));
    let at = (f64::from(f30("1:00:00:00") - origin) * SPF) as SampleTime + 480;
    let got = quiet(&mut fol, &list, &cues, at);
    assert_eq!(got.len(), 1);
    let FollowAction::Start { offset, .. } = got[0] else {
        panic!()
    };
    assert!((offset - 0.01).abs() < 1e-6, "{offset}");
}

#[test]
fn start_in_the_middle_follows_each_on_start_choice() {
    let cases = [
        (TimecodeStart::DoNotStart, vec![]),
        (TimecodeStart::AllEarlier, vec![1, 2]),
        (TimecodeStart::RecentMinute, vec![1, 2]),
        (TimecodeStart::RecentHour, vec![1, 2]),
        (TimecodeStart::Lookback, vec![2]),
    ];
    for (choice, want) in cases {
        let mut list = three();
        list.timecode.on_start = choice;
        list.timecode.lookback = 6.0;
        // Memos: their runs end at once.
        let mut cues = Cues::default();
        for n in 1..=3 {
            cues.spans.insert(cue_id(n), 0.0);
        }
        let mut fol = TimecodeFollower::new(false);
        let at = f30("1:00:15:00");
        let got = run(&mut fol, &list, &cues, at, at, at + 6);
        let started: Vec<u128> = got
            .iter()
            .map(|(_, a)| match a {
                FollowAction::Start { cue, .. } => cue.0.as_u128(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(started, want, "{choice:?}");
        // Each started where it would be by now: 15 s and 5 s in.
        for (_, a) in got {
            let FollowAction::Start { cue, offset } = a else {
                panic!("{a:?}")
            };
            let want = if cue == cue_id(1) { 15.0 } else { 5.0 } + 4.0 / 30.0;
            assert!((offset - want).abs() < 1e-6, "{choice:?} {offset}");
        }
    }
    // Do not start: a cue whose run would still be going starts in its middle; one that would
    // have ended does not, under any choice.
    let mut list = three();
    list.timecode.on_start = TimecodeStart::DoNotStart;
    let mut cues = Cues::default();
    cues.spans.insert(cue_id(1), 30.0);
    cues.spans.insert(cue_id(2), 1.0);
    // Cue 3 lies ahead.
    let mut fol = TimecodeFollower::new(false);
    let at = f30("1:00:15:00");
    let got = run(&mut fol, &list, &cues, at, at, at + 6);
    assert_eq!(got.len(), 1);
    assert!(matches!(got[0].1, FollowAction::Start { cue, .. } if cue == cue_id(1)));
    // A new list starts all earlier cues.
    assert_eq!(TimecodeSync::default().on_start, TimecodeStart::AllEarlier);
}

#[test]
fn timecode_jumps_and_runs_backward() {
    let list = three();
    let cues = Cues::default();
    let origin = f30("0:59:59:00");
    let mut fol = TimecodeFollower::new(false);
    let mut steps = Vec::new();
    let mut at = 0u64;
    let push = |fol: &mut TimecodeFollower, frame: u32, at: &mut u64| {
        let r = TimecodeReading {
            frame,
            at: *at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 0,
        };
        let out = fol.step(&list, &[r], *at, *at, SR, &cues);
        *at += SPF as u64;
        out
    };
    for k in origin..f30("1:00:01:00") {
        steps.extend(push(&mut fol, k, &mut at));
    }
    assert_eq!(steps.len(), 1);
    steps.clear();
    for k in f30("1:00:12:00")..f30("1:00:12:05") {
        steps.extend(push(&mut fol, k, &mut at));
    }
    // One reading off the clock is not followed; the second is a jump.
    assert_eq!(steps.len(), 1, "{steps:?}");
    let FollowAction::Start { cue, offset } = steps[0] else {
        panic!()
    };
    assert_eq!(cue, cue_id(2));
    assert!((offset - (2.0 + 1.0 / 30.0)).abs() < 1e-6, "{offset}");
    steps.clear();
    // Back before cue 2 (which played): nothing stops, and cue 2 starts again when the time
    // reaches it; cue 1, before the new time, does not.
    for k in f30("1:00:05:00")..f30("1:00:10:05") {
        steps.extend(push(&mut fol, k, &mut at));
    }
    assert_eq!(
        steps,
        vec![FollowAction::Start {
            cue: cue_id(2),
            offset: 0.0
        }],
    );
    // A frame read twice, or a reading a frame behind, is no pass back through a trigger.
    steps.clear();
    for k in [f30("1:00:10:05"), f30("1:00:10:04"), f30("1:00:10:05")] {
        steps.extend(push(&mut fol, k, &mut at));
    }
    assert!(steps.is_empty(), "{steps:?}");
}

#[test]
fn timecode_stops_freewheel_and_on_stop() {
    for (choice, freewheel) in [
        (TimecodeStop::Pause, 0.25),
        (TimecodeStop::Stop, 0.25),
        (TimecodeStop::Nothing, 0.25),
        (TimecodeStop::Pause, 0.0),
    ] {
        let mut list = three();
        list.timecode.on_stop = choice;
        list.timecode.freewheel = freewheel;
        let mut cues = Cues::default();
        cues.active.insert(cue_id(1));
        let mut fol = TimecodeFollower::new(false);
        let origin = f30("0:59:59:00");
        let end = f30("1:00:02:00");
        run(&mut fol, &list, &cues, origin, origin, end);
        let last = (f64::from(end - 1 - origin) * SPF) as u64;
        // Within three frames of the last reading nothing changes; after, it freewheels.
        assert!(quiet(&mut fol, &list, &cues, last + 3 * 1600).is_empty());
        assert_eq!(fol.state(), FollowState::Running);
        let lost = last + 3 * 1600 + 1;
        let got = quiet(&mut fol, &list, &cues, lost);
        if freewheel == 0.0 {
            assert_eq!(got, vec![FollowAction::Pause { cue: cue_id(1) }]);
            assert_eq!(fol.state(), FollowState::Waiting);
            continue;
        }
        assert!(got.is_empty());
        let until = last + 3 * 1600 + 12_000;
        assert_eq!(fol.state(), FollowState::Freewheel { until });
        assert!(quiet(&mut fol, &list, &cues, until - 1).is_empty());
        let got = quiet(&mut fol, &list, &cues, until);
        let want = match choice {
            TimecodeStop::Pause => vec![FollowAction::Pause { cue: cue_id(1) }],
            TimecodeStop::Stop => vec![FollowAction::Stop { cue: cue_id(1) }],
            TimecodeStop::Nothing => vec![],
        };
        assert_eq!(got, want, "{choice:?}");
        assert_eq!(fol.state(), FollowState::Waiting);
        assert_eq!(fol.position(until), None);
    }
    // Code that returns inside the freewheel time changes nothing.
    let list = three();
    let mut cues = Cues::default();
    cues.active.insert(cue_id(1));
    let mut fol = TimecodeFollower::new(false);
    let origin = f30("0:59:59:00");
    run(&mut fol, &list, &cues, origin, origin, f30("1:00:01:00"));
    let gap_from = f30("1:00:01:00");
    let back = f30("1:00:01:06");
    assert!(
        quiet(
            &mut fol,
            &list,
            &cues,
            (f64::from(gap_from + 4 - origin) * SPF) as u64
        )
        .is_empty()
    );
    assert!(matches!(fol.state(), FollowState::Freewheel { .. }));
    assert!(run(&mut fol, &list, &cues, origin, back, back + 2).is_empty());
    assert_eq!(fol.state(), FollowState::Running);
}

#[test]
fn timecode_returns_after_a_stop() {
    let list = three();
    let mut cues = Cues::default();
    let origin = f30("0:59:59:00");
    let stop_at = f30("1:00:05:00");
    let pause = |cues: &mut Cues| {
        let mut fol = TimecodeFollower::new(false);
        run(&mut fol, &list, cues, origin, origin, stop_at);
        cues.active.insert(cue_id(1));
        let last = (f64::from(stop_at - 1 - origin) * SPF) as u64;
        let got = quiet(&mut fol, &list, cues, last + 3 * 1600 + 12_000);
        assert_eq!(got, vec![FollowAction::Pause { cue: cue_id(1) }]);
        cues.paused.insert(cue_id(1));
        fol
    };
    // The same time: the paused cue resumes, nothing restarts.
    let mut fol = pause(&mut cues);
    let stood = fol_stood(stop_at);
    let got = run(&mut fol, &list, &cues, origin, stood - 4, stood + 1);
    assert_eq!(got, vec![(stood, FollowAction::Resume { cue: cue_id(1) })]);
    // A different time: it is stopped, and the on-start choice starts it from there.
    cues.paused.clear();
    let mut fol = pause(&mut cues);
    let elsewhere = f30("1:00:08:00");
    let got = run(&mut fol, &list, &cues, origin, elsewhere, elsewhere + 5);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].1, FollowAction::Stop { cue: cue_id(1) });
    let FollowAction::Start { cue, offset } = got[1].1 else {
        panic!()
    };
    assert_eq!(cue, cue_id(1));
    assert!((offset - (8.0 + 4.0 / 30.0)).abs() < 1e-6);
    // Stopped by the code (not paused): nothing resumes; the on-start choice alone decides.
    let mut list_stop = three();
    list_stop.timecode.on_stop = TimecodeStop::Stop;
    let mut cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    run(&mut fol, &list_stop, &cues, origin, origin, stop_at);
    cues.active.insert(cue_id(1));
    let last = (f64::from(stop_at - 1 - origin) * SPF) as u64;
    let got = quiet(&mut fol, &list_stop, &cues, last + 3 * 1600 + 12_000);
    assert_eq!(got, vec![FollowAction::Stop { cue: cue_id(1) }]);
    cues.active.clear();
    let got = run(&mut fol, &list_stop, &cues, origin, stood - 4, stood + 1);
    assert!(
        got.iter()
            .all(|(_, a)| !matches!(a, FollowAction::Resume { .. }))
    );
}

/// The frame a cue paused at the end of a 0.25 s freewheel after code stopping at `stop`
/// stood at: three frames to notice and 7.5 frames of freewheel past the last read.
fn fol_stood(stop: u32) -> u32 {
    stop - 1 + 3 + 8
}

#[test]
fn an_edit_while_following_counts_from_the_next_start() {
    let mut list = three();
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let origin = f30("0:59:59:00");
    run(&mut fol, &list, &cues, origin, origin, f30("1:00:01:00"));
    // Cue 2's trigger moved to 1:00:02:00 while code runs: it fires where it stood when the
    // code locked. A cue deleted meanwhile never fires.
    list.cues[1].triggers.timecode = tc_trigger(1, 0, 2, 0);
    list.cues.remove(2);
    let got = run(
        &mut fol,
        &list,
        &cues,
        origin,
        f30("1:00:01:00"),
        f30("1:00:25:00"),
    );
    assert_eq!(
        got,
        vec![(
            f30("1:00:10:00"),
            FollowAction::Start {
                cue: cue_id(2),
                offset: 0.0
            }
        )]
    );
}

#[test]
fn noisy_readings_never_lock_and_a_reset_forgets_everything() {
    let list = three();
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    // Frames out of order, the wrong distance apart, absurd lengths: never five in a row.
    let mut seed = 7u64;
    for k in 0..2000u64 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let r = TimecodeReading {
            frame: (seed >> 40) as u32 % 200_000,
            at: k * 1600,
            frame_samples: [SPF, f64::NAN, 0.0, f64::INFINITY][(seed >> 20) as usize % 4],
            stream: None,
            jump: k % 7 == 0,
            ahead: (seed >> 8) as u32,
        };
        assert!(
            fol.step(&list, &[r], k * 1600, k * 1600, SR, &cues)
                .is_empty()
        );
        assert_eq!(fol.state(), FollowState::Waiting);
    }
    run(
        &mut fol,
        &list,
        &cues,
        0,
        f30("0:59:59:00"),
        f30("0:59:59:10"),
    );
    assert_eq!(fol.state(), FollowState::Running);
    fol.reset();
    assert_eq!(fol.state(), FollowState::Waiting);
    assert_eq!(fol.stream(), None);
}

/// Quarter frames of the time `h:m:s:f` at rate bits `rate`, pieces 0 to 7.
fn quarters(h: u8, m: u8, s: u8, f: u8, rate: u8) -> [u8; 8] {
    [
        f & 0xF,
        0x10 | (f >> 4),
        0x20 | (s & 0xF),
        0x30 | (s >> 4),
        0x40 | (m & 0xF),
        0x50 | (m >> 4),
        0x60 | (h & 0xF),
        0x70 | (h >> 4) | (rate << 1),
    ]
}

#[test]
fn mtc_quarter_frames_and_full_frames_read_back_their_time() {
    let mut r = MtcReader::default();
    let mut got = Vec::new();
    for b in quarters(1, 2, 3, 4, 3)
        .into_iter()
        .chain(quarters(1, 2, 3, 6, 3))
    {
        got.extend(r.quarter(b));
    }
    // Nothing until a whole set; then the next set's first and fifth pieces.
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].frames, got[0].ahead, got[0].nominal), (4, 2, 30));
    assert_eq!(got[1].ahead, 3);
    // 25 fps and 30 drop-frame rate bits.
    let mut r = MtcReader::default();
    for b in quarters(0, 0, 0, 0, 1) {
        r.quarter(b);
    }
    assert_eq!(r.quarter(0x00).unwrap().nominal, 25);
    // Pieces run backwards, or a lost piece, read nothing.
    let mut r = MtcReader::default();
    let mut back: Vec<u8> = quarters(1, 0, 0, 0, 3).into();
    back.reverse();
    for _ in 0..4 {
        for &b in &back {
            assert!(r.quarter(b).is_none());
        }
    }
    let mut r = MtcReader::default();
    for (i, b) in quarters(1, 0, 0, 0, 3)
        .into_iter()
        .enumerate()
        .cycle()
        .take(40)
    {
        if i != 3 {
            assert!(r.quarter(b).is_none());
        }
    }
    // A time out of range is dropped and counted.
    let mut r = MtcReader::default();
    for b in quarters(25, 0, 0, 0, 3).into_iter().chain([0x00]) {
        assert!(r.quarter(b).is_none());
    }
    assert_eq!(r.rejected, 1);
    // A full frame: the time and rate bits, a move; anything else is not one.
    let full = r
        .full(&[0xF0, 0x7F, 0x7F, 0x01, 0x01, (2 << 5) | 1, 2, 3, 4, 0xF7])
        .unwrap();
    assert_eq!(
        (full.hours, full.minutes, full.seconds, full.frames),
        (1, 2, 3, 4)
    );
    assert!(full.full && full.drop_frame && full.nominal == 30);
    assert!(
        r.full(&[0xF0, 0x7F, 0x7F, 0x01, 0x01, 0x7F, 2, 3, 4, 0xF7])
            .is_none()
    );
    assert!(
        r.full(&[0xF0, 0x7F, 0x7F, 0x01, 0x01, 1, 2, 3, 0xF7])
            .is_none()
    );
    assert!(
        r.full(&[0xF0, 0x7F, 0x7F, 0x06, 0x01, 1, 2, 3, 4, 0xF7])
            .is_none()
    );
}

#[test]
fn an_mtc_full_frame_moves_a_running_clock_at_once() {
    let list = three();
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(true);
    let origin = f30("0:59:59:00");
    let got = run(&mut fol, &list, &cues, origin, origin, f30("0:59:59:03"));
    assert!(got.is_empty());
    assert_eq!(fol.state(), FollowState::Running);
    let at = 4 * 1600;
    let r = TimecodeReading {
        frame: f30("1:00:10:00"),
        at,
        frame_samples: SPF,
        stream: Some((30, false)),
        jump: true,
        ahead: 0,
    };
    let got = fol.step(&list, &[r], at, at, SR, &cues);
    assert_eq!(
        got,
        vec![
            FollowAction::Start {
                cue: cue_id(1),
                offset: 10.0
            },
            FollowAction::Start {
                cue: cue_id(2),
                offset: 0.0
            },
        ]
    );
}

/// An input delivers its code a callback at a time: the last frame it gave may be a callback
/// old without the code having stopped. Only a source silent for the loss time of what it
/// delivered, or one that has delivered nothing for the stall time on top, is a dropout.
#[test]
fn code_still_on_its_way_is_no_dropout_and_a_stalled_source_is() {
    let mut list = three();
    list.timecode.freewheel = 0.0;
    let mut cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let origin = f30("0:59:59:00");
    let spf = SPF as u64;
    let reading = |k: u64| TimecodeReading {
        frame: origin + k as u32,
        at: k * spf,
        frame_samples: SPF,
        stream: Some((30, false)),
        jump: false,
        ahead: 0,
    };
    for k in 0..40 {
        for a in fol.step(&list, &[reading(k)], k * spf, k * spf, SR, &cues) {
            if let FollowAction::Start { cue, .. } = a {
                cues.active.insert(cue);
            }
        }
    }
    assert!(cues.active.contains(&cue_id(1)));
    // The input's last callback carried frame 39; 4 frames of the clock later it has delivered
    // no more yet: still running.
    let last = 39 * spf;
    let out = fol.step(&list, &[], last + 4 * spf, last + spf, SR, &cues);
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(fol.state(), FollowState::Running);
    // It delivered 4 frames of silence: a dropout, and with no freewheel the on-stop at once.
    let out = fol.step(&list, &[], last + 5 * spf, last + 4 * spf, SR, &cues);
    assert_eq!(out, vec![FollowAction::Pause { cue: cue_id(1) }]);

    // A source that stopped delivering at all is a dropout once the stall time has passed.
    let mut fol = TimecodeFollower::new(false);
    for k in 0..10 {
        fol.step(&list, &[reading(k)], k * spf, k * spf, SR, &cues);
    }
    let stuck = 9 * spf;
    let stall = (STALL_SECONDS * f64::from(SR)) as u64;
    fol.step(&list, &[], stuck + 3 * spf + stall - spf, stuck, SR, &cues);
    assert_eq!(fol.state(), FollowState::Running);
    fol.step(&list, &[], stuck + 3 * spf + stall + spf, stuck, SR, &cues);
    assert_eq!(fol.state(), FollowState::Waiting);
}

/// Feeds `frames` one a step, a frame apart from sample `*at` on (the audio clock runs on
/// whatever the code does), each a jump when `jump`; returns each step's actions with the frame.
fn feed(
    fol: &mut TimecodeFollower,
    list: &CueList,
    cues: &Cues,
    frames: impl IntoIterator<Item = u32>,
    at: &mut SampleTime,
    jump: bool,
) -> Vec<(u32, FollowAction)> {
    let mut out = Vec::new();
    for frame in frames {
        let r = TimecodeReading {
            frame,
            at: *at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump,
            ahead: 0,
        };
        out.extend((fol.step(list, &[r], *at, *at, SR, cues).into_iter()).map(|a| (frame, a)));
        *at += SPF as SampleTime;
    }
    out
}

/// The cues the actions start, in order, with the seconds into each.
fn starts(got: &[(u32, FollowAction)]) -> Vec<(u128, f64)> {
    (got.iter())
        .filter_map(|(_, a)| match a {
            FollowAction::Start { cue, offset } => Some((cue.0.as_u128(), *offset)),
            _ => None,
        })
        .collect()
}

fn ids(got: &[(u32, FollowAction)]) -> Vec<u128> {
    starts(got).into_iter().map(|(n, _)| n).collect()
}

/// "Do not start" (QLab 5 manual p. 134): cues on the code's first frames or later start,
/// though the clock locks a few frames in; each from where it would be by the lock.
#[test]
fn do_not_start_still_starts_a_cue_on_the_first_frames_of_code() {
    let mut ws = workspace(vec![
        with_trigger(1, tc_trigger(1, 0, 0, 0)),
        with_trigger(2, tc_trigger(1, 0, 0, 3)),
        with_trigger(3, tc_trigger(1, 0, 10, 0)),
    ]);
    ws.cue_lists[0].timecode = synced();
    ws.cue_lists[0].timecode.on_start = TimecodeStart::DoNotStart;
    let list = ws.cue_lists.remove(0);
    let mut cues = Cues::default();
    for n in 1..=3 {
        cues.spans.insert(cue_id(n), 0.0);
    }
    let mut fol = TimecodeFollower::new(false);
    let from = f30("1:00:00:00");
    let got = feed(&mut fol, &list, &cues, from..from + 400, &mut 0, false);
    assert_eq!(ids(&got), vec![1, 2, 3]);
    let s = starts(&got);
    assert!((s[0].1 - 4.0 / 30.0).abs() < 1e-6, "{s:?}");
    assert!((s[1].1 - 1.0 / 30.0).abs() < 1e-6, "{s:?}");
    assert_eq!(s[2].1, 0.0);
}

/// A rehearsal locate back onto a cue's frame (LTC, no dropout): the cue starts again there.
#[test]
fn ltc_locate_back_to_a_cue_frame_starts_it_again() {
    let list = three();
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let mut at = 0;
    let got = feed(
        &mut fol,
        &list,
        &cues,
        f30("0:59:59:00")..f30("1:00:12:00"),
        &mut at,
        false,
    );
    assert_eq!(ids(&got), vec![1, 2]);
    let back = f30("1:00:09:29");
    let got = feed(&mut fol, &list, &cues, back..back + 30, &mut at, false);
    assert_eq!(starts(&got), vec![(2, 0.0)]);
}

/// An MTC full frame onto a cue's frame: the cue starts again there, at once.
#[test]
fn mtc_full_frame_locate_to_a_cue_frame_starts_it_again() {
    let list = three();
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(true);
    let mut at = 0;
    let got = feed(
        &mut fol,
        &list,
        &cues,
        f30("0:59:59:00")..f30("1:00:12:00"),
        &mut at,
        false,
    );
    assert_eq!(ids(&got), vec![1, 2]);
    let to = f30("1:00:10:00");
    let got = feed(&mut fol, &list, &cues, [to], &mut at, true);
    assert_eq!(starts(&got), vec![(2, 0.0)]);
    assert!(feed(&mut fol, &list, &cues, to + 1..to + 30, &mut at, false).is_empty());
}

/// Code that runs through midnight runs on into a new day: the old day's last cue starts on its
/// frame, then each cue from 0:00:00:00 on its own, once. The day reads from 0:00:00:00 to its
/// end (manual p. 135, "precedes the first incoming frame"): at a lock before midnight "all
/// earlier" starts the cues after midnight as earlier ones, and they start again on their
/// frames in the new day; a lookback stops at 0:00:00:00.
#[test]
fn code_running_through_midnight_starts_a_cue_at_0_00_00_00() {
    let day = TimecodeRate::Fps30Nd.frames_per_day();
    let mut ws = workspace(vec![
        with_trigger(1, tc_trigger(23, 59, 59, 0)),
        with_trigger(2, tc_trigger(0, 0, 0, 0)),
        with_trigger(3, tc_trigger(0, 0, 1, 0)),
    ]);
    ws.cue_lists[0].timecode = synced();
    ws.cue_lists[0].timecode.on_start = TimecodeStart::DoNotStart;
    let mut list = ws.cue_lists.remove(0);
    let mut cues = Cues::default();
    for n in 1..=3 {
        cues.spans.insert(cue_id(n), 0.0);
    }
    let from = f30("23:59:50:00");
    let frames = || (from..from + 360).map(|k| k % day);
    let mut fol = TimecodeFollower::new(false);
    let got = feed(&mut fol, &list, &cues, frames(), &mut 0, false);
    assert_eq!(starts(&got), vec![(1, 0.0), (2, 0.0), (3, 0.0)]);
    // A dropout and a return within the new day starts nothing again.
    let mut at = 400 * SPF as SampleTime;
    let back = f30("0:00:05:00");
    assert!(feed(&mut fol, &list, &cues, back..back + 30, &mut at, false).is_empty());

    list.timecode.on_start = TimecodeStart::AllEarlier;
    let mut fol = TimecodeFollower::new(false);
    let got = feed(&mut fol, &list, &cues, frames(), &mut 0, false);
    assert_eq!(ids(&got), vec![2, 3, 1, 2, 3]);
    let s = starts(&got);
    assert!(
        (s[0].1 - (f64::from(from) + 4.0) / 30.0).abs() < 1e-6,
        "{s:?}"
    );
    assert_eq!(&s[2..], &[(1, 0.0), (2, 0.0), (3, 0.0)]);

    // Locked just after midnight: the last minute reaches back to 0:00:00:00, not across it.
    list.timecode.on_start = TimecodeStart::RecentMinute;
    let mut fol = TimecodeFollower::new(false);
    let from = f30("0:00:00:15");
    let got = feed(&mut fol, &list, &cues, from..from + 10, &mut 0, false);
    let s = starts(&got);
    assert_eq!(ids(&got), vec![2]);
    assert!((s[0].1 - 19.0 / 30.0).abs() < 1e-6, "{s:?}");
}

/// A cue still playing (or paused) when the code returns, relocks or passes its frame again
/// is left as it is: a start would be its second trigger. It still follows the code's stop.
#[test]
fn a_cue_still_playing_is_not_started_again_by_the_code() {
    let mut list = three();
    list.timecode.on_stop = TimecodeStop::Nothing;
    let mut cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let mut at = 0;
    let got = feed(
        &mut fol,
        &list,
        &cues,
        f30("0:59:59:00")..f30("1:00:05:00"),
        &mut at,
        false,
    );
    assert_eq!(ids(&got), vec![1]);
    cues.active.insert(cue_id(1));
    // Out for longer than the freewheel, then back further on: cue 1 plays on.
    at += SPF as SampleTime * 30;
    assert!(quiet(&mut fol, &list, &cues, at).is_empty());
    assert_eq!(fol.state(), FollowState::Waiting);
    let back = f30("1:00:06:00");
    let got = feed(&mut fol, &list, &cues, back..back + 10, &mut at, false);
    assert_eq!(ids(&got), Vec::<u128>::new(), "{got:?}");
    // Located back before it, and through its frame again: still left playing.
    let back = f30("0:59:59:20");
    let got = feed(&mut fol, &list, &cues, back..back + 30, &mut at, false);
    assert_eq!(ids(&got), Vec::<u128>::new(), "{got:?}");
    // A new follower (the list's source edited while the code runs) locks with it playing:
    // not started, but its pass's on-stop choice still pauses it.
    list.timecode.on_stop = TimecodeStop::Pause;
    list.timecode.freewheel = 0.0;
    let mut fol = TimecodeFollower::new(false);
    let from = f30("1:00:03:00");
    let got = feed(&mut fol, &list, &cues, from..from + 10, &mut at, false);
    assert_eq!(ids(&got), Vec::<u128>::new(), "{got:?}");
    at += SPF as SampleTime * 5;
    let got = quiet(&mut fol, &list, &cues, at);
    assert_eq!(got, vec![FollowAction::Pause { cue: cue_id(1) }]);
}

/// MTC played from rest as a DAW sends it: optionally a full frame at `from`, then quarter
/// frames from `from` for `frames` frames, each a quarter of a frame apart from sample `*at`.
/// Read as the engine reads it: an `MtcReader` frame is a reading of its label plus its `ahead`,
/// dated at its message. Returns each step's actions with the frame read.
fn play_mtc_from(
    fol: &mut TimecodeFollower,
    list: &CueList,
    cues: &Cues,
    from: u32,
    frames: u32,
    full: bool,
    at: &mut SampleTime,
) -> Vec<(u32, FollowAction)> {
    let (rate, format) = (TimecodeRate::Fps30Nd, TimecodeFormat::Fps30Nd);
    let mut reader = MtcReader::default();
    let mut out = Vec::new();
    let mut take = |fol: &mut TimecodeFollower, read: Option<MtcFrame>, t: SampleTime| {
        let Some(f) = read else { return };
        let label = label_frame(format, f.hours, f.minutes, f.seconds, f.frames);
        let r = mtc_reading(label, f.ahead, t, f.full);
        out.extend((fol.step(list, &[r], t, t, SR, cues).into_iter()).map(|a| (r.frame, a)));
    };
    let field = |n: u32| u8::try_from(n).unwrap();
    if full {
        let (h, m, s, f) = rate.fields(from);
        let sysex = [
            0xF0,
            0x7F,
            0x7F,
            0x01,
            0x01,
            field(h) | (3 << 5),
            field(m),
            field(s),
            field(f),
            0xF7,
        ];
        let read = reader.full(&sysex);
        take(fol, read, *at);
    }
    for set in (0..frames).step_by(2) {
        let (h, m, s, f) = rate.fields(from + set);
        let pieces = quarters(field(h), field(m), field(s), field(f), 3);
        for (q, byte) in pieces.into_iter().enumerate() {
            let t = *at + ((f64::from(set) + q as f64 / 4.0) * SPF) as SampleTime;
            let read = reader.quarter(byte);
            take(fol, read, t);
        }
    }
    *at += (f64::from(frames) * SPF) as SampleTime;
    out
}

/// "Do not start" (manual p. 134) on MTC played from rest: cues on the code's first two
/// frames start, though the first frame is read two frames in.
#[test]
fn mtc_from_rest_do_not_start_starts_the_cue_on_its_first_frame() {
    for full in [true, false] {
        let mut ws = workspace(vec![
            with_trigger(1, tc_trigger(1, 0, 0, 0)),
            with_trigger(2, tc_trigger(1, 0, 0, 1)),
            with_trigger(3, tc_trigger(1, 0, 10, 0)),
        ]);
        ws.cue_lists[0].timecode = synced();
        ws.cue_lists[0].timecode.kind = TimecodeKind::Mtc;
        ws.cue_lists[0].timecode.on_start = TimecodeStart::DoNotStart;
        let list = ws.cue_lists.remove(0);
        let mut cues = Cues::default();
        for n in 1..=3 {
            cues.spans.insert(cue_id(n), 0.0);
        }
        let mut fol = TimecodeFollower::new(true);
        let from = f30("1:00:00:00");
        let got = play_mtc_from(&mut fol, &list, &cues, from, 400, full, &mut 0);
        assert_eq!(ids(&got), vec![1, 2, 3], "full frame first: {full}");
        // Each from where it would be by the lock, the third on time.
        let s = starts(&got);
        assert!((s[0].1 - s[1].1 - 1.0 / 30.0).abs() < 1e-3, "{full}: {s:?}");
        assert!(s[2].1 < 1e-3, "{full}: {s:?}");
    }
}

/// Time-of-day code (manual p. 357): a morning lock does not start the evening's cues, which
/// lie later in the day, and starts the morning's on their frames.
#[test]
fn time_of_day_morning_lock_does_not_start_the_evening_cues() {
    let mut ws = workspace(vec![
        with_trigger(1, tc_trigger(8, 0, 0, 0)),
        with_trigger(2, tc_trigger(8, 30, 0, 0)),
        with_trigger(3, tc_trigger(22, 0, 0, 0)),
        with_trigger(4, tc_trigger(22, 30, 0, 0)),
    ]);
    ws.cue_lists[0].timecode = synced();
    let list = ws.cue_lists.remove(0);
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let from = f30("7:59:50:00");
    let got = feed(&mut fol, &list, &cues, from..from + 600, &mut 0, false);
    assert_eq!(starts(&got), vec![(1, 0.0)]);
}

/// "All earlier" (manual p. 135) reads the day from 0:00:00:00: code arriving at 14:00 starts
/// a list's only cue, at 1:00, from where it would be.
#[test]
fn a_lock_after_the_only_trigger_starts_it_under_all_earlier() {
    let list = {
        let mut ws = workspace(vec![with_trigger(1, tc_trigger(1, 0, 0, 0))]);
        ws.cue_lists[0].timecode = synced();
        ws.cue_lists.remove(0)
    };
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let from = f30("14:00:00:00");
    let got = feed(&mut fol, &list, &cues, from..from + 10, &mut 0, false);
    let s = starts(&got);
    assert_eq!(ids(&got), vec![1]);
    assert!((s[0].1 - 13.0 * 3600.0).abs() < 1.0, "{s:?}");
}

/// A reading as the engine makes one from an MTC frame: the frame now beginning.
fn mtc_reading(label: u32, ahead: u32, at: SampleTime, jump: bool) -> TimecodeReading {
    TimecodeReading {
        frame: label + ahead,
        at,
        frame_samples: SPF,
        stream: Some((30, false)),
        jump,
        ahead,
    }
}

/// LTC from rest as the engine reads it: a word is read once it has passed, so its reading
/// names the frame after it (`ahead` 1). "Do not start" still starts the cue on the first word.
#[test]
fn ltc_from_rest_do_not_start_starts_the_cue_on_its_first_word() {
    let mut ws = workspace(vec![with_trigger(1, tc_trigger(1, 0, 0, 0))]);
    ws.cue_lists[0].timecode = synced();
    ws.cue_lists[0].timecode.on_start = TimecodeStart::DoNotStart;
    let list = ws.cue_lists.remove(0);
    let mut cues = Cues::default();
    cues.spans.insert(cue_id(1), 0.0);
    let mut fol = TimecodeFollower::new(false);
    let word = f30("1:00:00:00");
    let mut got = Vec::new();
    for k in 0..30u32 {
        let at = (f64::from(k + 1) * SPF) as SampleTime;
        let r = TimecodeReading {
            frame: word + k + 1,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 1,
        };
        got.extend(fol.step(&list, &[r], at, at, SR, &cues));
    }
    assert_eq!(
        got,
        vec![FollowAction::Start {
            cue: cue_id(1),
            offset: 5.0 / 30.0
        }]
    );
}

/// A list's own timecode trigger starts it as the code runs over its frame, once a pass and again
/// after a locate back; code that begins past it does not, whatever the on-start choice.
#[test]
fn a_lists_own_frame_starts_the_list_as_the_code_runs_over_it() {
    let mut list = three();
    list.cues.clear();
    list.settings.triggers.timecode = tc_trigger(1, 0, 10, 0);
    let start = FollowAction::StartList { list: list.id };
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let origin = f30("1:00:09:00");
    let got = run(&mut fol, &list, &cues, origin, origin, f30("1:00:12:00"));
    assert_eq!(got, vec![(f30("1:00:10:00"), start)]);
    // Back to a second before it, on the audio clock's next samples.
    let mut again = Vec::new();
    for k in 0..60 {
        let at = ((f64::from(f30("1:00:12:00") - origin) + f64::from(k)) * SPF) as SampleTime;
        let r = TimecodeReading {
            frame: origin + k,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 0,
        };
        again.extend(fol.step(&list, &[r], at, at, SR, &cues));
    }
    assert_eq!(again, vec![start]);
    list.timecode.on_start = TimecodeStart::AllEarlier;
    let mut late = TimecodeFollower::new(false);
    let origin = f30("1:00:11:00");
    let got = run(&mut late, &list, &cues, origin, origin, f30("1:00:12:00"));
    assert_eq!(got, vec![]);
}

/// Code that stutters back a few frames over a trigger, or drops out and locks again just before it,
/// fires a list's trigger and a cue's (one that is over at once, so not active) once.
#[test]
fn code_stuttering_over_a_trigger_fires_it_once() {
    let mut list = three();
    list.settings.triggers.timecode = tc_trigger(1, 0, 0, 0);
    let cues = Cues::default();
    let mut fol = TimecodeFollower::new(false);
    let frame = f30("1:00:00:00");
    let labels = (frame - 30..frame + 3).chain(frame - 5..frame + 10);
    let mut got = Vec::new();
    for (k, label) in labels.enumerate() {
        let at = (k as f64 * SPF) as SampleTime;
        let r = TimecodeReading {
            frame: label,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: k == 33,
            ahead: 0,
        };
        got.extend(fol.step(&list, &[r], at, at, SR, &cues));
    }
    assert_eq!(
        got,
        vec![
            FollowAction::StartList { list: list.id },
            FollowAction::Start {
                cue: cue_id(1),
                offset: 0.0
            }
        ]
    );
}

/// Each reading's label, one a frame from sample 0, with a jump told at none.
fn fired_over(list: &CueList, labels: impl Iterator<Item = u32>) -> usize {
    let mut fol = TimecodeFollower::new(false);
    let mut fired = 0;
    for (k, label) in labels.enumerate() {
        let at = (k as f64 * SPF) as SampleTime;
        let r = TimecodeReading {
            frame: label,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 0,
        };
        let got = fol.step(list, &[r], at, at, SR, &Cues::default());
        fired += starts(&got.into_iter().map(|a| (label, a)).collect::<Vec<_>>()).len();
    }
    fired
}

#[test]
fn a_rewind_soon_after_a_trigger_fires_it_again() {
    let mut list = three();
    list.cues.truncate(1);
    let frame = f30("1:00:00:00");
    let labels = (frame - 30..frame + 24).chain(frame - 10..frame + 24);
    assert_eq!(fired_over(&list, labels), 2);
}

#[test]
fn a_short_loop_fires_its_trigger_every_round() {
    let mut list = three();
    list.cues.truncate(1);
    let frame = f30("1:00:00:00");
    let labels = (0..10).flat_map(|_| frame - 15..frame + 30);
    assert_eq!(fired_over(&list, labels), 10);
}

/// Starts of the list and of its cue 1, both due on 1:00:00:00, over `labels` one a frame; with
/// the on-start choice that starts nothing already passed.
fn list_and_cue_starts(labels: impl Iterator<Item = Option<u32>>) -> (usize, usize) {
    let mut list = three();
    list.cues.truncate(1);
    list.timecode.on_start = TimecodeStart::DoNotStart;
    list.timecode.freewheel = 0.0;
    list.settings.triggers.timecode = tc_trigger(1, 0, 0, 0);
    let mut cues = Cues::default();
    cues.spans.insert(cue_id(1), 0.0);
    let mut fol = TimecodeFollower::new(false);
    let (mut lists, mut started) = (0, 0);
    for (k, label) in labels.enumerate() {
        let at = (k as f64 * SPF) as SampleTime;
        let reading = label.map(|frame| TimecodeReading {
            frame,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 0,
        });
        for a in fol.step(&list, reading.as_slice(), at, at, SR, &cues) {
            match a {
                FollowAction::StartList { .. } => lists += 1,
                FollowAction::Start { .. } => started += 1,
                _ => {}
            }
        }
    }
    (lists, started)
}

#[test]
fn code_that_skips_a_few_frames_across_a_trigger_fires_the_list_and_the_cue() {
    let frame = f30("1:00:00:00");
    for skip in 2..=6 {
        for before in 1..=skip {
            let on = frame - before + skip;
            let labels = (frame - 30..frame - before).chain(on..on + 20);
            let got = list_and_cue_starts(labels.map(Some));
            assert_eq!(got, (1, 1), "skips {skip} from {before} before");
        }
    }
    // The code drops out long enough to end the pass and locks again just past the trigger.
    let labels = (frame - 30..frame - 9).map(Some);
    let labels = labels.chain((0..12).map(|_| None));
    let got = list_and_cue_starts(labels.chain((frame + 1..frame + 20).map(Some)));
    assert_eq!(got, (1, 1), "a dropout across it");
}

#[test]
fn jittering_code_neither_loses_a_trigger_nor_fires_it_twice() {
    let frame = f30("1:00:00:00");
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    for run in 0..3000 {
        let labels: Vec<Option<u32>> = (frame - 30..frame + 30)
            .map(|label| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let near = label.abs_diff(frame) <= 5;
                let by = if near { (seed >> 20) as u32 % 5 } else { 2 };
                Some(label + by - 2)
            })
            .collect();
        let got = list_and_cue_starts(labels.iter().copied());
        assert_eq!(got, (1, 1), "run {run}: {labels:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// The timecode input override: after a real stop, as if the switch had never been touched

#[derive(Clone, Debug)]
enum Op {
    /// Code running from `from` frames after 0:59:59:00, for `len` frames.
    Run { from: u32, len: u32 },
    /// Silence long enough to be a stop, and for a trigger that fired as the clock ran on into it
    /// to be free to fire again (held, it never fired, so it is free at once).
    Stop,
    /// Cue `cue`'s trigger (the list's own for 3) moved to `second` seconds past 1:00:00:00.
    Edit { cue: usize, second: u8 },
}

/// Plays `ops` into a fresh follower, held over the ops in `held`, and returns what it decides
/// during each op.
fn play(
    ops: &[Op],
    held: std::ops::Range<usize>,
    on_start: TimecodeStart,
) -> Vec<Vec<FollowAction>> {
    let mut list = three();
    list.timecode.on_start = on_start;
    list.timecode.lookback = 2.0;
    list.settings.triggers.timecode = tc_trigger(1, 0, 6, 0);
    let mut cues = Cues::default();
    for n in 1..=3 {
        cues.spans.insert(cue_id(n), 0.05);
    }
    let mut fol = TimecodeFollower::new(false);
    let mut at: SampleTime = 0;
    let mut out = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        fol.set_held(held.contains(&i));
        let mut got = Vec::new();
        match *op {
            Op::Run { from, len } => {
                for k in 0..len {
                    at += SPF as SampleTime;
                    let r = TimecodeReading {
                        frame: f30("0:59:59:00") + from + k,
                        at,
                        frame_samples: SPF,
                        stream: Some((30, false)),
                        jump: false,
                        ahead: 0,
                    };
                    got.extend(fol.step(&list, &[r], at, at, SR, &cues));
                }
            }
            Op::Stop => {
                for _ in 0..40 {
                    at += SampleTime::from(SR / 10);
                    got.extend(quiet(&mut fol, &list, &cues, at));
                }
            }
            Op::Edit { cue, second } => {
                let triggers = match list.cues.get_mut(cue) {
                    Some(cue) => &mut cue.triggers,
                    None => &mut list.settings.triggers,
                };
                triggers.timecode = tc_trigger(1, 0, second, 0);
            }
        }
        out.push(got);
    }
    out
}

/// Code stops while held, the switch goes back, and the code returns on cue 1's own frame:
/// cue 1 fires, as it would have.
#[test]
fn after_a_stop_while_held_the_next_code_starts_its_first_frames_cue() {
    let ops = [
        Op::Run { from: 0, len: 45 },
        Op::Stop,
        Op::Run { from: 30, len: 20 },
    ];
    for on_start in [TimecodeStart::AllEarlier, TimecodeStart::DoNotStart] {
        let never = play(&ops, 0..0, on_start);
        assert!(!never[2].is_empty(), "{on_start:?}");
        assert_eq!(play(&ops, 1..2, on_start)[2], never[2], "{on_start:?}");
    }
}

/// A trigger set while the code is stopped and the switch off counts when the code returns.
#[test]
fn a_trigger_set_during_a_stop_while_held_counts_from_the_next_code() {
    let ops = [
        Op::Run { from: 0, len: 45 },
        Op::Stop,
        Op::Edit { cue: 1, second: 3 },
        Op::Run { from: 90, len: 45 },
    ];
    let never = play(&ops, 0..0, TimecodeStart::AllEarlier);
    assert_eq!(never[3].len(), 2, "{never:?}");
    assert_eq!(play(&ops, 1..3, TimecodeStart::AllEarlier)[3], never[3]);
}

/// The ops around the list's own trigger, 6 s past the hour (frame 210): passed while held it is
/// never made up for, whether the code runs on, had only just begun or stops there.
#[test]
fn a_lists_own_frame_passed_while_held_starts_nothing_when_released() {
    let lists = |ops: &[Op], held| {
        let got = play(ops, held, TimecodeStart::AllEarlier).concat();
        got.iter()
            .filter(|a| matches!(a, FollowAction::StartList { .. }))
            .count()
    };
    let run = |from, len| Op::Run { from, len };
    let on = [run(150, 50), run(200, 20), run(220, 60)];
    assert_eq!(lists(&on, 0..0), 1, "never held");
    assert_eq!(lists(&on, 1..2), 0);
    // Begun held a few frames past where the last pass ended, and released a few on.
    // (The clock runs on into the silence, so where the pass ends is tried out.)
    let mut near = 0;
    for len in 1..60 {
        let begun = [run(150, len), Op::Stop, run(207, 6), run(213, 60)];
        if lists(&begun[..2], 0..0) == 0 {
            near += lists(&begun, 0..0);
            assert_eq!(lists(&begun, 2..3), 0, "{len}");
        }
    }
    assert!(near > 0, "never held");
    // Rewound while held: the code runs over it again once released.
    let rewound = [run(150, 90), run(150, 20), run(170, 60)];
    assert_eq!(lists(&rewound, 1..2), 2);
    // Released before it comes, it is a GO as ever.
    assert_eq!(lists(&on, 0..1), 1);
}

/// Code that stalls a few frames back over a trigger while held was not rewound: the cue taken
/// before is not fired again on release.
#[test]
fn code_that_stalls_back_while_held_fires_nothing_twice() {
    // Cue 1's frame is 30.
    let ops = [
        Op::Run { from: 0, len: 33 },
        Op::Run { from: 27, len: 80 },
        Op::Run { from: 107, len: 30 },
    ];
    for held in [0..0, 1..2] {
        let got = play(&ops, held.clone(), TimecodeStart::AllEarlier).concat();
        let first =
            |a: &&FollowAction| matches!(a, FollowAction::Start { cue, .. } if *cue == cue_id(1));
        assert_eq!(got.iter().filter(first).count(), 1, "{held:?}: {got:?}");
    }
}

/// Code that stopped and returns where it was within 2 s: a cue the operator stopped meanwhile is
/// started again from where it would be, by the on-start choice; one that was over is not
/// repeated, nor is the list's GO.
#[test]
fn code_back_after_a_short_stop_restarts_only_what_would_still_play() {
    let mut list = three();
    list.timecode.on_start = TimecodeStart::AllEarlier;
    list.timecode.on_stop = TimecodeStop::Pause;
    list.timecode.freewheel = 0.0;
    // Cue 1 is over at once, cue 2 plays for a minute; the list's GO is due with them.
    for cue in &mut list.cues[..2] {
        cue.triggers.timecode = tc_trigger(1, 0, 0, 0);
    }
    list.cues.truncate(2);
    list.settings.triggers.timecode = tc_trigger(1, 0, 0, 0);
    let mut cues = Cues::default();
    cues.spans.insert(cue_id(1), 0.05);
    cues.spans.insert(cue_id(2), 60.0);
    let mut fol = TimecodeFollower::new(false);
    let frame = f30("1:00:00:00");
    let labels = (frame - 30..frame + 15).map(Some);
    let labels = labels.chain((0..20).map(|_| None));
    let labels = labels.chain((frame + 16..frame + 40).map(Some));
    let mut got = Vec::new();
    for (k, label) in labels.enumerate() {
        let at = (k as f64 * SPF) as SampleTime;
        let reading = label.map(|frame| TimecodeReading {
            frame,
            at,
            frame_samples: SPF,
            stream: Some((30, false)),
            jump: false,
            ahead: 0,
        });
        got.extend(fol.step(&list, reading.as_slice(), at, at, SR, &cues));
    }
    let starts = |cue| {
        let one = |a: &&FollowAction| matches!(a, FollowAction::Start { cue: c, .. } if *c == cue);
        got.iter().filter(one).count()
    };
    assert_eq!((starts(cue_id(1)), starts(cue_id(2))), (1, 2), "{got:?}");
    let gos = |a: &&FollowAction| matches!(a, FollowAction::StartList { .. });
    assert_eq!(got.iter().filter(gos).count(), 1);
}

fn op() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![
        3 => (0u32..400, 1u32..90).prop_map(|(from, len)| Op::Run { from, len }),
        2 => Just(Op::Stop),
        1 => (0usize..4, 0u8..12).prop_map(|(cue, second)| Op::Edit { cue, second }),
    ]
}

proptest::proptest! {
    /// Any run, stop, jump and edit, held over any part of it: once the code has really
    /// stopped, what the next code does is what it would have done never held.
    #[test]
    fn after_a_real_stop_holding_has_left_no_trace(
        mut ops in proptest::collection::vec(op(), 0..10),
        a in 0usize..12,
        b in 0usize..12,
        from in 0u32..400,
        len in 1u32..120,
        choice in 0usize..3,
    ) {
        let on_start = [TimecodeStart::AllEarlier, TimecodeStart::DoNotStart, TimecodeStart::Lookback][choice];
        ops.push(Op::Stop);
        let held = a.min(b).min(ops.len())..a.max(b).min(ops.len());
        ops.push(Op::Run { from, len });
        proptest::prop_assert_eq!(
            play(&ops, held, on_start).pop(),
            play(&ops, 0..0, on_start).pop()
        );
    }
}
