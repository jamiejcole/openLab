// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

//! Reading QLab 5 workspace files. The refusals and the operator's choices need no QLab file
//! and run everywhere. The conversion tests read the QLab-saved workspaces in
//! `engine/fixtures/qlab/`, which are never committed (QLab may store identifiers of the Mac
//! that saved them): they are `#[ignore]`d, run with `--ignored` on a Mac that has them, and
//! fail when the folder is missing.

mod common;
#[path = "common/heap.rs"]
mod heap;

use std::path::PathBuf;

use common::*;
use openlab_core::*;
use uuid::Uuid;

fn counter() -> impl FnMut() -> Uuid {
    let mut n = 0u128;
    move || {
        n += 1;
        Uuid::from_u128(n)
    }
}

fn read(bytes: &[u8]) -> Result<QlabImport, QlabError> {
    read_qlab(bytes, &mut counter(), &mut |f| {
        f.relative
            .as_ref()
            .map(|r| MediaRef::new(format!("/q/{r}")))
    })
}

// ---- Refusals: no QLab file needed ------------------------------------------------------------

/// A minimal binary plist: a dictionary of ASCII keys to ASCII values (enough to stand for a
/// keyed archive's top level).
fn bplist_dict(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let ascii = |s: &str| {
        let mut o = vec![0x50 | s.len() as u8];
        o.extend_from_slice(s.as_bytes());
        o
    };
    let n = pairs.len();
    let mut dict = vec![0xD0 | n as u8];
    for i in 0..n {
        dict.push((1 + i) as u8);
    }
    for i in 0..n {
        dict.push((1 + n + i) as u8);
    }
    objects.push(dict);
    for (k, _) in pairs {
        objects.push(ascii(k));
    }
    for (_, v) in pairs {
        objects.push(ascii(v));
    }
    let mut out = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    for o in &objects {
        offsets.push(out.len() as u8);
        out.extend_from_slice(o);
    }
    let table = out.len() as u64;
    out.extend_from_slice(&offsets);
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 1]);
    out.extend_from_slice(&(objects.len() as u64).to_be_bytes());
    out.extend_from_slice(&0u64.to_be_bytes());
    out.extend_from_slice(&table.to_be_bytes());
    out
}

#[test]
fn garbage_truncated_and_oversized_input_is_a_typed_refusal() {
    assert_eq!(read(b"").unwrap_err(), QlabError::NotPlist);
    assert_eq!(
        read(b"not a plist at all, just text").unwrap_err(),
        QlabError::NotPlist
    );
    let plist = bplist_dict(&[("a", "b")]);
    // A property list that is not a keyed archive.
    assert_eq!(read(&plist).unwrap_err(), QlabError::NotKeyedArchive);
    // Every truncation of it is refused, never a panic.
    for len in 0..plist.len() {
        assert!(read(&plist[..len]).is_err(), "truncated at {len}");
    }
    // Every single-byte corruption is read or refused, never a panic.
    for i in 0..plist.len() {
        let mut bad = plist.clone();
        bad[i] ^= 0xff;
        let _ = read(&bad);
    }
    let huge = vec![0u8; MAX_QLAB_FILE_BYTES + 1];
    assert_eq!(read(&huge).unwrap_err(), QlabError::TooLarge("file"));
}

/// The fuzz seed: a small keyed archive shaped like a QLab workspace, written by a script, not
/// by QLab.
const SEED: &[u8] = include_bytes!("../../../fuzz/qlab-seeds/shaped-like-qlab.bin");

#[test]
fn every_truncation_and_corruption_of_a_workspace_archive_is_read_or_refused() {
    let import = read(SEED).unwrap();
    assert_eq!(import.workspace.cues().count(), 5);
    assert_eq!(import.report.unsupported.len(), 1);
    let places: Vec<_> = (0..SEED.len()).collect();
    on_every_processor(&places, |&at| {
        assert!(read(&SEED[..at]).is_err(), "truncated at {at}");
        for flip in [0x01, 0xff] {
            let mut bad = SEED.to_vec();
            bad[at] ^= flip;
            if let Ok(import) = read(&bad) {
                let (ws, _) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
                load_show(&save_show(&ws).unwrap()).unwrap();
            }
        }
    });
}

#[test]
fn a_plist_whose_counts_point_outside_the_file_is_refused() {
    let mut plist = bplist_dict(&[("a", "b")]);
    let n = plist.len();
    // Object count far beyond the file.
    plist[n - 24..n - 16].copy_from_slice(&u64::MAX.to_be_bytes());
    assert_eq!(
        read(&plist).unwrap_err(),
        QlabError::Damaged("object count")
    );
}

#[test]
fn qlab_errors_say_which_refusal_it_is() {
    // The engine turns these into distinct protocol codes; the messages name the version.
    assert!(QlabError::TooOld("4.6".into()).to_string().contains("4.6"));
    assert!(QlabError::TooNew("6.0".into()).to_string().contains("6.0"));
}

// ---- Hostile files built in code: bounded work and memory ------------------------------------

use heap::peak_mib;

use common::qlab_archive::{Archive, V, cue as qcue, qlab_file, qlab_file_with};

fn memo(a: &mut Archive, id: &str, fields: &[(&str, V)]) -> V {
    qcue(a, "MemoCue", id, fields)
}

/// A workspace whose one cue list holds `cues`, made by `make` in the cue-list archive.
fn one_list(make: impl FnOnce(&mut Archive) -> Vec<V>) -> Vec<u8> {
    let mut cues = Archive::new();
    let list = make(&mut cues);
    qlab_file("hostile", Archive::new(), None, cues, vec![("Main", list)])
}

#[test]
fn a_shared_megabyte_string_is_not_copied_into_every_cue_number_or_dictionary_key() {
    let mut top = Archive::new();
    let huge = top.string(&"k".repeat(1 << 20));
    let entries: Vec<(V, V)> = (0..100).map(|_| (huge, V::Int(1))).collect();
    let general = top.dict(&entries);
    let settings = top.dict_str(&[("General", general)]);
    let mut cues = Archive::new();
    let number = cues.string(&"9".repeat(1 << 20));
    let list = (0..40)
        .map(|i| memo(&mut cues, &format!("m{i}"), &[("number", number)]))
        .collect();
    let file = qlab_file("hostile", top, Some(settings), cues, vec![("Main", list)]);
    assert!(file.len() < 3 << 20);
    let (import, peak) = peak_mib(|| read(&file));
    let import = import.unwrap();
    assert!(peak < 16, "{peak} MiB for a {} KiB file", file.len() >> 10);
    assert_eq!(import.workspace.cues().count(), 40);
    for c in import.workspace.cues() {
        assert!(c.number.as_ref().unwrap().len() <= 1024);
    }
    assert!(
        import
            .report
            .notes
            .iter()
            .any(|n| n.kind == QlabNoteKind::Truncated)
    );
}

#[test]
fn shared_notes_past_what_a_show_file_holds_are_refused_not_kept() {
    // 1100 Memos sharing one 64,000-byte notes string: 70 MB kept from a small file.
    let file = one_list(|a| {
        let notes = a.string(&"n".repeat(64_000));
        (0..1100)
            .map(|i| memo(a, &format!("m{i}"), &[("notes", notes)]))
            .collect()
    });
    assert!(file.len() < 256 << 10);
    let (result, peak) = peak_mib(|| read(&file));
    assert_eq!(result.err(), Some(QlabError::TooLarge("workspace")));
    assert!(peak < 96, "{peak} MiB");
}

#[test]
fn a_workspace_whose_show_file_would_pass_the_limit_is_refused() {
    // Kept small, but each control character is six bytes in the show file: 200 cues of
    // 64,000 make 77 MB.
    let file = one_list(|a| {
        let notes = a.string(&"\u{1}".repeat(64_000));
        (0..200)
            .map(|i| memo(a, &format!("m{i}"), &[("notes", notes)]))
            .collect()
    });
    assert_eq!(read(&file).err(), Some(QlabError::TooLarge("workspace")));
}

#[test]
fn a_workspace_whose_snapshot_would_pass_the_server_frame_limit_is_refused() {
    // 600 Memos sharing one 64,000-byte notes string: about 36 MiB of JSON, under the show-file
    // limit but past what one message to the app holds.
    let file = one_list(|a| {
        let notes = a.string(&"n".repeat(64_000));
        (0..600)
            .map(|i| memo(a, &format!("m{i}"), &[("notes", notes)]))
            .collect()
    });
    assert!(file.len() < 160 << 10, "{} bytes", file.len());
    assert_eq!(read(&file).err(), Some(QlabError::TooLarge("workspace")));
}

#[test]
fn fade_curve_shapes_and_domains_convert_and_out_of_range_ones_become_the_default() {
    // A Fade's shapes as QLab stores them: type, parameter and points with the ends included.
    fn shape(a: &mut Archive, kind: i64, parameter: f64, points: &[(f64, f64)]) -> V {
        let entries: Vec<V> = points
            .iter()
            .map(|(t, v)| a.object("FadeShapeEntry", &[("t", V::Real(*t)), ("v", V::Real(*v))]))
            .collect();
        let entries = a.array(&entries);
        a.object(
            "FadeShape",
            &[
                ("type", V::Int(kind)),
                ("curveParameter", V::Real(parameter)),
                ("shapeEntries", entries),
            ],
        )
    }
    fn fade_cue(a: &mut Archive, n: &str, domain: i64, up: V, down: V) -> V {
        let shapes = a.object(
            "FadeShapesFunction",
            &[("upShape", up), ("downShape", down)],
        );
        let fade = a.object("FadeFunction", &[("shapes", shapes)]);
        let number = a.string(n);
        qcue(
            a,
            "FadeCue",
            n,
            &[
                ("number", number),
                ("audioDomain", V::Int(domain)),
                ("fade", fade),
            ],
        )
    }
    let file = one_list(|a| {
        let up = shape(a, 0, 1.0, &[(0.0, 0.0), (0.2, 0.5), (0.7, 0.9), (1.0, 1.0)]);
        let down = shape(a, 3, 1.0, &[(0.0, 1.0), (0.4, 0.2), (1.0, 0.0)]);
        let exact = fade_cue(a, "1", 1, up, down);
        let up = shape(a, 2, 3.5, &[(0.0, 0.0), (1.0, 1.0)]);
        let down = shape(a, 0, 1.0, &[(0.0, 1.0), (0.5, 1.5), (1.0, 0.0)]);
        let high = fade_cue(a, "2", 2, up, down);
        let many: Vec<(f64, f64)> = (0..70).map(|i| (f64::from(i) / 70.0, 0.5)).collect();
        let up = shape(a, 0, 1.0, &many);
        let down = shape(a, 1, 1.0, &[]);
        let too_many = fade_cue(a, "3", 0, up, down);
        let up = shape(a, 2, 500.0, &[]);
        let down = shape(a, 1, 1.0, &[]);
        let parameter = fade_cue(a, "4", 9, up, down);
        let up = shape(a, 3, 1.0, &[(0.0, 0.0), (0.6, 0.5), (0.3, 0.7), (1.0, 1.0)]);
        let down = shape(a, 3, 1.0, &[]);
        let order = fade_cue(a, "5", 0, up, down);
        vec![exact, high, too_many, parameter, order]
    });
    let import = read(&file).unwrap();
    let ws = &import.workspace;
    let curve = |n: &str| match &by_number(ws, n).kind {
        CueKind::Fade { curve, .. } => curve.clone(),
        other => panic!("{other:?}"),
    };
    let point = |t, v| CurvePoint { t, v };
    assert_eq!(
        curve("1"),
        FadeCueCurve {
            audio_domain: AudioDomain::Decibel,
            rising: CurveShape {
                kind: CurveType::Custom,
                parameter: 1.0,
                points: vec![point(0.2, 0.5), point(0.7, 0.9)],
            },
            falling: CurveShape {
                kind: CurveType::Linear,
                parameter: 1.0,
                points: vec![point(0.4, 0.2)],
            },
        }
    );
    // A point above the top, too many points, a parameter out of range and points out of order:
    // each the default shapes, the domain kept (an unknown one: slider), and a note.
    let default_in = |audio_domain| FadeCueCurve {
        audio_domain,
        ..Default::default()
    };
    assert_eq!(curve("2"), default_in(AudioDomain::Linear));
    assert_eq!(curve("3"), default_in(AudioDomain::Slider));
    assert_eq!(curve("4"), default_in(AudioDomain::Slider));
    assert_eq!(curve("5"), default_in(AudioDomain::Slider));
    let notes: Vec<(&str, usize)> = ["1", "2", "3", "4", "5"]
        .into_iter()
        .map(|n| {
            let count = import
                .report
                .notes
                .iter()
                .filter(|x| x.number == n && x.kind == QlabNoteKind::FadeCurve)
                .count();
            (n, count)
        })
        .collect();
    assert_eq!(notes, [("1", 0), ("2", 1), ("3", 1), ("4", 2), ("5", 1)]);
}

/// A fade object as QLab stores a playlist crossfade's fall or rise: the shape `key`, its points
/// with the ends included.
fn fade_object(a: &mut Archive, key: &str, kind: i64, points: &[(f64, f64)]) -> V {
    let entries: Vec<V> = points
        .iter()
        .map(|(t, v)| a.object("FadeShapeEntry", &[("t", V::Real(*t)), ("v", V::Real(*v))]))
        .collect();
    let entries = a.array(&entries);
    let shape = a.object(
        "FadeShape",
        &[
            ("type", V::Int(kind)),
            ("curveParameter", V::Real(1.0)),
            ("shapeEntries", entries),
        ],
    );
    let shapes = a.object("FadeShapesFunction", &[(key, shape)]);
    a.object("FadeFunction", &[("shapes", shapes)])
}

