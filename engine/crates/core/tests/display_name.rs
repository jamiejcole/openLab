// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! `display_name` (QLab check R2), driven by the fixture the Swift test will share.

mod common;

use common::*;
use openlab_core::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    label: String,
    audio: bool,
    /// A Video cue instead (absent: false).
    #[serde(default)]
    video: bool,
    /// A Text cue with this text instead (absent: none).
    #[serde(default)]
    text: Option<String>,
    name: String,
    media: Option<String>,
    expected: String,
}

#[test]
fn fixture_cases() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("../../../fixtures/display_name.json")).unwrap();
    assert!(fixture.cases.len() >= 6);
    for case in fixture.cases {
        let kind = if let Some(text) = &case.text {
            let mut kind = text_kind();
            if let CueKind::Text { style, .. } = &mut kind {
                style.text = text.clone();
            }
            kind
        } else if case.video {
            CueKind::Video {
                picture: Default::default(),
                media: case.media.as_deref().map(MediaRef::new),
                stage: None,
                duration: None,
                geometry: Default::default(),
                timing: Default::default(),
                sound: Default::default(),
            }
        } else if case.audio {
            let mut kind = audio();
            if let CueKind::Audio { media, .. } = &mut kind {
                *media = case.media.as_deref().map(MediaRef::new);
            }
            kind
        } else {
            CueKind::Memo
        };
        let mut c = cue(1, kind);
        c.name = case.name;
        assert_eq!(c.display_name(), case.expected, "{}", case.label);
        assert_eq!(display_name(&c), case.expected, "{}", case.label);
    }
}

#[test]
fn renaming_the_file_changes_the_display_name_but_not_a_typed_name() {
    let mut c = cue(1, audio());
    assert_eq!(c.display_name(), "a.wav");
    if let CueKind::Audio { media, .. } = &mut c.kind {
        *media = Some(MediaRef::new("media/b.wav"));
    }
    assert_eq!(c.display_name(), "b.wav");
    assert_eq!(c.name, "", "following the file never writes `name`");
    c.name = "Typed".into();
    assert_eq!(c.display_name(), "Typed");
}

/// A Text cue with no name is named after its text's first line (at most 64 characters, whole
/// characters); a typed name wins and the text never writes `name`.
#[test]
fn a_text_cue_is_named_after_its_texts_first_line() {
    let named = |text: &str| {
        let mut c = cue(1, text_kind());
        if let CueKind::Text { style, .. } = &mut c.kind {
            style.text = text.into();
        }
        c
    };
    assert_eq!(named("Text").display_name(), "Text", "the default text");
    assert_eq!(named("Interval\nBack at 8:15").display_name(), "Interval");
    assert_eq!(named("").display_name(), "");
    let long = "\u{6295}".repeat(100);
    assert_eq!(named(&long).display_name().chars().count(), 64);
    let mut typed = named("Interval");
    typed.name = "Act two".into();
    assert_eq!(typed.display_name(), "Act two");
    assert_eq!(typed.name, "Act two");
}

fn text_kind() -> CueKind {
    text()
}
