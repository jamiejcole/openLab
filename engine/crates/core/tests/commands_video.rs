// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Editing a Video cue (CT-03): its file, its stage and a still's duration, on every path that
//! creates or changes one (add, paste, clipboard paste, kind change, batch, the property alone).

mod common;

use common::*;
use openlab_core::*;

fn video_cue(n: u128) -> Cue {
    cue(n, video())
}

fn ws() -> Workspace {
    let mut ws = workspace(vec![video_cue(1), video_cue(2), cue(3, audio())]);
    ws.stages = vec![
        Stage::new(stage_id(1), "Stage 1", 1920, 1080),
        Stage::new(stage_id(2), "Stage 2", 1280, 720),
    ];
    ws
}

fn set(id: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: cue_id(id),
        property,
    }
}

fn kind(ws: &Workspace, n: u128) -> (Option<String>, Option<StageId>, Option<f64>) {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video {
            media,
            stage,
            duration,
            ..
        } => (
            media.as_ref().map(|m| m.as_str().to_owned()),
            *stage,
            *duration,
        ),
        other => panic!("{other:?}"),
    }
}

fn duration_fields(value: serde_json::Value) -> CueProperty {
    let mut fields = serde_json::Map::new();
    fields.insert("duration".into(), value);
    CueProperty::KindFields { value: fields }
}

fn refused_time(result: Result<Inverse, CommandError>) {
    match result {
        Err(CommandError::InvalidCue(issues)) => assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::InvalidTime { field: "duration" }),
            "{issues:?}"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_stage_is_set_undone_and_redone_and_the_same_stage_is_no_edit() {
    let mut ws = ws();
    let mut history = History::default();
    let stage = |s| set(1, CueProperty::Stage { value: s });
    assert!(history.execute(&mut ws, stage(Some(stage_id(2)))).unwrap());
    assert_eq!(kind(&ws, 1).1, Some(stage_id(2)));
    assert!(!history.execute(&mut ws, stage(Some(stage_id(2)))).unwrap());
    // "none" is a stage choice too; a stage the workspace lacks is accepted (the cue breaks).
    assert!(history.execute(&mut ws, stage(None)).unwrap());
    assert_eq!(kind(&ws, 1).1, None);
    assert!(history.execute(&mut ws, stage(Some(stage_id(9)))).unwrap());
    assert!(history.undo(&mut ws).unwrap());
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(kind(&ws, 1).1, Some(stage_id(2)));
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(kind(&ws, 1).1, None);
}

#[test]
fn stage_is_refused_on_a_cue_that_is_not_a_video_cue() {
    let mut ws = ws();
    let before = ws.clone();
    assert!(matches!(
        ws.apply(set(
            3,
            CueProperty::Stage {
                value: Some(stage_id(1))
            }
        )),
        Err(CommandError::PropertyNotApplicable(_))
    ));
    assert_eq!(ws, before);
}

#[test]
fn the_file_alone_is_replaced_and_keeps_the_stage() {
    let mut ws = ws();
    let undo = ws
        .apply(set(
            1,
            CueProperty::Media {
                value: Some(MediaRef::new("b.png")),
            },
        ))
        .unwrap();
    assert_eq!(
        kind(&ws, 1),
        (Some("b.png".into()), Some(stage_id(1)), None)
    );
    ws.apply(undo).unwrap();
    assert_eq!(kind(&ws, 1).0.as_deref(), Some("media/v.mov"));
}

#[test]
fn a_still_duration_is_set_cleared_and_refused_out_of_range() {
    let mut ws = ws();
    ws.apply(set(1, duration_fields(serde_json::json!(5.0))))
        .unwrap();
    assert_eq!(kind(&ws, 1).2, Some(5.0));
    ws.apply(set(1, duration_fields(serde_json::Value::Null)))
        .unwrap();
    assert_eq!(kind(&ws, 1).2, None);
    let before = ws.clone();
    refused_time(ws.apply(set(1, duration_fields(serde_json::json!(-1.0)))));
    refused_time(ws.apply(set(1, duration_fields(serde_json::json!(1e9)))));
    assert_eq!(ws, before);
}

/// Every path that creates or replaces a Video cue refuses an out-of-range duration.
#[test]
fn every_path_that_makes_a_video_cue_refuses_a_bad_duration() {
    let bad = || {
        let mut c = cue(10, video());
        if let CueKind::Video { duration, .. } = &mut c.kind {
            *duration = Some(-5.0);
        }
        c
    };
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let mut ws = ws();
    let before = ws.clone();
    refused_time(ws.apply(Command::AddCue {
        at: at.clone(),
        cue: bad(),
        auto_number: false,
    }));
    refused_time(ws.apply(Command::Paste {
        at: at.clone(),
        cues: vec![cue(11, group(vec![bad()]))],
    }));
    let pasted = Command::PasteClipboard {
        at,
        cues: vec![bad()],
        source_dir: None,
        keep_timecode: false,
    }
    .prepare(
        &ws,
        &MediaPaths {
            show_dir: None,
            style: PathStyle::Posix,
        },
        &mut || cue_id(500),
    )
    .unwrap();
    refused_time(ws.apply(pasted));
    refused_time(ws.apply(set(3, CueProperty::Kind { value: bad().kind })));
    assert_eq!(ws, before);
}

#[test]
fn a_batch_sets_the_stage_on_every_video_cue_or_none() {
    let mut ws = ws();
    ws.apply(Command::BatchSet {
        ids: vec![cue_id(1), cue_id(2)],
        property: CueProperty::Stage {
            value: Some(stage_id(2)),
        },
    })
    .unwrap();
    assert_eq!(
        (kind(&ws, 1).1, kind(&ws, 2).1),
        (Some(stage_id(2)), Some(stage_id(2)))
    );
    let before = ws.clone();
    assert!(
        ws.apply(Command::BatchSet {
            ids: vec![cue_id(1), cue_id(3)],
            property: CueProperty::Stage { value: None },
        })
        .is_err()
    );
    assert_eq!(ws, before);
}

/// A Video cue's file is stored the way an Audio cue's is: relative inside the show folder,
/// and a clipboard from another show's folder is read against that folder.
#[test]
fn a_video_cues_file_is_stored_as_an_audio_cues_is() {
    let ws = ws();
    let paths = MediaPaths {
        show_dir: Some("/Shows/Play"),
        style: PathStyle::Posix,
    };
    let mut c = cue(10, video());
    if let CueKind::Video { media, .. } = &mut c.kind {
        *media = Some(MediaRef::new("/Shows/Play/video/intro.mov"));
    }
    let Command::AddCue { cue: added, .. } = (Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cue: c.clone(),
        auto_number: false,
    })
    .prepare(&ws, &paths, &mut || cue_id(600))
    .unwrap() else {
        panic!()
    };
    assert_eq!(added.kind.media().unwrap().as_str(), "video/intro.mov");
    let Command::SetCueProperty { property, .. } = set(
        1,
        CueProperty::Media {
            value: Some(MediaRef::new("/Shows/Play/still.png")),
        },
    )
    .prepare(&ws, &paths, &mut || cue_id(601))
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        property,
        CueProperty::Media {
            value: Some(MediaRef::new("still.png"))
        }
    );
    if let CueKind::Video { media, .. } = &mut c.kind {
        *media = Some(MediaRef::new("video/intro.mov"));
    }
    let Command::Paste { cues, .. } = (Command::PasteClipboard {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cues: vec![c],
        source_dir: Some("/Shows/Other".into()),
        keep_timecode: false,
    })
    .prepare(&ws, &paths, &mut || cue_id(602))
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        cues[0].kind.media().unwrap().as_str(),
        "/Shows/Other/video/intro.mov"
    );
}