/// A playlist (or a group of another `mode`) with QLab's crossfade keys.
fn blended(a: &mut Archive, n: &str, mode: i64, time: f64, out: V, rise: V) -> V {
    let number = a.string(n);
    let cues = a.array(&[]);
    qcue(
        a,
        "GroupCue",
        n,
        &[
            ("number", number),
            ("groupMode", V::Int(mode)),
            ("playlistCrossfade", V::Bool(true)),
            ("playlistCrossfadeDuration", V::Real(time)),
            ("playlistOutFade", out),
            ("playlistInFade", rise),
            ("cues", cues),
        ],
    )
}

/// A playlist's crossfade comes over whole and stays through a save and a reopen; what cannot be
/// held is the default, with a note.
#[test]
fn save_reopen_import() {
    let file = one_list(|a| {
        let out = [(0.25, 1.0), (0.5, 0.4), (0.75, 0.0)];
        let out = fade_object(a, "downShape", 3, &out);
        let rise = [(0.0, 0.0), (0.5, 0.2), (0.8, 1.0)];
        let rise = fade_object(a, "upShape", 0, &rise);
        let whole = blended(a, "1", 6, 5.0, out, rise);
        // A time below none, ends the wrong way round, a shape type openLab does not have.
        let out = fade_object(a, "downShape", 1, &[(0.9, 1.0), (0.1, 0.0)]);
        let rise = fade_object(a, "upShape", 7, &[(0.0, 0.0), (1.0, 1.0)]);
        let bad = blended(a, "2", 6, -1.0, out, rise);
        // What is not a fade object at all.
        let (out, rise) = (a.string("junk"), V::Int(4));
        let junk = blended(a, "3", 6, f64::NAN, out, rise);
        // A timeline group keeps nothing of it.
        let (out, rise) = (a.string("junk"), V::Int(4));
        let timeline = blended(a, "4", 3, -1.0, out, rise);
        vec![whole, bad, junk, timeline]
    });
    let import = read(&file).unwrap();
    let text = save_show(&import.workspace).unwrap();
    let reopened = load_show(&text).unwrap();
    assert_eq!(reopened.warnings, vec![]);
    let of = |n: &str| match &by_number(&reopened.workspace, n).kind {
        CueKind::Group { crossfade, .. } => (**crossfade).clone(),
        other => panic!("{other:?}"),
    };
    let side = |kind, t, v, start, end| CrossfadeSide {
        shape: CurveShape {
            kind,
            parameter: 1.0,
            points: vec![CurvePoint { t, v }],
        },
        start,
        end,
    };
    assert_eq!(
        of("1"),
        PlaylistCrossfade {
            on: true,
            duration: 5.0,
            fade_out: side(CurveType::Linear, 0.5, 0.4, 0.25, 0.75),
            fade_in: side(CurveType::Custom, 0.625, 0.2, 0.0, 0.8),
        }
    );
    let on = |duration| PlaylistCrossfade {
        on: true,
        duration,
        ..PlaylistCrossfade::default()
    };
    assert_eq!(of("2"), on(0.0));
    assert_eq!(of("3"), on(DEFAULT_CROSSFADE_SECONDS));
    assert_eq!(of("4"), PlaylistCrossfade::default());
    let notes = |n: &str| -> Vec<&str> {
        (import.report.notes.iter())
            .filter(|x| x.number == n && x.kind == QlabNoteKind::Crossfade)
            .map(|x| x.detail.as_str())
            .collect()
    };
    assert_eq!(notes("1"), Vec::<&str>::new());
    assert_eq!(
        notes("2"),
        [
            "Its crossfade time was out of range, so it is 0 s.",
            "Its crossfade's fall begins and ends the wrong way round, so it takes the whole time.",
            "Its crossfade's rise curve could not be read, so it is the S-curve.",
        ]
    );
    assert_eq!(
        notes("3"),
        [
            "Its crossfade time could not be read, so it is 3 s.",
            "Its crossfade's fall curve could not be read, so it is the S-curve.",
            "Its crossfade's rise curve could not be read, so it is the S-curve.",
        ]
    );
    assert_eq!(notes("4"), Vec::<&str>::new());
}

/// A Fade's rotation type (QLab OSC rotationType: 0 3D, 1 to 3 an axis) and fade type (2 a
/// path): an axis maps to that axis; 3D with no quaternion is upright; 3D with a quaternion, whose
/// stored form openLab does not read, keeps the turn about Z with a note; a file with no rotation
/// type keeps that turn about Z; a path Fade fades along its curve, with a note.
#[test]
fn fade_rotation_types_convert_and_a_3d_turn_or_a_path_not_kept_is_noted() {
    fn fade_cue(a: &mut Archive, n: &str, extra: &[(&str, V)], fade_type: i64) -> V {
        let fade = a.object("Fade", &[("fadeType", V::Int(fade_type))]);
        let number = a.string(n);
        let mut fields = vec![
            ("number", number),
            ("fade", fade),
            ("doRotation", V::Bool(true)),
            ("rotation", V::Real(30.0)),
        ];
        fields.extend(extra.iter().map(|(k, v)| (*k, *v)));
        qcue(a, "FadeCue", n, &fields)
    }
    let file = one_list(|a| {
        let quaternion = a.string("opaque");
        vec![
            fade_cue(a, "1", &[("rotationType", V::Int(2))], 1),
            fade_cue(a, "2", &[("rotationType", V::Int(0))], 1),
            fade_cue(
                a,
                "3",
                &[("rotationType", V::Int(0)), ("quaternion", quaternion)],
                1,
            ),
            fade_cue(a, "4", &[], 1),
            fade_cue(a, "5", &[("rotationType", V::Int(3))], 2),
        ]
    });
    let import = read(&file).unwrap();
    let ws = &import.workspace;
    let turn = |n: &str| match &by_number(ws, n).kind {
        CueKind::Fade { geometry, path, .. } => (
            geometry.fade_rotation,
            geometry.rotation_type,
            geometry.rotation,
            geometry.orientation,
            path.on,
        ),
        other => panic!("{other:?}"),
    };
    let up = Orientation::UPRIGHT;
    assert_eq!(turn("1"), (true, RotationType::Y, 30.0, up, false));
    assert_eq!(
        turn("2"),
        (true, RotationType::Orientation, 30.0, up, false)
    );
    assert_eq!(turn("3"), (true, RotationType::Z, 30.0, up, false));
    assert_eq!(turn("4"), (true, RotationType::Z, 30.0, up, false));
    assert_eq!(turn("5"), (true, RotationType::Z, 30.0, up, false));
    let notes: Vec<(&str, &str)> = import
        .report
        .notes
        .iter()
        .filter(|x| x.kind == QlabNoteKind::Video)
        .map(|x| (x.number.as_str(), x.detail.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            ("3", "Its 3D rotation was not kept; it turns about Z only."),
            ("5", "Its path was not kept; it fades along its curve."),
        ]
    );
}

#[test]
fn a_report_past_the_server_frame_limit_is_refused() {
    // 6000 unsupported cues sharing a name of 1024 control characters: each is listed in the
    // report at six bytes a character, 37 MB in all.
    let file = one_list(|a| {
        let name = a.string(&"\u{1}".repeat(1024));
        (0..6000)
            .map(|i| qcue(a, "LightCue", &format!("l{i}"), &[("name", name)]))
            .collect()
    });
    assert_eq!(read(&file).err(), Some(QlabError::TooLarge("report")));
}

#[test]
fn patches_outputs_stages_and_lists_past_their_limits_are_refused() {
    // Each list made of many references to one object, as a hostile file can.
    let patch = |top: &mut Archive| {
        let device = top.dict_str(&[("outputChannels", V::Int(64))]);
        let id = top.string("P");
        let p = top.object(
            "AudioOutputPatch",
            &[
                ("uniqueID", id),
                ("cueOutputChannels", V::Int(128)),
                ("deviceDescription", device),
            ],
        );
        let patches = top.array(&vec![p; 400]);
        let audio = top.dict_str(&[("audioOutputPatches", patches)]);
        top.dict_str(&[("Audio", audio)])
    };
    let network = |top: &mut Archive| {
        let p = top.dict_str(&[]);
        let patches = top.array(&vec![p; 65]);
        let net = top.dict_str(&[("networkPatches", patches)]);
        top.dict_str(&[("Network", net)])
    };
    let video = |key: &str, n: usize| {
        let key = key.to_owned();
        move |top: &mut Archive| {
            let id = top.string("R");
            let r = top.object("VideoOutputRoute", &[("uniqueID", id)]);
            let list = top.array(&vec![r; n]);
            let video = top.dict_str(&[(&key, list)]);
            top.dict_str(&[("Video", video)])
        }
    };
    type Make = Box<dyn Fn(&mut Archive) -> V>;
    let cases: Vec<(Make, &str)> = vec![
        (Box::new(patch), "audio patches"),
        (Box::new(network), "network patches"),
        (Box::new(video("routes", 65)), "video outputs"),
        (Box::new(video("stages", 65)), "stages"),
    ];
    for (make, what) in cases {
        let mut top = Archive::new();
        let settings = make(&mut top);
        let file = qlab_file("hostile", top, Some(settings), Archive::new(), vec![]);
        assert_eq!(read(&file).err(), Some(QlabError::TooLarge(what)));
    }
    let lists = (0..257).map(|_| ("L", Vec::new())).collect();
    let file = qlab_file("hostile", Archive::new(), None, Archive::new(), lists);
    assert_eq!(read(&file).err(), Some(QlabError::TooLarge("cue lists")));
}

#[test]
fn a_damaged_cue_alone_becomes_a_placeholder_and_its_siblings_and_group_stay() {
    let file = one_list(|a| {
        let bad = Archive::dangling();
        let damaged = memo(a, "bad-top", &[("colorName", bad)]);
        let good = memo(a, "good-top", &[]);
        let child_bad = memo(a, "bad-child", &[("colorName", bad)]);
        let child_good = memo(a, "good-child", &[]);
        let children = a.array(&[child_good, child_bad]);
        let group = qcue(
            a,
            "GroupCue",
            "group",
            &[("groupMode", V::Int(0)), ("cues", children)],
        );
        // A group whose own hotkey is damaged, read after its children.
        let lost = memo(a, "lost-child", &[]);
        let lost = a.array(&[lost]);
        let broken = qcue(
            a,
            "GroupCue",
            "broken-group",
            &[("cues", lost), ("hotKey", bad)],
        );
        vec![damaged, good, group, broken]
    });
    let import = read(&file).unwrap();
    let ws = &import.workspace;
    let by_qlab = |q: &str| {
        let (_, id) = import.cues.iter().find(|(c, _)| c == q).unwrap();
        ws.find_cue(*id).unwrap()
    };
    let unsupported = |q: &str| import.report.unsupported.iter().find(|u| u.qlab_id == q);
    for q in ["bad-top", "bad-child"] {
        assert_eq!(by_qlab(q).color, CueColor::Red, "{q}");
        assert_eq!(
            unsupported(q).unwrap().reason,
            QlabUnsupportedReason::Damaged
        );
        assert!(import.placeholders.iter().any(|p| p.qlab_id == q));
    }
    assert_eq!(by_qlab("good-top").color, CueColor::None);
    let group = by_qlab("group");
    assert!(matches!(group.kind, CueKind::Group { .. }));
    assert_eq!(group.children().len(), 2);
    assert!(unsupported("group").is_none());
    let broken = by_qlab("broken-group");
    assert_eq!(broken.name, "QLab Group cue (not converted)");
    assert_eq!(
        unsupported("broken-group").unwrap().reason,
        QlabUnsupportedReason::Damaged
    );
    // The cue map names exactly the cues in the workspace: the damaged group's child is gone
    // from both.
    let mut mapped: Vec<CueId> = import.cues.iter().map(|(_, id)| *id).collect();
    let mut present: Vec<CueId> = ws.cues().map(|c| c.id).collect();
    mapped.sort_by_key(|c| c.0);
    present.sort_by_key(|c| c.0);
    assert_eq!(mapped, present);
    assert!(import.cues.iter().all(|(q, _)| q != "lost-child"));
    let (ws, _) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
    load_show(&save_show(&ws).unwrap()).unwrap();
}

// ---- The operator's choices: on an openLab workspace -----------------------------------------

fn placeholder(qlab: &str, n: u128) -> QlabPlaceholder {
    QlabPlaceholder {
        qlab_id: qlab.into(),
        at: Placeholder::Cue(cue_id(n)),
    }
}

fn choice(qlab: &str, action: QlabCueAction) -> QlabCueChoice {
    QlabCueChoice {
        qlab_id: qlab.into(),
        action,
    }
}

#[test]
fn delete_removes_the_placeholder_and_placeholder_keeps_it() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    let places = [placeholder("L1", 1), placeholder("L2", 2)];
    // L2 is not named: it stays a placeholder.
    let removed = apply_qlab_choices(
        &mut ws,
        &places,
        &[choice("L1", QlabCueAction::Delete)],
        QlabCueAction::Placeholder,
        list_id(99),
    );
    assert_eq!(removed, vec![cue_id(1)]);
    assert!(ws.find_cue(cue_id(1)).is_none());
    assert!(ws.find_cue(cue_id(2)).is_some());
    let removed = apply_qlab_choices(
        &mut ws,
        &places,
        &[choice("L2", QlabCueAction::Placeholder)],
        QlabCueAction::Delete,
        list_id(99),
    );
    assert!(removed.is_empty());
    assert!(ws.find_cue(cue_id(2)).is_some());
    // Delete all: the cues not named go too.
    let mut ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    let removed = apply_qlab_choices(&mut ws, &places, &[], QlabCueAction::Delete, list_id(99));
    assert_eq!(removed, vec![cue_id(1), cue_id(2)]);
}

#[test]
fn deleting_a_groups_child_leaves_the_group_and_targets_to_it_become_none() {
    let group = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![cue(11, CueKind::Memo), cue(12, CueKind::Memo)],
        },
    );
    let start = cue(
        20,
        CueKind::Start {
            target: Some(cue_id(11)),
        },
    );
    let mut ws = workspace(vec![group, start]);
    apply_qlab_choices(
        &mut ws,
        &[placeholder("M", 11)],
        &[choice("M", QlabCueAction::Delete)],
        QlabCueAction::Placeholder,
        list_id(99),
    );
    assert_eq!(ws.find_cue(cue_id(10)).unwrap().children().len(), 1);
    assert_eq!(ws.find_cue(cue_id(20)).unwrap().kind.target(), None);
}

