// SPDX-License-Identifier: GPL-3.0-or-later

//! Text as every platform draws it: a Text cue's picture, and a route's name.

use openlab_core::TextAlign;
use openlab_core::stage_link::{PictureRun, TextPicture};

use super::native::{label, missing_fonts, render};

fn spec() -> TextPicture {
    TextPicture {
        text: "Hi".into(),
        font: "Helvetica-Bold".into(),
        font_size: 64.0,
        text_colour: [255, 0, 0],
        background: Some([0, 0, 255]),
        align: TextAlign::Centre,
        width: None,
        line_spacing: 1.0,
        runs: Vec::new(),
    }
}

fn at(px: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

/// The picture is as big as its text, the background fills it, and the text's colour is on
/// it; a width given is the picture's, and a missing font is told apart from one there.
#[test]
fn a_text_is_drawn_in_its_colours_at_its_own_size_or_its_width() {
    let ((w, h), px) = render(&spec()).unwrap();
    assert!((20..200).contains(&w) && (40..120).contains(&h), "{w}x{h}");
    // BGRA of the background in a corner; the text colour somewhere inside.
    assert_eq!(at(&px, w, 0, 0), [255, 0, 0, 255]);
    assert!(
        px.as_chunks::<4>().0.contains(&[0, 0, 255, 255]),
        "red text on the blue"
    );
    let wide = TextPicture {
        width: Some(600),
        background: None,
        ..spec()
    };
    let ((w, _), px) = render(&wide).unwrap();
    assert_eq!(w, 600);
    assert_eq!(at(&px, w, 0, 0), [0, 0, 0, 0], "clear without a background");
    assert_eq!(
        missing_fonts(&["Helvetica-Bold".into(), "No-Such-Font-XYZ".into()]),
        ["No-Such-Font-XYZ"]
    );
}

/// A styled part draws in its own colour, size, font and background, the rest in the
/// picture's own: a bigger part makes the picture taller, and a part in a font this machine
/// lacks still draws.
#[test]
fn styled_parts_draw_in_their_own_style() {
    let plain = TextPicture {
        text: "Hi there".into(),
        background: None,
        ..spec()
    };
    let ((_, plain_h), plain_px) = render(&plain).unwrap();
    assert!(!plain_px.as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
    let styled = TextPicture {
        runs: vec![
            PictureRun {
                start: 3,
                length: 5,
                font_size: Some(160.0),
                colour: Some([0, 0, 255]),
                background: Some([0, 255, 0]),
                underline: true,
                bold: true,
                ..PictureRun::default()
            },
            PictureRun {
                start: 0,
                length: 2,
                font: Some("No-Such-Font-XYZ".into()),
                italic: true,
                ..PictureRun::default()
            },
        ],
        ..plain
    };
    let ((_, h), px) = render(&styled).unwrap();
    assert!(h > plain_h * 2, "{h} vs {plain_h}");
    let pixels = px.as_chunks::<4>().0;
    assert!(pixels.contains(&[255, 0, 0, 255]), "blue part (BGRA)");
    assert!(pixels.contains(&[0, 255, 0, 255]), "its green background");
    assert!(pixels.contains(&[0, 0, 255, 255]), "the red rest");
}

/// A spacing under 1 never cuts a line: a single line at 0.5 has as many rows of ink as at 1.
#[test]
fn a_line_spacing_under_one_never_cuts_a_line() {
    let ink_rows = |spacing: f64| {
        let one = TextPicture {
            text: "H".into(),
            background: None,
            width: Some(200),
            line_spacing: spacing,
            ..spec()
        };
        let ((w, h), px) = render(&one).unwrap();
        let rows = (0..h)
            .filter(|&y| (0..w).any(|x| at(&px, w, x, y)[3] != 0))
            .count();
        (rows, h)
    };
    let (full, _) = ink_rows(1.0);
    let (half, height) = ink_rows(0.5);
    assert_eq!(half, full, "the whole glyph is there at 0.5");
    assert!(height >= full as u32);
}

/// Lines wrap inside a width, so a narrow width makes a taller picture; an absurd size is
/// refused before anything is allocated.
#[test]
fn lines_wrap_in_the_width_and_an_absurd_size_is_refused() {
    let long = TextPicture {
        text: "one two three four five six seven eight nine ten".into(),
        ..spec()
    };
    let ((_, wide_h), _) = render(&TextPicture {
        width: Some(2000),
        ..long.clone()
    })
    .unwrap();
    let ((_, narrow_h), _) = render(&TextPicture {
        width: Some(200),
        ..long
    })
    .unwrap();
    assert!(narrow_h > wide_h * 2, "{narrow_h} vs {wide_h}");
    let huge = TextPicture {
        text: "x\n".repeat(400),
        font_size: 1000.0,
        ..spec()
    };
    assert_eq!(render(&huge).unwrap_err(), "invalid size");
}

/// A name is drawn at the height asked, in the colour asked where it covers, clear
/// elsewhere; a long one is held to the widest; an empty one has nothing to draw.
#[test]
fn a_name_is_drawn_in_its_colour_at_its_height() {
    let ((w, h), px) = label("Output 1", 64, [0, 200, 255]).unwrap();
    assert!((62..=66).contains(&h), "{h}");
    assert!(w > h * 2, "{w} x {h}");
    let covered: Vec<&[u8; 4]> = px
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] == 255)
        .collect();
    assert!(covered.len() > 100, "{} solid pixels", covered.len());
    assert!(
        covered.iter().all(|p| **p == [255, 200, 0, 255]),
        "BGRA of the colour"
    );
    assert!(
        px.as_chunks::<4>().0.iter().any(|p| p[3] == 0),
        "clear around the text"
    );
    let ((w, _), _) = label(&"W".repeat(512), 256, [255, 255, 255]).unwrap();
    assert!(w <= 4096);
    assert!(label("", 64, [255, 255, 255]).is_err());
    // Another script draws too.
    let ((w, _), px) = label("\u{6295}\u{5f71}\u{6a5f}", 40, [255, 255, 255]).unwrap();
    assert!(w > 0 && px.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
}