/// Relink finds a Video cue's missing file and points it at the new one, as for audio.
#[test]
fn relink_covers_video_cues() {
    let mut ws = ws();
    let found = media_of_cues(&ws);
    assert!(found.iter().any(|(id, _)| *id == cue_id(1)), "{found:?}");
    let command = relink_command(
        &ws,
        &[Relink {
            cue: cue_id(1),
            new: MediaRef::new("found/v.mov"),
        }],
    );
    ws.apply(command).unwrap();
    assert_eq!(kind(&ws, 1).0.as_deref(), Some("found/v.mov"));
}

fn geometry(ws: &Workspace, n: u128) -> VideoGeometry {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video { geometry, .. } => *geometry,
        other => panic!("{other:?}"),
    }
}

fn fields(pairs: &[(&str, serde_json::Value)]) -> CueProperty {
    let mut map = serde_json::Map::new();
    for (k, v) in pairs {
        map.insert((*k).into(), v.clone());
    }
    CueProperty::KindFields { value: map }
}

fn refused_value(result: Result<Inverse, CommandError>, field: &str) {
    match result {
        Err(CommandError::InvalidCue(issues)) => assert!(
            issues
                .iter()
                .any(|i| matches!(i.kind, IssueKind::InvalidValue { field: f } if f == field)),
            "{issues:?}"
        ),
        other => panic!("{field}: {other:?}"),
    }
}

/// Geometry fields are fields of the kind (VID-04): each is set on its own, so a field another
/// client set meanwhile is kept; undone and redone; the value it has already is no edit.
#[test]
fn geometry_fields_are_set_one_at_a_time_undone_and_redone() {
    use serde_json::json;
    let mut ws = ws();
    assert_eq!(geometry(&ws, 1), VideoGeometry::default());
    ws.apply(set(1, fields(&[("opacity", json!(0.5))])))
        .unwrap();
    let undo = ws
        .apply(set(
            1,
            fields(&[
                ("fill_stage", json!(false)),
                ("translation", json!({"x": 10.0, "y": -20.0})),
                (
                    "orientation",
                    serde_json::to_value(Orientation::about_axis(Axis::Z, 45.0)).unwrap(),
                ),
                (
                    "crop",
                    json!({"top": 1, "bottom": 2, "left": 3, "right": 4}),
                ),
                ("layer", json!(7)),
                ("smooth", json!(false)),
                ("fill_style", json!("stretch")),
            ]),
        ))
        .unwrap();
    let g = geometry(&ws, 1);
    assert_eq!(g.opacity, 0.5);
    assert!(!g.fill_stage && !g.smooth);
    assert_eq!(g.translation, Pair { x: 10.0, y: -20.0 });
    assert_eq!(g.orientation, Orientation::about_axis(Axis::Z, 45.0));
    assert_eq!(g.crop.right, 4.0);
    assert_eq!(g.layer, 7);
    assert_eq!(g.fill_style, FillStyle::Stretch);
    let redo = ws.apply(undo).unwrap();
    assert_eq!(
        geometry(&ws, 1),
        VideoGeometry {
            opacity: 0.5,
            ..VideoGeometry::default()
        }
    );
    ws.apply(redo).unwrap();
    assert_eq!(geometry(&ws, 1), g);
    let same = ws.apply(set(1, fields(&[("layer", json!(7))]))).unwrap();
    assert_eq!(same, Command::Transaction { commands: vec![] });
}

/// Out of range is refused, field by field, and nothing changes; a value of the wrong type
/// (a layer beyond a whole number's range, text, a crop missing an edge) is refused too.
#[test]
fn geometry_out_of_range_is_refused_field_by_field() {
    use serde_json::json;
    let mut ws = ws();
    let before = ws.clone();
    for (key, value, field) in [
        ("opacity", json!(1.01), "opacity"),
        ("opacity", json!(-0.01), "opacity"),
        ("layer", json!(1001), "layer"),
        (
            "orientation",
            json!({"w": 1, "x": 1, "y": 0, "z": 0}),
            "orientation",
        ),
        ("scale", json!({"x": 101, "y": 1}), "scale.x"),
        ("scale", json!({"x": 1, "y": -101}), "scale.y"),
        ("translation", json!({"x": 0, "y": 70000}), "translation.y"),
        ("anchor", json!({"x": -70000, "y": 0}), "anchor.x"),
        (
            "crop",
            json!({"top": -1, "bottom": 0, "left": 0, "right": 0}),
            "crop.top",
        ),
        (
            "crop",
            json!({"top": 0, "bottom": 0, "left": 0, "right": 16385}),
            "crop.right",
        ),
        (
            "orientation",
            json!({"w": 3, "x": 4, "y": 0, "z": 0}),
            "orientation",
        ),
    ] {
        refused_value(ws.apply(set(1, fields(&[(key, value)]))), field);
    }
    for (key, value) in [
        ("layer", json!(-1)),
        ("layer", json!(70000)),
        ("layer", json!(1.5)),
        ("opacity", json!("half")),
        ("fill_style", json!("zoom")),
        ("crop", json!({"middle": 1})),
        ("scale", json!({"z": 1})),
        ("translation", json!(5)),
    ] {
        assert!(
            matches!(
                ws.apply(set(1, fields(&[(key, value.clone())]))),
                Err(CommandError::InvalidValue(_))
            ),
            "{key} {value}"
        );
    }
    assert_eq!(ws, before);
}

/// Every path that creates or replaces a Video cue refuses geometry out of range.
#[test]
fn every_path_that_makes_a_video_cue_refuses_bad_geometry() {
    let bad = || {
        let mut c = cue(10, video());
        if let CueKind::Video { geometry, .. } = &mut c.kind {
            geometry.opacity = 2.0;
        }
        c
    };
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let mut ws = ws();
    let before = ws.clone();
    refused_value(
        ws.apply(Command::AddCue {
            at: at.clone(),
            cue: bad(),
            auto_number: false,
        }),
        "opacity",
    );
    refused_value(
        ws.apply(Command::Paste {
            at: at.clone(),
            cues: vec![cue(11, group(vec![bad()]))],
        }),
        "opacity",
    );
    let pasted = Command::PasteClipboard {
        at,
        cues: vec![bad()],
        source_dir: None,
        keep_timecode: false,
    }
    .prepare(
        &ws,
        &MediaPaths {
            show_dir: None,
            style: PathStyle::Posix,
        },
        &mut || cue_id(500),
    )
    .unwrap();
    refused_value(ws.apply(pasted), "opacity");
    refused_value(
        ws.apply(set(3, CueProperty::Kind { value: bad().kind })),
        "opacity",
    );
    assert_eq!(ws, before);
}