/// Flow "OSC and show-file round trip": a QLab cart opens as a cart with its grid, each cue on
/// the tile the file gives it, in either order of the pair; a cue with no tile, one off the grid
/// or on a taken tile goes to the first free one; continue modes are cleared.
#[test]
fn osc_and_show_file_round_trip_a_qlab_cart_imports_as_a_cart() {
    let mut cues = Archive::new();
    let a = memo(&mut cues, "a", &[]);
    let b = memo(&mut cues, "b", &[("continueMode", V::Int(2))]);
    let c = memo(&mut cues, "c", &[]);
    let d = memo(&mut cues, "d", &[]);
    let pairs = [
        ("{2, 3}", "a"),
        ("b", "1,2"),
        // Off the 2 x 3 grid, and a's tile again.
        ("{9, 9}", "c"),
        ("{2, 3}", "d"),
    ];
    let pairs: Vec<(V, V)> = pairs
        .iter()
        .map(|(k, v)| (cues.string(k), cues.string(v)))
        .collect();
    let tiles = cues.dict(&pairs);
    let listed = memo(&mut cues, "in-list", &[]);
    let file = qlab_file_with(
        "carts",
        Archive::new(),
        None,
        cues,
        vec![
            ("Main", vec![("groupMode", V::Int(0))], vec![listed]),
            (
                "Cue Cart",
                vec![
                    ("groupMode", V::Int(5)),
                    ("cartRows", V::Int(2)),
                    ("cartColumns", V::Int(3)),
                    ("cartUniqueIDs", tiles),
                ],
                vec![a, b, c, d],
            ),
        ],
    );
    let import = read(&file).unwrap();
    assert!(import.report.unsupported.is_empty());
    assert!(import.placeholders.is_empty());
    let (ws, warnings) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
    assert!(warnings.is_empty(), "{warnings:?}");
    let cart = &ws.cue_lists[1];
    assert_eq!(
        cart.cart,
        Some(CartGrid {
            rows: 2,
            columns: 3
        })
    );
    let tiles: Vec<_> = cart
        .cues
        .iter()
        .map(|c| c.cart_position.map(|t| (t.row, t.column)))
        .collect();
    assert_eq!(
        tiles,
        [Some((2, 3)), Some((1, 2)), Some((1, 1)), Some((1, 3))]
    );
    assert!(
        cart.cues
            .iter()
            .all(|c| c.continue_mode == ContinueMode::DoNotContinue)
    );
    assert_eq!(ws.cue_lists[0].cart, None);
    assert_eq!(ws.cue_lists[0].cues[0].cart_position, None);
    let text = save_show(&ws).unwrap();
    assert_eq!(load_show(&text).unwrap().workspace, ws);
}

/// A QLab cart with no grid in the file is 4 x 4; one with sizes out of range is held at 1 to
/// 15; one with more cues than tiles grows; one holding a Group (QLab never writes one) opens
/// as a cue list with a warning, its cues kept. A file of carts alone gets an empty list.
#[test]
fn rules_for_what_a_cart_holds_hold_on_import() {
    let cart_of = |fields: Vec<(&'static str, V)>, make: &dyn Fn(&mut Archive) -> Vec<V>| {
        let mut cues = Archive::new();
        let members = make(&mut cues);
        let mut all = vec![("groupMode", V::Int(5))];
        all.extend(fields);
        let file = qlab_file_with(
            "carts",
            Archive::new(),
            None,
            cues,
            vec![("Cart", all, members)],
        );
        read(&file)
            .unwrap()
            .finish(&[], QlabCueAction::Placeholder, list_id(99))
    };
    let memos = |n: usize| {
        move |a: &mut Archive| -> Vec<V> {
            (0..n).map(|i| memo(a, &format!("m{i}"), &[])).collect()
        }
    };
    let (ws, warnings) = cart_of(vec![], &memos(2));
    assert!(warnings.is_empty(), "{warnings:?}");
    // The file's lists were all carts: an empty list comes first.
    assert_eq!(ws.cue_lists[0].id, list_id(99));
    assert!(!ws.cue_lists[0].is_cart());
    assert_eq!(
        ws.cue_lists[1].cart,
        Some(CartGrid {
            rows: 4,
            columns: 4
        })
    );
    let (ws, _) = cart_of(
        vec![("cartRows", V::Int(0)), ("cartColumns", V::Int(99))],
        &memos(1),
    );
    assert_eq!(
        ws.cue_lists[1].cart,
        Some(CartGrid {
            rows: 1,
            columns: 15
        })
    );
    let (ws, warnings) = cart_of(
        vec![("cartRows", V::Int(1)), ("cartColumns", V::Int(1))],
        &memos(3),
    );
    assert_eq!(
        ws.cue_lists[1].cart,
        Some(CartGrid {
            rows: 3,
            columns: 1
        })
    );
    assert!(!warnings.is_empty());
    assert!(validate(&ws).is_empty());
    let (ws, warnings) = cart_of(vec![], &|a: &mut Archive| {
        let child = memo(a, "child", &[]);
        let children = a.array(&[child]);
        let group = qcue(
            a,
            "GroupCue",
            "g",
            &[("groupMode", V::Int(0)), ("cues", children)],
        );
        vec![memo(a, "m", &[]), group]
    });
    assert!(
        warnings
            .iter()
            .any(|w| matches!(w.kind, IssueKind::CartOpenedAsList { .. }))
    );
    let list = &ws.cue_lists[1];
    assert!(!list.is_cart());
    assert_eq!(list.cues.len(), 2);
    assert!(validate(&ws).is_empty());
}

// ---- Conversion of QLab-saved workspaces (local only) ----------------------------------------

const LOCAL: &str = "needs the local QLab-saved fixtures in engine/fixtures/qlab";

/// A QLab-saved fixture, converted with every unsupported cue left a placeholder. Fails when
/// the fixtures are not on this machine.
fn fixture(name: &str) -> QlabImport {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab")
        .join(name)
        .join(format!("{name}.qlab5"));
    let bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("{LOCAL}: {} ({e})", path.display()));
    read(&bytes).unwrap()
}

fn by_number<'a>(ws: &'a Workspace, number: &str) -> &'a Cue {
    ws.cues()
        .find(|c| c.number.as_deref() == Some(number))
        .unwrap_or_else(|| panic!("no cue {number}"))
}

/// A QLab 5 workspace with a GoTo and a Stop cue imports as a GoTo and a Stop aimed at the same cues.
#[test]
#[ignore = "needs the local QLab-saved fixtures in engine/fixtures/qlab"]
fn importing_a_qlab_workspace_with_a_goto_and_a_stop_gives_a_goto_and_a_stop_with_the_same_targets()
{
    let import = fixture("cue-types");
    let ws = &import.workspace;
    let (start, tone) = (by_number(ws, "3"), by_number(ws, "1"));
    assert!(matches!(by_number(ws, "9").kind, CueKind::GoTo { target: Some(t) } if t == start.id));
    assert!(matches!(by_number(ws, "4").kind, CueKind::Stop { target: Some(t) } if t == tone.id));
}

#[test]
#[ignore = "needs the local QLab-saved fixtures in engine/fixtures/qlab"]
fn every_cue_type_converts_and_unsupported_ones_become_placeholders() {
    let import = fixture("cue-types");
    let ws = &import.workspace;
    let r = &import.report;
    assert_eq!(r.workspace_name, "cue-types");
    assert_eq!(ws.name, "cue-types");
    assert_eq!(r.qlab_version, "5.6.5");
    assert_eq!(ws.cue_lists.len(), 2);
    assert_eq!(ws.cue_lists[1].name, "Second List");

    let tone = by_number(ws, "1");
    assert_eq!(tone.name, "Tone");
    assert_eq!(tone.notes, "Plays the mono tone.");
    assert_eq!(tone.color, CueColor::Red);
    assert!(tone.flagged);
    assert_eq!((tone.pre_wait, tone.post_wait), (0.5, 1.25));
    assert_eq!(tone.continue_mode, ContinueMode::AutoContinue);
    let CueKind::Audio { media, patch, .. } = &tone.kind else {
        panic!("{tone:?}")
    };
    assert_eq!(media.as_ref().unwrap().as_str(), "/q/audio/tone-mono.wav");
    // On the second patch, as QLab had it.
    assert_eq!(*patch, ws.patches[1].id);

    let target = |n: &str| by_number(ws, n).kind.target();
    let CueKind::Fade {
        duration, levels, ..
    } = &by_number(ws, "2").kind
    else {
        panic!()
    };
    assert_eq!(*duration, 3.0);
    assert_eq!(levels.master_db, Some(-10.0));
    assert_eq!(by_number(ws, "2").continue_mode, ContinueMode::AutoFollow);
    for n in ["2", "3", "4", "5", "6", "7", "8"] {
        assert_eq!(target(n), Some(tone.id), "cue {n}");
    }
    assert!(matches!(by_number(ws, "3").kind, CueKind::Start { .. }));
    assert_eq!(by_number(ws, "3").color, CueColor::Green);
    let stop = by_number(ws, "4");
    assert!(matches!(stop.kind, CueKind::Stop { .. }));
    assert!(!stop.armed && stop.skip_if_disarmed);
    assert!(by_number(ws, "5").auto_load);
    assert!(matches!(by_number(ws, "5").kind, CueKind::Pause { .. }));
    assert!(
        matches!(by_number(ws, "6").kind, CueKind::Load { load_to_time, .. } if load_to_time == 0.75)
    );
    assert!(matches!(by_number(ws, "7").kind, CueKind::Reset { .. }));
    assert!(matches!(
        by_number(ws, "8").kind,
        CueKind::Devamp {
            start_next_cue: true,
            stop_target_when_slice_ends: true,
            devamp_mode: DevampMode::LoopingCue,
            ..
        }
    ));
    let start = by_number(ws, "3").id;
    assert!(matches!(by_number(ws, "9").kind, CueKind::GoTo { target: Some(t), .. } if t == start));
    assert!(matches!(by_number(ws, "10").kind, CueKind::Arm { target: Some(t) } if t == stop.id));
    assert!(
        matches!(by_number(ws, "11").kind, CueKind::Disarm { target: Some(t) } if t == stop.id)
    );
    assert!(
        matches!(by_number(ws, "12").kind, CueKind::Target { target: Some(t), .. } if t == start)
    );
    assert!(matches!(by_number(ws, "13").kind, CueKind::Wait { duration } if duration == 2.5));
    assert_eq!(by_number(ws, "14").notes, "Line one\nLine two");
    let CueKind::Network {
        destination,
        address,
        args,
        ..
    } = &by_number(ws, "15").kind
    else {
        panic!()
    };
    assert_eq!(address, "/cue/1/start");
    assert!(args.is_empty());
    assert_eq!(*destination, ws.network_patches[1].id);
    let CueKind::Video {
        media,
        stage,
        duration,
        geometry,
        ..
    } = &by_number(ws, "16").kind
    else {
        panic!()
    };
    assert_eq!(media.as_ref().unwrap().as_str(), "/q/video/solid.png");
    assert_eq!(*stage, Some(ws.stages[0].id));
    assert_eq!(*duration, Some(4.0));
    assert_eq!(geometry.opacity, 0.5);
    assert_eq!(geometry.layer, 3);
    assert_eq!(geometry.fill_style, FillStyle::Fill);
    assert_eq!(
        (geometry.translation.x, geometry.translation.y),
        (10.0, -20.0)
    );
    assert_eq!((geometry.scale.x, geometry.scale.y), (0.5, 0.25));
    assert!(!geometry.scale_locked);
    assert_eq!(
        (
            geometry.crop.top,
            geometry.crop.bottom,
            geometry.crop.left,
            geometry.crop.right
        ),
        (1.0, 2.0, 3.0, 4.0)
    );
    assert_eq!(by_number(ws, "17").children().len(), 1);

    // Light, MIDI, MIDI File, Timecode, Script, Camera and Text; the Mic cues convert.
    let unsupported: Vec<&str> = r.unsupported.iter().map(|u| u.qlab_type.as_str()).collect();
    assert_eq!(
        unsupported,
        [
            "Light",
            "MIDI",
            "MIDI File",
            "Timecode",
            "Script",
            "Camera",
            "Text"
        ]
    );
    assert!(
        r.unsupported
            .iter()
            .all(|u| u.reason == QlabUnsupportedReason::CueType)
    );
    let light = by_number(ws, "20");
    assert!(matches!(light.kind, CueKind::Memo));
    assert_eq!(light.color, CueColor::Red);
    assert_eq!(light.name, "Unsupported light");
    // The Mic cue on the fixture's input patch (the system input) reads it; one with none
    // is unpatched.
    assert_eq!(ws.input_patches.len(), 1);
    assert_eq!(ws.input_patches[0].name, "Patch 1");
    assert_eq!(ws.input_patches[0].device, InputDevice::System);
    let mics: Vec<_> = ws
        .cues()
        .filter_map(|c| match &c.kind {
            CueKind::Mic {
                input_patch,
                channels,
                first_channel,
                ..
            } => Some((*input_patch, *channels, *first_channel)),
            _ => None,
        })
        .collect();
    assert!(
        mics.contains(&(Some(ws.input_patches[0].id), 1, 1)),
        "{mics:?}"
    );

    // Two audio patches (the second on a device this Mac lacks) and two network patches.
    let p = &r.audio_patches;
    assert_eq!(p.len(), 2);
    assert_eq!((p[1].name.as_str(), p[1].outputs), ("Patch 2", 4));
    assert_eq!(p[1].device_uid, "OpenLabFixtureDevice_UID");
    assert_eq!(
        (p[1].device_name.as_str(), p[1].device_outputs),
        ("Fixture Interface", 8)
    );
    assert!(p[0].system && !p[1].system);
    assert_eq!(ws.patches[1].outputs.len(), 4);
    assert!(
        ws.patches[0].crosspoints.is_empty(),
        "QLab's default routing"
    );
    let net = &ws.network_patches[1];
    assert_eq!(
        (net.name.as_str(), net.host.as_str(), net.port),
        ("Lighting desk", "10.0.0.5", 9000)
    );
    assert_eq!(net.protocol, NetworkProtocol::Tcp);
    assert_eq!(r.video_outputs.len(), 1);
    assert_eq!(
        (r.video_outputs[0].width, r.video_outputs[0].height),
        (1920, 1080)
    );
    assert_eq!(ws.routes.len(), 1);
    assert_eq!(ws.stages[0].regions[0].route, Some(ws.routes[0].id));

    // Delete the Light cue, keep the rest: the converted workspace loads without errors.
    let light_id = r.unsupported[0].qlab_id.clone();
    let (ws, warnings) = import.finish(
        &[choice(&light_id, QlabCueAction::Delete)],
        QlabCueAction::Placeholder,
        CueListId(Uuid::from_u128(9999)),
    );
    assert!(ws.cues().all(|c| c.number.as_deref() != Some("20")));
    assert!(warnings.iter().all(|w| w.severity == Severity::Warning));
    load_show(&save_show(&ws).unwrap()).unwrap();
}

