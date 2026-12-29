// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! One test per validation rule (NFR-03, CUE-01, CUE-06, CUE-08).

mod common;

use common::*;
use openlab_core::*;

fn issue(severity: Severity, cue: Option<u128>, kind: IssueKind) -> ValidationIssue {
    ValidationIssue {
        severity,
        cue_id: cue.map(cue_id),
        kind,
    }
}

fn warning(cue: u128, kind: IssueKind) -> ValidationIssue {
    issue(Severity::Warning, Some(cue), kind)
}

fn refused(ws: &Workspace) -> Vec<ValidationIssue> {
    match load_show(&show_text(ws)) {
        Err(LoadError::Invalid(issues)) => issues,
        other => panic!("expected refusal, got {other:?}"),
    }
}

#[test]
fn clean_workspace_has_no_issues() {
    let ws = workspace(vec![
        numbered(1, "1", audio()),
        numbered(2, "2", fade(1)),
        cue(
            3,
            group(vec![cue(
                4,
                CueKind::Start {
                    target: Some(cue_id(1)),
                },
            )]),
        ),
    ]);
    assert_eq!(validate(&ws), vec![]);
}

#[test]
fn duplicate_cue_id_in_nested_group_is_refused() {
    let ws = workspace(vec![
        cue(1, CueKind::Memo),
        cue(2, group(vec![cue(1, CueKind::Memo)])),
    ]);
    let expected = vec![issue(Severity::Error, Some(1), IssueKind::DuplicateCueId)];
    assert_eq!(validate(&ws), expected);
    assert_eq!(refused(&ws), expected);
    assert!(matches!(
        save_show(&ws),
        Err(SaveError::WouldNotLoad(LoadError::Invalid(_)))
    ));
}

#[test]
fn duplicate_cue_id_across_lists_is_refused() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "B".into(),
        cues: vec![cue(1, CueKind::Memo)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    assert_eq!(
        refused(&ws),
        vec![issue(Severity::Error, Some(1), IssueKind::DuplicateCueId)]
    );
}

#[test]
fn duplicate_list_and_patch_ids_are_refused() {
    let mut ws = workspace(vec![]);
    ws.cue_lists.push(ws.cue_lists[0].clone());
    ws.patches.push(ws.patches[0].clone());
    ws.network_patches.push(ws.network_patches[0].clone());
    assert_eq!(
        refused(&ws),
        vec![
            issue(
                Severity::Error,
                None,
                IssueKind::DuplicateCueListId { id: list_id(1) }
            ),
            issue(
                Severity::Error,
                None,
                IssueKind::DuplicatePatchId { id: patch_id(1) }
            ),
            issue(
                Severity::Error,
                None,
                IssueKind::DuplicateNetworkPatchId { id: net_id(1) }
            ),
        ]
    );
}