/// A pair or the crop may name only the parts that change: two such edits made one after the
/// other (sent before either was answered) both hold, and undoing one puts back only its part.
#[test]
fn a_part_of_a_pair_or_one_crop_edge_changes_alone() {
    use serde_json::json;
    let mut ws = ws();
    ws.apply(set(1, fields(&[("crop", json!({"top": 4}))])))
        .unwrap();
    let undo_left = ws
        .apply(set(1, fields(&[("crop", json!({"left": 3}))])))
        .unwrap();
    ws.apply(set(1, fields(&[("translation", json!({"y": -7}))])))
        .unwrap();
    ws.apply(set(1, fields(&[("scale", json!({"x": 2}))])))
        .unwrap();
    let g = geometry(&ws, 1);
    assert_eq!((g.crop.top, g.crop.left, g.crop.right), (4.0, 3.0, 0.0));
    assert_eq!(g.translation, Pair { x: 0.0, y: -7.0 });
    assert_eq!(g.scale, Pair { x: 2.0, y: 1.0 });
    let before = ws.clone();
    refused_value(
        ws.apply(set(1, fields(&[("crop", json!({"left": -1}))]))),
        "crop.left",
    );
    assert_eq!(ws, before);
    ws.apply(undo_left).unwrap();
    let g = geometry(&ws, 1);
    assert_eq!((g.crop.top, g.crop.left), (4.0, 0.0));
}

fn timing(ws: &Workspace, n: u128) -> VideoTiming {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video { timing, .. } => (**timing).clone(),
        other => panic!("{other:?}"),
    }
}

/// A Video cue's trims, play count, slices, fades and hold at end (VID-07) are fields of its
/// kind under the Audio cue's names: each is set on its own, undone and redone.
#[test]
fn time_and_loops_fields_are_set_undone_and_redone() {
    use serde_json::json;
    let mut ws = ws();
    let undo = ws
        .apply(set(
            1,
            fields(&[
                ("start_time", json!(1.0)),
                ("end_time", json!(3.0)),
                ("last_slice_play_count", json!(0)),
                ("slices", json!([{"time": 2.0, "play_count": 2}])),
                ("fade_in", json!({"duration": 0.5, "curve": "s_curve"})),
                ("hold_at_end", json!(true)),
            ]),
        ))
        .unwrap();
    let t = timing(&ws, 1);
    assert_eq!((t.start_time, t.end_time), (1.0, Some(3.0)));
    assert_eq!(t.last_slice_play_count, PlayCount::Endless);
    assert_eq!(
        t.slices,
        vec![SliceMarker {
            time: 2.0,
            play_count: 2.into()
        }]
    );
    assert_eq!(t.fade_in.curve, FadeCurve::SCurve);
    assert!(t.hold_at_end);
    let redo = ws.apply(undo).unwrap();
    assert_eq!(timing(&ws, 1), VideoTiming::default());
    ws.apply(redo).unwrap();
    assert_eq!(timing(&ws, 1), t);
}

/// Trims, fades and slices out of range are refused on every edit path as an Audio cue's are,
/// and nothing changes.
#[test]
fn time_and_loops_out_of_range_are_refused() {
    use serde_json::json;
    let mut ws = ws();
    let before = ws.clone();
    let refused = |result: Result<Inverse, CommandError>, want: IssueKind| match result {
        Err(CommandError::InvalidCue(issues)) => {
            assert!(issues.iter().any(|i| i.kind == want), "{issues:?}");
        }
        other => panic!("{want:?}: {other:?}"),
    };
    let edit =
        |ws: &mut Workspace, pairs: &[(&str, serde_json::Value)]| ws.apply(set(1, fields(pairs)));
    refused(
        edit(&mut ws, &[("start_time", json!(-1.0))]),
        IssueKind::InvalidTime {
            field: "start_time",
        },
    );
    refused(
        edit(
            &mut ws,
            &[("start_time", json!(5.0)), ("end_time", json!(2.0))],
        ),
        IssueKind::InvalidEndTime,
    );
    refused(
        edit(
            &mut ws,
            &[("fade_out", json!({"duration": 1e9, "curve": "linear"}))],
        ),
        IssueKind::InvalidTime {
            field: "fade_out.duration",
        },
    );
    refused(
        edit(
            &mut ws,
            &[
                ("end_time", json!(4.0)),
                ("slices", json!([{"time": 6.0, "play_count": 1}])),
            ],
        ),
        IssueKind::SliceOutsideTrim { time: 6.0 },
    );
    assert!(matches!(
        edit(&mut ws, &[("hold_at_end", json!("yes"))]),
        Err(CommandError::InvalidValue(_))
    ));
    // A whole new kind (a paste, a kind change) is judged the same way.
    let mut bad = video();
    if let CueKind::Video { timing, .. } = &mut bad {
        timing.start_time = f64::INFINITY;
    }
    refused(
        ws.apply(set(3, CueProperty::Kind { value: bad })),
        IssueKind::InvalidTime {
            field: "start_time",
        },
    );
    assert_eq!(ws, before);
}

/// A Video cue with sound's patch, levels and audio track `edit` gives it.
fn sounding(n: u128, edit: impl Fn(&mut VideoSound)) -> Cue {
    let mut c = video_cue(n);
    if let CueKind::Video { sound, .. } = &mut c.kind {
        edit(sound);
    }
    c
}

fn sound_of(ws: &Workspace, n: u128) -> VideoSound {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Video { sound, .. } => (**sound).clone(),
        other => panic!("{other:?}"),
    }
}

fn sound_fields(value: serde_json::Value) -> CueProperty {
    let serde_json::Value::Object(value) = value else {
        panic!("an object");
    };
    CueProperty::KindFields { value }
}