#[test]
#[ignore = "needs the local QLab-saved fixtures in engine/fixtures/qlab"]
fn audio_levels_crosspoints_gangs_trims_slices_and_loops_map_to_db() {
    let import = fixture("audio-levels");
    let ws = &import.workspace;
    let CueKind::Audio { levels, .. } = &by_number(ws, "1").kind else {
        panic!()
    };
    assert_eq!(levels.master_db, -6.0);
    assert_eq!(levels.outputs[0].db, -3.0);
    // QLab stores no cell for -inf.
    assert_eq!(levels.outputs[1].db, SILENCE_DB);
    // A trim of 0.5 (about -6 dB) on output 4 is that output's trim; its level stays its own.
    assert_eq!(levels.outputs[3].db, 0.0);
    assert_eq!(levels.output_trim_db, vec![0.0, 0.0, 0.0, -6.021]);
    assert_eq!(levels.trim_db, 0.0);
    // Input 1's level (-1.5 dB) is its input level; its crosspoints keep their own.
    assert_eq!(levels.input_db, vec![-1.5]);
    let xp = |i: u32, o: u32| {
        levels
            .crosspoints
            .iter()
            .find(|c| c.input == i && c.output == o)
            .map(|c| c.db)
    };
    assert_eq!(xp(0, 0), Some(0.0));
    assert_eq!(xp(0, 1), Some(-12.0));
    assert_eq!(xp(1, 0), None);
    assert_eq!(xp(1, 1), Some(0.0));
    assert_eq!(levels.gangs, vec![vec![0, 2]]);
    let kinds: Vec<QlabNoteKind> = import
        .report
        .notes
        .iter()
        .filter(|n| n.number == "1")
        .map(|n| n.kind)
        .collect();
    assert!(
        !kinds.contains(&QlabNoteKind::LevelFolded),
        "nothing is folded: {kinds:?}"
    );

    let CueKind::Audio {
        start_time,
        end_time,
        slices,
        last_slice_play_count,
        levels,
        ..
    } = &by_number(ws, "2").kind
    else {
        panic!()
    };
    assert_eq!((*start_time, *end_time), (0.1, Some(0.9)));
    assert_eq!(
        slices,
        &[
            SliceMarker {
                time: 0.3,
                play_count: PlayCount::from_stored(2)
            },
            SliceMarker {
                time: 0.6,
                play_count: PlayCount::ONCE
            },
        ]
    );
    assert_eq!(*last_slice_play_count, PlayCount::from_stored(3));
    assert_eq!(
        levels
            .crosspoints
            .iter()
            .find(|c| c.input == 1 && c.output == 1)
            .unwrap()
            .db,
        -4.0
    );
    // A loop of the whole cue, without slices, loops its one slice; its rate is kept.
    assert!(matches!(
        by_number(ws, "3").kind,
        CueKind::Audio {
            last_slice_play_count: PlayCount::Endless,
            end_time: None,
            rate,
            ..
        } if rate != 1.0
    ));
    assert!(matches!(
        by_number(ws, "4").kind,
        CueKind::Audio { last_slice_play_count: c, .. } if c == PlayCount::from_stored(2)
    ));
    assert!(matches!(
        by_number(ws, "5").kind,
        CueKind::Audio {
            last_slice_play_count: PlayCount::Endless,
            ..
        }
    ));
    assert!(matches!(
        by_number(ws, "6").kind,
        CueKind::Audio { media: None, .. }
    ));
}

#[test]
#[ignore = "needs the local QLab-saved fixtures in engine/fixtures/qlab"]
fn group_modes_continue_modes_and_triggers_convert() {
    let import = fixture("groups-triggers");
    let ws = &import.workspace;
    let mode = |n: &str| match &by_number(ws, n).kind {
        CueKind::Group { mode, .. } => *mode,
        other => panic!("{other:?}"),
    };
    assert_eq!(mode("G1"), GroupMode::StartFirstAndEnter);
    assert_eq!(mode("G2"), GroupMode::StartFirstAndGoToNext);
    assert_eq!(mode("G3"), GroupMode::Timeline);
    assert_eq!(mode("G4"), GroupMode::StartRandom);
    assert_eq!(
        mode("G6"),
        GroupMode::Playlist {
            loop_: true,
            shuffle: true
        }
    );
    assert_eq!(by_number(ws, "G3").children().len(), 3);
    assert_eq!(
        by_number(ws, "G3.3").children()[0].number.as_deref(),
        Some("G3.3.1")
    );
    assert_eq!(by_number(ws, "G6").second_trigger, SecondTrigger::PlayNext);
    assert!(
        import
            .report
            .notes
            .iter()
            .all(|n| n.kind != QlabNoteKind::Crossfade)
    );

    assert_eq!(
        by_number(ws, "C0").continue_mode,
        ContinueMode::DoNotContinue
    );
    assert_eq!(
        by_number(ws, "C1").continue_mode,
        ContinueMode::AutoContinue
    );
    assert_eq!(by_number(ws, "C1").post_wait, 2.0);
    assert_eq!(by_number(ws, "C2").continue_mode, ContinueMode::AutoFollow);
    let seconds = [
        SecondTrigger::Nothing,
        SecondTrigger::Panic,
        SecondTrigger::Stop,
        SecondTrigger::HardStop,
        SecondTrigger::HardStopAndRestart,
        SecondTrigger::Devamp,
    ];
    for (n, want) in seconds.iter().enumerate() {
        assert_eq!(by_number(ws, &format!("T{n}")).second_trigger, *want);
    }
    assert!(by_number(ws, "T3").second_trigger_on_release);
    let duck = by_number(ws, "D1").duck_others;
    assert!(duck.enabled);
    assert_eq!((duck.db, duck.duration), (-8.0, 2.0));
    assert_eq!(by_number(ws, "D2").duck_others.db, 6.0);
    let fso = |n: &str| by_number(ws, n).fade_and_stop_others;
    assert_eq!(
        (fso("F1").enabled, fso("F1").scope),
        (true, OthersScope::Peers)
    );
    assert_eq!(
        (fso("F2").scope, fso("F2").duration),
        (OthersScope::List, 2.0)
    );
    assert_eq!(fso("F3").scope, OthersScope::All);
    assert!(!fso("C0").enabled);

    // The twenty colours, by QLab's names, in order.
    let names = [
        "berry", "blue", "crimson", "cyan", "forest", "gray", "green", "hot pink", "indigo",
        "lavender", "magenta", "midnight", "olive", "orange", "peach", "plum", "purple", "red",
        "sky blue", "yellow",
    ];
    let colours = [
        CueColor::Raspberry,
        CueColor::Blue,
        CueColor::DarkRed,
        CueColor::Cyan,
        CueColor::DarkGreen,
        CueColor::Grey,
        CueColor::Green,
        CueColor::Pink,
        CueColor::Indigo,
        CueColor::Lilac,
        CueColor::Magenta,
        CueColor::Navy,
        CueColor::Olive,
        CueColor::Orange,
        CueColor::Apricot,
        CueColor::Plum,
        CueColor::Purple,
        CueColor::Red,
        CueColor::LightBlue,
        CueColor::Yellow,
    ];
    for (n, (name, colour)) in names.iter().zip(colours).enumerate() {
        let cue = by_number(ws, &format!("K{n}"));
        assert_eq!(cue.name, *name);
        assert_eq!(cue.color, colour, "{name}");
    }
    assert_eq!(by_number(ws, "K20").second_color, CueColor::Red);

    let key = |n: &str| by_number(ws, n).triggers.clone();
    assert_eq!(key("H0").hotkey.unwrap().key, "a");
    let h1 = key("H1").hotkey.unwrap();
    assert_eq!(h1.key, "1");
    assert!(h1.modifiers.shift && h1.modifiers.command && !h1.modifiers.alt);
    assert_eq!(key("H2").hotkey.unwrap().key, "f5");
    // A key set but switched off is kept and does not start the cue.
    let h3 = key("H3");
    assert_eq!(h3.hotkey.as_ref().unwrap().key, "space");
    assert!(
        h3.hotkey.as_ref().unwrap().modifiers.alt && h3.hotkey.as_ref().unwrap().modifiers.control
    );
    assert!(!h3.hotkey_enabled);
    let wall = key("W1").wall_clock;
    assert!(wall.enabled);
    assert_eq!((wall.hours, wall.minutes, wall.seconds), (19, 30, 15));
    let days: Vec<Weekday> = wall.days.into();
    assert_eq!(days, [Weekday::Monday, Weekday::Wednesday, Weekday::Friday]);

    let s = &ws.settings;
    assert_eq!((s.panic_duration, s.min_go_interval), (2.5, 0.5));
    assert_eq!(s.auto_number_increment, 10.0);
    assert!(!s.auto_number_new_cues && !s.go_needs_key_up && !s.lock_playhead);
    assert!(s.new_cues_auto_load && !s.copy_media_on_add);
    let go = s.hotkeys.go.as_ref().unwrap();
    assert_eq!(go.key, "g");
    assert!(go.modifiers.shift);
    assert_eq!(s.hotkeys.pause_all.as_ref().unwrap().key, "[");
    // QLab's key map has actions openLab lacks (audition, cycling the target type): dropped
    // without a note.
    assert!(
        import
            .report
            .notes
            .iter()
            .all(|n| !n.detail.contains("shortcut")),
        "{:?}",
        import.report.notes
    );
}

#[test]
#[ignore = "needs the local QLab-saved fixtures in engine/fixtures/qlab"]
fn fade_levels_modes_curves_and_domains_convert() {
    let import = fixture("fades");
    let ws = &import.workspace;
    let tone = by_number(ws, "1").id;
    let fade = |n: &str| match &by_number(ws, n).kind {
        CueKind::Fade {
            target,
            duration,
            curve,
            levels,
            stop_target_when_done,
            mode,
            geometry,
            ..
        } => {
            assert_eq!(
                *target,
                Some(by_number(ws, if n == "F20" { "2" } else { "1" }).id)
            );
            (
                *duration,
                curve.clone(),
                levels.clone(),
                *stop_target_when_done,
                *mode,
                **geometry,
            )
        }
        other => panic!("{other:?}"),
    };
    let _ = tone;
    let (duration, curve, levels, stop, mode, _) = fade("F1");
    assert_eq!(
        (duration, curve, stop, mode),
        (2.0, FadeCueCurve::default(), false, FadeMode::Absolute)
    );
    assert_eq!(levels.master_db, Some(-20.0));
    let (_, _, levels, _, mode, _) = fade("F2");
    assert_eq!((mode, levels.master_db), (FadeMode::Relative, Some(-6.0)));
    let (_, _, levels, stop, _, _) = fade("F3");
    assert!(stop);
    assert_eq!(levels.master_db, None);
    let (_, _, levels, _, _, _) = fade("F4");
    assert_eq!(levels.master_db, None);
    assert_eq!(levels.output_db, vec![Some(-10.0)]);
    assert_eq!(
        levels.crosspoints,
        vec![
            FadeCrosspoint {
                input: 0,
                output: 0,
                db: -3.0
            },
            FadeCrosspoint {
                input: 1,
                output: 1,
                db: 0.0
            },
        ]
    );
    // Shape types 0 custom, 1 S-curve, 2 parametric, 3 linear and 4 (not in QLab's menu); audio
    // domains 0 slider, 2 linear, 1 decibel; custom and linear shapes with points, which QLab
    // stores as 32-bit numbers.
    let p = |t: f32, v: f32| CurvePoint {
        t: f64::from(t),
        v: f64::from(v),
    };
    let both = |kind: CurveType, domain: AudioDomain| {
        let shape = CurveShape {
            kind,
            ..Default::default()
        };
        FadeCueCurve {
            audio_domain: domain,
            rising: shape.clone(),
            falling: shape,
        }
    };
    use AudioDomain::{Decibel, Linear, Slider};
    assert_eq!(fade("F1").1, FadeCueCurve::default());
    assert_eq!(fade("F5").1, both(CurveType::Custom, Slider));
    assert_eq!(fade("F6").1, both(CurveType::SCurve, Slider));
    assert_eq!(fade("F7").1, both(CurveType::Parametric, Slider));
    assert_eq!(fade("F8").1, FadeCueCurve::default());
    let mut linear = both(CurveType::Linear, Slider);
    linear.rising.points = vec![p(0.3, 0.6)];
    linear.falling.points = vec![p(0.7, 0.6)];
    assert_eq!(fade("F9").1, linear);
    assert_eq!(fade("F10").1, both(CurveType::SCurve, Linear));
    let mut custom = both(CurveType::Custom, Slider);
    custom.rising.parameter = 2.0;
    custom.rising.points = vec![p(0.5, 0.8)];
    custom.falling.points = vec![p(0.25, 0.3), p(0.6, 0.1)];
    assert_eq!(fade("F11").1, custom);
    assert_eq!(fade("F12").1, both(CurveType::SCurve, Decibel));
    let notes = |n: &str| {
        import
            .report
            .notes
            .iter()
            .filter(|x| x.number == n && x.kind == QlabNoteKind::FadeCurve)
            .count()
    };
    let noted: Vec<usize> = ["F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"]
        .iter()
        .map(|n| notes(n))
        .collect();
    assert_eq!(noted, [0, 0, 0, 1, 0, 0, 0, 0]);
    let (_, _, _, _, _, geometry) = fade("F20");
    assert!(geometry.fade_opacity && geometry.fade_translation && !geometry.fade_scale);
    assert_eq!(geometry.opacity, 0.25);
    assert_eq!(
        (geometry.translation.x, geometry.translation.y),
        (100.0, 50.0)
    );
}