#[test]
fn duplicate_cue_number_clears_the_later_cue_in_tree_order() {
    let mut ws = workspace(vec![
        numbered(1, "1", CueKind::Memo),
        numbered(
            2,
            "2",
            group(vec![
                numbered(3, "1", CueKind::Memo),
                numbered(4, "3", CueKind::Memo),
            ]),
        ),
    ]);
    ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "B".into(),
        cues: vec![numbered(5, "3", CueKind::Memo)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    let loaded = load_show(&show_text(&ws)).unwrap();
    assert_eq!(
        loaded.warnings,
        vec![
            warning(
                3,
                IssueKind::DuplicateCueNumber {
                    number: "1".into(),
                    first: cue_id(1)
                }
            ),
            warning(
                5,
                IssueKind::DuplicateCueNumber {
                    number: "3".into(),
                    first: cue_id(4)
                }
            ),
        ]
    );
    let number = |n| loaded.workspace.find_cue(cue_id(n)).unwrap().number.clone();
    assert_eq!(number(1).as_deref(), Some("1"));
    assert_eq!(number(3), None);
    assert_eq!(number(4).as_deref(), Some("3"));
    assert_eq!(number(5), None);
}

#[test]
fn empty_cue_number_becomes_unset_silently() {
    let mut ws = workspace(vec![
        numbered(1, "", CueKind::Memo),
        numbered(2, "", CueKind::Memo),
    ]);
    assert_eq!(repair(&mut ws), vec![]);
    assert_eq!(ws.find_cue(cue_id(1)).unwrap().number, None);
    assert_eq!(ws.find_cue(cue_id(2)).unwrap().number, None);
}

#[test]
fn missing_target_warns_and_keeps_the_target() {
    let mut ws = workspace(vec![cue(
        1,
        group(vec![cue(
            2,
            CueKind::Start {
                target: Some(cue_id(99)),
            },
        )]),
    )]);
    assert_eq!(
        repair(&mut ws),
        vec![warning(2, IssueKind::TargetMissing { target: cue_id(99) })]
    );
    assert_eq!(
        ws.find_cue(cue_id(2)).unwrap().kind.target(),
        Some(cue_id(99))
    );
}

#[test]
fn wrong_target_kind_warns() {
    let ws = workspace(vec![
        cue(1, CueKind::Memo),
        cue(2, group(vec![cue(3, fade(1))])),
        cue(
            4,
            CueKind::Devamp {
                target: Some(cue_id(2)),
                start_next_cue: false,
                stop_target_when_slice_ends: false,
                devamp_mode: DevampMode::CurrentSlice,
            },
        ),
    ]);
    assert_eq!(
        validate(&ws),
        vec![
            warning(3, IssueKind::TargetWrongKind { target: cue_id(1) }),
            warning(4, IssueKind::TargetWrongKind { target: cue_id(2) }),
        ]
    );
}

#[test]
fn fade_may_target_a_group_and_start_may_target_anything() {
    let ws = workspace(vec![
        cue(1, CueKind::Memo),
        cue(2, group(vec![cue(3, audio())])),
        cue(4, fade(2)),
        cue(
            5,
            CueKind::Start {
                target: Some(cue_id(1)),
            },
        ),
    ]);
    assert_eq!(validate(&ws), vec![]);
}

#[test]
fn self_target_warns() {
    let ws = workspace(vec![cue(
        1,
        group(vec![cue(
            2,
            CueKind::GoTo {
                target: Some(cue_id(2)),
            },
        )]),
    )]);
    assert_eq!(validate(&ws), vec![warning(2, IssueKind::TargetSelf)]);
}

#[test]
fn unset_target_is_not_a_load_warning() {
    let ws = workspace(vec![cue(1, CueKind::Stop { target: None })]);
    assert_eq!(validate(&ws), vec![]);
}

#[test]
fn missing_patches_warn() {
    let mut a = audio();
    if let CueKind::Audio { patch, .. } = &mut a {
        *patch = patch_id(9);
    }
    let net = CueKind::Network {
        destination: net_id(9),
        address: "/go".into(),
        args: vec![],
        send: Default::default(),
    };
    let ws = workspace(vec![cue(1, group(vec![cue(2, a), cue(3, net)]))]);
    assert_eq!(
        validate(&ws),
        vec![
            warning(2, IssueKind::PatchMissing { patch: patch_id(9) }),
            warning(3, IssueKind::NetworkPatchMissing { patch: net_id(9) }),
        ]
    );
}

/// A Video cue on a stage the workspace lacks loads with a warning and shows broken; one on
/// "none" (null) loads quietly and shows broken (a cue engine problem, not a file problem).
#[test]
fn a_video_cues_missing_stage_warns_and_none_is_quiet() {
    let on = |n: u128, stage: Option<StageId>| {
        cue(
            n,
            CueKind::Video {
                picture: Default::default(),
                media: Some(MediaRef::new("v.mov")),
                stage,
                duration: None,
                geometry: Default::default(),
                timing: Default::default(),
                sound: Default::default(),
            },
        )
    };
    let mut ws = workspace(vec![
        on(1, Some(stage_id(9))),
        on(2, None),
        on(3, Some(stage_id(1))),
    ]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    assert_eq!(
        validate(&ws),
        vec![warning(1, IssueKind::StageMissing { stage: stage_id(9) })]
    );
    let loaded = load_show(&show_text(&ws)).unwrap();
    assert_eq!(loaded.workspace, ws);
}

/// A still's duration is a time like any other: out of range is clamped with a warning, and no
/// duration (until stopped) is kept.
#[test]
fn a_video_cues_still_duration_is_clamped_like_any_time() {
    let still = |n: u128, duration: Option<f64>| {
        cue(
            n,
            CueKind::Video {
                picture: Default::default(),
                media: Some(MediaRef::new("still.png")),
                stage: None,
                duration,
                geometry: Default::default(),
                timing: Default::default(),
                sound: Default::default(),
            },
        )
    };
    let mut ws = workspace(vec![
        still(1, Some(-1.0)),
        still(2, Some(1e9)),
        still(3, None),
        still(4, Some(5.0)),
    ]);
    let time = |field| IssueKind::InvalidTime { field };
    assert_eq!(
        repair(&mut ws),
        vec![warning(1, time("duration")), warning(2, time("duration"))]
    );
    let duration = |n| match ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video { duration, .. } => duration,
        ref other => panic!("{other:?}"),
    };
    assert_eq!(
        [duration(1), duration(2), duration(3), duration(4)],
        [Some(0.0), Some(MAX_TIME), None, Some(5.0)]
    );
}

/// A Video cue's trims, fades and slices (VID-07) load as an Audio cue's do: times out of
/// range clamped, an end before the start cleared, slices outside the trims dropped, each with
/// its warning; time-and-loops keys missing from a file are the defaults (whole file, once).
#[test]
fn a_video_cues_trims_fades_and_slices_load_checked_as_an_audio_cues() {
    let timed = |n: u128, edit: &dyn Fn(&mut VideoTiming)| {
        let mut timing = VideoTiming::default();
        edit(&mut timing);
        cue(
            n,
            CueKind::Video {
                picture: Default::default(),
                media: Some(MediaRef::new("v.mov")),
                stage: None,
                duration: None,
                geometry: Default::default(),
                timing: Box::new(timing),
                sound: Default::default(),
            },
        )
    };
    let mut ws = workspace(vec![
        timed(1, &|t| {
            t.start_time = -2.0;
            t.fade_in.duration = f64::NAN;
        }),
        timed(2, &|t| {
            t.start_time = 4.0;
            t.end_time = Some(3.0);
        }),
        timed(3, &|t| {
            t.start_time = 1.0;
            t.end_time = Some(1.01);
        }),
        timed(4, &|t| {
            t.end_time = Some(10.0);
            t.slices = vec![slice(12.0, 0), slice(5.0, 2)];
            t.fade_out.duration = 1e9;
        }),
    ]);
    let time = |field| IssueKind::InvalidTime { field };
    assert_eq!(
        repair(&mut ws),
        vec![
            warning(1, time("start_time")),
            warning(1, time("fade_in.duration")),
            warning(2, IssueKind::InvalidEndTime),
            warning(3, IssueKind::EndTimeTooShort { end: 1.05 }),
            warning(4, time("fade_out.duration")),
            warning(4, IssueKind::SliceOutsideTrim { time: 12.0 }),
        ]
    );
    let timing = |n| match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video { timing, .. } => (**timing).clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(timing(1).start_time, 0.0);
    assert_eq!(timing(2).end_time, None);
    assert_eq!(timing(3).end_time, Some(1.05));
    assert_eq!(timing(4).slices, vec![slice(5.0, 2)]);
    assert_eq!(timing(4).fade_out.duration, MAX_TIME);
    // Missing keys are the defaults, and a saved cue reads back as it was.
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let kind = &mut doc["workspace"]["cue_lists"][0]["cues"][0]["kind"];
    for key in [
        "start_time",
        "end_time",
        "fade_in",
        "fade_out",
        "slices",
        "last_slice_play_count",
        "hold_at_end",
    ] {
        kind.as_object_mut().unwrap().remove(key);
    }
    let loaded = load_show(&doc.to_string()).unwrap();
    match &loaded.workspace.cue_lists[0].cues[0].kind {
        CueKind::Video { timing, .. } => assert_eq!(**timing, VideoTiming::default()),
        other => panic!("{other:?}"),
    }
    let again = load_show(&show_text(&ws)).unwrap();
    assert_eq!(again.workspace, ws);
}

/// A show file's Video cue geometry out of range is put at the end of its range with a
/// warning per field; geometry keys missing from the file are the defaults; a layer that is
/// not a whole number from 0 to 65535 refuses the file as a wrong type.
#[test]
fn a_video_cues_geometry_out_of_range_loads_clamped_with_a_warning_each() {
    let mut ws = workspace(vec![cue(1, video()), cue(2, video())]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let cues = |doc: &mut serde_json::Value| -> Vec<serde_json::Value> {
        doc["workspace"]["cue_lists"][0]["cues"]
            .as_array()
            .unwrap()
            .clone()
    };
    let mut list = cues(&mut doc);
    let k = list[0]["kind"].as_object_mut().unwrap();
    k.insert("opacity".into(), serde_json::json!(3.0));
    k.insert("layer".into(), serde_json::json!(5000));
    k.insert(
        "orientation".into(),
        serde_json::json!({"w": 2.0, "x": 0.0, "y": 0.0, "z": 0.0}),
    );
    k.insert(
        "crop".into(),
        serde_json::json!({"top": -4, "bottom": 1e9, "left": 0, "right": 0}),
    );
    let k = list[1]["kind"].as_object_mut().unwrap();
    for key in [
        "fill_stage",
        "translation",
        "scale",
        "opacity",
        "layer",
        "smooth",
    ] {
        k.remove(key);
    }
    doc["workspace"]["cue_lists"][0]["cues"] = serde_json::Value::Array(list.clone());
    let loaded = load_show(&doc.to_string()).unwrap();
    let value = |field| warning(1, IssueKind::InvalidValue { field });
    assert_eq!(
        loaded.warnings,
        vec![
            value("crop.top"),
            value("crop.bottom"),
            value("opacity"),
            value("orientation"),
            value("layer")
        ]
    );
    let geometry = |n| match loaded.workspace.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video { geometry, .. } => geometry,
        ref other => panic!("{other:?}"),
    };
    let g = geometry(1);
    assert_eq!(
        (g.opacity, g.layer, g.orientation, g.crop.top, g.crop.bottom),
        (1.0, MAX_CUE_LAYER, Orientation::UPRIGHT, 0.0, MAX_CROP)
    );
    assert_eq!(geometry(2), VideoGeometry::default());
    for layer in [
        serde_json::json!(-1),
        serde_json::json!(65536),
        serde_json::json!(2.5),
    ] {
        list[0]["kind"]["layer"] = layer;
        doc["workspace"]["cue_lists"][0]["cues"] = serde_json::Value::Array(list.clone());
        assert!(load_show(&doc.to_string()).is_err());
    }
}

/// A show file's Fade cue picture values out of range load at the end of their range (not
/// finite: the untouched value) with a warning each; a Fade with no `geometry` loads with none
/// ticked.
#[test]
fn a_fade_cues_picture_values_out_of_range_load_clamped_with_a_warning_each() {
    let mut ws = workspace(vec![cue(1, video()), cue(2, fade(1)), cue(3, fade(1))]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let cues = &mut doc["workspace"]["cue_lists"][0]["cues"];
    cues[1]["kind"]["geometry"] = serde_json::json!({
        "fade_opacity": true,
        "opacity": 7.0,
        "translation": {"x": -1e9, "y": 0.0},
        "rotation": 1.0e6,
        "orientation": {"w": 0.0, "x": 0.0, "y": 0.0, "z": 0.0}
    });
    cues[2]["kind"].as_object_mut().unwrap().remove("geometry");
    let loaded = load_show(&doc.to_string()).unwrap();
    let value = |field| warning(2, IssueKind::InvalidValue { field });
    assert_eq!(
        loaded.warnings,
        vec![
            value("geometry.opacity"),
            value("geometry.translation.x"),
            value("geometry.rotation"),
            value("geometry.orientation")
        ]
    );
    let geometry = |n| match loaded.workspace.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Fade { ref geometry, .. } => **geometry,
        ref other => panic!("{other:?}"),
    };
    let g = geometry(2);
    assert!(g.fade_opacity && !g.fade_scale);
    assert_eq!(
        (g.opacity, g.translation.x, g.rotation, g.scale),
        (1.0, -MAX_TRANSLATION, MAX_ROTATION, Pair { x: 1.0, y: 1.0 })
    );
    assert_eq!(geometry(3), FadeGeometry::default());
}

/// A show file's Fade path (#870): more than 1000 points are cut, a merge past 100 % and a
/// value past the path's limit are put in range, each with a warning; a Fade without `path`
/// loads with an empty one, off; an axis the format does not know refuses the file.
#[test]
fn a_fade_cues_path_out_of_range_loads_repaired_with_a_warning_each() {
    let mut ws = workspace(vec![cue(1, video()), cue(2, fade(1)), cue(3, fade(1))]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let cues = &mut doc["workspace"]["cue_lists"][0]["cues"];
    let mut points: Vec<serde_json::Value> = (0..=MAX_PATH_POINTS)
        .map(|i| serde_json::json!({"x": i, "y": 0}))
        .collect();
    points[0] = serde_json::json!({"x": 1e9, "y": 0});
    cues[1]["kind"]["path"] = serde_json::json!({"on": true, "points": points, "merge": 2.0});
    cues[2]["kind"].as_object_mut().unwrap().remove("path");
    let loaded = load_show(&doc.to_string()).unwrap();
    let value = |field| warning(2, IssueKind::InvalidValue { field });
    assert_eq!(
        loaded.warnings,
        vec![value("path.points"), value("path.merge")]
    );
    let path = |n| match loaded.workspace.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Fade { ref path, .. } => (**path).clone(),
        ref other => panic!("{other:?}"),
    };
    let p = path(2);
    assert_eq!(p.points.len(), MAX_PATH_POINTS);
    assert_eq!((p.points[0].x, p.merge), (MAX_PATH_VALUE, 1.0));
    assert_eq!(path(3), FadePath::default());
    let mut doc2 = doc.clone();
    doc2["workspace"]["cue_lists"][0]["cues"][2]["kind"]["path"] =
        serde_json::json!({"x": "opacity"});
    assert!(load_show(&doc2.to_string()).is_err());
}

#[test]
fn invalid_times_are_clamped() {
    let mut memo = cue(1, CueKind::Memo);
    memo.pre_wait = -1.0;
    memo.post_wait = f64::NAN;
    let mut ws = workspace(vec![
        memo,
        cue(
            2,
            group(vec![cue(
                3,
                CueKind::Wait {
                    duration: f64::INFINITY,
                },
            )]),
        ),
        cue(
            4,
            CueKind::Load {
                target: Some(cue_id(1)),
                // Negative is valid (before the target's end); more than a day back is not.
                load_to_time: -MAX_TIME - 1.0,
            },
        ),
        cue(5, CueKind::Wait { duration: -2.0 }),
    ]);
    let time = |field| IssueKind::InvalidTime { field };
    assert_eq!(
        repair(&mut ws),
        vec![
            warning(1, time("pre_wait")),
            warning(1, time("post_wait")),
            warning(3, time("duration")),
            warning(4, time("load_to_time")),
            warning(5, time("duration")),
        ]
    );
    let memo = ws.find_cue(cue_id(1)).unwrap();
    assert_eq!((memo.pre_wait, memo.post_wait), (0.0, 0.0));
    // Too long is clamped to the 24 h maximum, not zeroed.
    assert_eq!(
        ws.find_cue(cue_id(3)).unwrap().kind,
        CueKind::Wait { duration: MAX_TIME }
    );
    assert_eq!(
        ws.find_cue(cue_id(4)).unwrap().kind,
        CueKind::Load {
            target: Some(cue_id(1)),
            load_to_time: -MAX_TIME
        }
    );
}

#[test]
fn a_negative_load_time_within_a_day_loads_without_warning() {
    let load = |time| {
        cue(
            2,
            CueKind::Load {
                target: Some(cue_id(1)),
                load_to_time: time,
            },
        )
    };
    for time in [-0.5, -MAX_TIME] {
        let mut ws = workspace(vec![cue(1, CueKind::Memo), load(time)]);
        assert_eq!(repair(&mut ws), vec![], "{time}");
    }
}

#[test]
fn times_above_24_hours_are_clamped() {
    let mut memo = cue(1, CueKind::Memo);
    memo.pre_wait = 1e300;
    let mut ws = workspace(vec![memo, cue(2, CueKind::Wait { duration: MAX_TIME })]);
    assert_eq!(
        repair(&mut ws),
        vec![warning(1, IssueKind::InvalidTime { field: "pre_wait" })]
    );
    assert_eq!(ws.find_cue(cue_id(1)).unwrap().pre_wait, MAX_TIME);
}

/// One UDP port cannot take both OSC and plain text: a file whose plain-text port is its OSC port
/// gets the default plain-text port back, or the one after it when the OSC port is the default.
#[test]
fn a_plain_text_port_on_the_osc_port_is_repaired_with_a_warning() {
    for (osc, repaired) in [(53100, 53535), (53535, 53536)] {
        let mut ws = workspace(vec![]);
        ws.settings.osc_port = osc;
        ws.settings.osc_text_port = osc;
        assert_eq!(
            repair(&mut ws),
            vec![issue(
                Severity::Warning,
                None,
                IssueKind::InvalidValue {
                    field: "settings.osc_text_port"
                }
            )]
        );
        assert_eq!(
            (ws.settings.osc_port, ws.settings.osc_text_port),
            (osc, repaired)
        );
    }
}

/// A hand-edited file with a bad custom OSC address loads with a warning and without that
/// address; a repeat keeps the first action's, and a dictionary address is dropped too.
#[test]
fn bad_custom_osc_addresses_are_dropped_with_a_warning() {
    let mut ws = workspace(vec![]);
    let c = &mut ws.settings.osc_controls;
    c.go = Some("/my/go".into());
    c.panic_all = Some("no slash".into());
    c.pause_all = Some("/my/go".into());
    c.resume_all = Some("/go".into());
    c.reset_all = Some("/ok".into());
    c.audition_go = Some("/save".into());
    c.audition_preview = Some("/delete/5".into());
    let issues = repair(&mut ws);
    let dropped = |action, address: &str, reason| {
        let kind = IssueKind::OscControlDropped {
            action,
            address: address.into(),
            reason,
        };
        issue(Severity::Warning, None, kind)
    };
    assert_eq!(
        issues,
        vec![
            dropped(
                OscControlAction::AuditionGo,
                "/save",
                OscAddressProblem::Dictionary
            ),
            dropped(
                OscControlAction::AuditionPreview,
                "/delete/5",
                OscAddressProblem::Dictionary
            ),
            dropped(
                OscControlAction::PanicAll,
                "no slash",
                OscAddressProblem::NoLeadingSlash
            ),
            dropped(
                OscControlAction::PauseAll,
                "/my/go",
                OscAddressProblem::TakenBy(OscControlAction::Go)
            ),
            dropped(
                OscControlAction::ResumeAll,
                "/go",
                OscAddressProblem::Dictionary
            ),
        ]
    );
    let c = &ws.settings.osc_controls;
    assert_eq!(
        (c.go.as_deref(), c.reset_all.as_deref()),
        (Some("/my/go"), Some("/ok"))
    );
    assert_eq!(
        (&c.panic_all, &c.pause_all, &c.resume_all),
        (&None, &None, &None)
    );
    assert_eq!(
        issues[2].to_string(),
        "the custom OSC address \"no slash\" of Panic All was removed: an OSC address starts with a slash (/)"
    );
}

#[test]
fn settings_are_clamped_to_their_ranges() {
    let mut ws = workspace(vec![]);
    let s = &mut ws.settings;
    s.min_go_interval = 1e6;
    s.panic_duration = f64::NEG_INFINITY;
    s.osc_port = 0;
    s.osc_text_port = 0;
    s.output_max_db = 40.0;
    s.auto_number_increment = 0.0;
    let setting = |field| issue(Severity::Warning, None, IssueKind::InvalidTime { field });
    let value = |field| issue(Severity::Warning, None, IssueKind::InvalidValue { field });
    assert_eq!(
        repair(&mut ws),
        vec![
            setting("settings.min_go_interval"),
            setting("settings.panic_duration"),
            value("settings.osc_port"),
            value("settings.osc_text_port"),
            value("settings.output_max_db"),
            value("settings.auto_number_increment"),
        ]
    );
    let s = &ws.settings;
    assert_eq!(
        (
            s.min_go_interval,
            s.panic_duration,
            s.osc_port,
            s.osc_text_port
        ),
        (10.0, 0.0, 53000, 53535)
    );
    assert_eq!((s.output_max_db, s.auto_number_increment), (MAX_DB, 1.0));

    ws.settings.panic_duration = 61.0;
    ws.settings.auto_number_increment = f64::INFINITY;
    repair(&mut ws);
    let s = &ws.settings;
    assert_eq!(s.panic_duration, 60.0);
    assert_eq!(s.auto_number_increment, MAX_AUTO_NUMBER);
}

#[test]
fn transport_hotkeys_have_defaults() {
    let keys = TransportHotkeys::default();
    let key = |k: &Option<Hotkey>| k.as_ref().unwrap().key.clone();
    assert_eq!(key(&keys.go), "space");
    assert_eq!(
        (key(&keys.pause_all), key(&keys.resume_all)),
        ("[".into(), "]".into())
    );
    // L and P are QLab's selected-cue keys.
    assert_eq!(
        (key(&keys.load_selected), key(&keys.pause_resume_selected)),
        ("l".into(), "p".into())
    );
    // No default breaks the edit rules, and none repeats another.
    let set: Vec<&Hotkey> = keys
        .slots()
        .into_iter()
        .filter_map(|(_, k)| k.as_ref())
        .collect();
    assert!(set.iter().all(|k| !is_reserved_key(k)));
    for (i, a) in set.iter().enumerate() {
        assert!(set[i + 1..].iter().all(|b| a != b));
    }
}

/// Load: a patch has 1 to 128 outputs (QLab 5, manual p. 189); 128 loads as it is, 129 is cut
/// to 128 with a warning.
#[test]
fn patch_channel_count_must_be_1_to_128() {
    let mut ws = workspace(vec![]);
    ws.patches = vec![patch(1, 0), patch(2, 129), patch(3, 128)];
    assert_eq!(
        repair(&mut ws),
        vec![
            issue(
                Severity::Warning,
                None,
                IssueKind::PatchChannelCount { patch: patch_id(1) }
            ),
            issue(
                Severity::Warning,
                None,
                IssueKind::PatchChannelCount { patch: patch_id(2) }
            ),
        ]
    );
    let counts: Vec<usize> = ws.patches.iter().map(|p| p.outputs.len()).collect();
    assert_eq!(counts, vec![1, 128, 128]);
}

#[test]
fn patch_levels_are_clamped() {
    let mut ws = workspace(vec![]);
    let p = &mut ws.patches[0];
    p.master_db = f64::NAN;
    p.outputs[0].level_db = 50.0;
    p.outputs[1].level_db = -500.0;
    let bad = |field| {
        issue(
            Severity::Warning,
            None,
            IssueKind::InvalidPatchValue {
                patch: patch_id(1),
                field,
            },
        )
    };
    assert_eq!(
        repair(&mut ws),
        vec![bad("master_db"), bad("outputs.level_db")]
    );
    let p = &ws.patches[0];
    assert_eq!(
        (p.master_db, p.outputs[0].level_db, p.outputs[1].level_db),
        (SILENCE_DB, MAX_DB, SILENCE_DB)
    );
}

/// AUD-07: a loaded patch's crosspoints and device outputs are sorted (no warning: same
/// meaning); entries naming a cue output past 128 or a device output past 64, and repeated
/// pairs, are removed with a warning naming the patch; levels are clamped as other patch
/// levels are. A device output past this machine's device but within 64 is kept.
#[test]
fn patch_crosspoints_and_device_outputs_are_repaired_on_load() {
    let mut ws = workspace(vec![]);
    let xp = |output, device_output, db| PatchCrosspoint {
        output,
        device_output,
        db,
    };
    let dev = |device_output, level_db| DeviceOutputLevel {
        device_output,
        level_db,
        mute: false,
        solo: false,
        chain: Default::default(),
    };
    let p = &mut ws.patches[0];
    p.crosspoints = vec![
        xp(1, 63, -6.0),
        xp(0, 1, 50.0),
        xp(128, 0, 0.0),
        xp(0, 64, 0.0),
        xp(1, 63, -12.0),
        xp(0, 0, -70.0),
    ];
    p.device_outputs = vec![dev(9, -3.0), dev(64, 0.0), dev(2, f64::NAN), dev(9, 0.0)];
    let bad = |field| {
        issue(
            Severity::Warning,
            None,
            IssueKind::InvalidPatchValue {
                patch: patch_id(1),
                field,
            },
        )
    };
    let mut issues = repair(&mut ws);
    issues.retain(|i| !matches!(i.kind, IssueKind::LevelsBelowMinimum));
    assert_eq!(
        issues,
        vec![
            bad("crosspoints"),
            bad("crosspoints.db"),
            bad("device_outputs"),
            bad("device_outputs.level_db"),
        ]
    );
    let p = &ws.patches[0];
    assert_eq!(
        p.crosspoints,
        vec![xp(0, 0, SILENCE_DB), xp(0, 1, MAX_DB), xp(1, 63, -6.0)]
    );
    assert_eq!(p.device_outputs, vec![dev(2, SILENCE_DB), dev(9, -3.0)]);
    // Repaired once, it stays: nothing more to say.
    assert!(repair(&mut ws).is_empty());
}

fn audio_with(
    edit: impl FnOnce(&mut CueLevels, &mut Vec<SliceMarker>, &mut f64, &mut Option<f64>),
) -> CueKind {
    let mut a = audio();
    if let CueKind::Audio {
        levels,
        slices,
        start_time,
        end_time,
        ..
    } = &mut a
    {
        edit(levels, slices, start_time, end_time);
    }
    a
}

fn audio_parts(ws: &Workspace, n: u128) -> (CueLevels, Vec<SliceMarker>) {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Audio { levels, slices, .. } => ((**levels).clone(), slices.clone()),
        _ => panic!("not audio"),
    }
}