/// A Video cue's sound (VID-06): its patch, levels and audio track are set, undone and saved
/// as an Audio cue's levels are, and a level outside what a cue can hold is refused on every
/// path that sets it (the fields, the whole kind, add, paste), changing nothing.
#[test]
fn a_video_cues_patch_levels_and_audio_track_are_edited_and_checked_on_every_path() {
    let mut ws = ws();
    let mut history = History::default();
    let levels = |master: f64, input: u32| {
        serde_json::json!({
            "master_db": master,
            "outputs": [{"db": 0.0, "mute": false}, {"db": -3.0, "mute": true}],
            "crosspoints": [{"input": input, "output": 0, "db": 0.0, "mute": false}],
            "gangs": []
        })
    };
    let set_sound = sound_fields(serde_json::json!({
        "patch": patch_id(1), "levels": levels(-6.0, 1), "audio_track": 2
    }));
    assert!(history.execute(&mut ws, set(1, set_sound)).unwrap());
    let stored = sound_of(&ws, 1);
    assert_eq!((stored.patch, stored.audio_track), (Some(patch_id(1)), 2));
    assert_eq!(stored.levels.master_db, -6.0);
    assert!(stored.levels.outputs[1].mute);
    // Saved and loaded with the show.
    let saved = save_show(&ws).unwrap();
    assert_eq!(sound_of(&load_show(&saved).unwrap().workspace, 1), stored);
    // "none" is a patch choice.
    let none = sound_fields(serde_json::json!({"patch": null}));
    assert!(history.execute(&mut ws, set(1, none)).unwrap());
    assert_eq!(sound_of(&ws, 1).patch, None);
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(sound_of(&ws, 1), stored);
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(sound_of(&ws, 1), VideoSound::default());

    // A level that is not a number a cue can hold, on every path.
    let before = ws.clone();
    let bad = || {
        sounding(20, |s| {
            s.levels.master_db = f64::NAN;
        })
    };
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let refused = |r: Result<Inverse, CommandError>| {
        assert!(matches!(r, Err(CommandError::InvalidCue(_))), "{r:?}");
    };
    refused(ws.apply(Command::AddCue {
        at: at.clone(),
        cue: bad(),
        auto_number: false,
    }));
    refused(ws.apply(Command::Paste {
        at,
        cues: vec![cue(21, group(vec![bad()]))],
    }));
    refused(ws.apply(set(1, CueProperty::Kind { value: bad().kind })));
    let from_no_channel = sound_fields(serde_json::json!({"levels": levels(0.0, 64)}));
    assert!(ws.apply(set(1, from_no_channel)).is_err());
    let negative = sound_fields(serde_json::json!({"audio_track": -1}));
    assert!(ws.apply(set(1, negative)).is_err());
    assert_eq!(ws, before);
}

/// Flows 2 and 3 of the clock (QLab 5 manual p. 211): a new Video cue follows the video clock;
/// the audio clock is set by its field, undone, saved and reopened, copied and pasted (as a
/// paste and as a clipboard paste) unchanged; a file without the key opens on the video clock;
/// a value that is neither is refused by the field, a client message and a file alike.
#[test]
fn a_video_cues_clock_is_set_undone_saved_reopened_and_pasted_and_a_file_without_it_loads_the_default()
 {
    let mut ws = ws();
    let mut history = History::default();
    assert_eq!(sound_of(&ws, 1).clock, VideoClock::Video, "a new cue");
    let audio = sound_fields(serde_json::json!({"clock": "audio"}));
    assert!(history.execute(&mut ws, set(1, audio)).unwrap());
    assert_eq!(sound_of(&ws, 1).clock, VideoClock::Audio);
    assert_eq!(sound_of(&ws, 2).clock, VideoClock::Video, "only that cue");
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(sound_of(&ws, 1).clock, VideoClock::Video, "undo");
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(sound_of(&ws, 1).clock, VideoClock::Audio, "redo");

    // Saved as `"clock": "audio"` and reopened.
    let saved = save_show(&ws).unwrap();
    assert!(saved.contains("\"clock\": \"audio\""), "{saved}");
    let reopened = load_show(&saved).unwrap();
    assert!(reopened.warnings.is_empty(), "{:?}", reopened.warnings);
    assert_eq!(sound_of(&reopened.workspace, 1).clock, VideoClock::Audio);

    // Copied and pasted, both ways a copy is pasted.
    let copy = ws.find_cue(cue_id(1)).unwrap().clone();
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let mut pasted = copy.clone();
    pasted.id = cue_id(40);
    ws.apply(Command::Paste {
        at: at.clone(),
        cues: vec![pasted],
    })
    .unwrap();
    assert_eq!(sound_of(&ws, 40).clock, VideoClock::Audio, "paste");
    let clipboard = Command::PasteClipboard {
        at: at.clone(),
        cues: vec![copy],
        source_dir: None,
        keep_timecode: false,
    }
    .prepare(
        &ws,
        &MediaPaths {
            show_dir: None,
            style: PathStyle::Posix,
        },
        &mut || cue_id(41),
    )
    .unwrap();
    ws.apply(clipboard).unwrap();
    assert_eq!(
        sound_of(&ws, 41).clock,
        VideoClock::Audio,
        "clipboard paste"
    );

    // A file that has no key: the video clock, with no warning.
    let mut doc: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let kind = doc
        .pointer_mut("/workspace/cue_lists/0/cues/0/kind")
        .unwrap();
    assert_eq!(kind["clock"], "audio");
    kind.as_object_mut().unwrap().remove("clock");
    let without = load_show(&doc.to_string()).unwrap();
    assert!(without.warnings.is_empty(), "{:?}", without.warnings);
    assert_eq!(sound_of(&without.workspace, 1).clock, VideoClock::Video);

    // Neither clock: refused by the field, in a new cue sent by a client, and in a file.
    let before = ws.clone();
    for bad in [
        serde_json::json!("display"),
        serde_json::json!(1),
        serde_json::Value::Null,
    ] {
        let r = ws.apply(set(1, sound_fields(serde_json::json!({ "clock": bad }))));
        assert!(
            matches!(r, Err(CommandError::InvalidValue(_))),
            "{bad}: {r:?}"
        );
        let mut file = doc.clone();
        file.pointer_mut("/workspace/cue_lists/0/cues/0/kind")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("clock".into(), bad.clone());
        assert!(load_show(&file.to_string()).is_err(), "{bad}: a file");
        let mut kind = serde_json::to_value(video()).unwrap();
        kind["clock"] = bad.clone();
        assert!(
            serde_json::from_value::<CueKind>(kind).is_err(),
            "{bad}: a kind a client sends"
        );
    }
    assert_eq!(ws, before);
}