// ---- Imported triggers and video outputs (a file built here, no QLab-saved one) ---------------

#[test]
fn i6_a_cue_has_its_hotkey_ticked_only_when_the_qlab_cue_has_one() {
    let file = one_list(|a| {
        let none = a.object("F53HotKey", &[("QLActionKeyKeyCharacter", V::Int(0))]);
        let some = a.object("F53HotKey", &[("QLActionKeyKeyCharacter", V::Int(97))]);
        let plain = memo(a, "plain", &[]);
        let empty = memo(
            a,
            "empty",
            &[("hotKey", none), ("useHotKey", V::Bool(false))],
        );
        let keyed = memo(
            a,
            "keyed",
            &[("hotKey", some), ("useHotKey", V::Bool(true))],
        );
        let off = memo(a, "off", &[("hotKey", some), ("useHotKey", V::Bool(false))]);
        // An unsupported cue becomes a placeholder, which has no key and so none ticked.
        let light = qcue(a, "LightCue", "light", &[]);
        vec![plain, empty, keyed, off, light]
    });
    let import = read(&file).unwrap();
    let triggers = |q: &str| {
        let (_, id) = import.cues.iter().find(|(c, _)| c == q).unwrap();
        import.workspace.find_cue(*id).unwrap().triggers.clone()
    };
    for q in ["plain", "empty", "light"] {
        let t = triggers(q);
        assert!(t.hotkey.is_none() && !t.hotkey_enabled, "{q}");
    }
    let keyed = triggers("keyed");
    assert_eq!(keyed.hotkey.as_ref().map(|k| k.key.as_str()), Some("a"));
    assert!(keyed.hotkey_enabled);
    // A key QLab has switched off is kept, unticked.
    let off = triggers("off");
    assert_eq!(off.hotkey.as_ref().map(|k| k.key.as_str()), Some("a"));
    assert!(!off.hotkey_enabled);
}