fn slice(time: f64, play_count: u32) -> SliceMarker {
    SliceMarker {
        time,
        play_count: play_count.into(),
    }
}

#[test]
fn slices_are_sorted_deduplicated_and_kept_inside_the_trim() {
    let a = audio_with(|_, slices, start, end| {
        *start = 1.0;
        *end = Some(10.0);
        *slices = vec![
            slice(5.0, 2),
            slice(0.5, 1),
            slice(3.0, 1),
            slice(5.0, 7),
            slice(1.0, 1),
            slice(10.0, 1),
        ];
    });
    let mut ws = workspace(vec![cue(1, a)]);
    assert_eq!(
        repair(&mut ws),
        vec![
            warning(1, IssueKind::SliceOutsideTrim { time: 0.5 }),
            warning(1, IssueKind::SliceOutsideTrim { time: 1.0 }),
            warning(1, IssueKind::SliceOutsideTrim { time: 10.0 }),
            warning(1, IssueKind::SlicesUnsorted),
            warning(1, IssueKind::DuplicateSlice { time: 5.0 }),
        ]
    );
    // The first of two equal markers keeps its play count.
    assert_eq!(audio_parts(&ws, 1).1, vec![slice(3.0, 1), slice(5.0, 2)]);
}

#[test]
fn slice_markers_beyond_the_audio_engine_limit_are_removed_with_a_warning() {
    let a = audio_with(|_, slices, _, _| {
        *slices = (1..=MAX_SLICE_MARKERS + 3)
            .map(|i| slice(i as f64, 1))
            .collect();
    });
    let mut ws = workspace(vec![cue(1, a)]);
    assert_eq!(
        repair(&mut ws),
        vec![warning(1, IssueKind::TooManySlices { count: 3 })]
    );
    let kept = audio_parts(&ws, 1).1;
    assert_eq!(kept.len(), MAX_SLICE_MARKERS);
    assert_eq!(
        kept.last().copied(),
        Some(slice(MAX_SLICE_MARKERS as f64, 1))
    );
    // A show at the limit loads without a warning.
    assert!(repair(&mut ws).is_empty());
}

#[test]
fn slices_without_end_time_only_need_to_be_after_start() {
    let a = audio_with(|_, slices, _, _| *slices = vec![slice(0.0, 1), slice(8e4, 1)]);
    let mut ws = workspace(vec![cue(1, a)]);
    assert_eq!(
        repair(&mut ws),
        vec![warning(1, IssueKind::SliceOutsideTrim { time: 0.0 })]
    );
    assert_eq!(audio_parts(&ws, 1).1, vec![slice(8e4, 1)]);
}

fn xp(input: u32, output: u32, db: f64) -> Crosspoint {
    Crosspoint {
        input,
        output,
        db,
        mute: false,
    }
}

/// Cue outputs (levels, crosspoint outputs, gangs, Fade output levels) go to 128, file channels
/// (crosspoint inputs) to 64: what names one beyond is dropped with a warning.
#[test]
fn routing_beyond_128_outputs_or_64_channels_is_dropped() {
    let a = audio_with(|levels, _, _, _| {
        levels.outputs = vec![out(0.0); 130];
        levels.crosspoints = vec![
            xp(0, 0, 0.0),
            xp(64, 0, 0.0),
            xp(0, 128, 0.0),
            xp(63, 127, 0.0),
        ];
        levels.gangs = vec![vec![0, 127], vec![130, 128]];
    });
    let f = CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(cue_id(1)),
        duration: 1.0,
        curve: Default::default(),
        levels: FadeLevels {
            gangs: Box::new(vec![vec![1, 127], vec![128]]),
            input_db: Box::new(vec![Some(0.0); 66]),
            master_db: None,
            output_db: vec![Some(0.0); 130],
            crosspoints: vec![
                FadeCrosspoint {
                    input: 0,
                    output: 128,
                    db: 0.0,
                },
                FadeCrosspoint {
                    input: 63,
                    output: 127,
                    db: 0.0,
                },
            ],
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
    };
    let mut ws = workspace(vec![cue(1, a), cue(2, f)]);
    ws.patches = vec![patch(1, 128)];
    let dropped = |n, field, count| warning(n, IssueKind::IndexOutOfRange { field, count });
    assert_eq!(
        repair(&mut ws),
        vec![
            dropped(1, "levels.outputs", 2),
            dropped(1, "levels.crosspoints", 2),
            dropped(1, "levels.gangs", 2),
            dropped(2, "levels.output_db", 2),
            dropped(2, "levels.crosspoints", 1),
            dropped(2, "levels.gangs", 1),
            dropped(2, "levels.input_db", 2),
        ]
    );
    let levels = audio_parts(&ws, 1).0;
    assert_eq!(levels.outputs.len(), 128);
    assert_eq!(levels.crosspoints, vec![xp(0, 0, 0.0), xp(63, 127, 0.0)]);
    assert_eq!(levels.gangs, vec![vec![0, 127]]);
    // A Fade's gangs as an Audio cue's: the emptied gang goes too.
    assert_eq!(*fade_levels(&ws, 2).gangs, vec![vec![1, 127]]);
    assert_eq!(fade_levels(&ws, 2).input_db.len(), 64);
}

/// A Fade's input level is never above 0 dB: a file's higher one loads at 0 dB with a warning,
/// below the workspace minimum it is silent, and one above a lowered maximum is held at it.
#[test]
fn a_fades_input_levels_load_at_most_0_db_and_within_the_limits() {
    let fade = |input_db: Vec<Option<f64>>| {
        let mut kind = fade(1);
        if let CueKind::Fade { levels, .. } = &mut kind {
            levels.master_db = None;
            *levels.input_db = input_db;
        }
        kind
    };
    let mut ws = workspace(vec![
        cue(1, audio()),
        cue(2, fade(vec![Some(6.0), None, Some(-200.0), Some(f64::NAN)])),
    ]);
    let issues = repair(&mut ws);
    assert!(
        issues.contains(&warning(
            2,
            IssueKind::InvalidLevel {
                field: "levels.input_db.db"
            }
        )),
        "{issues:?}"
    );
    let got = fade_levels(&ws, 2).input_db;
    assert_eq!(got[..3], [Some(0.0), None, Some(SILENCE_DB)]);
    assert!(got[3].is_some_and(|db| db <= 0.0), "{got:?}");

    let mut ws = workspace(vec![cue(1, audio()), cue(2, fade(vec![Some(-3.0)]))]);
    ws.settings.output_max_db = -6.0;
    repair(&mut ws);
    assert_eq!(*fade_levels(&ws, 2).input_db, vec![Some(-6.0)]);
}