/// A Video cue's patch counts as a use of it: the patch cannot be removed while the cue names
/// it, and a cue pasted from a workspace with other patches takes this one's first ("none"
/// stays none).
#[test]
fn a_video_cues_patch_keeps_it_from_removal_and_a_paste_repairs_it() {
    let mut ws = workspace(vec![
        cue(1, CueKind::Memo),
        sounding(7, |s| s.patch = Some(patch_id(1))),
    ]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let removed = ws.clone().apply(Command::RemovePatch {
        id: patch_id(1),
        even_if_used: false,
    });
    assert!(
        matches!(removed, Err(CommandError::PatchInUse { cue, .. }) if cue == cue_id(7)),
        "{removed:?}"
    );
    let paths = MediaPaths {
        show_dir: None,
        style: PathStyle::Posix,
    };
    let mut next = 600;
    let Command::Paste { cues, .. } = (Command::PasteClipboard {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cues: vec![
            sounding(30, |s| s.patch = Some(patch_id(55))),
            sounding(31, |s| s.patch = None),
        ],
        source_dir: None,
        keep_timecode: false,
    })
    .prepare(&ws, &paths, &mut || {
        next += 1;
        cue_id(next)
    })
    .unwrap() else {
        panic!()
    };
    assert_eq!(cues[0].kind.sound_patch(), Some(patch_id(1)));
    assert_eq!(cues[1].kind.sound_patch(), None);
}

/// A lowered volume limit brings a Video cue's levels within it, as an Audio cue's.
#[test]
fn a_volume_limit_applies_to_a_video_cues_levels() {
    let mut ws = workspace(vec![sounding(1, |s| s.levels.master_db = 6.0)]);
    let mut limits = ws.settings.limits();
    limits.max_db = 0.0;
    let clamps = ws.limit_clamps(limits);
    assert_eq!(clamps.len(), 1, "{clamps:?}");
    for c in clamps {
        ws.apply(c).unwrap();
    }
    assert_eq!(sound_of(&ws, 1).levels.master_db, 0.0);
}

/// Gangs, Set Default Levels and Paste Cue Properties' Levels reach the engine as a cue's whole
/// `levels` (the app works out what a gang moves): a Video cue takes them through the Audio
/// cue's edit. A ganged drag is one undo step, levels go from a Video cue to an Audio cue and
/// back unchanged, and gangs a cue cannot hold are refused on both kinds alike.
#[test]
fn ganged_default_and_pasted_levels_are_a_video_cues_as_an_audio_cues() {
    use serde_json::json;
    let mut ws = ws();
    let mut history = History::default();
    let levels = |outputs_db: f64, gangs: serde_json::Value| {
        sound_fields(json!({"levels": {
            "master_db": -3.0,
            "outputs": [{"db": outputs_db, "mute": false}, {"db": outputs_db, "mute": true}],
            "crosspoints": [
                {"input": 0, "output": 0, "db": 0.0, "mute": false},
                {"input": 1, "output": 1, "db": -6.0, "mute": false}],
            "gangs": gangs}}))
    };
    let levels_of = |ws: &Workspace, n: u128| {
        let kind = &ws.find_cue(cue_id(n)).unwrap().kind;
        kind.levels().unwrap().clone()
    };
    // Two outputs ganged, then dragged together: every step moves both, and one undo puts
    // the whole drag back.
    let gang = json!([[0, 1]]);
    assert!(
        history
            .execute(&mut ws, set(1, levels(0.0, gang.clone())))
            .unwrap()
    );
    assert_eq!(levels_of(&ws, 1).gangs, vec![vec![0, 1]]);
    let ganged = ws.clone();
    for step in 1..=20 {
        let drag = set(1, levels(-f64::from(step), gang.clone()));
        history
            .execute_coalescing(&mut ws, drag, Some("levels:1"))
            .unwrap();
    }
    let dragged = levels_of(&ws, 1);
    assert_eq!(
        (dragged.outputs[0].db, dragged.outputs[1].db),
        (-20.0, -20.0)
    );
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, ganged);
    assert!(history.redo(&mut ws).unwrap());
    // Pasted onto an Audio cue, and from it onto another Video cue: the same levels, gang,
    // mutes and routing, and they are saved with the show.
    let paste = |from: &CueLevels| sound_fields(json!({"levels": from}));
    ws.apply(set(3, paste(&dragged))).unwrap();
    assert_eq!(levels_of(&ws, 3), dragged);
    let from_audio = levels_of(&ws, 3);
    ws.apply(set(2, paste(&from_audio))).unwrap();
    assert_eq!(levels_of(&ws, 2), dragged);
    let saved = save_show(&ws).unwrap();
    assert_eq!(levels_of(&load_show(&saved).unwrap().workspace, 2), dragged);
    // Set to the default levels (a new Audio cue's): the gang goes with the rest.
    let CueKind::Audio {
        levels: default, ..
    } = audio()
    else {
        panic!()
    };
    let undo = ws.apply(set(1, paste(&default))).unwrap();
    assert_eq!(levels_of(&ws, 1), *default);
    ws.apply(undo).unwrap();
    assert_eq!(levels_of(&ws, 1), dragged);
    // Gangs a cue cannot hold (empty, an output no patch has, an output in two gangs) are
    // refused on a Video cue as on an Audio cue, changing nothing.
    let before = ws.clone();
    for bad in [
        json!([[]]),
        json!([[0, 4096]]),
        json!([[0, 0]]),
        json!([[0], [0, 1]]),
    ] {
        for n in [1, 3] {
            let refused = ws.apply(set(n, levels(0.0, bad.clone())));
            assert!(refused.is_err(), "cue {n} took gangs {bad}");
        }
    }
    assert_eq!(ws, before);
}

/// A Fade cue's gangs (QLab 5 manual p. 200) go in with its levels as an Audio cue's do: set,
/// undone and saved with the show; gangs a cue cannot hold are refused on a Fade as on an Audio
/// cue, changing nothing.
#[test]
fn a_fade_cues_gangs_are_set_undone_saved_and_refused_as_an_audio_cues() {
    use serde_json::json;
    let mut ws = ws();
    ws.apply(Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 3,
        },
        cue: cue(4, fade(3)),
        auto_number: false,
    })
    .unwrap();
    let levels = |gangs: serde_json::Value| {
        sound_fields(json!({"levels": {
            "master_db": null, "output_db": [-6.0, -6.0], "crosspoints": [], "gangs": gangs}}))
    };
    let gangs_of = |ws: &Workspace| match &ws.find_cue(cue_id(4)).unwrap().kind {
        CueKind::Fade { levels, .. } => *levels.gangs.clone(),
        other => panic!("{other:?}"),
    };
    let undo = ws.apply(set(4, levels(json!([[0, 1]])))).unwrap();
    assert_eq!(gangs_of(&ws), vec![vec![0, 1]]);
    let saved = save_show(&ws).unwrap();
    assert_eq!(
        gangs_of(&load_show(&saved).unwrap().workspace),
        vec![vec![0, 1]]
    );
    let ganged = ws.clone();
    ws.apply(undo).unwrap();
    assert_eq!(gangs_of(&ws), Vec::<Vec<u32>>::new());
    // No gangs: none written, so a show without them saves as it did.
    let text: serde_json::Value = serde_json::from_str(&save_show(&ws).unwrap()).unwrap();
    let fade_levels = &text["workspace"]["cue_lists"][0]["cues"][3]["kind"]["levels"];
    assert!(fade_levels.is_object() && fade_levels.get("gangs").is_none());
    for bad in [
        json!([[]]),
        json!([[0, 4096]]),
        json!([[0, 0]]),
        json!([[0], [0, 1]]),
    ] {
        assert!(
            ganged.clone().apply(set(4, levels(bad.clone()))).is_err(),
            "the Fade took gangs {bad}"
        );
    }
}

