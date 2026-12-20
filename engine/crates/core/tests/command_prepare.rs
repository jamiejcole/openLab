// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! `Command::prepare`: media paths stored the way show files keep them, and a raw clipboard
//! turned into a `Paste` (WS-03, ED-05).

mod common;

use common::*;
use openlab_core::*;

const POSIX: PathStyle = PathStyle::Posix;
const WINDOWS: PathStyle = PathStyle::Windows;

fn pos() -> Position {
    Position {
        list: list_id(1),
        parent: None,
        index: 0,
    }
}

fn audio_at(n: u128, media: &str) -> Cue {
    let mut c = cue(n, audio());
    if let CueKind::Audio { media: m, .. } = &mut c.kind {
        *m = Some(MediaRef::new(media));
    }
    c
}

fn media(c: &Cue) -> &str {
    match &c.kind {
        CueKind::Audio { media: Some(m), .. } => m.as_str(),
        other => panic!("not an audio cue with a file: {other:?}"),
    }
}

fn prepared(command: Command, dir: Option<&str>, style: PathStyle) -> Command {
    let ws = workspace(vec![]);
    let mut next = 1000;
    command
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: dir,
                style,
            },
            &mut || {
                next += 1;
                cue_id(next)
            },
        )
        .unwrap()
}

fn added_media(command: Command, dir: Option<&str>, style: PathStyle) -> String {
    match prepared(command, dir, style) {
        Command::AddCue { cue, .. } => media(&cue).to_owned(),
        other => panic!("{other:?}"),
    }
}

fn add(media: &str) -> Command {
    Command::AddCue {
        at: pos(),
        cue: audio_at(1, media),
        auto_number: true,
    }
}

#[test]
fn a_file_inside_the_show_folder_is_relative_and_one_outside_is_absolute() {
    assert_eq!(
        added_media(add("/Show/media/a.wav"), Some("/Show"), POSIX),
        "media/a.wav"
    );
    assert_eq!(
        added_media(add("/Other/a.wav"), Some("/Show"), POSIX),
        "/Other/a.wav"
    );
    assert_eq!(
        added_media(add("/Show2/a.wav"), Some("/Show"), POSIX),
        "/Show2/a.wav"
    );
}

#[test]
fn a_show_never_saved_keeps_the_absolute_path() {
    assert_eq!(
        added_media(add("/Show/media/a.wav"), None, POSIX),
        "/Show/media/a.wav"
    );
}

#[test]
fn windows_paths_are_converted_and_made_relative() {
    assert_eq!(
        added_media(add(r"C:\Show\media\a.wav"), Some(r"C:\Show"), WINDOWS),
        "media/a.wav"
    );
    assert_eq!(
        added_media(add(r"D:\Lib\a.wav"), Some(r"C:\Show"), WINDOWS),
        "D:/Lib/a.wav"
    );
    assert_eq!(
        added_media(add(r"\\srv\share\a.wav"), Some(r"C:\Show"), WINDOWS),
        "//srv/share/a.wav"
    );
    assert_eq!(
        added_media(add(r"media\a.wav"), None, WINDOWS),
        "media/a.wav"
    );
}

#[test]
fn a_decomposed_name_is_stored_composed() {
    let nfd = "/Show/cafe\u{301}.wav";
    assert_eq!(added_media(add(nfd), Some("/Show"), POSIX), "caf\u{e9}.wav");
}

#[test]
fn an_empty_path_stays_empty_rather_than_becoming_the_show_folder() {
    assert_eq!(added_media(add(""), Some("/Show"), POSIX), "");
}