/// An Audio cue's trims (QLab 5's Trim tab, manual pp. 183-184) come in as its trims and its
/// input levels as its input levels, apart from its levels; a trim on a crosspoint, which openLab
/// has none of, folds into it with a note, and an input QLab stores no cell for is silent.
#[test]
fn an_audio_cues_trims_and_input_levels_import_as_its_own() {
    let mut top = Archive::new();
    let device = top.dict_str(&[("outputChannels", V::Int(4))]);
    let pid = top.string("P");
    let p = top.object(
        "AudioOutputPatch",
        &[
            ("uniqueID", pid),
            ("cueOutputChannels", V::Int(3)),
            ("deviceDescription", device),
        ],
    );
    let patches = top.array(&[p]);
    let audio = top.dict_str(&[("audioOutputPatches", patches)]);
    let settings = top.dict_str(&[("Audio", audio)]);
    let mut a = Archive::new();
    let knob = |a: &mut Archive, row: i64, column: i64, level: f64, trim: f64| {
        a.object(
            "AudioLevelKnobs",
            &[
                ("row", V::Int(row)),
                ("column", V::Int(column)),
                ("initialLevel", V::Real(level)),
                ("trimLevel", V::Real(trim)),
            ],
        )
    };
    let knobs = [
        knob(&mut a, 0, 0, 0.5, 0.25),
        knob(&mut a, 0, 1, 1.0, 1.0),
        knob(&mut a, 0, 2, 1.0, 0.5),
        knob(&mut a, 1, 0, 0.5, 1.0),
        knob(&mut a, 1, 1, 1.0, 1.0),
        knob(&mut a, 2, 0, 1.0, 1.0),
        knob(&mut a, 2, 2, 1.0, 0.5),
        knob(&mut a, 3, 3, 1.0, 1.0),
    ];
    let keys: Vec<(V, V)> = knobs
        .iter()
        .enumerate()
        .map(|(i, k)| (a.string(&format!("{i}")), *k))
        .collect();
    let entries = a.dict(&keys);
    let matrix = a.object("AudioLevelMatrix", &[("entries", entries)]);
    let (number, patch_id) = (a.string("1"), a.string("P"));
    let cue = qcue(
        &mut a,
        "AudioCue",
        "a1",
        &[
            ("number", number),
            ("audioOutputPatchID", patch_id),
            ("levels", matrix),
        ],
    );
    let file = qlab_file("trims", top, Some(settings), a, vec![("Main", vec![cue])]);
    let import = read(&file).unwrap();
    let CueKind::Audio { levels, .. } = &by_number(&import.workspace, "1").kind else {
        panic!()
    };
    let db = |g: f64| (20.0 * g.log10() * 1000.0).round() / 1000.0;
    assert_eq!(levels.master_db, db(0.5));
    assert_eq!(levels.trim_db, db(0.25));
    let outs: Vec<f64> = levels.outputs.iter().map(|o| o.db).collect();
    assert_eq!(outs, vec![0.0, 0.0, SILENCE_DB]);
    assert_eq!(levels.output_trim_db, vec![0.0, db(0.5)]);
    // Input 3 has a crosspoint but no input cell: silent, as QLab's matrix leaves it.
    assert_eq!(levels.input_db, vec![db(0.5), 0.0, SILENCE_DB]);
    let xp = |i: u32, o: u32| {
        levels
            .crosspoints
            .iter()
            .find(|c| c.input == i && c.output == o)
            .map(|c| c.db)
    };
    assert_eq!(xp(0, 0), Some(0.0));
    assert_eq!(xp(1, 1), Some(db(0.5)), "a crosspoint's trim folds into it");
    assert_eq!(xp(2, 2), Some(0.0));
    let folded = import
        .report
        .notes
        .iter()
        .filter(|n| n.number == "1" && n.kind == QlabNoteKind::LevelFolded)
        .count();
    assert_eq!(folded, 1);
    let ws = load_show(&save_show(&import.workspace).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(ws, import.workspace, "saves and loads back unchanged");
}

/// A QLab Mic cue (manual pp. 186-187) becomes a Mic cue: on the input patch made from QLab's
/// (the system's input, or a device by name), its input channels from QLab's offset (counted
/// from 0), its output patch, duration and levels and crosspoints as an Audio cue's. Channels
/// past openLab's are put within them with a note; an input patch QLab does not list is none.
#[test]
fn a_mic_cue_imports_with_its_input_patch_channels_and_levels() {
    let mut top = Archive::new();
    let device = top.dict_str(&[("outputChannels", V::Int(2))]);
    let pid = top.string("P");
    let out = top.object(
        "AudioOutputPatch",
        &[
            ("uniqueID", pid),
            ("cueOutputChannels", V::Int(2)),
            ("deviceDescription", device),
        ],
    );
    let outs = top.array(&[out]);
    let input = |top: &mut Archive, id: &str, name: &str, device: &str, system: bool| {
        let device_name = top.string(device);
        let device = top.dict_str(&[("name", device_name), ("inputChannels", V::Int(8))]);
        let (id, name) = (top.string(id), top.string(name));
        top.object(
            "AudioInputPatch",
            &[
                ("uniqueID", id),
                ("name", name),
                ("useSystemDevice", V::Bool(system)),
                ("deviceDescription", device),
            ],
        )
    };
    let desk = input(&mut top, "I1", "Desk", "Desk Interface", false);
    let system = input(&mut top, "I2", "Built in", "Some Mic", true);
    let inputs = top.array(&[desk, system]);
    let audio = top.dict_str(&[("audioOutputPatches", outs)]);
    let mic = top.dict_str(&[("audioInputPatches", inputs)]);
    let settings = top.dict_str(&[("Audio", audio), ("Mic", mic)]);
    let mut a = Archive::new();
    let knob = |a: &mut Archive, row: i64, column: i64, level: f64| {
        a.object(
            "AudioLevelKnobs",
            &[
                ("row", V::Int(row)),
                ("column", V::Int(column)),
                ("initialLevel", V::Real(level)),
            ],
        )
    };
    let knobs = [
        knob(&mut a, 0, 0, 0.5),
        knob(&mut a, 0, 1, 1.0),
        knob(&mut a, 0, 2, 1.0),
        knob(&mut a, 1, 0, 1.0),
        knob(&mut a, 2, 0, 0.5),
        knob(&mut a, 1, 1, 1.0),
        knob(&mut a, 2, 2, 0.5),
    ];
    let keys: Vec<(V, V)> = knobs
        .iter()
        .enumerate()
        .map(|(i, k)| (a.string(&format!("{i}")), *k))
        .collect();
    let entries = a.dict(&keys);
    let matrix = a.object("AudioLevelMatrix", &[("entries", entries)]);
    let mic = |a: &mut Archive, n: &str, input: &str, channels: i64, offset: i64, levels: V| {
        let (number, input, patch) = (a.string(n), a.string(input), a.string("P"));
        qcue(
            a,
            "MicCue",
            &format!("mic-{n}"),
            &[
                ("number", number),
                ("audioInputPatchID", input),
                ("audioOutputPatchID", patch),
                ("channels", V::Int(channels)),
                ("channelOffset", V::Int(offset)),
                ("duration", V::Real(5.0)),
                ("levels", levels),
            ],
        )
    };
    let one = mic(&mut a, "1", "I1", 2, 2, matrix);
    let two = mic(&mut a, "2", "I2", 30, 70, Archive::null());
    let three = mic(&mut a, "3", "gone", 1, 0, Archive::null());
    let file = qlab_file(
        "mic",
        top,
        Some(settings),
        a,
        vec![("Main", vec![one, two, three])],
    );
    assert_eq!(
        file, MIC_SEED,
        "the qlab fuzz seed mic-cues.bin is this file"
    );
    let import = read(&file).unwrap();
    let ws = &import.workspace;
    assert!(
        import.report.unsupported.is_empty(),
        "{:?}",
        import.report.unsupported
    );
    let names: Vec<(&str, &InputDevice)> = ws
        .input_patches
        .iter()
        .map(|p| (p.name.as_str(), &p.device))
        .collect();
    assert_eq!(
        names,
        [
            (
                "Desk",
                &InputDevice::Named {
                    name: "Desk Interface".into()
                }
            ),
            ("Built in", &InputDevice::System)
        ]
    );
    let CueKind::Mic {
        input_patch,
        channels,
        first_channel,
        patch,
        duration,
        levels,
        ..
    } = &by_number(ws, "1").kind
    else {
        panic!("{:?}", by_number(ws, "1").kind)
    };
    assert_eq!(*input_patch, Some(ws.input_patches[0].id));
    assert_eq!((*channels, *first_channel), (2, 3));
    assert_eq!(*patch, Some(ws.patches[0].id));
    assert_eq!(*duration, 5.0);
    let db = |g: f64| (20.0 * g.log10() * 1000.0).round() / 1000.0;
    assert_eq!(levels.master_db, db(0.5));
    assert_eq!(levels.input_db, vec![0.0, db(0.5)]);
    let xp: Vec<(u32, u32, f64)> = levels
        .crosspoints
        .iter()
        .map(|c| (c.input, c.output, c.db))
        .collect();
    assert_eq!(xp, vec![(0, 0, 0.0), (1, 1, db(0.5))]);
    // Past openLab's channels: put within them, with a note.
    let CueKind::Mic {
        input_patch,
        channels,
        first_channel,
        ..
    } = &by_number(ws, "2").kind
    else {
        panic!()
    };
    assert_eq!(*input_patch, Some(ws.input_patches[1].id));
    assert_eq!(
        (*channels, *first_channel),
        (MAX_MIC_CHANNELS, MAX_INPUT_CHANNEL)
    );
    assert!(
        import
            .report
            .notes
            .iter()
            .any(|n| n.number == "2" && n.detail.contains("input channels")),
        "{:?}",
        import.report.notes
    );
    let CueKind::Mic { input_patch, .. } = &by_number(ws, "3").kind else {
        panic!()
    };
    assert_eq!(*input_patch, None, "QLab lists no such input patch");
    let back = load_show(&save_show(ws).unwrap()).unwrap().workspace;
    assert_eq!(&back, ws, "saves and loads back unchanged");
}

/// The qlab fuzz target's seed with Mic cues and input patches: the file the Mic cue test
/// builds.
const MIC_SEED: &[u8] = include_bytes!("../../../fuzz/qlab-seeds/mic-cues.bin");

#[test]
fn a_play_count_of_minus_one_imports_as_the_endless_loop() {
    let file = one_list(|a| {
        let audio = |a: &mut Archive, id: &str, count: i64| {
            qcue(a, "AudioCue", id, &[("playCount", V::Int(count))])
        };
        vec![
            audio(a, "endless", -1),
            audio(a, "three", 3),
            audio(a, "odd", -5),
        ]
    });
    let import = read(&file).unwrap();
    let plays = |q: &str| {
        let (_, id) = import.cues.iter().find(|(c, _)| c == q).unwrap();
        match &import.workspace.find_cue(*id).unwrap().kind {
            CueKind::Audio {
                last_slice_play_count,
                ..
            } => *last_slice_play_count,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(plays("endless"), PlayCount::Endless);
    assert_eq!(plays("three"), PlayCount::from_stored(3));
    assert_eq!(plays("odd"), PlayCount::ONCE, "no other negative is a loop");
}

#[test]
fn a_playback_rate_preserve_pitch_and_a_rate_fade_import() {
    let file = one_list(|a| {
        let on = V::Bool(true);
        vec![
            qcue(
                a,
                "AudioCue",
                "a",
                &[("rate", V::Real(1.5)), ("doPitchShift", on)],
            ),
            qcue(a, "VideoCue", "v", &[("rate", V::Real(99.0))]),
            qcue(a, "FadeCue", "f", &[("doRate", on), ("rate", V::Real(2.0))]),
        ]
    });
    let import = read(&file).unwrap();
    let kind = |q: &str| {
        let (_, id) = import.cues.iter().find(|(c, _)| c == q).unwrap();
        import.workspace.find_cue(*id).unwrap().kind.clone()
    };
    assert!(matches!(
        kind("a"),
        CueKind::Audio {
            rate: 1.5,
            preserve_pitch: true,
            ..
        }
    ));
    assert!(matches!(
        kind("v"),
        CueKind::Video { timing, .. } if timing.rate == 33.0 && !timing.preserve_pitch
    ));
    assert!(matches!(kind("f"), CueKind::Fade { rate, .. } if rate.on && rate.to == 2.0));
    let noted: Vec<_> = (import.report.notes.iter())
        .filter(|n| n.kind == QlabNoteKind::Rate)
        .map(|n| n.qlab_id.clone())
        .collect();
    assert_eq!(
        noted,
        vec![Some("v".to_owned())],
        "only the one put in range"
    );
}

#[test]
fn i7_each_qlab_route_scaling_mode_maps_to_the_same_mode() {
    let mut top = Archive::new();
    let routes: Vec<V> = [(0, "c"), (1, "s"), (2, "f"), (3, "t")]
        .iter()
        .map(|&(mode, id)| {
            let (uid, name, size) = (top.string(id), top.string(id), top.string("{1280, 720}"));
            top.object(
                "VideoOutputRoute",
                &[
                    ("uniqueID", uid),
                    ("name", name),
                    ("naturalSize", size),
                    ("scalingMode", V::Int(mode)),
                ],
            )
        })
        .collect();
    let routes = top.array(&routes);
    let video = top.dict_str(&[("routes", routes)]);
    let settings = top.dict_str(&[("Video", video)]);
    let file = qlab_file("video", top, Some(settings), Archive::new(), vec![]);
    let import = read(&file).unwrap();
    let scaling: Vec<(&str, RouteScaling)> = import
        .workspace
        .routes
        .iter()
        .map(|r| (r.name.as_str(), r.scaling))
        .collect();
    assert_eq!(
        scaling,
        [
            ("c", RouteScaling::Centre),
            ("s", RouteScaling::Stretch),
            ("f", RouteScaling::Fill),
            ("t", RouteScaling::Fit),
        ]
    );
}

#[test]
fn i5_an_import_note_says_whether_it_is_an_error_or_a_warning() {
    // A rate the cue loses changes how it plays; the passcode the workspace replaces does not.
    assert_eq!(QlabNoteKind::Rate.severity(), QlabNoteSeverity::Error);
    assert_eq!(QlabNoteKind::Target.severity(), QlabNoteSeverity::Error);
    assert_eq!(QlabNoteKind::Setting.severity(), QlabNoteSeverity::Warning);
    let file = one_list(|a| {
        let m = memo(a, "m", &[("useMIDITrigger", V::Bool(true))]);
        vec![m]
    });
    let import = read(&file).unwrap();
    let note = import
        .report
        .notes
        .iter()
        .find(|n| n.kind == QlabNoteKind::Trigger)
        .unwrap();
    assert_eq!(note.severity, QlabNoteSeverity::Error);
}

#[test]
fn i5_every_note_that_changes_how_a_cue_plays_is_an_error() {
    let file = one_list(|a| {
        let odd = a.object("F53HotKey", &[("QLActionKeyKeyCharacter", V::Int(0xF750))]);
        let hot = memo(a, "hot", &[("hotKey", odd), ("useHotKey", V::Bool(true))]);
        let long = a.string(&"n".repeat(5000));
        let cut = memo(a, "cut", &[("name", long)]);
        vec![hot, cut]
    });
    let import = read(&file).unwrap();
    let of = |q: &str, kind| {
        import
            .report
            .notes
            .iter()
            .find(|n| n.qlab_id.as_deref() == Some(q) && n.kind == kind)
            .map(|n| n.severity)
    };
    // A cue that loses its key starts differently; a name cut to the limit plays the same.
    assert_eq!(
        of("hot", QlabNoteKind::Hotkey),
        Some(QlabNoteSeverity::Error)
    );
    assert_eq!(
        of("cut", QlabNoteKind::Truncated),
        Some(QlabNoteSeverity::Warning)
    );
    // A cue's curve, video, hotkey, rate and OSC message notes are errors by kind.
    for kind in [
        QlabNoteKind::FadeCurve,
        QlabNoteKind::Video,
        QlabNoteKind::Hotkey,
        QlabNoteKind::Rate,
    ] {
        assert_eq!(kind.severity(), QlabNoteSeverity::Error, "{kind:?}");
    }
    assert_eq!(
        QlabNoteKind::LevelFolded.severity(),
        QlabNoteSeverity::Warning
    );
}

/// The small workspace the app's import test reads through the engine, written by the test
/// builder, not by QLab: a patch on a device and a video output on a display neither of which
/// a test machine has, and two cues whose triggers are not kept (one with a long name).
#[test]
fn the_synthetic_outputs_and_notes_workspace_reports_what_the_app_test_needs() {
    let bytes = include_bytes!("../../../fixtures/qlab-synthetic/outputs-and-notes.qlab5");
    let r = read(bytes).unwrap().report;
    assert_eq!(r.audio_patches.len(), 1);
    assert_eq!(r.audio_patches[0].device_name, "Absent Interface");
    assert_eq!(r.video_outputs.len(), 1);
    assert_eq!(r.video_outputs[0].screen, "Gone Display");
    let severities: Vec<_> = r.notes.iter().map(|n| (n.kind, n.severity)).collect();
    assert_eq!(
        severities,
        [
            (QlabNoteKind::Setting, QlabNoteSeverity::Warning),
            (QlabNoteKind::Trigger, QlabNoteSeverity::Error),
            (QlabNoteKind::Trigger, QlabNoteSeverity::Error),
        ]
    );
}

#[test]
fn groups_nested_past_the_depth_limit_import_and_save() {
    // Groups to the limit, so the damaged cue inside the last one is one level too deep.
    let depth = MAX_GROUP_DEPTH;
    let file = one_list(|a| {
        // Damaged before the depth is checked: it must be left out, not kept as a placeholder.
        let mut inner = memo(a, "leaf", &[("notes", Archive::dangling())]);
        for level in (1..=depth).rev() {
            let children = a.array(&[inner]);
            inner = qcue(
                a,
                "GroupCue",
                &format!("g{level}"),
                &[("groupMode", V::Int(0)), ("cues", children)],
            );
        }
        vec![inner]
    });
    let import = read(&file).unwrap();
    let (ws, _) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
    let saved = save_show(&ws).expect("a converted workspace saves");
    load_show(&saved).unwrap();
}

/// Checklist (import part): a Fade or Reset aimed at a patch in QLab (`targetMode` 1, its patch
/// in `uniqueIDForSettingsTargetMode`) is aimed at the patch it became; the Fade's cells of the
/// patch's matrix become its patch levels (row 0 column 0 the master, a row's column 0 that cue
/// output, row 0 a device output, the rest crosspoints). A patch the file lacks leaves it with
/// none and a note; one aimed at an audio map (2) is a placeholder.
#[test]
fn fades_and_resets_aimed_at_a_patch_import_aimed_at_it() {
    let mut top = Archive::new();
    let device = top.dict_str(&[("outputChannels", V::Int(4))]);
    let pid = top.string("P");
    let p = top.object(
        "AudioOutputPatch",
        &[
            ("uniqueID", pid),
            ("cueOutputChannels", V::Int(2)),
            ("deviceDescription", device),
        ],
    );
    let patches = top.array(&[p]);
    let audio = top.dict_str(&[("audioOutputPatches", patches)]);
    let settings = top.dict_str(&[("Audio", audio)]);
    let mut a = Archive::new();
    let cell = |a: &mut Archive, row: i64, column: i64, gain: f64| {
        a.object(
            "LevelEntry",
            &[
                ("row", V::Int(row)),
                ("column", V::Int(column)),
                ("endValue", V::Real(gain)),
                ("live", V::Bool(true)),
            ],
        )
    };
    let cells = [
        cell(&mut a, 0, 0, 0.5),
        cell(&mut a, 2, 0, 0.25),
        cell(&mut a, 1, 2, 1.0),
        cell(&mut a, 0, 3, 0.5),
    ];
    let keys: Vec<(V, V)> = cells
        .iter()
        .enumerate()
        .map(|(i, c)| (a.string(&format!("{i}")), *c))
        .collect();
    let entries = a.dict(&keys);
    let fade = a.object("FadeFunction", &[("entries", entries)]);
    let (n1, n2, n3, p_id, q_id) = (
        a.string("F1"),
        a.string("R1"),
        a.string("F2"),
        a.string("P"),
        a.string("Q"),
    );
    let on_patch = qcue(
        &mut a,
        "FadeCue",
        "f1",
        &[
            ("number", n1),
            ("targetMode", V::Int(1)),
            ("uniqueIDForSettingsTargetMode", p_id),
            ("fade", fade),
        ],
    );
    let reset = qcue(
        &mut a,
        "ResetCue",
        "r1",
        &[
            ("number", n2),
            ("targetMode", V::Int(1)),
            ("uniqueIDForSettingsTargetMode", q_id),
        ],
    );
    let map = qcue(
        &mut a,
        "FadeCue",
        "f2",
        &[("number", n3), ("targetMode", V::Int(2))],
    );
    let file = qlab_file(
        "patch targets",
        top,
        Some(settings),
        a,
        vec![("Main", vec![on_patch, reset, map])],
    );
    let import = read(&file).unwrap();
    let ws = &import.workspace;
    let patch = ws.patches[0].id;
    let fade = &by_number(ws, "F1").kind;
    assert_eq!(fade.target_type(), TargetType::Patch);
    assert_eq!(fade.target_patch(), Some(patch));
    let CueKind::Fade { patch_levels, .. } = fade else {
        panic!("{fade:?}");
    };
    let db = |g: f64| 20.0 * g.log10();
    let close = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-3);
    assert!(close(patch_levels.master_db, db(0.5)), "{patch_levels:?}");
    assert_eq!(patch_levels.output_db.len(), 2);
    assert!(close(patch_levels.output_db[1], db(0.25)));
    assert_eq!(patch_levels.output_db[0], None);
    assert!(close(patch_levels.device_output_db[2], db(0.5)));
    assert_eq!(
        patch_levels.crosspoints,
        vec![PatchCrosspoint {
            output: 0,
            device_output: 1,
            db: 0.0
        }]
    );
    let reset = &by_number(ws, "R1").kind;
    assert_eq!(reset.target_type(), TargetType::Patch);
    assert_eq!(reset.target_patch(), None);
    assert!(
        import
            .report
            .notes
            .iter()
            .any(|n| n.number == "R1" && n.kind == QlabNoteKind::Target)
    );
    assert!(
        import.placeholders.iter().any(|p| p.qlab_id == "f2"),
        "{:?}",
        import.placeholders
    );
}

/// A Fade's input levels (column 0 of its rows) import as its input levels, at most 0 dB; one
/// past the 64th input is left out with a note.
#[test]
fn a_fades_input_levels_import_at_most_0_db() {
    let file = one_list(|a| {
        let cell = |a: &mut Archive, row: i64, gain: f64| {
            a.object(
                "LevelEntry",
                &[
                    ("row", V::Int(row)),
                    ("column", V::Int(0)),
                    ("endValue", V::Real(gain)),
                    ("live", V::Bool(true)),
                ],
            )
        };
        let cells = [cell(a, 2, 0.5), cell(a, 3, 2.0), cell(a, 65, 0.5)];
        let keys: Vec<(V, V)> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| (a.string(&format!("{i}")), *c))
            .collect();
        let entries = a.dict(&keys);
        let fade = a.object("FadeFunction", &[("entries", entries)]);
        let number = a.string("F1");
        vec![qcue(
            a,
            "FadeCue",
            "f1",
            &[("number", number), ("fade", fade)],
        )]
    });
    let import = read(&file).unwrap();
    let CueKind::Fade { levels, .. } = &by_number(&import.workspace, "F1").kind else {
        panic!()
    };
    assert_eq!(levels.input_db.len(), 3, "{levels:?}");
    assert_eq!(levels.input_db[0], None);
    assert!(levels.input_db[1].is_some_and(|db| (db + 6.0206).abs() < 1e-3));
    assert_eq!(levels.input_db[2], Some(0.0), "never above 0 dB");
    assert!(
        import
            .report
            .notes
            .iter()
            .any(|n| n.number == "F1" && n.kind == QlabNoteKind::LevelDropped)
    );
}

/// A Network cue as QLab saves one: the message text, the duration, the fade type, the rate,
/// the values and whether they are floats.
fn network_cue(a: &mut Archive, id: &str, text: &str, fields: &[(&str, V)]) -> V {
    let number = a.string(id);
    let osc = a.string(text);
    let mut all = vec![("number", number), ("oscString", osc)];
    all.extend_from_slice(fields);
    qcue(a, "OSCCue", id, &all)
}

/// Flow: a new workspace from a QLab 5 file with a Network cue of a 5 second duration and a 1D
/// fade (from 0, to 1, floats, 20 a second) opens with that cue showing all of it, and no note
/// says any of it was dropped.
#[test]
fn a_network_cue_with_a_duration_and_a_1d_fade_imports_whole() {
    let mut a = Archive::new();
    let cue = network_cue(
        &mut a,
        "N1",
        "/lx/level #v#",
        &[
            ("duration", V::Real(5.0)),
            ("fadeType", V::Int(1)),
            ("fps", V::Int(20)),
            ("startValue", V::Real(0.0)),
            ("endValue", V::Real(1.0)),
            ("fadingFloats", V::Bool(true)),
        ],
    );
    let file = qlab_file("net", Archive::new(), None, a, vec![("Main", vec![cue])]);
    let import = read(&file).unwrap();
    let CueKind::Network { address, send, .. } = &by_number(&import.workspace, "N1").kind else {
        panic!("not a Network cue");
    };
    assert_eq!(address, "/lx/level");
    assert_eq!(send.duration, 5.0);
    assert_eq!(send.fade_type, NetworkFadeType::Fade1d);
    assert_eq!((send.fade_from, send.fade_to), (0.0, 1.0));
    assert_eq!(send.number_type, NetworkNumberType::Floats);
    assert_eq!(send.fps, 20);
    // The workspace-level passcode note is not the cue's.
    let cue_notes: Vec<_> = import
        .report
        .notes
        .iter()
        .filter(|n| n.number == "N1")
        .collect();
    assert!(cue_notes.is_empty(), "{cue_notes:?}");
    assert!(import.placeholders.is_empty());
}

/// Flow: integers, other values and a rate out of range: the number type and values come
/// through, the rate and values are put at their nearest end and the note says so.
#[test]
fn a_network_cues_integer_values_come_through_and_an_out_of_range_rate_is_clamped_and_noted() {
    let mut a = Archive::new();
    let cue = network_cue(
        &mut a,
        "N1",
        "/x #v#",
        &[
            ("duration", V::Real(2.0)),
            ("fadeType", V::Int(1)),
            ("fps", V::Int(500)),
            ("startValue", V::Real(10.0)),
            ("endValue", V::Real(-20.0)),
            ("fadingFloats", V::Bool(false)),
        ],
    );
    let file = qlab_file("net", Archive::new(), None, a, vec![("Main", vec![cue])]);
    let import = read(&file).unwrap();
    let CueKind::Network { send, .. } = &by_number(&import.workspace, "N1").kind else {
        panic!("not a Network cue");
    };
    assert_eq!(send.number_type, NetworkNumberType::Integers);
    assert_eq!((send.fade_from, send.fade_to), (10.0, -20.0));
    assert_eq!(send.fps, MAX_SEND_RATE);
    assert!(
        import.report.notes.iter().any(|n| n.detail.contains("fps")),
        "{:?}",
        import.report.notes
    );
}

/// Flow: a 2D fade, and a fade whose message has no token, import with their message and
/// duration. The 2D fade keeps its type, has no path to follow until one is drawn, and a note
/// says so; the fade without a token resends instead and a note says so. Both workspaces open.
#[test]
fn a_2d_fade_and_a_fade_without_its_token_import_with_notes() {
    let mut a = Archive::new();
    let two = network_cue(
        &mut a,
        "N2",
        "/pos #x# #y#",
        &[
            ("duration", V::Real(3.0)),
            ("fadeType", V::Int(2)),
            ("startValue", V::Real(0.25)),
            ("endValue", V::Real(0.75)),
        ],
    );
    let bare = network_cue(
        &mut a,
        "N3",
        "/lx/go",
        &[("duration", V::Real(4.0)), ("fadeType", V::Int(1))],
    );
    let file = qlab_file(
        "net",
        Archive::new(),
        None,
        a,
        vec![("Main", vec![two, bare])],
    );
    let import = read(&file).unwrap();
    let ws = &import.workspace;
    let CueKind::Network { address, send, .. } = &by_number(ws, "N2").kind else {
        panic!("not a Network cue");
    };
    assert_eq!(address, "/pos");
    assert_eq!(send.duration, 3.0);
    assert_eq!(send.fade_type, NetworkFadeType::Fade2d);
    assert!(send.path.points.is_empty() && send.path_too_short());
    let CueKind::Network { address, send, .. } = &by_number(ws, "N3").kind else {
        panic!("not a Network cue");
    };
    assert_eq!(address, "/lx/go");
    assert_eq!(send.duration, 4.0);
    assert_eq!(send.fade_type, NetworkFadeType::None);
    let noted = |n: &str| import.report.notes.iter().any(|x| x.number == n);
    assert!(noted("N2") && noted("N3"), "{:?}", import.report.notes);
    // The converted workspace is one the show file holds and loads back.
    let json = serde_json::to_string(ws).unwrap();
    assert!(serde_json::from_str::<Workspace>(&json).is_ok());
}

/// A QLab list is a cue in its file: its number, colour, flag, notes, armed state, auto-load and
/// triggers come with it. A list whose own data cannot be read keeps its cues and says so.
#[test]
fn a_qlab_lists_own_settings_and_triggers_import() {
    let mut cues = Archive::new();
    let a = memo(&mut cues, "a", &[]);
    let b = memo(&mut cues, "b", &[]);
    let text = |cues: &mut Archive, s: &str| cues.string(s);
    let fields = vec![
        ("groupMode", V::Int(0)),
        ("number", text(&mut cues, "FX")),
        ("notes", text(&mut cues, "Fly cues")),
        ("colorName", text(&mut cues, "green")),
        ("flagged", V::Bool(true)),
        ("armed", V::Bool(false)),
        ("autoLoad", V::Bool(true)),
        ("useWallClock", V::Bool(true)),
        ("wallHours", V::Int(19)),
        ("secondTriggerAction", V::Int(2)),
    ];
    let bad = vec![("groupMode", V::Int(0)), ("notes", V::Ref(99_999))];
    let lists = vec![("Effects", fields, vec![a]), ("Broken", bad, vec![b])];
    let file = qlab_file_with("lists", Archive::new(), None, cues, lists);
    let import = read(&file).unwrap();
    let notes = import.report.notes.clone();
    let (ws, _) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
    let list = &ws.cue_lists[0];
    assert_eq!(list.number.as_deref(), Some("FX"));
    let s = &list.settings;
    assert_eq!((s.notes.as_str(), s.color), ("Fly cues", CueColor::Green));
    assert!(s.flagged && !s.armed && s.auto_load);
    assert!(s.triggers.wall_clock.enabled);
    assert_eq!(s.triggers.wall_clock.hours, 19);
    assert_eq!(s.second_trigger, SecondTrigger::Stop);
    assert!(ws.cue_lists[1].settings.is_default());
    assert_eq!(ws.cue_lists[1].cues.len(), 1);
    assert!(
        notes.iter().any(|n| n.detail.contains("Broken")),
        "{notes:?}"
    );
}

/// Start, Fade and Target cues aimed at a cue list or a cart keep that target, with no note; one
/// aimed at what the file lacks has none, and its note says so.
#[test]
fn cues_aimed_at_a_cue_list_or_a_cart_arrive_with_that_target_and_no_note() {
    let mut cues = Archive::new();
    let aim = |cues: &mut Archive, class: &str, id: &str, at: &str, more: &[(&str, V)]| {
        let at = cues.string(at);
        let mut fields = vec![("cueTargetUniqueID", at)];
        fields.extend(more.iter().cloned());
        qcue(cues, class, id, &fields)
    };
    let start = aim(&mut cues, "StartCue", "a", "list-1", &[]);
    let fade = aim(&mut cues, "FadeCue", "b", "list-2", &[]);
    let lost = aim(&mut cues, "StartCue", "c", "gone", &[]);
    let number = cues.string("E");
    let target = aim(
        &mut cues,
        "TargetCue",
        "d",
        "a",
        &[("targetCueNumber", number)],
    );
    let effects = vec![("groupMode", V::Int(0)), ("number", number)];
    let lists = vec![
        ("Main", vec![], vec![start, fade, lost, target]),
        ("Effects", effects, vec![]),
        ("Spots", vec![("groupMode", V::Int(5))], vec![]),
    ];
    let file = qlab_file_with("targets", Archive::new(), None, cues, lists);
    let import = read(&file).unwrap();
    let notes: Vec<_> = (import.report.notes.iter())
        .filter(|n| n.kind == QlabNoteKind::Target)
        .map(|n| (n.qlab_id.clone(), n.detail.contains("not in the file")))
        .collect();
    assert_eq!(notes, [(Some("c".to_owned()), true)]);
    let (ws, _) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
    let list = |n: usize| Some(ws.cue_lists[n].id.as_target());
    let kinds: Vec<_> = ws.cue_lists[0].cues.iter().map(|c| &c.kind).collect();
    assert_eq!(kinds[0].target(), list(1));
    assert_eq!(kinds[1].target(), list(2));
    assert_eq!(kinds[2].target(), None);
    assert_eq!(kinds[3].target(), Some(ws.cue_lists[0].cues[0].id));
    assert_eq!(kinds[3].new_target(), list(1));
}

/// The fuzz target's seed with effects and blend modes: the file `effects_file` builds.
const EFFECTS_SEED: &[u8] = include_bytes!("../../../fuzz/qlab-seeds/effects.bin");

/// Cues and a patch with effects. QLab's form of one effect is not known, so what is inside each
/// here is made up; what holds them (`effects`, `videoEffects`, `blendMode`) is as QLab has it.
fn effects_file() -> Vec<u8> {
    let mut top = Archive::new();
    let bus = |a: &mut Archive, name: &str| {
        let name = a.string(name);
        let effect = a.object("MadeUp", &[("x", name)]);
        let effects = a.array(&[effect]);
        let bus = a.object("MadeUpBus", &[("effects", effects)]);
        a.array(&[bus])
    };
    let (cue_side, patch_side) = (bus(&mut top, "Reverb A"), bus(&mut top, "Reverb B"));
    let (id, name) = (top.string("P"), top.string("Main"));
    let patch = top.object(
        "AudioOutputPatch",
        &[
            ("uniqueID", id),
            ("name", name),
            ("cueOutputEffects", cue_side),
            ("patchOutputEffects", patch_side),
        ],
    );
    let patches = top.array(&[patch]);
    let audio = top.dict_str(&[("audioOutputPatches", patches)]);
    let settings = top.dict_str(&[("Audio", audio)]);

    let mut a = Archive::new();
    let a = &mut a;
    // Named at its top, named only deeper (an id is no name), and by its class alone.
    let (soft, unit) = (a.string("Soft Look"), a.string("unit"));
    let first = a.object("MadeUp", &[("x", soft), ("y", V::Real(0.5)), ("z", unit)]);
    let (uid, deep) = (
        a.string("6F9619FF-8B86-D011-B42D-00CF4FC964FF"),
        a.string("Deep Look"),
    );
    let inner = a.dict_str(&[("x", deep)]);
    let second = a.object("MadeUp", &[("x", uid), ("y", inner)]);
    let third = a.object("MadeUpGlow", &[("x", V::Bool(false))]);
    let entries = a.array(&[first, second, third, Archive::dangling()]);
    let pictures = a.object("MadeUpList", &[("effectEntries", entries)]);
    let echo = a.string("Echo");
    let echo = a.object("MadeUp", &[("x", echo)]);
    let sounds = a.array(&[echo]);
    let none = a.array(&[]);
    let mode = |a: &mut Archive, n| a.object("MadeUpMode", &[("index", V::Int(n))]);
    let (seven, normal) = (mode(a, 7), mode(a, 0));
    let unread = a.object("MadeUpMode", &[]);
    let sound = a.object("AudioCue", &[("effects", sounds)]);
    let full = [
        ("blendMode", seven),
        ("videoEffects", pictures),
        ("audioCue", sound),
    ];
    let cues = [
        qcue(a, "VideoCue", "video", &full),
        qcue(a, "VideoCue", "plain", &[("blendMode", normal)]),
        qcue(a, "VideoCue", "odd", &[("blendMode", unread)]),
        qcue(a, "AudioCue", "audio", &[("effects", sounds)]),
        qcue(a, "MicCue", "mic", &[("effects", sounds)]),
        qcue(
            a,
            "FadeCue",
            "fade",
            &[
                ("videoEffects", pictures),
                ("madeUpEffectValues", sounds),
                ("emptyEffects", none),
                ("anyEffects", V::Bool(true)),
            ],
        ),
        qcue(a, "FadeCue", "bare", &[("effects", none)]),
    ];
    let cues_archive = std::mem::take(a);
    let lists = vec![("Main", cues.to_vec())];
    qlab_file("effects", top, Some(settings), cues_archive, lists)
}

#[test]
fn checklist_18_effects_and_blend_modes_not_kept_are_named_with_their_cue() {
    let file = effects_file();
    assert_eq!(
        file, EFFECTS_SEED,
        "the qlab fuzz seed effects.bin is this file"
    );
    let import = read(&file).unwrap();
    assert!(import.report.unsupported.is_empty());
    let notes: Vec<(&str, &str)> = (import.report.notes.iter())
        .filter(|n| matches!(n.kind, QlabNoteKind::Effects | QlabNoteKind::Video))
        .inspect(|n| assert_eq!(n.severity, QlabNoteSeverity::Error))
        .map(|n| (n.qlab_id.as_deref().unwrap_or(""), n.detail.as_str()))
        .collect();
    let pictures = "Its video effects were not kept: “Soft Look / unit”, “Deep Look”, \
                    “MadeUpGlow”, one without a readable name.";
    let echo = "Its audio effects were not kept: “Echo”.";
    let cue_side =
        "The effects on the cue outputs of audio patch “Main” were not kept: “Reverb A”.";
    let patch_side =
        "The effects on the patch outputs of audio patch “Main” were not kept: “Reverb B”.";
    let mode = "Its blend mode (number 7 in QLab's file) was not kept, so it is Normal.";
    let unread = "Its blend mode could not be read, so it is Normal.";
    let fade = "It may fade effects (“madeUpEffectValues” in QLab's file); that was not kept.";
    assert_eq!(
        notes,
        [
            ("", cue_side),
            ("", patch_side),
            ("video", mode),
            ("video", pictures),
            ("video", echo),
            ("odd", unread),
            ("audio", echo),
            ("mic", echo),
            ("fade", pictures),
            ("fade", fade),
        ]
    );
    for cue in import.workspace.cues() {
        if let CueKind::Video { picture, .. } = &cue.kind {
            assert!(picture.is_plain());
        }
    }
    let ws = &import.workspace;
    assert_eq!(&load_show(&save_show(ws).unwrap()).unwrap().workspace, ws);
}

#[test]
fn hostile_effects_are_bounded_and_never_a_panic() {
    // The most effects a list may have, one more, and a few with long texts on many cues.
    let file = |members: usize, cues: usize| {
        one_list(|a| {
            let loud = a.string(&"x".repeat(10_000));
            let inner = a.array(&vec![loud; 1000]);
            let effect = a.object("MadeUp", &[("x", inner)]);
            let list = a.array(&vec![effect; members]);
            let all = a.object("MadeUpList", &[("effectEntries", list)]);
            (0..cues)
                .map(|i| qcue(a, "VideoCue", &format!("v{i}"), &[("videoEffects", all)]))
                .collect()
        })
    };
    let one = file(65_536, 1);
    let (import, peak) = peak_mib(|| read(&one).unwrap());
    assert!(peak < 32, "{peak} MiB");
    let note = (import.report.notes.iter())
        .find(|n| n.kind == QlabNoteKind::Effects)
        .unwrap();
    assert!(
        note.detail.ends_with("and 65528 not named here."),
        "{}",
        note.detail
    );
    // One more than is read: said, with nothing lost but the names.
    let import = read(&file(65_537, 1)).unwrap();
    let unread = "Its video effects could not all be read; those were not kept.";
    assert!(import.report.notes.iter().any(|n| n.detail == unread));
    // Damage anywhere in a file with effects.
    let places: Vec<_> = (0..EFFECTS_SEED.len()).step_by(3).collect();
    on_every_processor(&places, |&at| {
        assert!(read(&EFFECTS_SEED[..at]).is_err(), "truncated at {at}");
        let mut bad = EFFECTS_SEED.to_vec();
        bad[at] ^= if at % 2 == 0 { 0x01 } else { 0xff };
        if let Ok(import) = read(&bad) {
            let (ws, _) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
            load_show(&save_show(&ws).unwrap()).unwrap();
        }
    });
}

#[test]
fn a_note_on_effects_stays_short_whatever_the_file_calls_them() {
    let huge = "n".repeat(1024 * 1024);
    let file = one_list(|a| {
        // A name far down, past what is looked through.
        let mut deep = a.string("Far Down");
        for _ in 0..10_000 {
            deep = a.object("MadeUpDeep", &[("x", deep)]);
        }
        // A megabyte for a name, as it is and as a string object; another for a class.
        let text = a.string(&huge);
        let boxed = a.object("NSString", &[("NS.string", text)]);
        let long = a.object("MadeUpLong", &[("x", text), ("y", boxed)]);
        let class = a.object(&huge, &[]);
        // What is no text, and texts that are no names.
        let bytes = a.data(vec![0xff; 64]);
        let (blank, control) = (a.string("  "), a.string("a\u{7}b"));
        let odd = a.dict_str(&[
            ("a", bytes),
            ("b", V::Real(f64::NAN)),
            ("c", blank),
            ("d", control),
        ]);
        let mut all = vec![deep, long, class, odd, bytes, V::Int(-1), Archive::null()];
        all.resize(1000, long);
        let effects = a.array(&all);
        let entries = a.object("MadeUpList", &[("effectEntries", effects)]);
        let field = format!("effect\u{7}{}", &huge[..huge.len() / 2]);
        let fields = [
            ("videoEffects", entries),
            ("effects", effects),
            (field.as_str(), effects),
        ];
        vec![
            qcue(a, "VideoCue", "video", &fields[..1]),
            qcue(a, "FadeCue", "fade", &fields),
        ]
    });
    let (import, peak) = peak_mib(|| read(&file).unwrap());
    assert!(peak < 32, "{peak} MiB");
    let details = |cue: &str| -> Vec<&str> {
        (import.report.notes.iter())
            .filter(|n| n.kind == QlabNoteKind::Effects && n.qlab_id.as_deref() == Some(cue))
            .map(|n| n.detail.as_str())
            .collect()
    };
    let cut = "n".repeat(48);
    let none = "one without a readable name";
    let named = format!(
        "“MadeUpDeep”, “MadeUpLong”, “{cut}”, “ab”, {none}, {none}, {none}, “MadeUpLong” \
         and 992 not named here."
    );
    let pictures = format!("Its video effects were not kept: {named}");
    let sounds = format!("Its audio effects were not kept: {named}");
    let field = format!(
        "It may fade effects (“effect{}” in QLab's file); that was not kept.",
        "n".repeat(42)
    );
    assert_eq!(details("video"), [pictures.as_str()]);
    assert_eq!(details("fade"), [&sounds, &pictures, &field]);
}

/// The details of `cue`'s notes on effects and on its picture.
fn effect_details<'a>(import: &'a QlabImport, cue: &str) -> Vec<&'a str> {
    (import.report.notes.iter())
        .filter(|n| matches!(n.kind, QlabNoteKind::Effects | QlabNoteKind::Video))
        .filter(|n| n.qlab_id.as_deref() == Some(cue))
        .map(|n| n.detail.as_str())
        .collect()
}