fn fade_geometry(ws: &Workspace, n: u128) -> FadeGeometry {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Fade { geometry, .. } => **geometry,
        other => panic!("{other:?}"),
    }
}

/// A Fade cue's picture values (VID-05) are kind fields under `geometry`: a tick or a value is
/// set alone (a part of a pair too), so two edits sent before either is answered both hold;
/// each is undone and redone.
#[test]
fn a_fade_cues_picture_values_are_set_in_parts_undone_and_redone() {
    use serde_json::json;
    let mut ws = ws();
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 3,
    };
    ws.apply(Command::AddCue {
        at,
        cue: cue(4, fade(1)),
        auto_number: false,
    })
    .unwrap();
    let untick = ws
        .apply(set(
            4,
            fields(&[("geometry", json!({"fade_opacity": true, "opacity": 0.0}))]),
        ))
        .unwrap();
    let unmove = ws
        .apply(set(
            4,
            fields(&[("geometry", json!({"translation": {"x": 120.5}}))]),
        ))
        .unwrap();
    let g = fade_geometry(&ws, 4);
    assert!(g.fade_opacity && !g.fade_translation);
    assert_eq!(g.opacity, 0.0);
    assert_eq!(g.translation, Pair { x: 120.5, y: 0.0 });
    // Undone in turn: each puts back what it changed.
    ws.apply(unmove).unwrap();
    let u = fade_geometry(&ws, 4);
    assert!(u.fade_opacity);
    assert_eq!((u.opacity, u.translation.x), (0.0, 0.0));
    let retick = ws.apply(untick).unwrap();
    assert_eq!(fade_geometry(&ws, 4), FadeGeometry::default());
    ws.apply(retick).unwrap();
    assert!(fade_geometry(&ws, 4).fade_opacity);
    // An unknown part, or a value of the wrong type, is refused.
    for bad in [
        json!({"blur": 1}),
        json!({"translation": {"z": 1}}),
        json!({"fade_scale": "yes"}),
    ] {
        assert!(
            matches!(
                ws.apply(set(4, fields(&[("geometry", bad.clone())]))),
                Err(CommandError::InvalidValue(_))
            ),
            "{bad}"
        );
    }
}

/// A Fade cue's picture values out of range are refused on every path that makes or changes
/// one: its fields, a new cue, a paste, a clipboard paste and a kind change.
#[test]
fn every_path_refuses_a_fade_cues_picture_values_out_of_range() {
    use serde_json::json;
    let mut ws = ws();
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    ws.apply(Command::AddCue {
        at: at.clone(),
        cue: cue(4, fade(1)),
        auto_number: false,
    })
    .unwrap();
    let before = ws.clone();
    for (value, field) in [
        (json!({"opacity": 1.5}), "geometry.opacity"),
        (json!({"opacity": -0.1}), "geometry.opacity"),
        (
            json!({"translation": {"x": 70000}}),
            "geometry.translation.x",
        ),
        (json!({"scale": {"y": -101}}), "geometry.scale.y"),
        (json!({"rotation": 100_001}), "geometry.rotation"),
        (
            json!({"orientation": {"w": 0.5, "x": 0, "y": 0, "z": 0}}),
            "geometry.orientation",
        ),
    ] {
        refused_value(ws.apply(set(4, fields(&[("geometry", value)]))), field);
    }
    let bad = || {
        let mut c = cue(10, fade(1));
        if let CueKind::Fade { geometry, .. } = &mut c.kind {
            geometry.scale.x = 1e9;
        }
        c
    };
    refused_value(
        ws.apply(Command::AddCue {
            at: at.clone(),
            cue: bad(),
            auto_number: false,
        }),
        "geometry.scale.x",
    );
    refused_value(
        ws.apply(Command::Paste {
            at: at.clone(),
            cues: vec![cue(11, group(vec![bad()]))],
        }),
        "geometry.scale.x",
    );
    let pasted = Command::PasteClipboard {
        at,
        cues: vec![bad()],
        source_dir: None,
        keep_timecode: false,
    }
    .prepare(
        &ws,
        &MediaPaths {
            show_dir: None,
            style: PathStyle::Posix,
        },
        &mut || cue_id(500),
    )
    .unwrap();
    refused_value(ws.apply(pasted), "geometry.scale.x");
    refused_value(
        ws.apply(set(3, CueProperty::Kind { value: bad().kind })),
        "geometry.scale.x",
    );
    assert_eq!(ws, before);
}

/// A Fade's path (#870, Q874, Q877): a setting may be sent alone and is one undo step; more
/// than 1000 points, a value past the path's limit or a merge past 100 % is refused on every
/// path that makes or changes a Fade, and nothing changes.
#[test]
fn a_fades_path_is_edited_by_its_parts_and_refused_past_its_limits_on_every_path() {
    use serde_json::json;
    let mut ws = ws();
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    ws.apply(Command::AddCue {
        at: at.clone(),
        cue: cue(4, fade(1)),
        auto_number: false,
    })
    .unwrap();
    let path = |ws: &Workspace| match &ws.find_cue(cue_id(4)).unwrap().kind {
        CueKind::Fade { path, .. } => (**path).clone(),
        other => panic!("{other:?}"),
    };
    assert!(path(&ws).points.is_empty(), "a new path has no points");
    let points = json!([{"x": 0, "y": 0}, {"x": 300, "y": 0}, {"x": 300, "y": 100}]);
    ws.apply(set(
        4,
        fields(&[("path", json!({"on": true, "points": points}))]),
    ))
    .unwrap();
    let undo = ws
        .apply(set(4, fields(&[("path", json!({"smooth": true}))])))
        .unwrap();
    let p = path(&ws);
    assert!(
        p.on && p.smooth && p.points.len() == 3,
        "the other parts kept"
    );
    ws.apply(undo).unwrap();
    assert!(!path(&ws).smooth);
    let before = ws.clone();
    let many: Vec<_> = (0..=MAX_PATH_POINTS)
        .map(|i| json!({"x": i, "y": 0}))
        .collect();
    for (value, field) in [
        (json!({"points": many}), "path.points"),
        (
            json!({"points": [{"x": 0, "y": 0}, {"x": 1e8, "y": 0}]}),
            "path.points",
        ),
        (json!({"merge": 1.5}), "path.merge"),
        (json!({"width": 0}), "path.width"),
    ] {
        refused_value(ws.apply(set(4, fields(&[("path", value)]))), field);
    }
    let bad = || {
        let mut c = cue(10, fade(1));
        if let CueKind::Fade { path, .. } = &mut c.kind {
            path.points = vec![Pair { x: 0.0, y: 0.0 }; MAX_PATH_POINTS + 1];
        }
        c
    };
    refused_value(
        ws.apply(Command::AddCue {
            at: at.clone(),
            cue: bad(),
            auto_number: false,
        }),
        "path.points",
    );
    refused_value(
        ws.apply(Command::Paste {
            at: at.clone(),
            cues: vec![bad()],
        }),
        "path.points",
    );
    refused_value(
        ws.apply(set(3, CueProperty::Kind { value: bad().kind })),
        "path.points",
    );
    assert_eq!(ws, before);
}