#[test]
fn set_kind_and_set_media_and_batch_set_are_converted() {
    let kind = audio_at(1, "/Show/k.wav").kind;
    let set_kind = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Kind { value: kind },
    };
    let Command::SetCueProperty {
        property: CueProperty::Kind { value },
        ..
    } = prepared(set_kind, Some("/Show"), POSIX)
    else {
        panic!("kind");
    };
    assert!(matches!(value, CueKind::Audio { media: Some(m), .. } if m.as_str() == "k.wav"));

    let set_media = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Media {
            value: Some(MediaRef::new("/Show/m.wav")),
        },
    };
    let Command::SetCueProperty {
        property: CueProperty::Media { value },
        ..
    } = prepared(set_media, Some("/Show"), POSIX)
    else {
        panic!("media");
    };
    assert_eq!(value.unwrap().as_str(), "m.wav");

    let batch = Command::BatchSet {
        ids: vec![cue_id(1), cue_id(2)],
        property: CueProperty::Media {
            value: Some(MediaRef::new("/Show/b.wav")),
        },
    };
    let Command::BatchSet {
        property: CueProperty::Media { value },
        ..
    } = prepared(batch, Some("/Show"), POSIX)
    else {
        panic!("batch");
    };
    assert_eq!(value.unwrap().as_str(), "b.wav");

    // Clearing the file needs no path.
    let clear = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Media { value: None },
    };
    assert_eq!(prepared(clear.clone(), Some("/Show"), POSIX), clear);
}

#[test]
fn transactions_are_prepared_command_by_command() {
    let t = Command::Transaction {
        commands: vec![add("/Show/a.wav"), add("/Out/b.wav")],
    };
    let Command::Transaction { commands } = prepared(t, Some("/Show"), POSIX) else {
        panic!("transaction");
    };
    let paths: Vec<_> = commands
        .into_iter()
        .map(|c| match c {
            Command::AddCue { cue, .. } => media(&cue).to_owned(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(paths, ["a.wav", "/Out/b.wav"]);
}

#[test]
fn a_raw_clipboard_becomes_a_paste_of_fresh_ids_with_converted_media() {
    let command = Command::PasteClipboard {
        at: pos(),
        cues: vec![audio_at(1, "/Show/a.wav"), cue(2, CueKind::Memo)],
        source_dir: None,
    };
    // The copied cues are still in the workspace, so the paste is a copy.
    let ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    let mut next = 1000;
    let Command::Paste { cues, .. } = command
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: Some("/Show"),
                style: POSIX,
            },
            &mut || {
                next += 1;
                cue_id(next)
            },
        )
        .unwrap()
    else {
        panic!("paste");
    };
    assert_eq!(
        cues.iter().map(|c| c.id).collect::<Vec<_>>(),
        [cue_id(1001), cue_id(1002)]
    );
    assert_eq!(media(&cues[0]), "a.wav");
}

#[test]
fn a_prepared_paste_applies_and_an_unprepared_one_is_refused() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let raw = Command::PasteClipboard {
        at: pos(),
        cues: vec![cue(1, CueKind::Memo)],
        source_dir: None,
    };
    assert_eq!(ws.apply(raw.clone()), Err(CommandError::NotPrepared));
    assert_eq!(ws.cue_lists[0].cues.len(), 1);
    let ready = raw
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: None,
                style: POSIX,
            },
            &mut || cue_id(77),
        )
        .unwrap();
    ws.apply(ready).unwrap();
    assert_eq!(ws.cue_lists[0].cues[0].id, cue_id(77));
}