fn fade_levels(ws: &Workspace, n: u128) -> FadeLevels {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Fade { levels, .. } => levels.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn routing_survives_a_patch_shrunk_and_restored() {
    // Regression (review 2): shrinking a patch used to delete the routing of its cues.
    let routed = audio_with(|levels, _, _, _| {
        levels.outputs = vec![out(0.0), out(-1.0), out(-2.0), out(-3.0)];
        levels.crosspoints = vec![xp(0, 0, 0.0), xp(1, 3, -6.0)];
        levels.gangs = vec![vec![2, 3]];
    });
    let original = audio_parts(&workspace(vec![cue(1, routed.clone())]), 1).0;
    let mut ws = workspace(vec![cue(1, routed)]);
    ws.patches = vec![patch(1, 1)];
    let shrunk = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(
        shrunk.warnings,
        vec![warning(1, IssueKind::UnpatchedOutputs { count: 3 })]
    );
    let mut ws = shrunk.workspace;
    ws.patches = vec![patch(1, 4)];
    let restored = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(restored.warnings, vec![]);
    assert_eq!(audio_parts(&restored.workspace, 1).0, original);
}

#[test]
fn repeated_crosspoints_and_gang_members_are_removed() {
    let a = audio_with(|levels, _, _, _| {
        levels.crosspoints = vec![xp(0, 0, 0.0), xp(0, 0, -6.0), xp(1, 1, 0.0)];
        levels.gangs = vec![vec![0, 1, 0], vec![1]];
    });
    let f = CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(cue_id(1)),
        duration: 1.0,
        curve: Default::default(),
        levels: FadeLevels {
            gangs: Box::new(vec![vec![2, 3, 2], vec![3], vec![]]),
            input_db: Box::default(),
            master_db: None,
            output_db: vec![],
            crosspoints: vec![
                FadeCrosspoint {
                    input: 0,
                    output: 1,
                    db: -3.0,
                },
                FadeCrosspoint {
                    input: 0,
                    output: 1,
                    db: -9.0,
                },
            ],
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
    };
    let mut ws = workspace(vec![cue(1, a), cue(2, f)]);
    let repeated = |n, field, count| warning(n, IssueKind::DuplicateEntries { field, count });
    assert_eq!(
        repair(&mut ws),
        vec![
            repeated(1, "levels.crosspoints", 1),
            repeated(1, "levels.gangs", 2),
            repeated(2, "levels.crosspoints", 1),
            repeated(2, "levels.gangs", 2),
        ]
    );
    let levels = audio_parts(&ws, 1).0;
    // The first entry wins.
    assert_eq!(levels.crosspoints, vec![xp(0, 0, 0.0), xp(1, 1, 0.0)]);
    assert_eq!(levels.gangs, vec![vec![0, 1]]);
    assert_eq!(*fade_levels(&ws, 2).gangs, vec![vec![2, 3]]);
    assert_eq!(repair(&mut ws), vec![], "repair is idempotent");
}

#[test]
fn invalid_hotkey_names_warn() {
    let key = |k: &str| {
        Some(Hotkey {
            key: k.into(),
            modifiers: Modifiers::default(),
        })
    };
    let mut memo = cue(1, CueKind::Memo);
    memo.triggers.hotkey = key("Space");
    let mut ok = cue(2, CueKind::Memo);
    ok.triggers.hotkey = key("f5");
    let mut ws = workspace(vec![memo, ok]);
    ws.settings.hotkeys.go = key("");
    ws.settings.hotkeys.pause_all = key("page down");
    let bad = |cue: Option<u128>, field| {
        issue(Severity::Warning, cue, IssueKind::InvalidHotkey { field })
    };
    assert_eq!(
        validate(&ws),
        vec![
            bad(None, "settings.hotkeys.go"),
            bad(None, "settings.hotkeys.pause_all"),
            bad(Some(1), "triggers.hotkey"),
        ]
    );
}

/// A wall-clock trigger with a time past 23:59:59 or no day to fire on is switched off with a
/// warning, its time put in range and its days set to every day: it never fires on a time the
/// file did not mean.
#[test]
fn a_wall_clock_time_out_of_range_or_with_no_day_warns_and_is_switched_off() {
    let clocked = |n: u128, h: u8, m: u8, s: u8, days: Weekdays| {
        let mut c = cue(n, CueKind::Memo);
        c.triggers.wall_clock = WallClockTrigger {
            enabled: true,
            hours: h,
            minutes: m,
            seconds: s,
            days,
            twelve_hour: false,
        };
        c
    };
    let ws = workspace(vec![
        clocked(1, 24, 0, 0, Weekdays::EVERY_DAY),
        clocked(2, 23, 60, 0, Weekdays::EVERY_DAY),
        clocked(3, 23, 59, 255, Weekdays::EVERY_DAY),
        clocked(4, 10, 0, 0, Weekdays::NONE),
        clocked(5, 23, 59, 59, Weekdays::NONE.with(Weekday::Sunday, true)),
    ]);
    let bad = |cue: u128| {
        issue(
            Severity::Warning,
            Some(cue),
            IssueKind::InvalidValue {
                field: "triggers.wall_clock",
            },
        )
    };
    assert_eq!(validate(&ws), vec![bad(1), bad(2), bad(3), bad(4)]);
    let loaded = load_show(&show_text(&ws)).unwrap();
    let cues = &loaded.workspace.cue_lists[0].cues;
    let t = |i: usize| &cues[i].triggers.wall_clock;
    assert!((0..4).all(|i| !t(i).enabled));
    assert_eq!((t(0).hours, t(1).minutes, t(2).seconds), (23, 59, 59));
    assert_eq!(t(3).days, Weekdays::EVERY_DAY);
    assert!(t(4).enabled);
}

#[test]
fn non_finite_osc_float_is_reset_so_the_show_still_saves() {
    // Regression: 1e39 does not fit an f32 and became +inf, which loaded cleanly but
    // made every save fail. `null` is how such a number is written.
    let net = CueKind::Network {
        destination: net_id(1),
        address: "/go".into(),
        args: vec![OscArg::Float { value: 1.0 }],
        send: Default::default(),
    };
    let whole = show_text(&workspace(vec![cue(1, net)]));
    for number in ["1e39", "-1e39", "null"] {
        let text = whole.replace("\"value\":1.0}", &format!("\"value\":{number}}}"));
        assert_ne!(text, whole);
        let loaded = load_show(&text).unwrap();
        assert_eq!(
            loaded.warnings,
            vec![warning(
                1,
                IssueKind::InvalidValue {
                    field: "args.value"
                }
            )]
        );
        let CueKind::Network { args, .. } = &loaded.workspace.cue_lists[0].cues[0].kind else {
            panic!("a Network cue");
        };
        assert_eq!(args, &[OscArg::Float { value: 0.0 }]);
        let saved = save_show(&loaded.workspace).unwrap();
        assert_eq!(load_show(&saved).unwrap().workspace, loaded.workspace);
    }
}

#[test]
fn start_cycles_of_any_length_warn() {
    let start = |target| CueKind::Start {
        target: Some(cue_id(target)),
    };
    let go_to = |target| CueKind::GoTo {
        target: Some(cue_id(target)),
    };
    let ws = workspace(vec![
        cue(1, start(2)),
        cue(2, start(1)),
        cue(3, start(4)),
        cue(4, start(5)),
        cue(5, group(vec![cue(6, start(3))])),
        // Not cycles: a GoTo without GO, and a chain that ends.
        cue(7, go_to(8)),
        cue(8, start(7)),
        cue(9, start(10)),
        cue(10, CueKind::Memo),
    ]);
    let cycle = |n| warning(n, IssueKind::TriggerCycle);
    assert_eq!(
        validate(&ws),
        vec![cycle(1), cycle(2), cycle(3), cycle(4), cycle(6)]
    );
}

#[test]
fn start_cycle_check_handles_shared_nodes_and_tails() {
    let start = |target| CueKind::Start {
        target: Some(cue_id(target)),
    };
    let ws = workspace(vec![
        // A tail into a cycle (1 → 2 → 3 → 2): only the cycle warns.
        cue(1, start(2)),
        cue(2, start(3)),
        cue(3, start(2)),
        // Two cycles sharing cue 5 (a figure eight: 4 ↔ 5 ↔ 6), with a tail out of it to 8.
        cue(4, start(5)),
        cue(5, start(6)),
        cue(
            6,
            CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Timeline,
                children: vec![cue(7, start(4)), cue(70, start(5)), cue(71, start(8))],
            },
        ),
        cue(8, start(9)),
        cue(9, CueKind::Memo),
        // Two separate two-cycles next to each other.
        cue(10, start(11)),
        cue(11, start(10)),
        cue(12, start(13)),
        cue(13, start(12)),
    ]);
    let cycle = |n| warning(n, IssueKind::TriggerCycle);
    assert_eq!(
        validate(&ws),
        vec![
            cycle(2),
            cycle(3),
            cycle(4),
            cycle(5),
            cycle(7),
            cycle(70),
            cycle(10),
            cycle(11),
            cycle(12),
            cycle(13),
        ]
    );
}

#[test]
fn devamp_may_target_a_playlist_group() {
    let ws = workspace(vec![
        cue(
            1,
            CueKind::Group {
                crossfade: Default::default(),
                mode: GroupMode::Playlist {
                    loop_: true,
                    shuffle: false,
                },
                children: vec![cue(2, audio())],
            },
        ),
        cue(
            3,
            CueKind::Devamp {
                target: Some(cue_id(1)),
                start_next_cue: true,
                stop_target_when_slice_ends: false,
                devamp_mode: DevampMode::CurrentSlice,
            },
        ),
    ]);
    assert_eq!(validate(&ws), vec![]);
}

#[test]
fn long_start_chains_validate_in_linear_time() {
    // Regression: one search per cue made a 40k-cue chain take a minute.
    // 200k cues is about the most a 64 MiB file can hold.
    const N: u128 = 200_000;
    let start = |target| CueKind::Start {
        target: Some(cue_id(target)),
    };
    let mut cues: Vec<Cue> = (1..N).map(|n| cue(n, start(n + 1))).collect();
    cues.push(cue(N, start(1))); // close the loop: every cue is in one cycle
    let ws = workspace(cues);
    // No time bound: a wall-clock assert is flaky on a loaded or sanitised runner. The quadratic version
    // never finished on this input, so a regression hangs the test and the CI job times out. Only
    // that job timeout guards the bound: a 10x slowdown still passes (the work-count test #414 asked
    // for was dropped: the counter only covered the component search, not the real regression site).
    let issues = validate(&ws);
    assert_eq!(issues.len(), N as usize);
    assert!(issues.iter().all(|i| i.kind == IssueKind::TriggerCycle));
}

#[test]
fn starting_an_ancestor_group_warns() {
    let ws = workspace(vec![cue(
        1,
        group(vec![cue(
            2,
            group(vec![
                cue(
                    3,
                    CueKind::Start {
                        target: Some(cue_id(1)),
                    },
                ),
                cue(
                    4,
                    CueKind::Start {
                        target: Some(cue_id(2)),
                    },
                ),
                cue(
                    5,
                    CueKind::Stop {
                        target: Some(cue_id(1)),
                    },
                ),
            ]),
        )]),
    )]);
    assert_eq!(
        validate(&ws),
        vec![
            warning(3, IssueKind::TriggerCycle),
            warning(4, IssueKind::TriggerCycle)
        ]
    );
}