// ---------------------------------------------------------------------------------------------
// Text cues (CT-05): their text and style are fields of the kind, edited and checked as a Video
// cue's geometry is, on every path that makes or changes one.

fn text_ws() -> Workspace {
    let mut ws = workspace(vec![cue(1, text()), cue(2, text()), cue(3, audio())]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    ws
}

fn style(ws: &Workspace, n: u128) -> TextStyle {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Text { style, .. } => (**style).clone(),
        other => panic!("{other:?}"),
    }
}

fn bad_text(n: u128, edit: impl Fn(&mut TextStyle)) -> Cue {
    let mut c = cue(n, text());
    if let CueKind::Text { style, .. } = &mut c.kind {
        edit(style);
    }
    c
}

/// "Edit the text, style" flow's model half: each field is an edit of its own, one undo step
/// each, redone, and the value a cue has already is no edit.
#[test]
fn a_text_cues_text_and_style_are_set_one_field_at_a_time_undone_and_redone() {
    use serde_json::json;
    let mut ws = text_ws();
    let mut history = History::default();
    assert_eq!(style(&ws, 1), TextStyle::default());
    let edits = [
        ("text", json!("Line one\nLine two")),
        ("font", json!("Menlo-Regular")),
        ("font_size", json!(96.0)),
        ("text_colour", json!("#ff8800")),
        ("background", json!("#101010")),
        ("align", json!("right")),
        ("width", json!(600.0)),
        ("line_spacing", json!(1.5)),
    ];
    for (field, value) in &edits {
        assert!(
            history
                .execute(&mut ws, set(1, fields(&[(field, value.clone())])))
                .unwrap(),
            "{field}"
        );
    }
    let s = style(&ws, 1);
    assert_eq!(s.text, "Line one\nLine two");
    assert_eq!(s.font, "Menlo-Regular");
    assert_eq!((s.font_size, s.line_spacing), (96.0, 1.5));
    assert_eq!(s.text_colour, "#ff8800");
    assert_eq!(s.background.as_deref(), Some("#101010"));
    assert_eq!((s.align, s.width), (TextAlign::Right, Some(600.0)));
    assert!(
        !history
            .execute(&mut ws, set(1, fields(&[("width", json!(600.0))])))
            .unwrap(),
        "the same width is no edit"
    );
    // A width of null is automatic again, a background of null is none.
    history
        .execute(&mut ws, set(1, fields(&[("width", json!(null))])))
        .unwrap();
    history
        .execute(&mut ws, set(1, fields(&[("background", json!(null))])))
        .unwrap();
    assert_eq!(
        (style(&ws, 1).width, style(&ws, 1).background),
        (None, None)
    );
    // One undo step per edit, back to the start and forward again.
    for _ in 0..edits.len() + 2 {
        assert!(history.undo(&mut ws).unwrap());
    }
    assert_eq!(style(&ws, 1), TextStyle::default());
    for _ in 0..edits.len() + 2 {
        assert!(history.redo(&mut ws).unwrap());
    }
    assert_eq!(style(&ws, 1).align, TextAlign::Right);
    assert_eq!(
        style(&ws, 2),
        TextStyle::default(),
        "the other cue is untouched"
    );
}

/// A Text cue's geometry and stage are a Video cue's: the same fields, limits and refusals.
#[test]
fn a_text_cues_geometry_and_stage_are_edited_as_a_video_cues_are() {
    use serde_json::json;
    let mut ws = text_ws();
    ws.apply(set(
        1,
        fields(&[("opacity", json!(0.4)), ("layer", json!(7))]),
    ))
    .unwrap();
    ws.apply(set(
        1,
        fields(&[
            ("fill_stage", json!(false)),
            ("translation", json!({"x": 10.0})),
            ("scale", json!({"x": 2.0, "y": 2.0})),
        ]),
    ))
    .unwrap();
    match &ws.find_cue(cue_id(1)).unwrap().kind {
        CueKind::Text { geometry, .. } => {
            assert_eq!((geometry.opacity, geometry.layer), (0.4, 7));
            assert!(!geometry.fill_stage);
            assert_eq!(geometry.translation.x, 10.0);
            assert_eq!(geometry.scale.x, 2.0);
        }
        other => panic!("{other:?}"),
    }
    refused_value(
        ws.apply(set(1, fields(&[("opacity", json!(3.0))]))),
        "opacity",
    );
    ws.apply(set(
        1,
        CueProperty::Stage {
            value: Some(stage_id(9)),
        },
    ))
    .unwrap();
    // A field a Video cue has and a Text cue has not is refused.
    assert!(
        ws.apply(set(1, fields(&[("hold_at_end", json!(true))])))
            .is_err()
    );
}

/// Every limit of the text and style applies on every path that makes or changes a Text cue:
/// add, paste, clipboard paste, kind change, the fields alone.
#[test]
fn every_path_that_makes_a_text_cue_refuses_a_bad_text_or_style() {
    use serde_json::json;
    type Edit = Box<dyn Fn(&mut TextStyle)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "text",
            Box::new(|s| s.text = "x".repeat(MAX_TEXT_CUE_BYTES + 1)),
        ),
        ("font", Box::new(|s| s.font = String::new())),
        ("font_size", Box::new(|s| s.font_size = 5000.0)),
        ("font_size", Box::new(|s| s.font_size = f64::NAN)),
        ("text_colour", Box::new(|s| s.text_colour = "red".into())),
        (
            "background",
            Box::new(|s| s.background = Some("#12".into())),
        ),
        ("align", Box::new(|s| s.align = TextAlign::Invalid)),
        ("width", Box::new(|s| s.width = Some(0.0))),
        ("width", Box::new(|s| s.width = Some(-4.0))),
        ("width", Box::new(|s| s.width = Some(f64::INFINITY))),
        ("line_spacing", Box::new(|s| s.line_spacing = 0.0)),
    ];
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let mut ws = text_ws();
    let before = ws.clone();
    for (field, edit) in &cases {
        let bad = || bad_text(10, edit);
        refused_value(
            ws.apply(Command::AddCue {
                at: at.clone(),
                cue: bad(),
                auto_number: false,
            }),
            field,
        );
        refused_value(
            ws.apply(Command::Paste {
                at: at.clone(),
                cues: vec![cue(11, group(vec![bad()]))],
            }),
            field,
        );
        let pasted = Command::PasteClipboard {
            at: at.clone(),
            cues: vec![bad()],
            source_dir: None,
            keep_timecode: false,
        }
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: None,
                style: PathStyle::Posix,
            },
            &mut || cue_id(500),
        )
        .unwrap();
        refused_value(ws.apply(pasted), field);
        refused_value(
            ws.apply(set(1, CueProperty::Kind { value: bad().kind })),
            field,
        );
        assert_eq!(ws, before, "{field}");
    }
    // The fields alone, as the app sends them.
    for (field, value) in [
        ("text", json!("a\u{0}b")),
        ("font_size", json!(0.5)),
        ("text_colour", json!("#12345")),
        ("width", json!(0.0)),
        ("width", json!(-600.0)),
        ("line_spacing", json!(99.0)),
    ] {
        refused_value(ws.apply(set(1, fields(&[(field, value)]))), field);
    }
    // A width of the wrong type or an alignment that is not ours is refused too.
    assert!(
        ws.apply(set(1, fields(&[("width", json!("wide"))])))
            .is_err()
    );
    assert!(ws.apply(set(1, fields(&[("align", json!(5))]))).is_err());
    assert_eq!(ws, before);
}