#[test]
fn a_cue_whose_effects_are_damaged_is_kept_and_its_note_says_so() {
    let file = one_list(|a| {
        let gone = Archive::dangling();
        let entries = a.object("MadeUpList", &[("effectEntries", gone)]);
        let fields = [
            ("effects", gone),
            ("videoEffects", entries),
            ("moreEffects", gone),
            ("duration", V::Real(3.0)),
        ];
        vec![
            qcue(a, "FadeCue", "fade", &fields),
            qcue(a, "VideoCue", "video", &fields[1..2]),
            qcue(a, "AudioCue", "audio", &fields[..1]),
        ]
    });
    let import = read(&file).unwrap();
    assert!(import.report.unsupported.is_empty());
    let cues = &import.workspace.cue_lists[0].cues;
    assert!(matches!(cues[0].kind, CueKind::Fade { duration: 3.0, .. }));
    let sound = "Its audio effects could not all be read; those were not kept.";
    let picture = "Its video effects could not all be read; those were not kept.";
    let more = "It may fade effects (“moreEffects” in QLab's file); that was not kept.";
    assert_eq!(effect_details(&import, "fade"), [sound, picture, more]);
    assert_eq!(effect_details(&import, "video"), [picture]);
    assert_eq!(effect_details(&import, "audio"), [sound]);
}