/// The old Swift `CueEditor.preparePaste` test, now that the engine owns the rule: a group with
/// children, targets inside and outside the clipboard, repeated and empty numbers, a patch and a
/// network destination this workspace lacks.
#[test]
fn a_nested_clipboard_from_another_workspace_is_repaired_for_this_one() {
    // The cues the clipboard holds are still here (this is a copy), as plain memos.
    let ws = workspace(vec![
        numbered(50, "1", CueKind::Memo),
        cue(51, CueKind::Memo),
        cue(10, CueKind::Memo),
        cue(11, CueKind::Memo),
        cue(12, CueKind::Memo),
        cue(13, CueKind::Memo),
        cue(14, CueKind::Memo),
        cue(15, CueKind::Memo),
        cue(20, CueKind::Memo),
    ]);
    let mut a = numbered(11, "7", audio());
    if let CueKind::Audio { patch, .. } = &mut a.kind {
        *patch = patch_id(99);
    }
    let net = cue(
        15,
        CueKind::Network {
            destination: net_id(98),
            address: "/x".into(),
            args: vec![],
            send: Default::default(),
        },
    );
    let children = vec![
        a,
        numbered(12, "7", fade(11)),
        numbered(13, "", fade(404)),
        cue(14, fade(51)),
        net,
    ];
    let clipboard = vec![
        numbered(10, "1", group(children)),
        numbered(20, "8", fade(10)),
    ];
    let command = Command::PasteClipboard {
        at: pos(),
        cues: clipboard,
        source_dir: None,
    };
    let mut next = 1000;
    let Command::Paste { cues, .. } = command
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: None,
                style: POSIX,
            },
            &mut || {
                next += 1;
                cue_id(next)
            },
        )
        .unwrap()
    else {
        panic!("paste");
    };
    let CueKind::Group { children: kids, .. } = &cues[0].kind else {
        panic!("group");
    };
    assert_eq!(cues[0].id, cue_id(1001));
    assert_eq!(
        kids.iter().map(|c| c.id).collect::<Vec<_>>(),
        [1002, 1003, 1004, 1005, 1006].map(cue_id)
    );
    assert_eq!(kids[1].kind.target(), Some(cue_id(1002)), "inside: follows");
    assert_eq!(
        cues[1].kind.target(),
        Some(cue_id(1001)),
        "between top-level cues"
    );
    assert_eq!(kids[2].kind.target(), None, "missing: cleared");
    assert_eq!(kids[3].kind.target(), Some(cue_id(51)), "existing: kept");
    assert!(matches!(&kids[0].kind, CueKind::Audio { patch, .. } if *patch == patch_id(1)));
    assert!(
        matches!(&kids[4].kind, CueKind::Network { destination, .. } if *destination == net_id(1))
    );
    assert_eq!(cues[0].number, None, "1 is in use");
    assert_eq!(kids[0].number.as_deref(), Some("7"));
    assert_eq!(kids[1].number, None, "repeated inside the clipboard");
    assert_eq!(kids[2].number, None, "empty");
    assert_eq!(cues[1].number.as_deref(), Some("8"));
}

/// `docs/file-format.md` 4.3: a path already in a file is read as written. Copying such a cue
/// must not turn `../Audio/x.wav` into an absolute path that breaks when the folders move.
#[test]
fn a_relative_path_leaving_the_show_folder_is_kept_when_pasted_or_edited() {
    let paste = Command::PasteClipboard {
        at: pos(),
        cues: vec![audio_at(1, "../Audio/x.wav")],
        source_dir: None,
    };
    let Command::Paste { cues, .. } = prepared(paste, Some("/Show"), POSIX) else {
        panic!("paste");
    };
    assert_eq!(media(&cues[0]), "../Audio/x.wav");
    let edit = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Kind {
            value: audio_at(1, "../Audio/x.wav").kind,
        },
    };
    let Command::SetCueProperty {
        property: CueProperty::Kind { value },
        ..
    } = prepared(edit, Some("/Show"), POSIX)
    else {
        panic!("kind");
    };
    let CueKind::Audio { media: Some(m), .. } = value else {
        panic!("audio");
    };
    assert_eq!(m.as_str(), "../Audio/x.wav");
}

/// A case-sensitive volume can hold `/Vol/Show` and `/Vol/show`, and `..` can pass through a
/// symlink: only a path literally under the show folder is made relative.
#[test]
fn a_path_not_literally_under_the_show_folder_stays_absolute_as_sent() {
    for sent in ["/Vol/show/x.wav", "/Vol/Show/link/../x.wav"] {
        assert_eq!(added_media(add(sent), Some("/Vol/Show"), POSIX), sent);
    }
    assert_eq!(
        added_media(add("/Vol/Show/a/x.wav"), Some("/Vol/Show"), POSIX),
        "a/x.wav"
    );
}