#[test]
fn invalid_audio_times_and_levels_are_clamped() {
    let mut a = audio();
    if let CueKind::Audio {
        start_time,
        fade_in,
        slices,
        levels,
        ..
    } = &mut a
    {
        *start_time = -1.0;
        fade_in.duration = f64::NAN;
        slices.push(SliceMarker {
            time: -3.0,
            play_count: 2.into(),
        });
        levels.master_db = f64::NAN;
        levels.outputs = [f64::INFINITY, 20.0, -200.0, f64::NEG_INFINITY, -6.0]
            .map(out)
            .to_vec();
        levels.crosspoints.push(Crosspoint {
            input: 0,
            output: 0,
            db: 13.0,
            mute: true,
        });
    }
    let mut ws = workspace(vec![cue(1, group(vec![cue(2, a)]))]);
    ws.patches = vec![patch(1, 8)];
    let time = |field| warning(2, IssueKind::InvalidTime { field });
    let level = |field| warning(2, IssueKind::InvalidLevel { field });
    assert_eq!(
        repair(&mut ws),
        vec![
            time("start_time"),
            time("fade_in.duration"),
            time("slices.time"),
            // Clamped to 0, which is not after the start time.
            warning(2, IssueKind::SliceOutsideTrim { time: 0.0 }),
            level("levels.master_db"),
            level("levels.outputs.db"),
            level("levels.outputs.db"),
            level("levels.crosspoints.db"),
        ]
    );
    let CueKind::Audio {
        start_time,
        fade_in,
        slices,
        levels,
        ..
    } = &ws.find_cue(cue_id(2)).unwrap().kind
    else {
        panic!("not audio");
    };
    assert_eq!((*start_time, fade_in.duration), (0.0, 0.0));
    assert!(slices.is_empty());
    assert_eq!(levels.master_db, SILENCE_DB);
    let dbs: Vec<f64> = levels.outputs.iter().map(|o| o.db).collect();
    assert_eq!(dbs, vec![MAX_DB, MAX_DB, SILENCE_DB, SILENCE_DB, -6.0]);
    // Muting keeps the level.
    assert_eq!(
        (levels.crosspoints[0].db, levels.crosspoints[0].mute),
        (MAX_DB, true)
    );
}

#[test]
fn invalid_fade_cue_values_are_clamped() {
    let mut f = fade(2);
    if let CueKind::Fade {
        duration, levels, ..
    } = &mut f
    {
        *duration = -5.0;
        levels.master_db = Some(f64::NAN);
        levels.output_db = vec![None, Some(99.0)];
    }
    let mut ws = workspace(vec![cue(1, f), cue(2, audio())]);
    assert_eq!(
        repair(&mut ws),
        vec![
            warning(1, IssueKind::InvalidTime { field: "duration" }),
            warning(
                1,
                IssueKind::InvalidLevel {
                    field: "levels.master_db"
                }
            ),
            warning(
                1,
                IssueKind::InvalidLevel {
                    field: "levels.output_db"
                }
            ),
        ]
    );
    let CueKind::Fade { levels, .. } = &ws.find_cue(cue_id(1)).unwrap().kind else {
        panic!("not fade");
    };
    assert_eq!(levels.master_db, Some(SILENCE_DB));
    assert_eq!(levels.output_db, vec![None, Some(MAX_DB)]);
}

#[test]
fn end_time_not_after_start_is_cleared() {
    let with_trim = |n, start: f64, end: f64| {
        let mut a = audio();
        if let CueKind::Audio {
            start_time,
            end_time,
            ..
        } = &mut a
        {
            *start_time = start;
            *end_time = Some(end);
        }
        cue(n, a)
    };
    let mut ws = workspace(vec![
        with_trim(1, 5.0, 5.0),
        with_trim(2, 1.0, f64::NAN),
        with_trim(3, 1.0, 2.0),
    ]);
    assert_eq!(
        repair(&mut ws),
        vec![
            warning(1, IssueKind::InvalidEndTime),
            warning(2, IssueKind::InvalidEndTime)
        ]
    );
    let end = |n| match ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Audio { end_time, .. } => end_time,
        _ => panic!("not audio"),
    };
    assert_eq!((end(1), end(2), end(3)), (None, None, Some(2.0)));
}

fn nested(depth: usize) -> Cue {
    let mut c = cue(depth as u128, CueKind::Memo);
    for n in (1..depth).rev() {
        c = cue(n as u128, group(vec![c]));
    }
    c
}

#[test]
fn nesting_beyond_the_limit_is_refused() {
    let ws = workspace(vec![nested(MAX_GROUP_DEPTH + 2)]);
    assert_eq!(
        refused(&ws),
        vec![issue(
            Severity::Error,
            Some(MAX_GROUP_DEPTH as u128 + 1),
            IssueKind::NestingTooDeep
        )]
    );
}

#[test]
fn nesting_at_the_limit_saves_and_loads() {
    let ws = workspace(vec![nested(MAX_GROUP_DEPTH)]);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(loaded.workspace, ws);
}

#[test]
fn validate_leaves_the_workspace_unchanged() {
    let mut memo = numbered(2, "1", CueKind::Memo);
    memo.pre_wait = -1.0;
    let ws = workspace(vec![numbered(1, "1", CueKind::Memo), memo]);
    let before = ws.clone();
    assert_eq!(validate(&ws).len(), 2);
    assert_eq!(ws, before);
}

#[test]
fn find_cue_searches_every_list_and_depth() {
    let mut ws = workspace(vec![cue(
        1,
        group(vec![cue(2, group(vec![cue(3, CueKind::Memo)]))]),
    )]);
    ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "B".into(),
        cues: vec![cue(4, CueKind::Memo)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    for n in 1..=4 {
        assert_eq!(ws.find_cue(cue_id(n)).unwrap().id, cue_id(n));
    }
    assert!(ws.find_cue(cue_id(5)).is_none());
}

#[test]
fn issues_render_as_readable_text() {
    let text = warning(
        3,
        IssueKind::DuplicateCueNumber {
            number: "1".into(),
            first: cue_id(1),
        },
    )
    .to_string();
    assert!(
        text.contains("“1”") && text.contains(&cue_id(3).0.to_string()),
        "{text}"
    );
}

/// A repair says what was wrong and what was done in words an operator uses: verbs agree with
/// plural fields, no field path shows, and a part of the workspace is not called "its".
#[test]
fn load_repairs_read_as_plain_sentences() {
    let cases = [
        (
            warning(3, IssueKind::InvalidLevel { field: "levels" }),
            "its levels were not valid, so they were set to the nearest allowed levels",
        ),
        (
            warning(
                3,
                IssueKind::InvalidValue {
                    field: "triggers.wall_clock",
                },
            ),
            "its time-of-day trigger was not valid, so it was corrected",
        ),
        (
            no_cue(IssueKind::InvalidValue {
                field: "settings.auto_number_increment",
            }),
            "the workspace's step for numbering new cues was not valid, so it was corrected",
        ),
        (
            no_cue(IssueKind::InvalidName {
                field: "network_patches.host",
            }),
            "a network destination's address is too long or has a control character other than \
             a new line; it was kept, so retype it when you next edit it",
        ),
        (
            warning(
                3,
                IssueKind::IndexOutOfRange {
                    field: "levels.crosspoints",
                    count: 2,
                },
            ),
            "2 crosspoint levels pointed to outputs or channels that do not exist, so they were \
             removed",
        ),
        (
            warning(
                3,
                IssueKind::DuplicateEntries {
                    field: "levels.gangs",
                    count: 1,
                },
            ),
            "1 gang was repeated, so the repeats were removed",
        ),
        (
            warning(
                3,
                IssueKind::TooLarge {
                    field: "notes",
                    limit: 65536,
                },
            ),
            "its notes are longer than 65536 bytes; they were kept, so shorten them when you \
             next edit them",
        ),
        (
            warning(3, IssueKind::HotkeyUsedByWorkspace { action: "go" }),
            "its hotkey is also the workspace's GO key, which wins, so the hotkey does not start \
             this cue",
        ),
    ];
    for (issue, said) in cases {
        assert_eq!(issue.described().to_string(), said);
        assert!(!said.contains('_') && !said.contains('.'), "{said}");
    }
}

/// A refused edit is told what is wrong with the new value; it never reads as a repair or as a
/// value kept, since nothing changed.
#[test]
fn a_refusal_says_what_is_wrong_and_nothing_was_kept() {
    let cases = [
        (
            warning(
                3,
                IssueKind::TooLarge {
                    field: "notes",
                    limit: 65536,
                },
            ),
            "its notes are longer than 65536 bytes",
        ),
        (
            warning(3, IssueKind::InvalidTime { field: "pre_wait" }),
            "its pre-wait is outside the allowed range",
        ),
        (
            no_cue(IssueKind::InvalidValue {
                field: "settings.osc_port",
            }),
            "the workspace's OSC port is not valid",
        ),
        (
            no_cue(IssueKind::InvalidValue {
                field: "settings.osc_text_port",
            }),
            "the workspace's plain-text port is not valid",
        ),
        (
            warning(3, IssueKind::InvalidLevel { field: "levels" }),
            "its levels are not valid",
        ),
    ];
    for (issue, said) in cases {
        let refused = issue.as_refusal().to_string();
        let expected = match issue.cue_id {
            Some(id) => format!("{}: {said}", id.0),
            None => said.to_owned(),
        };
        assert_eq!(refused, expected);
        for repair in ["kept", "was set", "were set", "corrected", "removed"] {
            assert!(!refused.contains(repair), "{refused}");
        }
    }
}

/// The cue engine reports a gone target, patch, destination or stage as the cue's own problem;
/// a repair of the same is marked so the Warnings list does not say it twice.
#[test]
fn a_repair_that_is_also_a_cue_problem_is_marked_so() {
    assert!(warning(3, IssueKind::TargetMissing { target: cue_id(9) }).is_cue_problem());
    assert!(warning(3, IssueKind::TargetSelf).is_cue_problem());
    assert!(!warning(3, IssueKind::InvalidTime { field: "pre_wait" }).is_cue_problem());
    assert!(!warning(3, IssueKind::TriggerCycle).is_cue_problem());
}

// ---- OSC passcode table ----

fn row(passcode: &str, view: bool, edit: bool, control: bool) -> OscPasscode {
    OscPasscode {
        passcode: passcode.into(),
        rights: OscRights {
            view,
            edit,
            control,
        },
    }
}

fn access_issues(access: OscAccess) -> (OscAccess, Vec<ValidationIssue>) {
    let mut ws = workspace(vec![]);
    ws.settings.osc_access = access;
    let issues = repair(&mut ws);
    (ws.settings.osc_access, issues)
}

fn no_cue(kind: IssueKind) -> ValidationIssue {
    issue(Severity::Warning, None, kind)
}

#[test]
fn a_good_table_has_no_issues() {
    let table = OscAccess {
        no_passcode: OscRights {
            view: true,
            edit: false,
            control: false,
        },
        passcodes: vec![
            row("1234", true, true, true),
            row("0000", true, false, false),
        ],
    };
    let (kept, issues) = access_issues(table.clone());
    assert_eq!(kept, table);
    assert_eq!(issues, vec![]);
    // Nothing granted at all is a legal table (nobody can connect).
    let (_, issues) = access_issues(OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: vec![],
    });
    assert_eq!(issues, vec![]);
}

#[test]
fn edit_or_control_without_view_are_cleared_with_a_warning() {
    let (kept, issues) = access_issues(OscAccess {
        no_passcode: OscRights {
            view: false,
            edit: true,
            control: true,
        },
        passcodes: vec![row("1", true, true, true), row("2", false, false, true)],
    });
    assert_eq!(kept.no_passcode, OscRights::NONE);
    assert_eq!(kept.passcodes[1].rights, OscRights::NONE);
    assert_eq!(kept.passcodes[0].rights, OscRights::ALL);
    assert_eq!(
        issues,
        vec![
            no_cue(IssueKind::OscRightsNeedView { row: None }),
            no_cue(IssueKind::OscRightsNeedView { row: Some(1) }),
        ]
    );
}

#[test]
fn duplicate_empty_and_oversize_passcodes_are_dropped_the_first_duplicate_stays() {
    let long = "9".repeat(MAX_OSC_PASSCODE_BYTES + 1);
    let (kept, issues) = access_issues(OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: vec![
            row("1111", true, false, false),
            row("", true, true, true),
            row("1111", true, true, true),
            row(&long, true, true, true),
            row("2222", true, true, false),
        ],
    });
    let passcodes: Vec<_> = kept.passcodes.iter().map(|p| p.passcode.as_str()).collect();
    assert_eq!(passcodes, ["1111", "2222"]);
    // The kept duplicate is the first, with its own (smaller) rights.
    assert_eq!(kept.passcodes[0].rights.text(), "view");
    assert_eq!(
        issues,
        vec![
            no_cue(IssueKind::OscPasscodeDropped {
                row: 1,
                reason: "it is empty"
            }),
            no_cue(IssueKind::OscPasscodeDropped {
                row: 2,
                reason: "it repeats an earlier row"
            }),
            no_cue(IssueKind::OscPasscodeDropped {
                row: 3,
                reason: "it is too long"
            }),
        ]
    );
    // The warning text never contains a passcode.
    for i in &issues {
        assert!(!i.to_string().contains("1111"));
    }
}