/// "Restyle a range of a Text cue" flow's model half: the words and their styled parts are set
/// together, one undo step, undone and redone; another field keeps them; new words without parts
/// are plain (an OSC peer's), and the undo of that brings the parts back.
#[test]
fn a_text_cues_styled_parts_go_with_its_words_and_plain_words_drop_them() {
    use serde_json::json;
    let mut ws = text_ws();
    let mut history = History::default();
    let bold = json!([{"start": 0, "length": 4, "font": "Helvetica", "font_size": 96.0}]);
    history
        .execute(
            &mut ws,
            set(
                1,
                fields(&[("text", json!("Look here")), ("runs", bold.clone())]),
            ),
        )
        .unwrap();
    let s = style(&ws, 1);
    assert_eq!(s.text, "Look here");
    assert_eq!(
        s.runs,
        [TextRun {
            start: 0,
            length: 4,
            font: Some("Helvetica".into()),
            font_size: Some(96.0),
            ..TextRun::default()
        }]
    );
    // The parts alone, with the words as they are.
    let underlined = json!([{"start": 5, "length": 4, "underline": true}]);
    history
        .execute(&mut ws, set(1, fields(&[("runs", underlined)])))
        .unwrap();
    assert!(style(&ws, 1).runs[0].underline);
    history
        .execute(&mut ws, set(1, fields(&[("font_size", json!(40.0))])))
        .unwrap();
    assert_eq!(style(&ws, 1).runs.len(), 1, "another field keeps them");
    history
        .execute(&mut ws, set(1, fields(&[("text", json!("Other"))])))
        .unwrap();
    assert!(style(&ws, 1).runs.is_empty(), "new words alone are plain");
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(style(&ws, 1).text, "Look here");
    assert!(
        style(&ws, 1).runs[0].underline,
        "undo brings the parts back"
    );
    assert!(history.undo(&mut ws).unwrap());
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(style(&ws, 1).runs[0].font.as_deref(), Some("Helvetica"));
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(style(&ws, 1), TextStyle::default());
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(style(&ws, 1).runs[0].font_size, Some(96.0));
    // The same words without parts is no edit: they keep theirs.
    assert!(
        !history
            .execute(&mut ws, set(1, fields(&[("text", json!("Look here"))])))
            .unwrap()
    );
    assert_eq!(style(&ws, 1).runs.len(), 1);
}

/// Every limit of a Text cue's styled parts applies on every path that makes or changes one:
/// add, paste, clipboard paste, kind change and the fields alone.
#[test]
fn every_path_that_makes_a_text_cue_refuses_bad_styled_parts() {
    use serde_json::json;
    type Edit = Box<dyn Fn(&mut TextStyle)>;
    let part = |start, length| TextRun {
        start,
        length,
        underline: true,
        ..TextRun::default()
    };
    let cases: Vec<Edit> = vec![
        Box::new(move |s| s.runs = vec![part(2, 10)]),
        Box::new(move |s| s.runs = vec![part(0, 0)]),
        Box::new(move |s| s.runs = vec![part(0, 3), part(2, 1)]),
        Box::new(move |s| {
            s.text = "\u{1F3AD}".into();
            s.runs = vec![part(0, 1)];
        }),
        Box::new(move |s| {
            s.text = "x".repeat(MAX_TEXT_RUNS + 1);
            s.runs = (0..=MAX_TEXT_RUNS as u32).map(|i| part(i, 1)).collect();
        }),
        Box::new(move |s| {
            s.runs = vec![TextRun {
                font_size: Some(0.0),
                ..part(0, 1)
            }]
        }),
        Box::new(move |s| {
            s.runs = vec![TextRun {
                colour: Some("blue".into()),
                ..part(0, 1)
            }]
        }),
        Box::new(move |s| {
            s.runs = vec![TextRun {
                font: Some("a\u{7}b".into()),
                ..part(0, 1)
            }]
        }),
        Box::new(|s| {
            s.runs = vec![TextRun {
                start: 0,
                length: 1,
                ..TextRun::default()
            }]
        }),
    ];
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let mut ws = text_ws();
    let before = ws.clone();
    for (i, edit) in cases.iter().enumerate() {
        let bad = || bad_text(10, edit);
        refused_value(
            ws.apply(Command::AddCue {
                at: at.clone(),
                cue: bad(),
                auto_number: false,
            }),
            "runs",
        );
        refused_value(
            ws.apply(Command::Paste {
                at: at.clone(),
                cues: vec![cue(11, group(vec![bad()]))],
            }),
            "runs",
        );
        let pasted = Command::PasteClipboard {
            at: at.clone(),
            cues: vec![bad()],
            source_dir: None,
            keep_timecode: false,
        }
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: None,
                style: PathStyle::Posix,
            },
            &mut || cue_id(500),
        )
        .unwrap();
        refused_value(ws.apply(pasted), "runs");
        refused_value(
            ws.apply(set(1, CueProperty::Kind { value: bad().kind })),
            "runs",
        );
        assert_eq!(ws, before, "case {i}");
    }
    // The parts alone, as the app sends them: past the words, or not a list of parts.
    refused_value(
        ws.apply(set(
            1,
            fields(&[("runs", json!([{"start": 3, "length": 9, "bold": true}]))]),
        )),
        "runs",
    );
    assert!(
        ws.apply(set(1, fields(&[("runs", json!("bold"))])))
            .is_err()
    );
    assert_eq!(ws, before);
}

/// An absurd width is accepted (the cue then shows broken, "invalid size"), up to the limit.
#[test]
fn an_absurd_width_is_accepted_up_to_its_limit_and_no_further() {
    use serde_json::json;
    let mut ws = text_ws();
    ws.apply(set(1, fields(&[("width", json!(1_000_000.0))])))
        .unwrap();
    assert!(style(&ws, 1).size_invalid());
    refused_value(
        ws.apply(set(1, fields(&[("width", json!(1.0e9))]))),
        "width",
    );
}