#[test]
fn naming_effects_never_refuses_a_file() {
    // 2,000 cues with 8 effects each, every one with texts of 2 kB before its name.
    let file = one_list(|a| {
        let long = a.string(&"t".repeat(2000));
        let look = a.string("Look");
        let texts = a.array(&[long; 40]);
        let effect = a.object("MadeUp", &[("x", texts), ("y", look)]);
        let buried = a.array(&[long, long, look]);
        let last = a.object("MadeUp", &[("x", texts), ("y", texts), ("z", buried)]);
        let list = a.array(&[effect, last, last, last, last, last, last, last]);
        let entries = a.object("MadeUpList", &[("effectEntries", list)]);
        (0..2000)
            .map(|i| {
                let fields = [("videoEffects", entries)];
                qcue(a, "VideoCue", &format!("v{i}"), &fields)
            })
            .collect()
    });
    let import = read(&file).unwrap();
    assert_eq!(import.workspace.cues().count(), 2000);
    let first = effect_details(&import, "v0");
    assert!(first[0].contains("“Look”"), "{first:?}");
    assert_eq!(
        effect_details(&import, "v1998"),
        ["Its video effects were not kept: 8, not named here."]
    );
    // Notes on effects that would make the report too long to send are left out and counted.
    let file = one_list(|a| {
        let name = a.string(&"\u{1}".repeat(1024));
        let effects = a.array(&[V::Int(1)]);
        let mut cues: Vec<V> = (0..3500)
            .map(|i| qcue(a, "LightCue", &format!("l{i}"), &[("name", name)]))
            .collect();
        cues.extend((0..500).map(|i| {
            let fields = [
                ("name", name),
                ("effects", effects),
                ("videoEffects", effects),
                ("effectA", effects),
                ("effectB", effects),
            ];
            qcue(a, "FadeCue", &format!("f{i}"), &fields)
        }));
        cues
    });
    let report = read(&file).unwrap().report;
    assert_eq!(report.notes_omitted, 2000);
    assert!(report.notes.iter().all(|n| n.kind != QlabNoteKind::Effects));
}

#[test]
fn effects_and_blend_modes_in_another_form_are_noted() {
    let file = one_list(|a| {
        let look = a.string("Look");
        let list = a.array(&[look]);
        let (word, empty) = (a.string("Multiply"), a.object("MadeUpList", &[]));
        let none = a.array(&[]);
        let cue = |a: &mut Archive, id: &str, mode: V, effects: V| {
            let fields = [("blendMode", mode), ("videoEffects", effects)];
            qcue(a, "VideoCue", id, &fields)
        };
        vec![
            cue(a, "bare", V::Int(5), list),
            cue(a, "odd", word, V::Int(3)),
            cue(a, "object", V::Real(0.5), empty),
            cue(a, "nothing", V::Int(0), none),
            cue(a, "null", Archive::null(), Archive::null()),
        ]
    });
    let import = read(&file).unwrap();
    let mode = "Its blend mode could not be read, so it is Normal.";
    let effects = "Its video effects could not all be read; those were not kept.";
    assert_eq!(
        effect_details(&import, "bare"),
        [
            "Its blend mode (number 5 in QLab's file) was not kept, so it is Normal.",
            "Its video effects were not kept: “Look”.",
        ]
    );
    assert_eq!(effect_details(&import, "odd"), [mode, effects]);
    assert_eq!(effect_details(&import, "object"), [mode, effects]);
    assert!(effect_details(&import, "nothing").is_empty());
    assert!(effect_details(&import, "null").is_empty());
}

#[test]
fn names_in_notes_on_effects_have_no_characters_that_hide_or_turn_text() {
    let mut top = Archive::new();
    let name = top.string("De\u{202e}sk");
    let effect = top.string("Re\u{2066}verb\u{200b}");
    let effects = top.array(&[effect]);
    let bus = top.object("MadeUpBus", &[("effects", effects)]);
    let buses = top.array(&[bus]);
    let fields = [("name", name), ("cueOutputEffects", buses)];
    let patch = top.object("AudioOutputPatch", &fields);
    let patches = top.array(&[patch]);
    let audio = top.dict_str(&[("audioOutputPatches", patches)]);
    let settings = top.dict_str(&[("Audio", audio)]);
    let mut cues = Archive::new();
    let look = cues.string("\u{202e}Lo\u{7}ok");
    let class = cues.object("Made\u{202e}Up", &[]);
    let effects = cues.array(&[look, class]);
    let cue = qcue(&mut cues, "AudioCue", "a", &[("effects", effects)]);
    let lists = vec![("Main", vec![cue])];
    let import = read(&qlab_file("names", top, Some(settings), cues, lists)).unwrap();
    let details: Vec<&str> = (import.report.notes.iter())
        .filter(|n| n.kind == QlabNoteKind::Effects)
        .map(|n| n.detail.as_str())
        .collect();
    assert_eq!(
        details,
        [
            "The effects on the cue outputs of audio patch “Desk” were not kept: “Reverb”.",
            "Its audio effects were not kept: “Look”, “MadeUp”.",
        ]
    );
}

#[test]
fn effects_of_many_buses_that_share_a_list_are_all_counted() {
    let mut top = Archive::new();
    let name = top.string("Echo");
    let effect = top.object("MadeUp", &[("x", name)]);
    let effects = top.array(&vec![effect; 100]);
    let bus = top.object("MadeUpBus", &[("effects", effects)]);
    let buses = top.array(&vec![bus; 50]);
    let (id, name) = (top.string("P"), top.string("Main"));
    let fields = [
        ("uniqueID", id),
        ("name", name),
        ("cueOutputEffects", buses),
    ];
    let patch = top.object("AudioOutputPatch", &fields);
    let patches = top.array(&[patch]);
    let audio = top.dict_str(&[("audioOutputPatches", patches)]);
    let settings = top.dict_str(&[("Audio", audio)]);
    let mut a = Archive::new();
    let cues = vec![qcue(&mut a, "AudioCue", "audio", &[])];
    let lists = vec![("Main", cues)];
    let file = qlab_file("buses", top, Some(settings), a, lists);
    let import = read(&file).unwrap();
    let notes = &import.report.notes;
    assert!(
        (notes.iter()).any(|n| n.detail.ends_with("“Echo” and 4992 not named here.")),
        "{notes:?}"
    );
}

/// A child of a QLab Timeline group that continues keeps its mode when it is converted and is marked
/// for it, and so is one in a show opened from its file.
#[test]
fn a_continue_in_a_timeline_group_is_kept_and_marked_after_an_import_and_a_load() {
    let file = one_list(|a| {
        let children = [
            memo(a, "follows", &[("continueMode", V::Int(2))]),
            memo(a, "last", &[]),
        ];
        let children = a.array(&children);
        let fields = [("groupMode", V::Int(3)), ("cues", children)];
        vec![qcue(a, "GroupCue", "g", &fields)]
    });
    let import = read(&file).unwrap();
    let (ws, warnings) = import.finish(&[], QlabCueAction::Placeholder, list_id(99));
    assert!(warnings.is_empty(), "{warnings:?}");
    let group = &ws.cue_lists[0].cues[0];
    let child = &group.children()[0];
    assert_eq!(child.continue_mode, ContinueMode::AutoFollow);
    let opened = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(opened.warnings.is_empty(), "{:?}", opened.warnings);
    assert_eq!(opened.workspace, ws);
    let mut engine = openlab_core::CueEngine::new(EngineConfig::new(48_000, 0, 1).unwrap());
    engine.handle(&opened.workspace, openlab_core::Input::Tick, 0);
    let marked = vec![CueProblem::ContinueInTimeline];
    assert_eq!(engine.broken_cues(), [(child.id, marked.as_slice())]);
    assert_eq!(engine.groups_with_problems(), [group.id]);
}