fn paste_from(source: Option<&str>, file: &str, dest: Option<&str>, style: PathStyle) -> String {
    let command = Command::PasteClipboard {
        at: pos(),
        cues: vec![audio_at(1, file)],
        source_dir: source.map(str::to_owned),
    };
    let Command::Paste { cues, .. } = prepared(command, dest, style) else {
        panic!("paste");
    };
    media(cues.first().unwrap()).to_owned()
}

#[test]
fn a_relative_path_pasted_into_a_show_in_another_folder_keeps_naming_its_file() {
    // Show A's "media/a.wav" is /A/media/a.wav; B lives elsewhere, so it must go absolute.
    assert_eq!(
        paste_from(Some("/A"), "media/a.wav", Some("/B"), POSIX),
        "/A/media/a.wav"
    );
    // Climbing out of the source folder resolves lexically.
    assert_eq!(
        paste_from(Some("/A/show"), "../lib/a.wav", Some("/B"), POSIX),
        "/A/lib/a.wav"
    );
}

#[test]
fn a_pasted_file_inside_the_destination_folder_is_stored_relative_again() {
    // Source folder is a sub-folder of the destination.
    assert_eq!(
        paste_from(Some("/B/sub"), "a.wav", Some("/B"), POSIX),
        "sub/a.wav"
    );
    // Same folder: the path is untouched, `..` and all.
    assert_eq!(
        paste_from(Some("/B"), "../lib/a.wav", Some("/B"), POSIX),
        "../lib/a.wav"
    );
}

#[test]
fn pasting_into_an_untitled_show_keeps_the_resolved_absolute_path() {
    assert_eq!(
        paste_from(Some("/A"), "media/a.wav", None, POSIX),
        "/A/media/a.wav"
    );
}

#[test]
fn a_clipboard_from_an_untitled_show_is_left_as_it_is() {
    // Absolute paths stay absolute outside the destination, relative inside it.
    assert_eq!(
        paste_from(None, "/Lib/a.wav", Some("/B"), POSIX),
        "/Lib/a.wav"
    );
    assert_eq!(paste_from(None, "/B/a.wav", Some("/B"), POSIX), "a.wav");
    // Nothing to resolve against: relative stays as written.
    assert_eq!(
        paste_from(None, "media/a.wav", Some("/B"), POSIX),
        "media/a.wav"
    );
    // A relative source folder is no folder.
    assert_eq!(
        paste_from(Some("A"), "media/a.wav", Some("/B"), POSIX),
        "media/a.wav"
    );
}

#[test]
fn windows_source_folders_and_case_variants() {
    let w = PathStyle::Windows;
    assert_eq!(
        paste_from(Some(r"C:\Show A"), r"media\a.wav", Some(r"D:\Show B"), w),
        "C:/Show A/media/a.wav"
    );
    // No case folding: a differently-cased destination folder is not "inside".
    assert_eq!(
        paste_from(Some(r"C:\Show A"), "a.wav", Some(r"c:\show a\x"), w),
        "C:/Show A/a.wav"
    );
}

#[test]
fn nfd_names_and_backslashes_in_a_posix_source_are_kept_as_names() {
    // NFD "e" + acute in the source folder becomes NFC in the stored absolute path; a backslash
    // is a file-name character on macOS.
    assert_eq!(
        paste_from(Some("/A/Cafe\u{301}"), "Door\\Slam.wav", Some("/B"), POSIX),
        "/A/Caf\u{e9}/Door\\Slam.wav"
    );
}

#[test]
fn an_empty_media_path_is_left_alone_when_pasting_from_a_folder() {
    assert_eq!(paste_from(Some("/A"), "", Some("/B"), POSIX), "");
}