#[test]
fn rows_past_the_table_limit_are_dropped() {
    let rows: Vec<_> = (0..MAX_OSC_PASSCODES + 3)
        .map(|n| row(&format!("{n}"), true, false, false))
        .collect();
    let (kept, issues) = access_issues(OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: rows,
    });
    assert_eq!(kept.passcodes.len(), MAX_OSC_PASSCODES);
    assert_eq!(kept.passcodes[0].passcode, "0");
    assert_eq!(issues.len(), 3);
    assert!(issues.iter().all(|i| matches!(
        i.kind,
        IssueKind::OscPasscodeDropped {
            reason: "the table is full",
            ..
        }
    )));
}

#[test]
fn a_passcode_that_is_not_digits_is_kept_with_a_warning() {
    let (kept, issues) = access_issues(OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: vec![
            row("1234", true, true, true),
            row("hunter2", true, true, true),
        ],
    });
    // Dropping it would silently change who can connect.
    assert_eq!(kept.passcodes.len(), 2);
    assert_eq!(
        issues,
        vec![no_cue(IssueKind::OscPasscodeNotDigits { row: 1 })]
    );
    assert!(!issues[0].to_string().contains("hunter2"));
}

#[test]
fn a_repaired_table_loads_back_unchanged_and_never_refuses_the_file() {
    let mut ws = workspace(vec![]);
    ws.settings.osc_access = OscAccess {
        no_passcode: OscRights {
            view: false,
            edit: true,
            control: false,
        },
        passcodes: vec![row("7", false, true, false), row("7", true, true, true)],
    };
    repair(&mut ws);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.workspace, ws);
    assert_eq!(loaded.warnings, vec![]);
}

#[test]
fn a_hostile_file_table_loads_with_warnings() {
    // Through the real loader: a v4 file with a broken table loads, repaired.
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&workspace(vec![]))).unwrap();
    doc["workspace"]["settings"]["osc_access"] = serde_json::json!({
        "no_passcode": {"view": false, "edit": true, "control": false},
        "passcodes": [
            {"passcode": "1", "rights": {"view": true, "edit": false, "control": false}},
            {"passcode": "1", "rights": {"view": true, "edit": true, "control": true}},
            {"passcode": "", "rights": {"view": true, "edit": false, "control": false}},
        ],
    });
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.workspace.settings.osc_access.passcodes.len(), 1);
    assert_eq!(
        loaded.workspace.settings.osc_access.no_passcode,
        OscRights::NONE
    );
    assert_eq!(loaded.warnings.len(), 3);
    // A table with a missing part is a model error, not a crash.
    doc["workspace"]["settings"]["osc_access"] = serde_json::json!({"passcodes": []});
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
}

fn stage(n: u128, width: u32, height: u32) -> Stage {
    let mut s = Stage::new(
        StageId(uuid::Uuid::from_u128(n)),
        format!("Stage {n}"),
        1,
        1,
    );
    s.width = width;
    s.height = height;
    s
}

/// VID-01: a file's stages load as written; sizes outside the limits are clamped with a
/// warning, extra stages are dropped with one, and two stages with one id refuse the file.
#[test]
fn stages_load_within_their_limits() {
    let mut ws = workspace(vec![]);
    let mut high = stage(3, 8, 8);
    high.layer = MAX_STAGE_LAYER + 5;
    ws.stages = vec![stage(1, 1920, 1080), stage(2, 0, 99_999), high];
    let loaded = load_show(&show_text(&ws)).unwrap();
    assert_eq!(loaded.workspace.stages[0], stage(1, 1920, 1080));
    let second = &loaded.workspace.stages[1];
    assert_eq!((second.width, second.height), (1, MAX_STAGE_PIXELS));
    assert!(loaded.warnings.contains(&issue(
        Severity::Warning,
        None,
        IssueKind::StageSize {
            stage: StageId(uuid::Uuid::from_u128(2))
        }
    )));

    assert_eq!(loaded.workspace.stages[2].layer, MAX_STAGE_LAYER);
    assert!(loaded.warnings.contains(&issue(
        Severity::Warning,
        None,
        IssueKind::StageLayer {
            stage: StageId(uuid::Uuid::from_u128(3))
        }
    )));

    let mut many = workspace(vec![]);
    many.stages = (0..MAX_STAGES as u128 + 3)
        .map(|n| stage(n + 1, 8, 8))
        .collect();
    let loaded = load_show(&show_text(&many)).unwrap();
    assert_eq!(loaded.workspace.stages.len(), MAX_STAGES);
    assert!(
        loaded
            .warnings
            .contains(&issue(Severity::Warning, None, IssueKind::TooManyStages))
    );

    let mut twice = workspace(vec![]);
    twice.stages = vec![stage(1, 8, 8), stage(1, 8, 8)];
    assert_eq!(
        refused(&twice),
        vec![issue(
            Severity::Error,
            None,
            IssueKind::DuplicateStageId {
                id: StageId(uuid::Uuid::from_u128(1))
            }
        )]
    );
}

fn route(n: u128, width: u32, height: u32) -> OutputRoute {
    let mut r = OutputRoute::new(
        RouteId(uuid::Uuid::from_u128(n)),
        format!("Output {n}"),
        1,
        1,
    );
    r.width = width;
    r.height = height;
    r
}

fn region(n: u128, route: Option<u128>, bounds: (u32, u32, u32, u32)) -> Region {
    Region {
        id: RegionId(uuid::Uuid::from_u128(n)),
        route: route.map(|r| RouteId(uuid::Uuid::from_u128(r))),
        x: bounds.0,
        y: bounds.1,
        width: bounds.2,
        height: bounds.3,
        blend: Default::default(),
        warp: None,
    }
}

/// F3: a show file with a region outside its stage, a region naming a route not in the file, a
/// route of size 0, a bad rotation, and more routes or regions than the limits opens with one
/// warning per problem: the region moved inside, the unknown route none, the size and rotation
/// within range, the extra routes and regions dropped.
#[test]
fn a_damaged_show_file_opens_with_one_warning_per_problem() {
    let mut ws = workspace(vec![]);
    let mut bad_rotation = route(2, 1920, 1080);
    bad_rotation.rotation = 45;
    ws.routes = vec![route(1, 0, MAX_ROUTE_PIXELS + 9), bad_rotation];
    ws.routes
        .extend((0..MAX_ROUTES as u128).map(|n| route(100 + n, 8, 8)));
    let mut s = stage(1, 1920, 1080);
    s.regions = vec![
        region(1, Some(1), (1900, 1000, 100, 100)),
        region(2, Some(99), (0, 0, 1920, 1080)),
        region(3, None, (0, 0, 99_999, 99_999)),
    ];
    s.regions
        .extend((0..MAX_REGIONS as u128).map(|n| region(100 + n, None, (0, 0, 1, 1))));
    ws.stages = vec![s];
    let loaded = load_show(&show_text(&ws)).unwrap();
    let w = &loaded.workspace;
    assert_eq!(w.routes.len(), MAX_ROUTES);
    assert_eq!(
        (w.routes[0].width, w.routes[0].height),
        (1, MAX_ROUTE_PIXELS)
    );
    assert_eq!(w.routes[1].rotation, 0);
    let regions = &w.stages[0].regions;
    assert_eq!(regions.len(), MAX_REGIONS);
    let r = |i: usize| {
        let r = &regions[i];
        (r.x, r.y, r.width, r.height)
    };
    assert_eq!(r(0), (1820, 980, 100, 100));
    assert_eq!(regions[0].route, Some(RouteId(uuid::Uuid::from_u128(1))));
    assert_eq!(regions[1].route, None);
    assert_eq!(r(2), (0, 0, 1920, 1080));
    let rid = |n| RouteId(uuid::Uuid::from_u128(n));
    let gid = |n| RegionId(uuid::Uuid::from_u128(n));
    let sid = StageId(uuid::Uuid::from_u128(1));
    let expected = [
        IssueKind::TooManyRoutes,
        IssueKind::RouteSize { route: rid(1) },
        IssueKind::RouteRotation { route: rid(2) },
        IssueKind::TooManyRegions { stage: sid },
        IssueKind::RegionBounds {
            stage: sid,
            region: gid(1),
        },
        IssueKind::RegionRouteMissing {
            region: gid(2),
            route: rid(99),
        },
        IssueKind::RegionBounds {
            stage: sid,
            region: gid(3),
        },
    ];
    let got: Vec<IssueKind> = loaded.warnings.iter().map(|w| w.kind.clone()).collect();
    assert_eq!(got.len(), expected.len(), "{got:?}");
    for kind in expected {
        assert!(got.contains(&kind), "{kind:?} in {got:?}");
    }
    for warning in &loaded.warnings {
        assert!(!warning.to_string().is_empty());
    }
    // Saved again, it loads clean: nothing load would repair is left.
    let again = load_show(&save_show(w).unwrap()).unwrap();
    assert!(again.warnings.is_empty(), "{:?}", again.warnings);
    assert_eq!(&again.workspace, w);
}

/// Two routes, or two regions of any stages, with one id refuse the file; a region past its
/// stage on a stage clamped smaller is moved inside the clamped stage.
#[test]
fn duplicate_route_or_region_ids_refuse_the_file() {
    let mut ws = workspace(vec![]);
    ws.routes = vec![route(1, 8, 8), route(1, 8, 8)];
    assert_eq!(
        refused(&ws),
        vec![issue(
            Severity::Error,
            None,
            IssueKind::DuplicateRouteId {
                id: RouteId(uuid::Uuid::from_u128(1))
            }
        )]
    );
    let mut ws = workspace(vec![]);
    let mut a = stage(1, 8, 8);
    a.regions = vec![region(5, None, (0, 0, 8, 8))];
    let mut b = stage(2, 8, 8);
    b.regions = vec![region(5, None, (0, 0, 8, 8))];
    ws.stages = vec![a, b];
    assert_eq!(
        refused(&ws),
        vec![issue(
            Severity::Error,
            None,
            IssueKind::DuplicateRegionId {
                id: RegionId(uuid::Uuid::from_u128(5))
            }
        )]
    );
    let mut ws = workspace(vec![]);
    let mut big = stage(1, 0, 99_999);
    big.regions = vec![region(5, None, (0, 50_000, 1, 1))];
    ws.stages = vec![big];
    let loaded = load_show(&show_text(&ws)).unwrap();
    let r = &loaded.workspace.stages[0].regions[0];
    assert!(r.inside((1, MAX_STAGE_PIXELS)), "{r:?}");
}

/// A route's scaling that is not one of the four, or a region's corner that is negative, is a
/// wrong type and refuses the file (never a crash).
#[test]
fn a_route_or_region_of_the_wrong_type_refuses_the_file() {
    let mut ws = workspace(vec![]);
    ws.routes = vec![route(1, 8, 8)];
    let mut s = stage(1, 8, 8);
    s.regions = vec![region(5, Some(1), (0, 0, 8, 8))];
    ws.stages = vec![s];
    let text = show_text(&ws);
    for (from, to) in [
        ("\"fill\"", "\"zoom\""),
        ("\"x\":0", "\"x\":-1"),
        ("\"rotation\":0", "\"rotation\":1.5"),
    ] {
        assert!(text.contains(from), "{from}");
        assert!(load_show(&text.replacen(from, to, 1)).is_err(), "{to}");
    }
}

