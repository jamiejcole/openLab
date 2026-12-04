// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Timecode cues (CT-33; QLab 5 manual pp. 378-379) in the model: their frame labels, display
//! name, duration and its edit, rate edits, validation and the show file.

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