#[test]
fn a_bad_fade_curve_in_a_file_loads_as_a_warning_with_the_default_curve() {
    let ws = workspace(vec![sound(1), cue(2, fade(1))]);
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let path = "/workspace/cue_lists/0/cues/1/kind/curve";
    doc.pointer_mut(path).unwrap()["audio_domain"] = "decibel".into();
    let bad = [
        // Above the top of the graph.
        serde_json::json!([{"t": 0.5, "v": 1.5}]),
        // Not in time order.
        serde_json::json!([{"t": 0.6, "v": 0.5}, {"t": 0.4, "v": 0.5}]),
        // On an end, which is fixed.
        serde_json::json!([{"t": 1.0, "v": 0.5}]),
        // More than a shape may hold.
        serde_json::Value::Array(
            (1..=MAX_CURVE_POINTS + 1)
                .map(|i| serde_json::json!({"t": i as f64 / 100.0, "v": 0.5}))
                .collect(),
        ),
    ];
    for points in bad {
        let curve = doc.pointer_mut(path).unwrap();
        curve["rising"]["type"] = "custom".into();
        curve["rising"]["points"] = points.clone();
        let loaded = load_show(&doc.to_string()).unwrap();
        assert_eq!(
            loaded.warnings,
            vec![warning(2, IssueKind::InvalidValue { field: "curve" })],
            "{points}"
        );
        let CueKind::Fade { curve: got, .. } = &loaded.workspace.find_cue(cue_id(2)).unwrap().kind
        else {
            panic!("not a fade");
        };
        assert_eq!(
            *got,
            FadeCueCurve {
                audio_domain: AudioDomain::Decibel,
                ..Default::default()
            }
        );
    }
    let curve = doc.pointer_mut(path).unwrap();
    curve["rising"]["parameter"] = serde_json::json!(1e9);
    curve["rising"]["points"] = serde_json::json!([]);
    assert_eq!(
        load_show(&doc.to_string()).unwrap().warnings,
        vec![warning(2, IssueKind::InvalidValue { field: "curve" })]
    );
}

/// A rate out of range in a file is put at the nearest end of the range, with a warning, on
/// every kind that has one.
#[test]
fn a_rate_out_of_range_in_a_file_is_clamped_with_a_warning() {
    let mut video = common::video();
    if let CueKind::Video { stage, .. } = &mut video {
        *stage = None;
    }
    let ws = workspace(vec![sound(1), cue(2, video), cue(3, common::fade(1))]);
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    for (n, rate) in [(0, 0.001), (1, 1e9), (2, -4.0)] {
        let kind = doc
            .pointer_mut(&format!("/workspace/cue_lists/0/cues/{n}/kind"))
            .unwrap();
        kind["rate"] = match n {
            2 => serde_json::json!({"on": true, "to": rate}),
            _ => serde_json::json!(rate),
        };
    }
    let loaded = load_show(&doc.to_string()).unwrap();
    let field = |field| IssueKind::InvalidValue { field };
    assert_eq!(
        loaded.warnings,
        vec![
            warning(1, field("rate")),
            warning(2, field("rate")),
            warning(3, field("rate.to")),
        ]
    );
    let kind = |n| &loaded.workspace.find_cue(cue_id(n)).unwrap().kind;
    assert!(matches!(
        kind(1),
        CueKind::Audio {
            rate: 0.03,
            preserve_pitch: false,
            ..
        }
    ));
    assert!(matches!(kind(2), CueKind::Video { timing, .. } if timing.rate == 33.0));
    assert!(matches!(kind(3), CueKind::Fade { rate, .. } if rate.on && rate.to == 0.03));
    // Absent, as in a file from before rates: 1, the pitch following, no warning.
    for n in 0..3 {
        let kind = doc
            .pointer_mut(&format!("/workspace/cue_lists/0/cues/{n}/kind"))
            .unwrap();
        kind.as_object_mut().unwrap().remove("rate");
        kind.as_object_mut().unwrap().remove("preserve_pitch");
    }
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(loaded.workspace, ws);
}

#[test]
fn a_bad_built_in_fade_shape_in_a_file_loads_as_a_warning_with_no_shape() {
    let ws = workspace(vec![sound(1)]);
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let path = "/workspace/cue_lists/0/cues/0/kind/fade_shape";
    let straight = CurveShape {
        kind: CurveType::Linear,
        ..Default::default()
    };
    let good = serde_json::to_value(BuiltInFadeShape {
        rising: straight.clone(),
        falling: straight,
        lock: true,
    })
    .unwrap();
    let mut bad = vec![];
    for (side, key, value) in [
        // A point above the top of the graph.
        (
            "rising",
            "points",
            serde_json::json!([{"t": 0.5, "v": 1.5}]),
        ),
        // Points out of time order.
        (
            "falling",
            "points",
            serde_json::json!([{"t": 0.6, "v": 0.5}, {"t": 0.4, "v": 0.5}]),
        ),
        // A shape a built-in fade does not offer.
        ("rising", "type", serde_json::json!("parametric")),
    ] {
        let mut shape = good.clone();
        shape[side][key] = value;
        bad.push(shape);
    }
    for shape in bad {
        *doc.pointer_mut(path).unwrap() = shape.clone();
        let loaded = load_show(&doc.to_string()).unwrap();
        assert_eq!(
            loaded.warnings,
            vec![warning(
                1,
                IssueKind::InvalidValue {
                    field: "fade_shape"
                }
            )],
            "{shape}"
        );
        let CueKind::Audio { fade_shape, .. } = &loaded.workspace.find_cue(cue_id(1)).unwrap().kind
        else {
            panic!("not audio");
        };
        assert_eq!(*fade_shape, None, "{shape}");
    }
    // Absent, as in a file from before shapes: none, no warning.
    doc.pointer_mut("/workspace/cue_lists/0/cues/0/kind")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("fade_shape");
    assert_eq!(load_show(&doc.to_string()).unwrap().warnings, vec![]);
}

/// A show file's Text cue with hand-edited bad values opens with one warning per field and a
/// safe stand-in for each (a huge size, an unknown alignment, an over-long text, a colour that
/// is not hex, a width that is not above zero), never a refused file; keys missing from the
/// file are the defaults; its geometry is a Video cue's. The repaired show saves and loads back
/// unchanged.
#[test]
fn a_text_cues_bad_values_load_with_a_warning_each_and_a_stand_in() {
    let mut ws = workspace(vec![cue(1, text()), cue(2, text())]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let mut list = doc["workspace"]["cue_lists"][0]["cues"]
        .as_array()
        .unwrap()
        .clone();
    let k = list[0]["kind"].as_object_mut().unwrap();
    k.insert(
        "text".into(),
        serde_json::json!("x".repeat(MAX_TEXT_CUE_BYTES + 9)),
    );
    k.insert("font_size".into(), serde_json::json!(1.0e9));
    k.insert("text_colour".into(), serde_json::json!("white"));
    k.insert("background".into(), serde_json::json!("#12"));
    k.insert("align".into(), serde_json::json!("diagonal"));
    k.insert("width".into(), serde_json::json!(-5.0));
    k.insert("line_spacing".into(), serde_json::json!(0.0));
    k.insert("opacity".into(), serde_json::json!(3.0));
    let k = list[1]["kind"].as_object_mut().unwrap();
    for key in [
        "text",
        "font",
        "font_size",
        "text_colour",
        "background",
        "align",
        "width",
        "line_spacing",
        "opacity",
    ] {
        k.remove(key);
    }
    doc["workspace"]["cue_lists"][0]["cues"] = serde_json::Value::Array(list);
    let loaded = load_show(&doc.to_string()).unwrap();
    let value = |field| warning(1, IssueKind::InvalidValue { field });
    assert_eq!(
        loaded.warnings,
        vec![
            value("opacity"),
            value("text"),
            value("font_size"),
            value("text_colour"),
            value("background"),
            value("align"),
            value("width"),
            value("line_spacing"),
        ]
    );
    let of = |n| match &loaded.workspace.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Text {
            geometry, style, ..
        } => (*geometry, (**style).clone()),
        other => panic!("{other:?}"),
    };
    let (g, s) = of(1);
    assert_eq!(g.opacity, 1.0);
    assert_eq!(s.text.len(), MAX_TEXT_CUE_BYTES);
    assert_eq!(s.font_size, MAX_FONT_SIZE);
    assert_eq!(s.text_colour, DEFAULT_TEXT_COLOUR);
    assert_eq!(
        (s.background, s.align, s.width),
        (None, TextAlign::Centre, None)
    );
    assert_eq!(s.line_spacing, MIN_LINE_SPACING);
    assert_eq!(of(2), (VideoGeometry::default(), TextStyle::default()));
    // Saved and loaded again: the same show, no warning left.
    let again = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert!(again.warnings.is_empty());
    assert_eq!(again.workspace, loaded.workspace);
}

/// Styled parts in a hand-edited file that reach past their text, split a character, overlap,
/// carry huge numbers or bad values, or are too many: the file opens with one warning per text,
/// the bad parts dropped or put within their limits and the good ones kept; saved and loaded
/// again, no warning is left.
#[test]
fn bad_styled_parts_of_a_text_or_notes_load_with_a_warning_and_good_ones_stay() {
    use serde_json::json;
    let mut ws = workspace(vec![cue(1, text()), cue(2, CueKind::Memo)]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let cues = &mut doc["workspace"]["cue_lists"][0]["cues"];
    cues[0]["kind"]["text"] = json!("ab\u{1F3AD}");
    cues[0]["kind"]["runs"] = json!([
        {"start": 0, "length": 1, "bold": true},
        {"start": 0, "length": 2, "underline": true},
        {"start": 2, "length": 1, "underline": true},
        {"start": 1, "length": 1, "font_size": 1.0e9, "colour": "red"},
        {"start": 4294967295u64, "length": 4294967295u64, "underline": true},
    ]);
    cues[1]["notes"] = json!("note");
    let many: Vec<_> = (0..MAX_TEXT_RUNS + 3)
        .map(|i| json!({"start": i, "length": 1, "italic": true}))
        .collect();
    cues[1]["notes"] = json!("n".repeat(MAX_TEXT_RUNS + 3));
    cues[1]["notes_runs"] = serde_json::Value::Array(many);
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(
        loaded.warnings,
        vec![
            warning(1, IssueKind::InvalidValue { field: "runs" }),
            warning(
                2,
                IssueKind::InvalidValue {
                    field: "notes_runs"
                }
            ),
        ]
    );
    let runs = match &loaded.workspace.find_cue(cue_id(1)).unwrap().kind {
        CueKind::Text { style, .. } => style.runs.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        runs,
        [
            TextRun {
                start: 0,
                length: 1,
                bold: true,
                ..TextRun::default()
            },
            TextRun {
                start: 1,
                length: 1,
                font_size: Some(MAX_FONT_SIZE),
                ..TextRun::default()
            },
        ]
    );
    let notes = &loaded.workspace.find_cue(cue_id(2)).unwrap().notes_runs;
    assert_eq!(notes.len(), MAX_TEXT_RUNS);
    let again = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert!(again.warnings.is_empty());
    assert_eq!(again.workspace, loaded.workspace);
    // A file without styled parts opens as before: no key is written for them.
    let plain = save_show(&ws).unwrap();
    assert!(!plain.contains("runs"));
}

/// A Text cue whose stage is not in the workspace warns, as a Video cue's does, and is kept.
#[test]
fn a_text_cue_on_a_missing_stage_loads_with_a_warning() {
    let ws = workspace(vec![cue(1, text())]);
    let loaded = load_show(&show_text(&ws)).unwrap();
    assert_eq!(
        loaded.warnings,
        vec![warning(1, IssueKind::StageMissing { stage: stage_id(1) })]
    );
}

/// A Fade and a Reset aimed at a patch (CT-10, CT-15): saved and reopened they keep their patch,
/// also after the patch is renamed; a patch the file lacks warns and the cue keeps its id; a
/// target type the file cannot read warns and loads aimed at a cue; patch levels past their
/// limits are cut back with a warning.
#[test]
fn a_patch_aimed_fade_and_reset_load_and_save_and_bad_values_warn() {
    let mut f = fade(1);
    if let CueKind::Fade {
        target_type,
        target_patch,
        patch_levels,
        ..
    } = &mut f
    {
        *target_type = TargetType::Patch;
        *target_patch = Some(patch_id(1));
        patch_levels.master_db = Some(-6.0);
    }
    let r = CueKind::Reset {
        target: None,
        target_type: TargetType::Patch,
        target_patch: Some(patch_id(1)),
    };
    let mut ws = workspace(vec![sound(1), cue(2, f), cue(3, r)]);
    ws.patches[0].name = "Renamed".into();
    let loaded = load_show(&show_text(&ws)).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(
        loaded.workspace, ws,
        "renamed or not, the patch is found by its id"
    );
    let kind = |w: &Workspace, n| w.find_cue(cue_id(n)).unwrap().kind.clone();
    assert_eq!(kind(&loaded.workspace, 2).target_patch(), Some(patch_id(1)));
    assert_eq!(kind(&loaded.workspace, 3).target_patch(), Some(patch_id(1)));

    // The patch gone: each cue on it warns, keeps its id (shown broken) and loads.
    let mut gone = ws.clone();
    gone.patches[0].id = patch_id(5);
    let loaded = load_show(&show_text(&gone)).unwrap();
    assert_eq!(
        loaded.warnings,
        vec![
            warning(1, IssueKind::PatchMissing { patch: patch_id(1) }),
            warning(2, IssueKind::PatchMissing { patch: patch_id(1) }),
            warning(3, IssueKind::PatchMissing { patch: patch_id(1) }),
        ]
    );
    assert_eq!(kind(&loaded.workspace, 2).target_patch(), Some(patch_id(1)));

    // A target type name the file format does not have: aimed at its cue, with a warning.
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    doc["workspace"]["cue_lists"][0]["cues"][1]["kind"]["target_type"] = "map".into();
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(
        loaded.warnings,
        vec![warning(
            2,
            IssueKind::InvalidValue {
                field: "target_type"
            }
        )]
    );
    assert_eq!(kind(&loaded.workspace, 2).target(), Some(cue_id(1)));
    assert_eq!(kind(&loaded.workspace, 2).target_patch(), None);
    // Saved again, it reloads with no warning.
    let again = load_show(&show_text(&loaded.workspace)).unwrap();
    assert_eq!(again.warnings, vec![]);

    // Levels past their limits: cut back, with a warning.
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let levels = &mut doc["workspace"]["cue_lists"][0]["cues"][1]["kind"]["patch_levels"];
    levels["master_db"] = serde_json::json!(90.0);
    levels["output_db"] = serde_json::Value::Array(vec![serde_json::json!(-3.0); 200]);
    let loaded = load_show(&doc.to_string()).unwrap();
    assert!(!loaded.warnings.is_empty());
    assert!(loaded.warnings.iter().all(|w| w.cue_id == Some(cue_id(2))));
    let CueKind::Fade { patch_levels, .. } = kind(&loaded.workspace, 2) else {
        panic!("not a fade");
    };
    assert!(patch_levels.master_db.unwrap() <= 12.0);
    assert!(patch_levels.output_db.len() <= 128);
    let again = load_show(&show_text(&loaded.workspace)).unwrap();
    assert_eq!(again.warnings, vec![]);
}

/// VID-09 "Manual blend widths" (the show file path): a blend wider than its region, a blend
/// gamma out of range and a mask path that cannot be one load with one warning each, the width
/// cut to the region, the gamma within range and the mask dropped; good values load as saved.
#[test]
fn bad_blends_gamma_and_mask_in_a_file_load_repaired_with_a_warning_each() {
    let mut ws = workspace(vec![]);
    ws.routes = vec![route(1, 1920, 1080)];
    let mut good = stage(1, 3400, 1080);
    let mut a = region(1, Some(1), (0, 0, 1920, 1080));
    a.blend = EdgeBlend {
        auto: false,
        top: 0,
        left: 0,
        right: 200,
        bottom: 0,
    };
    good.regions = vec![a];
    good.blend_gamma = BlendGamma(1.6);
    good.mask = Some(MediaRef::new("masks/oval.png"));
    let mut bad = stage(2, 1920, 1080);
    let mut b = region(2, Some(1), (0, 0, 1000, 500));
    b.blend = EdgeBlend {
        auto: false,
        top: 501,
        left: 4000,
        right: 0,
        bottom: 0,
    };
    bad.regions = vec![b];
    bad.blend_gamma = BlendGamma(0.0);
    bad.mask = Some(MediaRef::new(""));
    ws.stages = vec![good.clone(), bad];
    let loaded = load_show(&show_text(&ws)).unwrap();
    let w = &loaded.workspace;
    assert_eq!(w.stages[0], good, "good values load as saved");
    let repaired = &w.stages[1];
    assert_eq!(repaired.regions[0].blend.sides(), [500, 1000, 0, 0]);
    assert_eq!(repaired.blend_gamma, BlendGamma(MIN_BLEND_GAMMA));
    assert_eq!(repaired.mask, None);
    let sid = StageId(uuid::Uuid::from_u128(2));
    let got: Vec<IssueKind> = loaded.warnings.iter().map(|w| w.kind.clone()).collect();
    assert_eq!(
        got,
        [
            IssueKind::StageBlendGamma { stage: sid },
            IssueKind::StageMask { stage: sid },
            IssueKind::RegionBlend {
                region: RegionId(uuid::Uuid::from_u128(2)),
            },
        ]
    );
    // A gamma that is not a number at all refuses nothing else: JSON has no NaN, so a string
    // there is a wrong type, as for every other number of a stage.
    let text = show_text(&ws);
    assert!(text.contains("\"blend_gamma\":0.0"), "{text}");
    let text = text.replace("\"blend_gamma\":0.0", "\"blend_gamma\":\"x\"");
    assert!(load_show(&text).is_err());
}

/// VID-08: a show file warping more regions than a workspace may opens with the first
/// `MAX_WARPED_REGIONS` warped and each one past them unwarped with a warning.
#[test]
fn warped_regions_past_the_workspace_limit_are_unwarped_with_a_warning() {
    let mut ws = workspace(vec![]);
    ws.routes = vec![route(1, 1920, 1080)];
    let mut pin = Warp::identity(1, 1);
    pin.points[3] = [800_000, 150_000];
    pin.straighten();
    let per = MAX_REGIONS as u128;
    let stages = (MAX_WARPED_REGIONS as u128).div_ceil(per) + 1;
    ws.stages = (0..stages)
        .map(|s| {
            let mut stage = stage(1000 + s, 1920, 1080);
            stage.regions = (0..per)
                .map(|n| {
                    let mut r = region(s * per + n + 1, Some(1), (0, 0, 1920, 1080));
                    r.warp = Some(pin.clone());
                    r
                })
                .collect();
            stage
        })
        .collect();
    let total = ws.stages.len() * MAX_REGIONS;
    let loaded = load_show(&show_text(&ws)).unwrap();
    let regions: Vec<&Region> = loaded
        .workspace
        .stages
        .iter()
        .flat_map(|s| &s.regions)
        .collect();
    assert_eq!(regions.len(), total);
    assert!(
        regions[..MAX_WARPED_REGIONS]
            .iter()
            .all(|r| r.warp == Some(pin.clone()))
    );
    assert!(
        regions[MAX_WARPED_REGIONS..]
            .iter()
            .all(|r| r.warp.is_none())
    );
    let unwarped = (loaded.warnings.iter())
        .filter(|w| matches!(w.kind, IssueKind::RegionWarp { .. }))
        .count();
    assert_eq!(unwarped, total - MAX_WARPED_REGIONS);
}

/// VID-08: a show file whose warps are damaged opens: a warp of the wrong shape or type, one
/// whose numbers are out of range, an unknown warp type, and warps past the workspace's limit
/// are each dropped (the region unwarped) or repaired with a warning; a good warp and the route's
/// kind are kept through save and reopen.
#[test]
fn a_damaged_warp_in_a_file_is_dropped_with_a_warning_and_the_show_opens() {
    let mut ws = workspace(vec![]);
    let mut linear = route(1, 1920, 1080);
    linear.warp = WarpKind::Linear;
    ws.routes = vec![linear, route(2, 1920, 1080)];
    let mut s = stage(1, 1920, 1080);
    let mut good = Warp::identity(2, 1);
    good.points[3] = [600_000, 100_000];
    good.straighten();
    s.regions = (0..10u128)
        .map(|n| region(n + 1, Some(1), (0, 0, 1920, 1080)))
        .collect();
    s.regions[0].warp = Some(good.clone());
    // Regions 6 to 10 each at the finest mesh: the fifth of them is past the limit.
    for r in &mut s.regions[5..] {
        r.warp = Some(Warp::identity(32, 32));
    }
    ws.stages = vec![s];
    let mut file: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let regions = file["workspace"]["stages"][0]["regions"]
        .as_array_mut()
        .unwrap();
    regions[1]["warp"] = serde_json::json!({"columns": 3, "rows": 1, "points": []});
    regions[2]["warp"] = serde_json::json!("bent");
    regions[3]["warp"] = serde_json::json!({"columns": 1, "rows": 1, "points": [[-5, 0]]});
    regions[4]["warp"] =
        serde_json::json!({"columns": 1, "rows": 1, "points": vec![[2_000_000u32, 0]; 16]});
    file["workspace"]["routes"][1]["warp"] = serde_json::json!("spherical");
    let loaded = load_show(&file.to_string()).unwrap();
    let w = &loaded.workspace;
    let regions = &w.stages[0].regions;
    assert_eq!(regions[0].warp, Some(good), "the good warp is kept");
    for r in &regions[1..5] {
        assert_eq!(r.warp, None);
    }
    assert!(regions[5..9].iter().all(|r| r.warp.is_some()));
    assert_eq!(regions[9].warp, None, "past the limit");
    assert_eq!(w.routes[0].warp, WarpKind::Linear);
    assert_eq!(w.routes[1].warp, WarpKind::Perspective);
    let sid = StageId(uuid::Uuid::from_u128(1));
    let gid = |n| RegionId(uuid::Uuid::from_u128(n));
    let got: Vec<IssueKind> = loaded.warnings.iter().map(|w| w.kind.clone()).collect();
    let mut expected: Vec<IssueKind> = [2, 3, 4, 5, 10]
        .into_iter()
        .map(|n| IssueKind::RegionWarp {
            stage: sid,
            region: gid(n),
        })
        .collect();
    expected.push(IssueKind::RouteWarp {
        route: RouteId(uuid::Uuid::from_u128(2)),
    });
    assert_eq!(got.len(), expected.len(), "{got:?}");
    for kind in expected {
        assert!(got.contains(&kind), "{kind:?} in {got:?}");
    }
    // Saved and reopened: the same warps and kinds, nothing to repair.
    let again = load_show(&save_show(w).unwrap()).unwrap();
    assert!(again.warnings.is_empty(), "{:?}", again.warnings);
    assert_eq!(&again.workspace, w);
}

/// A list's own settings out of range are put right as a cue's are, said of the list, and its
/// hotkey on a workspace key warns. A list without them is a new list's.
#[test]
fn a_lists_own_settings_are_repaired_on_load_and_absent_ones_are_a_new_lists() {
    let mut ws = workspace(vec![]);
    assert!(!show_text(&ws).contains("\"auto_load\""));
    assert!(load_show(&show_text(&ws)).unwrap().warnings.is_empty());
    let settings = &mut ws.cue_lists[0].settings;
    settings.triggers.wall_clock.enabled = true;
    settings.triggers.wall_clock.hours = 99;
    settings.triggers.hotkey = Some(Hotkey {
        key: "space".into(),
        modifiers: Modifiers::default(),
    });
    settings.duck_others.duration = -4.0;
    let loaded = load_show(&show_text(&ws)).unwrap();
    let kept = &loaded.workspace.cue_lists[0].settings;
    assert!(!kept.triggers.wall_clock.enabled);
    assert_eq!(kept.triggers.wall_clock.hours, 23);
    assert_eq!(kept.duck_others.duration, 0.0);
    let words: Vec<String> = loaded.warnings.iter().map(|w| w.to_string()).collect();
    assert_eq!(words.len(), 3, "{words:?}");
    for want in [
        "a cue list's time-of-day trigger",
        "a cue list's time to duck",
        "a cue list's hotkey is also the workspace's GO key",
    ] {
        assert!(
            words.iter().any(|w| w.starts_with(want)),
            "{want}: {words:?}"
        );
    }
    let reopened = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert_eq!(reopened.workspace, loaded.workspace);
}

/// What a message or a file holds may be written out before it is checked: that must never fail.
#[test]
fn a_name_nobody_knows_is_written_and_reads_back_as_unknown() {
    fn there_and_back<T: serde::Serialize + serde::de::DeserializeOwned>() -> T {
        let read: T = serde_json::from_value("glow".into()).unwrap();
        serde_json::from_value(serde_json::to_value(read).unwrap()).unwrap()
    }
    assert_eq!(there_and_back::<BlendMode>(), BlendMode::Invalid);
    assert_eq!(there_and_back::<TargetType>(), TargetType::Invalid);
    assert_eq!(there_and_back::<TextAlign>(), TextAlign::Invalid);
}
