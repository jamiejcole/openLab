// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! End to end with real audio files: WAV, AIFF, FLAC, ALAC, MP3, AAC and Ogg files are added,
//! edited, played and saved through the client messages the app sends (decoded from JSON),
//! rendered offline at 44.1 and 48 kHz, and the output is measured: levels, routing, mutes,
//! fades and their curves, slices and integrated fades, groups, playlists, continues, Stop and
//! Panic, rate conversion, save and reopen (AUD-01, AUD-06, AUD-09, AUD-10, AUD-12, GRP-01).

use std::path::{Path, PathBuf};

use crate::show::media::{self, Pcm};
use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, Outcome, ServerMessage, TransportAction, WireCueState, WireWarning,
    decode_client,
};
use openlab_core::{
    AudioDomain, BuiltInFadeShape, Command, ContinueMode, Crosspoint, Cue, CueKind, CueLevels,
    CueProperty, CueState, CurvePoint, CurveShape, CurveType, FadeCueCurve, FadeCurve, FadeLevels,
    FadeSpec, GroupMode, MediaRef, PlayCount, RampCurve, RampShape, SILENCE_DB, Workspace,
    db_to_gain,
};
use openlab_engine::control::offline::OfflineShow;

const R48: u32 = 48_000;
const R44: u32 = 44_100;
const B: u64 = 256;
/// A quarter second at 48 kHz.
const Q: usize = 12_000;

fn uuid(n: u128) -> String {
    uuid::Uuid::from_u128(n).to_string()
}

/// A compressed fixture of the audio crate (its fixtures/generate.sh): 0.5 s, 44.1 kHz
/// stereo, left 440 Hz at 0.5, right 1000 Hz at 0.25.
fn audio_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../audio/tests/fixtures")
        .join(name)
}

/// The reference stereo tone (left 440 Hz at 0.5, right 1000 Hz at 0.25), `secs` long.
fn tone_file(name: &str, rate: u32, secs: f64, aiff: bool, fmt: Pcm) -> PathBuf {
    let frames = (secs * f64::from(rate)).round() as usize;
    let samples = media::tone(frames, rate);
    let bytes = if aiff {
        media::aiff(&samples, 2, rate, fmt)
    } else {
        media::wav(&samples, 2, rate, fmt)
    };
    media::temp_file(name, &bytes)
}

/// A mono 24-bit WAV of constant 0.5 at 48 kHz: its output is the gain envelope times 0.5.
fn dc_wav(frames: usize) -> PathBuf {
    media::temp_file("dc.wav", &media::wav(&dc(frames, 0.5), 1, R48, Pcm::I24))
}

/// An audio cue with file channel n routed to cue output n at 0 dB, as the app creates one.
fn stereo(n: u128, path: &Path) -> Cue {
    let mut c = audio(n, path, 0);
    levels(&mut c).crosspoints.push(Crosspoint {
        input: 1,
        output: 1,
        db: 0.0,
        mute: false,
    });
    c
}

fn levels(c: &mut Cue) -> &mut CueLevels {
    match &mut c.kind {
        CueKind::Audio { levels, .. } => levels,
        _ => panic!("not an audio cue"),
    }
}

fn fade(n: u128, target: u128, secs: f64, curve: FadeCurve, master_db: f64, stop: bool) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: secs,
            curve: openlab_core::FadeCueCurve::like(curve),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(master_db),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: stop,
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

fn group(n: u128, mode: GroupMode, children: Vec<Cue>) -> Cue {
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )
}

fn playlist(loop_: bool, shuffle: bool) -> GroupMode {
    GroupMode::Playlist { loop_, shuffle }
}

/// Sends one client message given as JSON (what the app writes on its socket) and checks the
/// engine accepted it.
fn app(s: &mut OfflineShow, json: &str) -> Vec<ServerMessage> {
    let replies = s.send(decode_client(json).unwrap());
    for r in &replies {
        if let ServerMessage::Result { outcome, .. } = r {
            assert!(matches!(outcome, Outcome::Ok(_)), "{json} -> {outcome:?}");
        }
    }
    assert_eq!(s.stalls(), 0);
    s.settle_media();
    replies
}

fn command(s: &mut OfflineShow, command: &str) {
    let json = format!(
        r#"{{"type":"command","id":{},"command":{command}}}"#,
        s.request_id().0
    );
    app(s, &json);
}

/// A transport action; returns the sample it is scheduled on.
fn transport(s: &mut OfflineShow, action: &str) -> usize {
    let at = s.now() as usize;
    let json = format!(
        r#"{{"type":"transport","id":{},"action":{action}}}"#,
        s.request_id().0
    );
    app(s, &json);
    at
}

/// GO on the main list.
fn go_app(s: &mut OfflineShow) -> usize {
    transport(s, &format!(r#"{{"type":"go","list":"{}"}}"#, uuid(900)))
}

/// `AddCue` of `cue` at `index` of the main list, the cue as JSON like the app's.
fn add(s: &mut OfflineShow, cue: &Cue, index: usize) {
    let cue = serde_json::to_string(cue).unwrap();
    command(
        s,
        &format!(
            r#"{{"type":"add_cue","at":{{"list":"{}","parent":null,"index":{index}}},"cue":{cue},"auto_number":false}}"#,
            uuid(900)
        ),
    );
}

/// `SetCueProperty { kind }`: a whole-kind replacement, as a client may still send.
fn set_kind(s: &mut OfflineShow, n: u128, kind: &CueKind) {
    let kind = serde_json::to_string(kind).unwrap();
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind","value":{kind}}}}}"#,
            uuid(n)
        ),
    );
}

/// An offline show at `rate` built from the app's commands: an empty list, then each cue.
fn app_show(cues: &[Cue], rate: u32) -> OfflineShow {
    let mut s = show_at(workspace(vec![]), rate, B);
    for (i, c) in cues.iter().enumerate() {
        add(&mut s, c, i);
    }
    s
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

fn rms_db(x: &[f32]) -> f64 {
    db(media::rms(x))
}

fn close(got: f64, want: f64, tol: f64, what: &str) {
    assert!(
        (got - want).abs() <= tol,
        "{what}: {got:.4}, want {want:.4} ± {tol}"
    );
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

/// The tone's left (0.5 peak) and right (0.25 peak) RMS in dBFS.
fn tone_db() -> (f64, f64) {
    (db(0.5 / 2f64.sqrt()), db(0.25 / 2f64.sqrt()))
}

/// The app's Finder drop of `path`: the golden `AddCue` the Swift side is checked against
/// (`engine/fixtures/protocol/client/command_add_new_audio_cue.json`), with only the list, patch
/// and file pointed at this show's. Its levels and routing are sent as the app sends them.
fn drop_like_app(s: &mut OfflineShow, path: &Path) -> u128 {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/protocol/client/command_add_new_audio_cue.json"),
    )
    .unwrap();
    let mut message = decode_client(&text).unwrap();
    let ClientMessage::Command { id, command, .. } = &mut message else {
        panic!("not a command");
    };
    *id = s.request_id();
    let Command::AddCue { at, cue, .. } = command.as_mut() else {
        panic!("not an AddCue");
    };
    at.list = list_id();
    let CueKind::Audio { media, patch, .. } = &mut cue.kind else {
        panic!("not an audio cue");
    };
    *media = Some(MediaRef::new(path.to_str().unwrap()));
    *patch = patch_id();
    let cue = cue.id.0.as_u128();
    let replies = s.send(message);
    assert!(
        replies.iter().all(|r| !matches!(
            r,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )),
        "{replies:?}"
    );
    s.settle_media();
    cue
}

#[test]
fn a_stereo_file_dropped_like_the_app_plays_left_on_one_and_right_on_two() {
    let path = tone_file("drop.wav", R48, 0.5, false, Pcm::I24);
    let mut s = show_at(workspace(vec![]), R48, B);
    let n = drop_like_app(&mut s, &path);
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let (l, r) = (s.channel(0), s.channel(1));
    let w = at + 4800..at + 19_200;
    close(rms_db(&l[w.clone()]), tone_db().0, 0.01, "left dB");
    close(rms_db(&r[w.clone()]), tone_db().1, 0.01, "right dB");
    close(media::frequency(&l[w.clone()], R48), 440.0, 0.05, "left Hz");
    close(media::frequency(&r[w], R48), 1000.0, 0.05, "right Hz");
    assert_eq!(state(&s, n), CueState::Idle);
}

#[test]
fn a_mono_file_dropped_like_the_app_plays_on_output_one_only() {
    // QLab 5's default levels: input 1 to output 1 only (a mono file is not spread).
    let x = media::sine(R48 as usize / 2, R48, 440.0, 0.5);
    let path = media::temp_file("mono.wav", &media::wav(&x, 1, R48, Pcm::I16));
    let mut s = show_at(workspace(vec![]), R48, B);
    drop_like_app(&mut s, &path);
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let w = at + 4800..at + 19_200;
    close(rms_db(&s.channel(0)[w]), tone_db().0, 0.01, "output 1 dB");
    assert!(
        s.channel(1).iter().all(|&v| v == 0.0),
        "output 2 not silent"
    );
}

#[test]
fn every_format_plays_at_its_recorded_level_pitch_and_length() {
    let tone = tone_db();
    // The lossy fixtures' own levels, 0.1 to 0.4 s in, as macOS's decoder (afconvert) measures
    // them: the MP3 encoder left the tone 0.45 dB low, the AAC encoder its right channel 0.1 dB.
    let mp3 = (-9.479, -15.499);
    let aac = (-9.035, -15.156);
    // (file, expected left/right dBFS, level tolerance dB, right channel Hz tolerance, length
    // tolerance in frames at 48 kHz)
    let files = [
        (
            tone_file("i16.wav", R48, 0.5, false, Pcm::I16),
            tone,
            0.01,
            0.1,
            0,
        ),
        (
            tone_file("i24.wav", R48, 0.5, false, Pcm::I24),
            tone,
            0.01,
            0.1,
            0,
        ),
        (
            tone_file("f32.wav", R48, 0.5, false, Pcm::F32),
            tone,
            0.01,
            0.1,
            0,
        ),
        (
            tone_file("i16.aiff", R48, 0.5, true, Pcm::I16),
            tone,
            0.01,
            0.1,
            0,
        ),
        (
            tone_file("i24.aiff", R48, 0.5, true, Pcm::I24),
            tone,
            0.01,
            0.1,
            0,
        ),
        // 44.1 kHz files on a 48 kHz device: resampled.
        (
            tone_file("i16-44.wav", R44, 0.5, false, Pcm::I16),
            tone,
            0.01,
            0.1,
            2,
        ),
        (
            tone_file("i24-44.aiff", R44, 0.5, true, Pcm::I24),
            tone,
            0.01,
            0.1,
            2,
        ),
        (audio_fixture("tone.flac"), tone, 0.01, 0.1, 2),
        (audio_fixture("tone-alac.m4a"), tone, 0.01, 0.1, 2),
        // Lossy: encoders pad or trim the ends.
        (audio_fixture("tone.mp3"), mp3, 0.01, 0.1, 2400),
        (audio_fixture("tone.m4a"), aac, 0.01, 0.1, 2400),
        // ffmpeg's built-in Vorbis encoder (the only one that made the fixture) distorts the
        // quieter channel to ~991 Hz; ffmpeg's own decoder hears the same (audio decode tests).
        (audio_fixture("tone.ogg"), tone, 0.1, 12.0, 2400),
    ];
    for (path, (l_db, r_db), tol, r_hz_tol, len_tol) in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut s = app_show(&[stereo(1, &path)], R48);
        let at = go_app(&mut s);
        s.run(u64::from(R48));
        assert_eq!(s.stalls(), 0, "{name}");
        let (l, r) = (s.channel(0), s.channel(1));
        let w = at + 4800..at + 19_200;
        close(rms_db(&l[w.clone()]), l_db, tol, &format!("{name} left dB"));
        close(
            rms_db(&r[w.clone()]),
            r_db,
            tol,
            &format!("{name} right dB"),
        );
        let hz = media::frequency(&l[w.clone()], R48);
        close(hz, 440.0, 0.05, &format!("{name} left Hz"));
        let hz = media::frequency(&r[w], R48);
        close(hz, 1000.0, r_hz_tol, &format!("{name} right Hz"));
        // 0.5 s is 24000 frames at the device rate, whatever the file's rate.
        let end = last_nonzero(&l).unwrap().max(last_nonzero(&r).unwrap()) + 1;
        let len = end as i64 - at as i64;
        assert!(
            (len - 24_000).abs() <= len_tol,
            "{name}: played {len} frames, want 24000 ± {len_tol}"
        );
        assert_eq!(state(&s, 1), CueState::Idle, "{name}");
        assert_eq!(s.control().live_voices(), 0, "{name}");
    }
}

#[test]
fn a_48k_file_on_a_44k_device_keeps_its_pitch_and_length() {
    let path = tone_file("i24-48.wav", R48, 0.5, false, Pcm::I24);
    let mut s = app_show(&[stereo(1, &path)], R44);
    let at = go_app(&mut s);
    s.run(u64::from(R44));
    let (l, r) = (s.channel(0), s.channel(1));
    let w = at + 4410..at + 17_640;
    close(media::frequency(&l[w.clone()], R44), 440.0, 0.05, "left Hz");
    close(
        media::frequency(&r[w.clone()], R44),
        1000.0,
        0.1,
        "right Hz",
    );
    close(rms_db(&l[w]), tone_db().0, 0.02, "left dB");
    let end = last_nonzero(&l).unwrap().max(last_nonzero(&r).unwrap()) + 1;
    let len = end as i64 - at as i64;
    assert!((len - 22_050).abs() <= 2, "played {len} frames, want 22050");
}

/// Left and right RMS in dBFS of the tone file played once, 0.1 to 0.4 s in, with `edit`
/// applied to the cue and `ws_edit` to the workspace.
fn measure(edit: impl FnOnce(&mut Cue), ws_edit: impl FnOnce(&mut Workspace)) -> (f64, f64) {
    let path = tone_file("lv.wav", R48, 0.5, false, Pcm::I24);
    let mut c = stereo(1, &path);
    edit(&mut c);
    let mut ws = workspace(vec![]);
    ws_edit(&mut ws);
    let mut s = show_at(ws, R48, B);
    add(&mut s, &c, 0);
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let w = at + 4800..at + 19_200;
    (rms_db(&s.channel(0)[w.clone()]), rms_db(&s.channel(1)[w]))
}

#[test]
fn levels_routing_and_mutes_are_heard_to_the_hundredth_of_a_db() {
    let (l0, r0) = measure(|_| {}, |_| {});
    close(l0, tone_db().0, 0.01, "unity left");
    close(r0, tone_db().1, 0.01, "unity right");
    let check = |(l, r): (f64, f64), (wl, wr): (f64, f64), what: &str| {
        close(l - l0, wl, 0.01, &format!("{what} left"));
        close(r - r0, wr, 0.01, &format!("{what} right"));
    };
    check(
        measure(|c| levels(c).master_db = -6.0, |_| {}),
        (-6.0, -6.0),
        "cue master -6",
    );
    check(
        measure(|c| levels(c).outputs[0].db = -3.0, |_| {}),
        (-3.0, 0.0),
        "cue output 1 -3",
    );
    check(
        measure(|c| levels(c).crosspoints[1].db = -10.0, |_| {}),
        (0.0, -10.0),
        "crosspoint 2,2 -10",
    );
    check(
        measure(
            |c| {
                let l = levels(c);
                l.master_db = -6.0;
                l.outputs[0].db = -3.0;
                l.crosspoints[0].db = -1.5;
            },
            |_| {},
        ),
        (-10.5, -6.0),
        "gains in series add",
    );
    check(
        measure(|_| {}, |ws| ws.patches[0].outputs[0].level_db = -6.0),
        (-6.0, 0.0),
        "patch output 1 -6",
    );
    check(
        measure(|_| {}, |ws| ws.patches[0].master_db = -6.0),
        (-6.0, -6.0),
        "patch master -6",
    );
    // A mute is silence, exactly, and leaves the other side alone.
    let (l, r) = measure(|c| levels(c).outputs[1].mute = true, |_| {});
    close(l, l0, 0.01, "cue output 2 muted: left");
    assert_eq!(r, f64::NEG_INFINITY, "cue output 2 muted");
    let (l, r) = measure(|c| levels(c).crosspoints[0].mute = true, |_| {});
    assert_eq!(l, f64::NEG_INFINITY, "crosspoint 1,1 muted");
    close(r, r0, 0.01, "crosspoint 1,1 muted: right");
    let (l, r) = measure(|_| {}, |ws| ws.patches[0].outputs[1].mute = true);
    close(l, l0, 0.01, "patch output 2 muted: left");
    assert_eq!(r, f64::NEG_INFINITY, "patch output 2 muted");
}

#[test]
fn crossed_routing_sends_each_file_channel_where_the_matrix_says() {
    let path = tone_file("x.wav", R48, 0.5, false, Pcm::I24);
    let mut c = audio(1, &path, 1);
    levels(&mut c).crosspoints.push(Crosspoint {
        input: 1,
        output: 0,
        db: 0.0,
        mute: false,
    });
    let mut s = app_show(&[c], R48);
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let w = at + 4800..at + 19_200;
    let (l, r) = (s.channel(0), s.channel(1));
    close(media::frequency(&l[w.clone()], R48), 1000.0, 0.1, "left Hz");
    close(
        media::frequency(&r[w.clone()], R48),
        440.0,
        0.05,
        "right Hz",
    );
    close(rms_db(&l[w.clone()]), tone_db().1, 0.01, "left dB");
    close(rms_db(&r[w]), tone_db().0, 0.01, "right dB");
}

#[test]
fn a_level_edit_on_a_playing_cue_is_heard_at_once() {
    let path = tone_file("edit.wav", R48, 1.0, false, Pcm::I24);
    let c = stereo(1, &path);
    let mut s = app_show(std::slice::from_ref(&c), R48);
    let at = go_app(&mut s);
    s.run(9600);
    let mut kind = c.kind.clone();
    if let CueKind::Audio { levels, .. } = &mut kind {
        levels.master_db = -6.0;
    }
    let te = s.now() as usize;
    set_kind(&mut s, 1, &kind);
    s.run(u64::from(R48));
    let l = s.channel(0);
    let before = rms_db(&l[at + 2400..te - 480]);
    // The edit ramps over 10 ms (480 frames); measured past it.
    let after = rms_db(&l[te + 960..at + 45_600]);
    close(after - before, -6.0, 0.01, "edited master");
}

/// The model's level of cue `n`, as the engine holds it now.
fn model_levels(s: &OfflineShow, n: u128) -> CueLevels {
    s.control()
        .workspace()
        .find_cue(id(n))
        .and_then(|c| c.kind.levels())
        .cloned()
        .unwrap()
}

/// `kind_fields` with `levels` (JSON), as the app sends a levels edit.
fn set_levels(s: &mut OfflineShow, n: u128, levels: &str) {
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{{"levels":{levels}}}}}}}"#,
            uuid(n)
        ),
    );
}

/// Trim (#953): a cue with trim at -6 dB and a Fade cue fading its level to -20 dB sounds at
/// -26 dB, and the Fade does not change the trim.
#[test]
fn a_cue_with_trim_at_minus_6_and_a_fade_to_minus_20_sounds_at_minus_26() {
    let path = dc_wav(4 * R48 as usize);
    let mut c = audio(1, &path, 0);
    levels(&mut c).trim_db = -6.0;
    let cues = [
        c,
        fade_on(2, 1, 1.0, FadeCueCurve::like(FadeCurve::Linear), -20.0),
    ];
    let mut s = app_show(&cues, R48);
    let at = go_app(&mut s);
    s.run(4800);
    close(
        db(f64::from(s.channel(0)[at + 2400]) / 0.5),
        -6.0,
        0.001,
        "trimmed before the fade",
    );
    let tf = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let after = db(f64::from(s.channel(0)[tf + R48 as usize + 4800]) / 0.5);
    close(after, -26.0, 0.001, "trim and fade add");
    let l = model_levels(&s, 1);
    assert_eq!(
        (l.trim_db, l.master_db),
        (-6.0, 0.0),
        "the trim is the cue's own"
    );
}

/// Trim (#953): a playing cue, main trim at 0. The user types -12 into an output's trim: that
/// output drops by 12 dB at once, with no gap, and the other output is unchanged.
#[test]
fn a_playing_cue_with_main_trim_0_and_minus_12_typed_into_an_output_trim_drops_that_output_only() {
    let path = tone_file("trim.wav", R48, 1.0, false, Pcm::I24);
    let c = stereo(1, &path);
    let mut s = app_show(std::slice::from_ref(&c), R48);
    let at = go_app(&mut s);
    s.run(9600);
    let te = s.now() as usize;
    let edited = serde_json::to_string(&CueLevels {
        output_trim_db: vec![0.0, -12.0],
        ..model_levels(&s, 1)
    })
    .unwrap();
    set_levels(&mut s, 1, &edited);
    s.run(u64::from(R48));
    let (l, r) = (s.channel(0), s.channel(1));
    let w0 = at + 2400..te - 480;
    let w1 = te + 960..at + 45_600;
    close(
        rms_db(&r[w1.clone()]) - rms_db(&r[w0.clone()]),
        -12.0,
        0.01,
        "output 2",
    );
    close(
        rms_db(&l[w1]) - rms_db(&l[w0]),
        0.0,
        0.01,
        "output 1 unchanged",
    );
    // No gap: the edit's 10 ms ramp never leaves a run of silence on the trimmed output.
    assert!(
        r[te..te + 2400]
            .windows(48)
            .all(|w| w.iter().any(|&v| v != 0.0)),
        "a gap in output 2"
    );
}

/// Input levels (#803): input 1 at -6 dB and its crosspoint at -6 dB give -12 dB at the output
/// (the input level is before the grid), and a Fade cue moving that crosspoint to -20 dB leaves
/// the input level as it is: the output ends at -26 dB.
#[test]
fn input_1_at_minus_6_and_a_crosspoint_at_minus_6_is_minus_12_and_a_fade_of_the_crosspoint_leaves_the_input()
 {
    let path = dc_wav(4 * R48 as usize);
    let mut c = audio(1, &path, 0);
    levels(&mut c).input_db = vec![-6.0];
    levels(&mut c).crosspoints[0].db = -6.0;
    let mut f = fade_on(2, 1, 1.0, FadeCueCurve::like(FadeCurve::Linear), 0.0);
    if let CueKind::Fade { levels, .. } = &mut f.kind {
        levels.master_db = None;
        levels.crosspoints = vec![openlab_core::FadeCrosspoint {
            input: 0,
            output: 0,
            db: -20.0,
        }];
    }
    let mut s = app_show(&[c, f], R48);
    let at = go_app(&mut s);
    s.run(4800);
    close(
        db(f64::from(s.channel(0)[at + 2400]) / 0.5),
        -12.0,
        0.001,
        "input then crosspoint",
    );
    let tf = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let after = db(f64::from(s.channel(0)[tf + R48 as usize + 4800]) / 0.5);
    close(after, -26.0, 0.001, "the fade moved the crosspoint only");
    assert_eq!(model_levels(&s, 1).input_db, vec![-6.0]);
}

/// Input levels (#803): a playing cue with a crosspoint at 0 dB. The user lowers input 1 to
/// -12 dB: its contribution to every output drops by 12 dB with no gap, and input 2's is
/// unchanged. Input 1 (1 kHz, 0.5 peak) goes to both outputs and input 2 (440 Hz, 0.25 peak)
/// to output 2 as well, so output 2's level says how much of each it carries.
#[test]
fn a_playing_cue_with_input_1_lowered_to_minus_12_drops_its_contribution_to_every_output_only() {
    let path = tone_file("inputs.wav", R48, 1.0, false, Pcm::I24);
    let mut c = stereo(1, &path);
    levels(&mut c).crosspoints.push(Crosspoint {
        input: 0,
        output: 1,
        db: 0.0,
        mute: false,
    });
    let mut s = app_show(std::slice::from_ref(&c), R48);
    let at = go_app(&mut s);
    s.run(9600);
    let te = s.now() as usize;
    let edited = serde_json::to_string(&CueLevels {
        input_db: vec![-12.0],
        ..model_levels(&s, 1)
    })
    .unwrap();
    set_levels(&mut s, 1, &edited);
    s.run(u64::from(R48));
    let (l, r) = (s.channel(0), s.channel(1));
    let w1 = te + 960..at + 45_600;
    let g = f64::from(db_to_gain(-12.0));
    close(
        rms_db(&l[w1.clone()]),
        db(0.5 * g / 2f64.sqrt()),
        0.01,
        "output 1 carries input 1, 12 dB down",
    );
    let both = ((0.5 * g).powi(2) / 2.0 + 0.25f64.powi(2) / 2.0).sqrt();
    close(
        rms_db(&r[w1]),
        db(both),
        0.01,
        "output 2: input 1 down, input 2 as it was",
    );
    assert!(
        l[te..te + 2400]
            .windows(48)
            .all(|w| w.iter().any(|&v| v != 0.0)),
        "a gap in output 1"
    );
}

/// A stereo 24-bit WAV at 48 kHz, left constant 0.5 and right constant 0.25, `frames` long:
/// output 1 is input 1's gain envelope times 0.5, output 2 input 2's times 0.25.
fn dc_stereo_wav(name: &str, frames: usize) -> PathBuf {
    let samples: Vec<f32> = (0..frames).flat_map(|_| [0.5, 0.25]).collect();
    media::temp_file(name, &media::wav(&samples, 2, R48, Pcm::I24))
}

/// A Fade of cue `target` over `secs` on `curve` with no level set yet, its input levels
/// typed as the app sends them (`kind_fields` with the whole `levels`).
fn input_fade(s: &mut OfflineShow, fade: u128, input_db: &str) {
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{{"levels":{{"master_db":null,"output_db":[],"crosspoints":[],"input_db":{input_db}}}}}}}}}"#,
            uuid(fade)
        ),
    );
}

fn no_levels_fade(n: u128, target: u128, secs: f64, curve: FadeCueCurve) -> Cue {
    let mut f = fade_on(n, target, secs, curve, 0.0);
    if let CueKind::Fade { levels, .. } = &mut f.kind {
        levels.master_db = None;
    }
    f
}

/// Flow "A typed input level fades" (#958): -12 typed in the Fade's input 1 box; GO the
/// stereo Audio cue, then the 3 s Fade. Input 1 is heard moving from 0 dB to -12 dB on the
/// Fade's curve (the default, a shape of the Fade's own), sample by sample; input 2 is
/// untouched; the Audio cue's stored input levels stay as they were.
#[test]
fn a_typed_input_level_fades() {
    let path = dc_stereo_wav("input-fade.wav", 6 * R48 as usize);
    let curve = FadeCueCurve::default();
    let cues = [stereo(1, &path), no_levels_fade(2, 1, 3.0, curve.clone())];
    let mut s = app_show(&cues, R48);
    input_fade(&mut s, 2, "[-12.0,null]");
    go_app(&mut s);
    s.run(4800);
    let tf = go_app(&mut s);
    s.run(4 * u64::from(R48));
    let (l, r) = (s.channel(0), s.channel(1));
    let to = f64::from(db_to_gain(-12.0));
    assert_fade_envelope(&l, tf, 3 * R48 as usize, (1.0, to), &curve, 4800);
    assert!(
        r[tf - 4800..]
            .iter()
            .all(|v| (f64::from(*v) - 0.25).abs() < 1e-6),
        "input 2 is left alone"
    );
    assert!(
        model_levels(&s, 1).input_db.is_empty(),
        "the cue's own levels stay"
    );
    assert_eq!(state(&s, 1), CueState::Running);
}

/// Flow "Relative fade" (#958): the target's input 1 at -3 dB, a relative Fade with input 1 at
/// -6: the input is heard at -9 dB once the Fade is done.
#[test]
fn relative_fade() {
    let path = dc_stereo_wav("input-relative.wav", 4 * R48 as usize);
    let mut c = stereo(1, &path);
    levels(&mut c).input_db = vec![-3.0];
    let mut f = no_levels_fade(2, 1, 1.0, FadeCueCurve::like(FadeCurve::Linear));
    if let CueKind::Fade { mode, .. } = &mut f.kind {
        *mode = openlab_core::FadeMode::Relative;
    }
    let mut s = app_show(&[c, f], R48);
    input_fade(&mut s, 2, "[-6.0]");
    let at = go_app(&mut s);
    s.run(4800);
    close(
        db(f64::from(s.channel(0)[at + 2400]) / 0.5),
        -3.0,
        0.001,
        "before",
    );
    let tf = go_app(&mut s);
    s.run(2 * u64::from(R48));
    close(
        db(f64::from(s.channel(0)[tf + R48 as usize + 4800]) / 0.5),
        -9.0,
        0.001,
        "moved by -6 dB",
    );
    assert_eq!(model_levels(&s, 1).input_db, vec![-3.0]);
}

/// Flow "A looping target" (#958): the target loops a 0.25 s file and the Fade's input fade
/// (1 s) crosses several loop seams: the level keeps moving on its curve with no jump at a seam.
#[test]
fn a_looping_target() {
    let path = dc_stereo_wav("input-loop.wav", Q);
    let mut c = stereo(1, &path);
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut c.kind
    {
        *last_slice_play_count = PlayCount::Endless;
    }
    let curve = FadeCueCurve::like(FadeCurve::Linear);
    let mut s = app_show(&[c, no_levels_fade(2, 1, 1.0, curve.clone())], R48);
    input_fade(&mut s, 2, "[-20.0]");
    go_app(&mut s);
    s.run(Q as u64 / 2);
    let tf = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let l = s.channel(0);
    let to = f64::from(db_to_gain(-20.0));
    assert_fade_envelope(&l, tf, R48 as usize, (1.0, to), &curve, 4800);
    let steps = l[tf..tf + R48 as usize]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(steps < 1e-3, "a jump of {steps}");
    assert_eq!(state(&s, 1), CueState::Running, "still looping");
}

/// The documented curve `f(t)`, written out here independently.
fn shape(curve: FadeCurve, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let k = 1000f64.ln();
    let e = |t: f64| ((k * t).exp() - 1.0) / (k.exp() - 1.0);
    match curve {
        FadeCurve::Linear => t,
        FadeCurve::EqualPower => (std::f64::consts::FRAC_PI_2 * t).sin(),
        FadeCurve::SCurve => (1.0 - (std::f64::consts::PI * t).cos()) / 2.0,
        FadeCurve::Exponential => e(t),
        FadeCurve::Logarithmic => 1.0 - e(1.0 - t),
    }
}

/// The documented ramp from gain `a` to `b`: rising follows `f(t)`, falling `1 − f(1 − t)`.
fn ramp(a: f64, b: f64, t: f64, curve: FadeCurve) -> f64 {
    let s = if b >= a {
        shape(curve, t)
    } else {
        1.0 - shape(curve, 1.0 - t)
    };
    a + (b - a) * s
}

const CURVES: [FadeCurve; 5] = [
    FadeCurve::Linear,
    FadeCurve::EqualPower,
    FadeCurve::SCurve,
    FadeCurve::Exponential,
    FadeCurve::Logarithmic,
];

/// Checks `out[start + k] = 0.5 · ramp(a, b, k / n)` on every frame of an `n`-frame fade, then
/// `b` held for `hold` frames.
fn assert_envelope(
    out: &[f32],
    start: usize,
    n: usize,
    (a, b): (f64, f64),
    curve: FadeCurve,
    hold: usize,
) {
    for k in 0..=n + hold {
        let want = 0.5 * ramp(a, b, k as f64 / n as f64, curve);
        let got = f64::from(out[start + k]);
        // 24-bit quantisation of 0.5 (6e-8) and the mixer's ramp bound (1e-6 of full scale).
        assert!(
            (got - want).abs() <= 1.1e-6,
            "{curve:?} frame {k} of {n}: {got}, want {want}"
        );
    }
}

/// A Fade of cue `target` over `secs` to `master_db` on `curve`.
fn fade_on(n: u128, target: u128, secs: f64, curve: FadeCueCurve, master_db: f64) -> Cue {
    let mut c = fade(n, target, secs, FadeCurve::Linear, master_db, false);
    if let CueKind::Fade { curve: c, .. } = &mut c.kind {
        *c = curve;
    }
    c
}

/// One of each Fade cue curve type, in each audio domain.
fn fade_curves() -> Vec<FadeCueCurve> {
    let shape = |kind, parameter, points: &[(f64, f64)]| CurveShape {
        kind,
        parameter,
        points: points.iter().map(|&(t, v)| CurvePoint { t, v }).collect(),
    };
    let both = |domain, s: CurveShape| FadeCueCurve {
        audio_domain: domain,
        rising: s.clone(),
        falling: s,
    };
    vec![
        FadeCueCurve::default(),
        both(AudioDomain::Linear, shape(CurveType::Linear, 1.0, &[])),
        both(AudioDomain::Linear, shape(CurveType::Parametric, 1.0, &[])),
        both(AudioDomain::Decibel, shape(CurveType::SCurve, 1.0, &[])),
        both(AudioDomain::Slider, shape(CurveType::Parametric, 2.5, &[])),
        FadeCueCurve {
            audio_domain: AudioDomain::Decibel,
            rising: shape(CurveType::Custom, 1.0, &[(0.3, 0.6), (0.7, 0.8)]),
            falling: shape(CurveType::Linear, 1.0, &[(0.5, 0.25)]),
        },
    ]
}

/// Checks `out[start + k] = 0.5 · g(k)` on every frame of an `n`-frame fade on `curve` from gain
/// `a` to `b` (silence at −60 dB, the workspace minimum), then `b` held for `hold` frames; `g`
/// is the cue engine's curve maths (the mixer's copy is separate code).
fn assert_fade_envelope(
    out: &[f32],
    start: usize,
    n: usize,
    (a, b): (f64, f64),
    curve: &FadeCueCurve,
    hold: usize,
) {
    let ramp = RampCurve::of_fade(curve, curve.audio_domain, -60.0);
    for k in 0..=n + hold {
        let want = 0.5 * ramp.value(a, b, k as u64, n as u64);
        let got = f64::from(out[start + k]);
        // 24-bit quantisation of 0.5 (6e-8) and the mixer's ramp bound (1e-6 of full scale).
        assert!(
            (got - want).abs() <= 1.1e-6,
            "{curve:?} frame {k} of {n}: {got}, want {want}"
        );
    }
}

#[test]
fn a_fade_to_minus_20_follows_each_curve_and_audio_domain_sample_by_sample() {
    let to = f64::from(db_to_gain(-20.0));
    for curve in fade_curves() {
        let path = dc_wav(5 * R48 as usize);
        let cues = [audio(1, &path, 0), fade_on(2, 1, 2.0, curve.clone(), -20.0)];
        let mut s = app_show(&cues, R48);
        go_app(&mut s);
        s.run(4800);
        let tf = go_app(&mut s);
        s.run(3 * u64::from(R48));
        let out = s.channel(0);
        assert!(
            (f64::from(out[tf - 1]) - 0.5).abs() < 1e-7,
            "{curve:?} before"
        );
        assert_fade_envelope(&out, tf, 2 * R48 as usize, (1.0, to), &curve, 4800);
        assert_eq!(state(&s, 1), CueState::Running, "{curve:?}");
        assert_eq!(state(&s, 2), CueState::Idle, "{curve:?}");
    }
    // The default curve (S-curve, slider domain) half way down to −20 dB: half the slider's
    // travel between the two, not the −5.19 dB the same shape gives evenly in amplitude.
    let path = dc_wav(5 * R48 as usize);
    let cues = [
        audio(1, &path, 0),
        fade_on(2, 1, 2.0, FadeCueCurve::default(), -20.0),
    ];
    let mut s = app_show(&cues, R48);
    go_app(&mut s);
    s.run(4800);
    let tf = go_app(&mut s);
    s.run(3 * u64::from(R48));
    let mid = db(f64::from(s.channel(0)[tf + R48 as usize]) / 0.5);
    let x = (1.0 + to.sqrt().sqrt()) / 2.0;
    close(mid, db(x.powi(4)), 0.001, "slider halfway");
}

#[test]
fn a_fade_from_silence_rises_on_its_curve_to_the_target() {
    for curve in fade_curves() {
        let path = dc_wav(4 * R48 as usize);
        let mut c = audio(1, &path, 0);
        levels(&mut c).master_db = SILENCE_DB;
        let mut s = app_show(&[c, fade_on(2, 1, 1.0, curve.clone(), 0.0)], R48);
        let at = go_app(&mut s);
        s.run(4800);
        assert!(s.channel(0)[at..].iter().all(|&v| v == 0.0), "{curve:?}");
        let tf = go_app(&mut s);
        s.run(2 * u64::from(R48));
        assert_fade_envelope(&s.channel(0), tf, R48 as usize, (0.0, 1.0), &curve, 4800);
    }
}

#[test]
fn stop_target_when_done_stops_it_on_the_fades_last_sample() {
    let path = dc_wav(5 * R48 as usize);
    let cues = [
        audio(1, &path, 0),
        fade(2, 1, 1.0, FadeCurve::Linear, SILENCE_DB, true),
    ];
    let mut s = app_show(&cues, R48);
    go_app(&mut s);
    s.run(4800);
    let tf = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let out = s.channel(0);
    assert_envelope(&out, tf, R48 as usize, (1.0, 0.0), FadeCurve::Linear, 0);
    assert!(out[tf + R48 as usize..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 1), CueState::Idle);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_fade_with_a_pre_wait_starts_its_ramp_when_the_wait_ends() {
    let path = dc_wav(5 * R48 as usize);
    let mut f = fade(2, 1, 1.0, FadeCurve::Linear, -20.0, false);
    f.pre_wait = 0.5;
    let mut s = app_show(&[audio(1, &path, 0), f], R48);
    go_app(&mut s);
    s.run(4800);
    s.take_outbound();
    let tf = go_app(&mut s);
    s.run(Q as u64);
    assert!(
        states(&s.take_outbound(), id(2))
            .iter()
            .any(|(st, _)| *st == WireCueState::PreWaiting)
    );
    s.run(2 * u64::from(R48));
    let out = s.channel(0);
    // Untouched through the pre-wait, then the ramp from its end.
    assert!(out[tf..tf + 24_000].iter().all(|&v| (v - 0.5).abs() < 1e-7));
    let to = f64::from(db_to_gain(-20.0));
    assert_envelope(
        &out,
        tf + 24_000,
        R48 as usize,
        (1.0, to),
        FadeCurve::Linear,
        4800,
    );
}

#[test]
fn a_fade_fired_while_its_target_is_in_pre_wait_leaves_it_alone() {
    // Only playing cues are faded: a target still in its pre-wait
    // starts at its own level.
    let path = dc_wav(2 * R48 as usize);
    let mut c = audio(1, &path, 0);
    c.pre_wait = 0.5;
    let mut s = app_show(&[c, fade(2, 1, 0.1, FadeCurve::Linear, -20.0, false)], R48);
    let at = go_app(&mut s);
    s.run(4800);
    s.take_outbound();
    go_app(&mut s);
    s.run(2 * u64::from(R48));
    let out = s.channel(0);
    assert_eq!(state(&s, 2), CueState::Idle);
    assert!(
        warnings(&s.take_outbound())
            .iter()
            .any(|w| matches!(w, WireWarning::TargetNotRunning { .. }))
    );
    assert!(
        out[at + 24_000..at + 24_000 + R48 as usize]
            .iter()
            .all(|&v| (v - 0.5).abs() < 1e-7)
    );
}

/// Frequency in the middle of the quarter second of `out` starting at `start`.
fn hz_at(out: &[f32], start: usize) -> f64 {
    media::frequency(&out[start + 3000..start + 9000], R48)
}

#[test]
fn a_timeline_group_starts_real_files_together() {
    let a = tone_file("g.aiff", R48, 0.5, true, Pcm::I24);
    let b = audio_fixture("tone.flac");
    let mut c2 = audio(2, &b, 1);
    levels(&mut c2).crosspoints[0].input = 1;
    let mut s = app_show(
        &[group(10, GroupMode::Timeline, vec![audio(1, &a, 0), c2])],
        R48,
    );
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let (l, r) = (s.channel(0), s.channel(1));
    // Both sines start at phase 0: the first non-zero sample is the one after the start.
    assert_eq!(first_nonzero(&l), Some(at + 1));
    let r0 = first_nonzero(&r).unwrap();
    assert!((at..=at + 2).contains(&r0), "{r0} vs {at}");
    close(hz_at(&l, at), 440.0, 0.1, "left Hz");
    close(hz_at(&r, at), 1000.0, 0.2, "right Hz");
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// Three quarter-second mono files at 300, 600 and 900 Hz: 16-bit WAV, 24-bit AIFF, 24-bit WAV.
fn three() -> [PathBuf; 3] {
    let x = |f| media::sine(Q, R48, f, 0.5);
    [
        media::temp_file("p1.wav", &media::wav(&x(300.0), 1, R48, Pcm::I16)),
        media::temp_file("p2.aiff", &media::aiff(&x(600.0), 1, R48, Pcm::I24)),
        media::temp_file("p3.wav", &media::wav(&x(900.0), 1, R48, Pcm::I24)),
    ]
}

/// Which of 300/600/900 Hz plays in each of `n` quarter seconds from `at`.
fn order(out: &[f32], at: usize, n: usize) -> Vec<u32> {
    (0..n)
        .map(|i| (hz_at(out, at + i * Q) / 100.0).round() as u32 * 100)
        .collect()
}

fn three_kids() -> Vec<Cue> {
    let [a, b, c] = three();
    vec![audio(21, &a, 0), audio(22, &b, 0), audio(23, &c, 0)]
}

#[test]
fn a_playlist_plays_its_files_back_to_back_then_stops() {
    let mut s = app_show(&[group(10, playlist(false, false), three_kids())], R48);
    let at = go_app(&mut s);
    s.run(u64::from(R48) + Q as u64);
    let out = s.channel(0);
    assert_eq!(order(&out, at, 3), vec![300, 600, 900]);
    // No gap at a join: each file's sine is non-zero right up to its last frame and from its
    // second.
    for i in 1..3 {
        let j = at + i * Q;
        assert!(out[j - 1] != 0.0 && out[j + 1] != 0.0, "join {i}");
    }
    assert!(out[at + 3 * Q..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
}

#[test]
fn a_looping_playlist_starts_over_until_stopped() {
    let mut s = app_show(&[group(10, playlist(true, false), three_kids())], R48);
    let at = go_app(&mut s);
    s.run(7 * Q as u64);
    assert_eq!(
        order(&s.channel(0), at, 6),
        vec![300, 600, 900, 300, 600, 900]
    );
    let ts = transport(&mut s, r#"{"type":"stop_all"}"#);
    s.run(u64::from(R48));
    assert!(s.channel(0)[ts + 480..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
}

#[test]
fn a_shuffled_looping_playlist_plays_each_file_once_per_pass() {
    let mut s = app_show(&[group(10, playlist(true, true), three_kids())], R48);
    let at = go_app(&mut s);
    s.run(13 * Q as u64);
    let heard = order(&s.channel(0), at, 12);
    for pass in heard.chunks(3) {
        let mut p = pass.to_vec();
        p.sort_unstable();
        assert_eq!(p, vec![300, 600, 900], "{heard:?}");
    }
    assert!(
        heard.chunks(3).any(|p| p != [300, 600, 900]),
        "never shuffled: {heard:?}"
    );
}

#[test]
fn auto_follow_and_auto_continue_chain_real_files_on_time() {
    let [a, b, _] = three();
    let mut c1 = audio(1, &a, 0);
    c1.continue_mode = ContinueMode::AutoFollow;
    let mut c2 = audio(2, &b, 0);
    c2.continue_mode = ContinueMode::AutoContinue;
    c2.post_wait = 0.1;
    let c3 = audio(3, &audio_fixture("tone.flac"), 1);
    let mut s = app_show(&[c1, c2, c3], R48);
    let at = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let (l, r) = (s.channel(0), s.channel(1));
    assert_eq!(order(&l, at, 2), vec![300, 600]);
    assert!(l[at + 2 * Q..].iter().all(|&v| v == 0.0));
    // Cue 3 starts 0.1 s after cue 2 did; the FLAC's left channel starts at phase 0.
    let r0 = first_nonzero(&r).unwrap();
    let want = at + Q + 4800;
    assert!((want..=want + 2).contains(&r0), "{r0} vs {want}");
}

#[test]
fn stop_all_and_panic_silence_every_output() {
    let tone = tone_file("st.wav", R48, 4.0, false, Pcm::I24);
    let flac = audio_fixture("tone.flac");
    let cues = [stereo(1, &tone), stereo(2, &flac)];
    let start = |s: &mut OfflineShow, n: u128| {
        transport(s, &format!(r#"{{"type":"start","cue":"{}"}}"#, uuid(n)));
    };
    // Stop All: everything stops at once (a de-click at most).
    let mut s = app_show(&cues, R48);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(4800);
    let ts = transport(&mut s, r#"{"type":"stop_all"}"#);
    s.run(u64::from(R48));
    for ch in 0..2 {
        let x = s.channel(ch);
        assert!(
            x[ts - 480..ts].iter().any(|&v| v != 0.0),
            "ch {ch} was playing"
        );
        assert!(x[ts + 480..].iter().all(|&v| v == 0.0), "stop all ch {ch}");
    }
    assert_eq!(s.control().live_voices(), 0);
    // Panic (the app's Esc, app-wide): a fade over the workspace's panic duration, then
    // silence.
    let mut ws = workspace(vec![]);
    ws.settings.panic_duration = 1.0;
    let mut s = show_at(ws, R48, B);
    for (i, c) in cues.iter().enumerate() {
        add(&mut s, c, i);
    }
    start(&mut s, 1);
    s.run(4800);
    let tp = s.now() as usize;
    let json = format!(r#"{{"type":"panic","id":{}}}"#, s.request_id().0);
    app(&mut s, &json);
    s.run(2 * u64::from(R48));
    let l = s.channel(0);
    let before = rms_db(&l[tp - 4800..tp]);
    let half = rms_db(&l[tp + 21_600..tp + 26_400]);
    assert!(
        half < before - 3.0 && half > before - 30.0,
        "{before} {half}"
    );
    assert!(l[tp + R48 as usize..].iter().all(|&v| v == 0.0), "panic");
    assert!(s.channel(1)[tp + R48 as usize..].iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
}

/// One fixed run: GO three times (a file at -3 dB, an S-curve fade that stops it, a
/// playlist). Returns everything rendered.
fn script(s: &mut OfflineShow) -> Vec<f32> {
    go_app(s);
    s.run(9600);
    go_app(s);
    s.run(u64::from(R48));
    go_app(s);
    s.run(u64::from(R48));
    s.audio().to_vec()
}

#[test]
fn a_saved_and_reopened_show_renders_the_same_samples() {
    let env = crate::common::env();
    let path = env.show_path();
    let tone = tone_file("sv.wav", R48, 3.0, false, Pcm::I24);
    let mut c1 = stereo(1, &tone);
    levels(&mut c1).master_db = -3.0;
    let cues = [
        c1,
        fade(2, 1, 0.5, FadeCurve::SCurve, -12.0, true),
        group(10, playlist(false, false), three_kids()),
    ];
    // An engine that can save: an application folder of its own.
    let engine = || {
        let ws = workspace(vec![]);
        let mut c = config_at(&ws, R48, B);
        c.app_dirs = Some(env.dirs.clone());
        let mut s = OfflineShow::new(ws, mixer_config_at(R48, B), c).unwrap();
        s.settle_media();
        s
    };
    let request = |s: &mut OfflineShow, kind: &str| {
        let json = format!(
            r#"{{"type":"request","id":{},"request":{{"type":"{kind}","path":{}}}}}"#,
            s.request_id().0,
            serde_json::to_string(path.to_str().unwrap()).unwrap()
        );
        app(s, &json)
    };
    let mut s = engine();
    for (i, c) in cues.iter().enumerate() {
        add(&mut s, c, i);
    }
    request(&mut s, "save_as");
    let first = script(&mut s);
    assert!(first.iter().any(|&v| v != 0.0));
    // A fresh engine opens the file as the app does, and plays it.
    let mut again = engine();
    let replies = request(&mut again, "open");
    let opened = replies
        .iter()
        .find_map(|m| match m {
            ServerMessage::Result {
                outcome: Outcome::Ok(ok),
                ..
            } => match &ok.data {
                Some(openlab_core::protocol::ResultData::Opened { doc }) => Some(*doc),
                _ => None,
            },
            _ => None,
        })
        .expect("not opened");
    for other in again.control().doc_ids() {
        if other != opened {
            again.close_doc(other, true).unwrap();
        }
    }
    again.settle_media();
    // The same show; only its id is new (the fresh engine's untitled doc had that id open).
    let mut reopened = again.control().workspace().clone();
    reopened.id = s.control().workspace().id;
    assert_eq!(&reopened, s.control().workspace());
    let second = script(&mut again);
    assert_eq!(first.len(), second.len());
    assert!(first == second, "the reopened show sounds different");
}

/// A mono 24-bit WAV at 48 kHz whose frame `i` holds `i / 2^23`: the output says exactly which
/// file frame played on each sample.
fn index_wav(frames: usize) -> PathBuf {
    let x: Vec<f32> = (0..frames).map(|i| i as f32 / 8_388_608.0).collect();
    media::temp_file("index.wav", &media::wav(&x, 1, R48, Pcm::I24))
}

/// The app's Timing & Loops edit of cue 10 (`engine/fixtures/protocol/client/
/// command_set_audio_timing.json`, whose timing fields the Swift test builds through the tab):
/// trims 0.25–1.75 s, slices at 0.5 s (3 plays) and 1 s (1 play), the last slice twice, an
/// S-curve fade-in of 0.1 s and fade-out of 0.2 s. Only the file, patch and routing are this
/// show's (`own`).
fn set_timing_like_app(s: &mut OfflineShow, own: CueKind) {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/protocol/client/command_set_audio_timing.json"),
    )
    .unwrap();
    let mut message = decode_client(&text).unwrap();
    let ClientMessage::Command {
        id: rid, command, ..
    } = &mut message
    else {
        panic!("not a command");
    };
    *rid = s.request_id();
    let Command::SetCueProperty {
        id: cue,
        property: CueProperty::Kind { value },
    } = command.as_mut()
    else {
        panic!("not a kind edit");
    };
    assert_eq!(*cue, id(10));
    let (
        CueKind::Audio {
            media,
            patch,
            levels,
            ..
        },
        CueKind::Audio {
            media: m,
            patch: p,
            levels: l,
            ..
        },
    ) = (own, &mut *value)
    else {
        panic!("not audio kinds");
    };
    (*m, *p, *l) = (media, patch, levels);
    let replies = s.send(message);
    assert!(
        replies.iter().all(|r| !matches!(
            r,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )),
        "{replies:?}"
    );
    s.settle_media();
}

/// AUD-10, AUD-12: the tab's slices and integrated fades, played from a real file. Every
/// output sample is the file frame the slice plan says (each slice played its count, back to
/// back, sample-exact) times the fade-in and fade-out envelopes of that file frame on their
/// documented curve (QLab 5: by file position, so each pass of the first slice fades in and
/// each pass of the last fades out); the fade-out ends on the last frame of the last play, and
/// the cue then ends.
#[test]
fn slices_play_their_counts_sample_exact_under_the_integrated_fades() {
    let path = index_wav(2 * R48 as usize);
    let c = audio(10, &path, 0);
    let mut s = app_show(std::slice::from_ref(&c), R48);
    set_timing_like_app(&mut s, c.kind.clone());
    let at = go_app(&mut s);
    s.run(3 * u64::from(R48));
    let out = s.channel(0);
    // 0.25–0.5 s three times, 0.5–1 s once, 1–1.75 s twice.
    let plan: Vec<usize> = [
        (12_000..24_000, 3),
        (24_000..48_000, 1),
        (48_000..84_000, 2),
    ]
    .into_iter()
    .flat_map(|(r, n)| std::iter::repeat_n(r, n).flatten())
    .collect();
    let len = plan.len();
    assert_eq!(len, 132_000);
    let (fin, fout) = (4_800usize, 9_600usize);
    for (p, &frame) in plan.iter().enumerate() {
        let env_in = match frame - 12_000 {
            k if k < fin => ramp(0.0, 1.0, k as f64 / fin as f64, FadeCurve::SCurve),
            _ => 1.0,
        };
        let env_out = match (frame + fout + 1).checked_sub(84_000) {
            Some(k) => ramp(1.0, 0.0, k as f64 / fout as f64, FadeCurve::SCurve),
            None => 1.0,
        };
        let got = f64::from(out[at + p]);
        if env_in * env_out == 1.0 {
            // Unfaded, each sample names its file frame exactly: a play one frame early or late
            // fails here.
            assert_eq!(got * 8_388_608.0, frame as f64, "sample {p}");
        } else {
            // A neighbouring frame is 1.2e-7 away at full gain; the mixer's gain is within 1e-6 of
            // the curve, which on these small samples is under 1e-8.
            let want = frame as f64 / 8_388_608.0 * env_in * env_out;
            assert!(
                (got - want).abs() <= 2e-9 + 1.1e-6 * want,
                "sample {p} (file frame {frame}): {got}, want {want}"
            );
        }
    }
    assert_eq!(
        out[at + len - 1],
        0.0,
        "the fade-out reaches 0 on the last frame"
    );
    assert!(out[at + len..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// A built-in fade shape of the cue's own (QLab 5 manual p. 180): a custom fade-in and a linear
/// fade-out, each through `points`, kept to the trims or not.
fn own_fades(rising: &[(f64, f64)], falling: &[(f64, f64)], lock: bool) -> BuiltInFadeShape {
    let shape = |kind, points: &[(f64, f64)]| CurveShape {
        kind,
        parameter: 1.0,
        points: points.iter().map(|&(t, v)| CurvePoint { t, v }).collect(),
    };
    BuiltInFadeShape {
        rising: shape(CurveType::Custom, rising),
        falling: shape(CurveType::Linear, falling),
        lock,
    }
}

/// Cue `n` on `path` trimmed to `start`..`end` seconds, with `fin` and `fout` seconds of fade on
/// `shape`.
fn faded(n: u128, path: &Path, (start, end): (f64, Option<f64>), (fin, fout): (f64, f64)) -> Cue {
    let mut c = audio(n, path, 0);
    if let CueKind::Audio {
        start_time,
        end_time,
        fade_in,
        fade_out,
        ..
    } = &mut c.kind
    {
        (*start_time, *end_time) = (start, end);
        (fade_in.duration, fade_out.duration) = (fin, fout);
    }
    c
}

/// Starts cue `n` (the Start button, whatever the playhead); returns the sample it starts on.
fn start(s: &mut OfflineShow, n: u128) -> usize {
    transport(s, &format!(r#"{{"type":"start","cue":"{}"}}"#, uuid(n)))
}

/// `KindFields` of cue `n`, given as JSON, as the Time & Loops tab sends it.
fn kind_fields(s: &mut OfflineShow, n: u128, fields: &str) {
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{fields}}}}}"#,
            uuid(n)
        ),
    );
}

/// The cue's fade shape set to `shape` (`None`: none), as the tab sends it.
fn set_fade_shape(s: &mut OfflineShow, n: u128, shape: Option<&BuiltInFadeShape>) {
    let shape = serde_json::to_string(&shape).unwrap();
    kind_fields(s, n, &format!(r#"{{"fade_shape":{shape}}}"#));
}

/// Checks a play of [`dc_wav`] from sample `at`, `len` frames long: every frame is 0.5 times the
/// fade-in on `shape`'s rising side at `p + before` of `fin` and the fade-out on its falling
/// side `after` frames short of its end on the play's last frame (the cue engine's curve maths,
/// not the mixer's); then silence.
fn assert_own_fades(
    out: &[f32],
    at: usize,
    len: usize,
    (fin, fout): (usize, usize),
    shape: &BuiltInFadeShape,
    (before, after): (usize, usize),
) {
    let ramp = RampShape::new(&shape.curve(), AudioDomain::Linear, -60.0);
    for p in 0..len {
        let env_in = match p + before {
            k if k < fin => ramp.value(0.0, 1.0, k as u64, fin as u64),
            _ => 1.0,
        };
        let env_out = match (p + fout + 1).checked_sub(len + after) {
            Some(k) => ramp.value(1.0, 0.0, k as u64, fout as u64),
            None => 1.0,
        };
        let want = 0.5 * env_in * env_out;
        let got = f64::from(out[at + p]);
        // 24-bit quantisation of 0.5 (6e-8) and the mixer's ramp bound (1e-6 of full scale).
        assert!(
            (got - want).abs() <= 1.1e-6,
            "frame {p} of {len}: {got}, want {want}"
        );
    }
    assert!(out[at + len..].iter().all(|&v| v == 0.0), "silent after");
}

/// AUD-10 with a custom shape: a cue added with its fades' own shape plays its fade-in on the
/// rising side and its fade-out on the falling one, sample by sample, the fade-out exactly 0 on
/// the last frame.
#[test]
fn fades_with_their_own_shape_are_heard_on_it_sample_by_sample() {
    let path = dc_wav(R48 as usize);
    let shape = own_fades(&[(0.2, 0.7), (0.6, 0.75)], &[(0.4, 0.3)], true);
    let mut c = faded(1, &path, (0.0, None), (0.25, 0.25));
    if let CueKind::Audio { fade_shape, .. } = &mut c.kind {
        *fade_shape = Some(Box::new(shape.clone()));
    }
    let mut s = app_show(&[c], R48);
    let at = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let out = s.channel(0);
    assert_own_fades(&out, at, R48 as usize, (Q, Q), &shape, (0, 0));
    assert_eq!(out[at + R48 as usize - 1], 0.0, "0 on the last frame");
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// QLab 5 manual p. 180: an edit of the fades' shape while the cue plays is not heard until it
/// is started again. The playing cue keeps the shape it started with to its end; the next GO
/// plays the new one.
#[test]
fn an_edited_fade_shape_is_heard_from_the_next_start() {
    let path = dc_wav(R48 as usize);
    let first = own_fades(&[(0.5, 0.9)], &[], true);
    let mut s = app_show(&[faded(1, &path, (0.0, None), (0.25, 0.25))], R48);
    set_fade_shape(&mut s, 1, Some(&first));
    let at = go_app(&mut s);
    s.run(4800);
    // Half way through the fade-in.
    let second = own_fades(&[(0.1, 0.1)], &[(0.5, 0.9)], true);
    set_fade_shape(&mut s, 1, Some(&second));
    s.run(2 * u64::from(R48));
    assert_eq!(state(&s, 1), CueState::Idle);
    let out = s.channel(0);
    assert_own_fades(&out, at, R48 as usize, (Q, Q), &first, (0, 0));
    let again = start(&mut s, 1);
    s.run(2 * u64::from(R48));
    assert_own_fades(&s.channel(0), again, R48 as usize, (Q, Q), &second, (0, 0));
}

/// QLab 5 manual p. 180, the lock: on, the fades keep to the trims, so moving the start time
/// moves the fade-in with it (it still rises from silence on the first frame) and the fade-out
/// still ends at 0 on the last; off, they keep to the file, so a start past the file's start
/// begins part way up the fade-in and an end before the file's end stops part way down the
/// fade-out.
#[test]
fn the_lock_keeps_the_fades_to_the_trims_and_off_to_the_file() {
    let path = dc_wav(2 * R48 as usize);
    let half = 2 * Q;
    let locked = own_fades(&[], &[], true);
    let mut s = app_show(&[faded(1, &path, (0.25, Some(1.75)), (0.5, 0.5))], R48);
    set_fade_shape(&mut s, 1, Some(&locked));
    let play = |s: &mut OfflineShow, len: usize, before: usize, after: usize, shape| {
        let at = start(s, 1);
        s.run(5 * u64::from(R48) / 2);
        assert_own_fades(&s.channel(0), at, len, (half, half), shape, (before, after));
        assert_eq!(state(s, 1), CueState::Idle);
    };
    // Trimmed 0.25-1.75 s: 1.5 s of fades from the trims.
    play(&mut s, 6 * Q, 0, 0, &locked);
    // The start moved to 0.5 s: the fade-in moves with it.
    kind_fields(&mut s, 1, r#"{"start_time":0.5}"#);
    play(&mut s, 5 * Q, 0, 0, &locked);
    // Unlocked, the fades keep to the file: from 0.5 s the fade-in (0-0.5 s of the file) is
    // over before the cue starts, and the fade-out (1.5-2 s) is cut at 1.75 s, half way down.
    let unlocked = own_fades(&[], &[], false);
    set_fade_shape(&mut s, 1, Some(&unlocked));
    play(&mut s, 5 * Q, half, Q, &unlocked);
    // From 0.25 s it starts half way up.
    kind_fields(&mut s, 1, r#"{"start_time":0.25}"#);
    play(&mut s, 6 * Q, Q, Q, &unlocked);
}

/// A built-in fade shape whose sides are linear through `rising` and `falling`.
fn straight_fades(rising: &[(f64, f64)], falling: &[(f64, f64)]) -> BuiltInFadeShape {
    let mut shape = own_fades(rising, falling, true);
    shape.rising.kind = CurveType::Linear;
    shape
}

/// Cue `n` on `path` with `fin` and `fout` seconds of fade on `shape`.
fn shaped(n: u128, path: &Path, (fin, fout): (f64, f64), shape: &BuiltInFadeShape) -> Cue {
    let mut c = faded(n, path, (0.0, None), (fin, fout));
    if let CueKind::Audio { fade_shape, .. } = &mut c.kind {
        *fade_shape = Some(Box::new(shape.clone()));
    }
    c
}

/// Sends a seek of cue `n` to `seconds` into its action, as a click in its waveform does.
fn seek_to(s: &mut OfflineShow, n: u128, seconds: f64) {
    s.transport(openlab_core::protocol::TransportAction::Seek {
        cue: id(n),
        position: seconds,
    });
}

/// #905 review: a seek of a cue whose fades have a shape of their own, and no length, hands
/// over on the 10 ms crossfade alone, never on the shape: the voice it moves from and the moved
/// one add up to the file's level on every frame (a shape that holds low, or jumps high, near
/// its start once dipped to a tenth and nearly doubled it there).
#[test]
fn a_seek_on_a_cue_with_its_own_fade_shape_stays_level_across_the_hand_over() {
    let path = dc_wav(2 * R48 as usize);
    for point in [(0.9, 0.0), (0.05, 1.0)] {
        let shape = straight_fades(&[point], &[]);
        let mut s = app_show(&[shaped(1, &path, (0.0, 0.0), &shape)], R48);
        let at = go_app(&mut s);
        s.run(Q as u64);
        seek_to(&mut s, 1, 1.0);
        s.run(2 * u64::from(R48));
        let out = s.channel(0);
        let end = out.iter().rposition(|&v| v != 0.0).unwrap() + 1;
        // It moved on: 2 s of file heard in about 1.25 s.
        assert!(end - at < 3 * R48 as usize / 2, "{point:?}: no seek");
        for (k, &v) in out[at..end].iter().enumerate() {
            assert!(
                (f64::from(v) - 0.5).abs() <= 1.1e-6,
                "{point:?}: frame {k}: {v}"
            );
        }
        assert_eq!(state(&s, 1), CueState::Idle);
    }
}

/// #911 flow: a cue inside its fade-in gets a live slice edit → the fade-in goes on where it
/// was. A marker added at 1.5 s (the same frames still play, on a new plan the sound moves to)
/// a quarter of the way into a 1 s fade-in on the fades' own shape, just after an edit of that
/// shape: every frame is the fade-in and fade-out of the shape the cue started with, sample by
/// sample, across the move (the edited shape is for the next start).
#[test]
fn a_cue_in_its_fade_in_given_a_live_slice_edit_fades_in_on_from_where_it_was() {
    let path = dc_wav(2 * R48 as usize);
    let started = own_fades(&[(0.3, 0.6)], &[(0.5, 0.4)], true);
    let mut s = app_show(&[shaped(1, &path, (1.0, 0.25), &started)], R48);
    let at = go_app(&mut s);
    s.run(Q as u64);
    set_fade_shape(&mut s, 1, Some(&own_fades(&[(0.1, 0.9)], &[], true)));
    set_slices(&mut s, 1, &[(1.5, ONCE)], ONCE);
    s.run(3 * u64::from(R48));
    let len = 2 * R48 as usize;
    assert_own_fades(&s.channel(0), at, len, (R48 as usize, Q), &started, (0, 0));
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// #911 flow: a cue inside its fade-in moved by a seek → the fade-in goes on from where the
/// cue's time is (the fade-in is the cue's, over its time). A quarter of the way into a 1 s
/// linear fade-in, a seek to 0.5 s: up to the hand-over every frame is the fade-in from the
/// start; once the moved voice has taken over, every frame is the fade-in from 0.5 s on,
/// sample by sample, then full level; between, never above the higher of the two.
#[test]
fn a_cue_in_its_fade_in_moved_by_a_seek_fades_in_on_from_the_new_point() {
    let path = dc_wav(2 * R48 as usize);
    let fin = R48 as usize;
    let mut s = app_show(&[faded(1, &path, (0.0, None), (1.0, 0.0))], R48);
    let at = go_app(&mut s);
    s.run(Q as u64);
    let half = R48 as usize / 2;
    seek_to(&mut s, 1, 0.5);
    s.run(2 * u64::from(R48));
    let out = s.channel(0);
    let env = |p: usize| 0.5 * ramp(0.0, 1.0, p as f64 / fin as f64, FadeCurve::Linear);
    let near = |i: usize, want: f64, what: &str| {
        let got = f64::from(out[i]);
        assert!(
            (got - want).abs() <= 1.1e-6,
            "{what} {i}: {got}, want {want}"
        );
    };
    // The swap: where the moved voice's fade-in, 0.5 s on, would have begun.
    let late = at + 2 * Q;
    let swap = late + half - (f64::from(out[late]) / 0.5 * fin as f64).round() as usize;
    assert!(swap > at + Q && swap < late, "swap at {swap}");
    let xfade = R48 as usize / 100;
    for i in at..swap {
        near(i, env(i - at), "before the swap");
    }
    for (i, &v) in out.iter().enumerate().skip(swap).take(xfade) {
        let most = env(i - at).max(env(half + i - swap));
        assert!(f64::from(v) <= most + 1.1e-6, "hand-over {i}: {v}");
    }
    for i in swap + xfade..swap + fin {
        near(i, env(half + i - swap), "after the swap");
    }
    assert_eq!(state(&s, 1), CueState::Idle);
}

const ONCE: PlayCount = PlayCount::ONCE;
const SKIP: PlayCount = PlayCount::Skip;

/// The file frame each output sample from `at` names, for a cue playing [`index_wav`] at full
/// level (`None`: silence, or frame 0).
fn frames_heard(out: &[f32], at: usize, n: usize) -> Vec<usize> {
    out[at..at + n]
        .iter()
        .map(|&v| (f64::from(v) * 8_388_608.0).round() as usize)
        .collect()
}

/// Asserts the samples from `at` are exactly the file frames of `ranges` one after another (so
/// a join between two ranges has no gap, repeat, blend or other sample); what follows is not
/// looked at.
fn assert_heard(s: &OfflineShow, at: usize, ranges: &[std::ops::Range<usize>], what: &str) {
    let want: Vec<usize> = ranges.iter().cloned().flatten().collect();
    let out = s.channel(0);
    assert!(
        out.len() >= at + want.len(),
        "{what}: not rendered that far"
    );
    let got = frames_heard(&out, at, want.len());
    if let Some(p) = (0..want.len()).find(|&p| got[p] != want[p]) {
        // The samples after it tell a gap (silence), a restart (frames from 0) and a blend apart.
        let next: Vec<f32> = out[at + p..(at + p + 8).min(out.len())].to_vec();
        panic!(
            "{what}: sample {p} is file frame {}, want {}; the next samples {next:?}, stalls {}",
            got[p],
            want[p],
            s.stalls()
        );
    }
}

/// Asserts the samples from `at` are exactly the file frames of `ranges` one after another
/// (so a join between two ranges has no gap, repeat or other sample), then silence.
fn assert_plays(s: &OfflineShow, at: usize, ranges: &[std::ops::Range<usize>], what: &str) {
    assert_heard(s, at, ranges, what);
    let want: usize = ranges.iter().map(|r| r.len()).sum();
    let out = s.channel(0);
    assert!(
        out[at + want..].iter().all(|&v| v == 0.0),
        "{what}: silence after the last slice"
    );
}

/// The lengths clients are told for cue `n`: one pass and the whole action, seconds.
fn lengths_told(s: &OfflineShow, n: u128) -> (Option<f64>, Option<f64>) {
    let all = s.control().snapshot().media_durations;
    let d = all.iter().find(|d| d.cue == id(n)).expect("no lengths");
    (d.trimmed, d.duration)
}

/// Two seconds of [`index_wav`] cut at 0.5 s and 1 s into three slices played as `counts`,
/// streamed from disk or preloaded.
fn three_slices(n: u128, counts: [PlayCount; 3], preloaded: bool) -> Cue {
    let path = index_wav(2 * R48 as usize);
    let mut c = with_counts(
        audio(n, &path, 0),
        &[(0.5, counts[0]), (1.0, counts[1])],
        counts[2],
    );
    if let CueKind::Audio { preload, .. } = &mut c.kind {
        *preload = preloaded;
    }
    c
}

/// The ways cue `n`'s three slices play become `counts`, by the edit the app's count field
/// sends: the kind's `slices` and `last_slice_play_count` alone.
fn set_counts(s: &mut OfflineShow, n: u128, counts: [PlayCount; 3]) {
    let fields = serde_json::json!({
        "slices": [
            { "time": 0.5, "play_count": counts[0] },
            { "time": 1.0, "play_count": counts[1] },
        ],
        "last_slice_play_count": counts[2],
    });
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{fields}}}}}"#,
            uuid(n)
        ),
    );
}

/// Flow: a count of 0 skips the slice. The sound goes from the last frame of the slice before
/// the skipped one straight to the first frame of the slice after it, sample-exact, from disk
/// and from memory; the cue's length is what plays.
#[test]
fn a_count_of_0_skips_the_slice() {
    for preloaded in [false, true] {
        let what = format!("preloaded {preloaded}");
        let c = three_slices(10, [ONCE, ONCE, ONCE], preloaded);
        let mut s = app_show(std::slice::from_ref(&c), R48);
        assert_eq!(lengths_told(&s, 10), (Some(2.0), Some(2.0)), "{what}");
        set_counts(&mut s, 10, [ONCE, SKIP, ONCE]);
        assert_eq!(state(&s, 10), CueState::Idle, "{what}");
        assert_eq!(lengths_told(&s, 10), (Some(1.5), Some(1.5)), "{what}");
        let at = go_app(&mut s);
        s.run(2 * u64::from(R48));
        assert_plays(&s, at, &[0..24_000, 48_000..96_000], &what);
        assert_eq!(state(&s, 10), CueState::Idle, "{what}");
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// A skipped slice on a device at another rate than the file's (the stream resamples and seeks
/// over the slice): the join has no click. The tone's skipped half second is a whole number of
/// its periods, so the wave goes on unbroken: no step between two samples is bigger than the
/// tone's own steepest, and what plays is as long as the two slices.
#[test]
fn a_skipped_slice_is_joined_without_a_click_when_the_file_is_resampled() {
    let path = tone_file("skip-48.wav", R48, 1.0, false, Pcm::I24);
    let mut c = stereo(1, &path);
    if let CueKind::Audio {
        slices,
        last_slice_play_count,
        ..
    } = &mut c.kind
    {
        *slices = vec![
            openlab_core::SliceMarker {
                time: 0.25,
                play_count: ONCE,
            },
            openlab_core::SliceMarker {
                time: 0.75,
                play_count: SKIP,
            },
        ];
        *last_slice_play_count = ONCE;
    }
    let mut s = app_show(&[c], R44);
    let at = go_app(&mut s);
    s.run(u64::from(R44));
    let l = s.channel(0);
    let end = last_nonzero(&l).unwrap() + 1;
    let len = end as i64 - at as i64;
    assert!((len - 22_050).abs() <= 2, "played {len} frames, want 22050");
    // 440 Hz at 0.5: at most 0.5 * 2 * pi * 440 / 44100 between two samples.
    let steepest = 0.5 * std::f64::consts::TAU * 440.0 / f64::from(R44);
    let join = at + 11_025;
    for i in join - 400..join + 400 {
        let step = f64::from(l[i + 1] - l[i]).abs();
        assert!(
            step <= steepest * 1.02,
            "a step of {step} at sample {} (the join is at {join})",
            i + 1
        );
    }
    let w = join - 4410..join + 4410;
    close(
        media::frequency(&l[w.clone()], R44),
        440.0,
        0.05,
        "Hz across the join",
    );
    close(rms_db(&l[w]), tone_db().0, 0.02, "dB across the join");
    assert_eq!(s.stalls(), 0);
}

/// Flow: changes while the cue plays. A play count changed while the cue plays is heard at once:
/// a slice ahead set to 0 is skipped, sample-exact. One that leaves nothing to play does not
/// touch the voice that is sounding: it plays on with the plan it had (the cue is running, not
/// broken, until it has stopped). The next start plays the new plan.
#[test]
fn changes_while_the_cue_plays() {
    let c = three_slices(10, [ONCE, ONCE, ONCE], false);
    let mut s = app_show(std::slice::from_ref(&c), R48);
    let at = go_app(&mut s);
    s.run(6_000);
    set_counts(&mut s, 10, [ONCE, SKIP, ONCE]);
    s.run(12_000);
    set_counts(&mut s, 10, [SKIP, SKIP, SKIP]);
    assert_eq!(state(&s, 10), CueState::Running, "it plays on");
    s.run(3 * u64::from(R48));
    assert_plays(&s, at, &[0..24_000, 48_000..96_000], "the run under way");
    // Stopped, it shows what the edit made of it: no part of it plays.
    assert_eq!(state(&s, 10), CueState::Broken);
    assert_eq!(
        s.control().engine().problems(id(10)),
        [openlab_core::CueProblem::NothingPlays]
    );
    assert_eq!(s.stalls(), 0);
    // An edit to a plan that plays, then a start: the new plan is heard.
    set_counts(&mut s, 10, [SKIP, ONCE, SKIP]);
    s.run(B);
    assert_eq!(state(&s, 10), CueState::Idle);
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(24_000..48_000)),
        "the next start",
    );
}

/// Cue `n`'s slice markers and play counts become `marks` (time in seconds, count of the slice
/// the marker ends) and `last`, by the edit the app's waveform and count fields send: the
/// kind's `slices` and `last_slice_play_count` alone.
fn set_slices(s: &mut OfflineShow, n: u128, marks: &[(f64, PlayCount)], last: PlayCount) {
    let slices: Vec<serde_json::Value> = marks
        .iter()
        .map(|(time, count)| serde_json::json!({ "time": time, "play_count": count }))
        .collect();
    let fields = serde_json::json!({ "slices": slices, "last_slice_play_count": last });
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{fields}}}}}"#,
            uuid(n)
        ),
    );
}

/// Cue `n`: two seconds of [`index_wav`] with no slices, played once, streamed or preloaded.
fn plain_index(n: u128, preloaded: bool) -> Cue {
    let mut c = three_slices(n, [ONCE, ONCE, ONCE], preloaded);
    if let CueKind::Audio { slices, .. } = &mut c.kind {
        slices.clear();
    }
    c
}

const ENDLESS: PlayCount = PlayCount::Endless;

/// Flow: a cue playing before a new slice boundary, slice set to infinite loops → the playhead
/// loops that slice. A marker put at 1 s, ahead of the playhead, the slice it ends set to loop
/// until devamped: the sound plays on to the marker and loops back to the start, sample-exact
/// (nothing repeated, skipped or blended where the new plan takes over), from disk and from
/// memory; the cue keeps running past the old end.
#[test]
fn a_cue_playing_before_a_new_slice_boundary_set_to_infinite_loops_loops_that_slice() {
    for preloaded in [false, true] {
        let what = format!("preloaded {preloaded}");
        let mut s = app_show(&[plain_index(10, preloaded)], R48);
        let at = go_app(&mut s);
        s.run(Q as u64);
        set_slices(&mut s, 10, &[(1.0, ENDLESS)], ONCE);
        assert_eq!(state(&s, 10), CueState::Running, "{what}");
        s.run(4 * u64::from(R48));
        let pass = 0..48_000;
        assert_heard(
            &s,
            at,
            &[pass.clone(), pass.clone(), pass.clone(), pass],
            &what,
        );
        assert_eq!(state(&s, 10), CueState::Running, "{what}: it loops on");
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// Two stems of one GO, a loop set on one of them, both paused before the edit is heard (within
/// a tenth of a second) and resumed at once: they go on from the same frame, to the sample, and
/// the loop is heard where it was set. Also where it ends too soon after the resume for the
/// edit to be followed then, so it is taken at the pause.
#[test]
fn a_stem_paused_just_after_its_slice_edit_resumes_in_step_with_the_other() {
    for block in [256, 1024] {
        for (paused_after, loop_ahead) in [(0, 0.5), (block, 0.5), (3_000, 0.5), (block, 0.12)] {
            let what = format!("block {block}, {paused_after} after, loop {loop_ahead} s ahead");
            let mut s = show_at(workspace(vec![]), R48, block);
            let mut edited = plain_index(10, false);
            edited.continue_mode = ContinueMode::AutoContinue;
            let mut other = plain_index(11, false);
            if let CueKind::Audio { levels, .. } = &mut other.kind {
                levels.crosspoints[0].output = 1;
            }
            add(&mut s, &edited, 0);
            add(&mut s, &other, 1);
            let at = go_app(&mut s);
            s.run(Q as u64);
            let mark = ((s.now() as usize - at) as f64 / f64::from(R48) + loop_ahead) * 1000.0;
            let mark = mark.round() / 1000.0;
            set_slices(&mut s, 10, &[(mark, ENDLESS)], ONCE);
            s.run(paused_after);
            s.transport(TransportAction::PauseAll);
            s.run(block);
            let on = s.now() as usize;
            s.transport(TransportAction::ResumeAll);
            s.run(40_000);
            let mark = (mark * f64::from(R48)).round() as usize;
            let n = 36_000 - 1_024;
            let looped = frames_heard(&s.channel(0), on + 1_024, n);
            let plain = frames_heard(&s.channel(1), on + 1_024, n);
            assert!(plain[n - 1] > mark, "{what}: not run past the loop's end");
            // While the edited voice takes over the two crossfade: the same frames, rounded.
            let off = (looped.iter().zip(&plain))
                .map(|(a, b)| a.abs_diff(b % mark))
                .max();
            assert!(off <= Some(1), "{what}: {off:?} frames apart");
            assert_eq!(s.stalls(), 0, "{what}");
        }
    }
}

/// The same with a disk that reads nothing from the pause on: the paused stem needs no stream to
/// resume, so it is there at once and in step, also from a loop shorter than the time the edit
/// takes to be heard.
#[test]
fn a_stem_paused_just_after_its_slice_edit_resumes_without_the_disk() {
    for looping in [false, true] {
        let mut edited = plain_index(10, false);
        edited.continue_mode = ContinueMode::AutoContinue;
        let mut other = plain_index(11, false);
        // Both loop 0.2 s to 0.28 s, or neither anything.
        let looped: &[(f64, PlayCount)] = &[(0.2, ONCE), (0.28, ENDLESS)];
        let marks = if looping { looped } else { &[] };
        (edited, other) = (
            with_counts(edited, marks, ONCE),
            with_counts(other, marks, ONCE),
        );
        let CueKind::Audio { media, .. } = &edited.kind else {
            panic!("not audio");
        };
        let file = PathBuf::from(media.as_ref().unwrap().as_str());
        if let CueKind::Audio { levels, .. } = &mut other.kind {
            levels.crosspoints[0].output = 1;
        }
        let ws = workspace(vec![edited, other]);
        let mut c = config_at(&ws, R48, B);
        c.streamer.before_open = gated_open;
        let mut s = OfflineShow::new(ws, mixer_config_at(R48, B), c).unwrap();
        s.settle_media();
        go(&mut s);
        s.run(2 * Q as u64);
        // One marker more, well ahead.
        let marks = [marks, &[(1.5, ONCE)]].concat();
        set_slices(&mut s, 10, &marks, ONCE);
        s.run(B);
        gate(&file);
        s.transport(TransportAction::PauseAll);
        s.run_unsettled(B);
        let on = s.now() as usize;
        s.transport(TransportAction::ResumeAll);
        s.run_unsettled(Q as u64);
        release(&file);
        let n = 8_000;
        let from = on + 512;
        let (a, b) = (s.channel(0), s.channel(1));
        assert_eq!(
            frames_heard(&a, from, n),
            frames_heard(&b, from, n),
            "looping {looping}"
        );
        assert!(a[from..from + n].iter().all(|v| *v > 0.0), "{looping}");
    }
}

/// A loop end put exactly where the sound is when the edit takes over (the swap, a block and a
/// tenth of a second after the edit's last rendered sample): the pass ends there and the loop
/// goes on. The frame before the marker is followed by the loop's first, never by the marker's
/// frame, and nothing is blended at the seam.
#[test]
fn a_loop_end_put_exactly_where_the_sound_is_loops_there() {
    let mut s = app_show(&[plain_index(10, false)], R48);
    let at = go_app(&mut s) as u64;
    let edit = at + 24_000 - 4_800 - B;
    s.run_until(edit - 1);
    assert_eq!(s.rendered(), edit, "the edit is handled on this sample");
    set_slices(&mut s, 10, &[(0.5, ENDLESS)], ONCE);
    s.run(2 * u64::from(R48));
    assert_heard(
        &s,
        at as usize,
        &[0..24_000, 0..24_000, 0..24_000],
        "looped at the point",
    );
    assert_eq!(state(&s, 10), CueState::Running);
    assert_eq!(s.stalls(), 0);
}

/// Flow: a loop count changed on the slice being played → the new count applies from the
/// current pass. The middle slice plays four times; in its second pass the count becomes three:
/// one pass more, then on to the end, sample-exact, and the cue ends where the new plan does
/// (its auto-follow fires there, once, not at the old end). A slice looping until devamped, in
/// its third pass, set to two: the pass under way is its last.
#[test]
fn a_loop_count_changed_on_the_slice_being_played_applies_from_the_current_pass() {
    let pass = || 24_000..48_000;
    for (from, to, edit_at, passes) in [
        (
            PlayCount::from(4),
            PlayCount::from(3),
            24_000 + 24_000 + 6_000,
            3,
        ),
        (ENDLESS, PlayCount::from(2), 24_000 + 2 * 24_000 + 6_000, 3),
    ] {
        let what = format!("{from:?} to {to:?}");
        let mut c = three_slices(10, [ONCE, from, ONCE], false);
        c.continue_mode = ContinueMode::AutoFollow;
        let mut s = app_show(&[c, audio(11, &dc_wav(4_800), 1)], R48);
        let at = go_app(&mut s);
        s.run(edit_at);
        set_counts(&mut s, 10, [ONCE, to, ONCE]);
        s.run(4 * u64::from(R48));
        let plan: Vec<std::ops::Range<usize>> = std::iter::once(0..24_000)
            .chain(std::iter::repeat_n(pass(), passes))
            .chain(std::iter::once(48_000..96_000))
            .collect();
        assert_plays(&s, at, &plan, &what);
        assert_eq!(state(&s, 10), CueState::Idle, "{what}");
        followed_once_at(&s, at + 24_000 * (passes + 3), &what);
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// Flow: a slice removed while it loops → playback continues forward from the playhead with
/// no click or gap. The middle slice (0.5–1 s) loops; in its third pass the marker that ends it
/// is removed: the sound goes on forward from where it is, through 1 s to the end of the file,
/// sample-exact, and the cue ends there. Also with a ring of 20 ms, which its disk worker is
/// refilling whenever the edit comes.
#[test]
fn a_slice_removed_while_it_loops_continues_forward_from_the_playhead_with_no_click_or_gap() {
    for ring_ms in [None, Some(20)] {
        let what = format!("ring {ring_ms:?}");
        let ws = workspace(vec![]);
        let mut c = config_at(&ws, R48, B);
        if let Some(ms) = ring_ms {
            c.streamer.buffer_ms = ms;
        }
        let mut s = OfflineShow::new(ws, mixer_config_at(R48, B), c).unwrap();
        s.settle_media();
        add(&mut s, &three_slices(10, [ONCE, ENDLESS, ONCE], false), 0);
        let at = go_app(&mut s);
        s.run(24_000 + 2 * 24_000 + 6_000);
        set_slices(&mut s, 10, &[(0.5, ONCE)], ONCE);
        s.run(3 * u64::from(R48));
        assert_plays(
            &s,
            at,
            &[0..24_000, 24_000..48_000, 24_000..48_000, 24_000..96_000],
            &what,
        );
        assert_eq!(state(&s, 10), CueState::Idle, "{what}");
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// The same edit landing just before the end of a pass of the loop (the swap a little less
/// than a crossfade before it): the old voice would loop back while it fades out under the new
/// one going on. The new plan takes over on the pass's end instead, so the loop's last pass is
/// whole and the sound goes on forward from the loop's start, every sample one file frame.
#[test]
fn a_slice_removed_just_before_the_end_of_a_pass_takes_over_on_that_end() {
    let mut s = app_show(&[three_slices(10, [ONCE, ENDLESS, ONCE], false)], R48);
    let at = go_app(&mut s) as u64;
    // The swap is 320 frames before the end of the third pass (sample 96_000 of the cue).
    let edit = at + 96_000 - 320 - 4_800 - B;
    s.run_until(edit - 1);
    assert_eq!(s.rendered(), edit, "the edit is handled on this sample");
    set_slices(&mut s, 10, &[(0.5, ONCE)], ONCE);
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at as usize,
        &[
            0..24_000,
            24_000..48_000,
            24_000..48_000,
            24_000..48_000,
            24_000..96_000,
        ],
        "on the end of the pass",
    );
    assert_eq!(s.stalls(), 0);
}

/// A count changed while the cue is paused in the slice: the cue stays paused, and its resume
/// plays on from where it froze with the new count from the pass under way; it ends where the
/// new plan does (its auto-follow there, once), not at the old end.
#[test]
fn a_loop_count_changed_while_paused_applies_on_the_resume() {
    let mut c = three_slices(10, [ONCE, PlayCount::from(4), ONCE], false);
    c.continue_mode = ContinueMode::AutoFollow;
    let mut s = app_show(&[c, audio(11, &dc_wav(4_800), 1)], R48);
    let at = go_app(&mut s);
    s.run(24_000 + 24_000 + 6_000);
    let paused = s.now() as usize;
    s.transport(TransportAction::Pause { cue: id(10) });
    s.run(Q as u64);
    set_counts(&mut s, 10, [ONCE, PlayCount::from(3), ONCE]);
    assert_eq!(state(&s, 10), CueState::Paused);
    s.run(Q as u64);
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(10) });
    s.run(4 * u64::from(R48));
    let plan: Vec<usize> = std::iter::once(0..24_000)
        .chain(std::iter::repeat_n(24_000..48_000, 3))
        .chain(std::iter::once(48_000..96_000))
        .flatten()
        .collect();
    let played = paused - at;
    let left = plan.len() - played;
    // Past the resume's declick, the frames after the pause point in the new plan.
    let out = s.channel(0);
    let heard = frames_heard(&out, resumed + 480, left - 480);
    assert_eq!(heard, plan[played + 480..], "resumed in the new plan");
    assert!(out[resumed + left..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, resumed + left, "paused");
    assert_eq!(s.stalls(), 0);

    // Set to loop until devamped while paused: the old end is gone, so the resumed cue loops
    // on past it.
    let c = three_slices(10, [ONCE, PlayCount::from(4), ONCE], false);
    let mut s = app_show(&[c], R48);
    go_app(&mut s);
    s.run(24_000 + 24_000 + 6_000);
    s.transport(TransportAction::Pause { cue: id(10) });
    s.run(Q as u64);
    set_counts(&mut s, 10, [ONCE, ENDLESS, ONCE]);
    s.run(Q as u64);
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(10) });
    s.run(5 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Running, "loops past the old end");
    let out = s.channel(0);
    assert_eq!(
        frames_heard(&out, resumed + 4 * u64::from(R48) as usize, 1)[0] / 24_000,
        1,
        "still in the loop"
    );
}

/// A slice edit whose new stream cannot be read in time (its file's volume stalls opens): the
/// cue plays on with the plan it had, sample for sample, the operator is told once, and once
/// the volume answers the edit is tried again and heard.
#[test]
fn a_slice_edit_whose_file_stalls_plays_on_then_is_heard_once_it_can_be_read() {
    let ws = workspace(vec![]);
    let mut c = config_at(&ws, R48, B);
    c.streamer.before_open = gated_open;
    let mut s = OfflineShow::new(ws, mixer_config_at(R48, B), c).unwrap();
    s.settle_media();
    let cue = plain_index(10, false);
    let CueKind::Audio {
        media: Some(media), ..
    } = &cue.kind
    else {
        panic!("no file");
    };
    let path = PathBuf::from(media.as_str());
    add(&mut s, &cue, 0);
    let at = go_app(&mut s);
    s.run(4 * B);
    s.take_outbound();
    gate(&path);
    set_slices(&mut s, 10, &[(1.0, ENDLESS)], ONCE);
    // The new stream's open is held, so it is not waited for; the old voice's stream is, as
    // a device's disk worker keeps its ring ahead of the playhead in real time.
    s.run_holding_prepared(Q as u64 * 2);
    assert_eq!(s.stalls(), 0, "a wait gave up");
    let told: Vec<String> = warnings(&s.take_outbound())
        .into_iter()
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } if code == "move_delayed" => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("slices"), "{told:?}");
    assert_eq!(state(&s, 10), CueState::Running);
    release(&path);
    s.run(3 * u64::from(R48));
    assert_heard(
        &s,
        at,
        &[0..48_000, 0..48_000, 0..48_000],
        "the old plan, then the loop",
    );
    assert_eq!(state(&s, 10), CueState::Running);
}

/// A slice edit whose stream cannot be made (the open-stream limit is reached): the cue is not
/// broken by it. It plays on with the plan it had, sample for sample, and its action ends where
/// that plan does (the old end is told again, so an auto-follow keeps its sample).
#[test]
fn a_slice_edit_at_the_stream_limit_leaves_the_cue_playing_its_plan() {
    let ws = workspace(vec![]);
    let mut c = config_at(&ws, R48, B);
    c.prime_cues = 0;
    c.streamer.max_streams = 1;
    let mut s = OfflineShow::new(ws, mixer_config_at(R48, B), c).unwrap();
    s.settle_media();
    add(&mut s, &three_slices(10, [ONCE, ONCE, ONCE], false), 0);
    let at = go_app(&mut s);
    s.run(Q as u64);
    s.take_outbound();
    set_counts(&mut s, 10, [ONCE, SKIP, ONCE]);
    s.run(Q as u64);
    assert_eq!(state(&s, 10), CueState::Running);
    assert_eq!(
        s.control().engine().next_deadline(),
        Some(at as u64 + 96_000),
        "the old end"
    );
    let told: Vec<String> = warnings(&s.take_outbound())
        .into_iter()
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } if code == "move_delayed" => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    // The cause is the stream that could not be made, not a slow read.
    assert!(
        told[0].contains("could not be streamed") && !told[0].contains("in time"),
        "{told:?}"
    );
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(0..96_000)),
        "the plan it had",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// A cue loaded to a time, its loop count changed before GO: the start plays the new plan.
#[test]
fn a_loaded_cue_starts_with_counts_edited_after_the_load() {
    let mut s = app_show(&[three_slices(10, [ONCE, ONCE, ONCE], false)], R48);
    s.transport(TransportAction::Load {
        cue: id(10),
        at: 0.25,
    });
    s.run(B);
    assert_eq!(state(&s, 10), CueState::Loaded);
    set_counts(&mut s, 10, [ENDLESS, ONCE, ONCE]);
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(2 * u64::from(R48));
    assert_heard(
        &s,
        at,
        &[12_000..24_000, 0..24_000, 0..24_000],
        "the loaded point, then the loop",
    );
    assert_eq!(state(&s, 10), CueState::Running);
}

/// Cue `n`'s end time becomes `end` (seconds; `None`: the file's end) by the edit the Time &
/// Loops tab's end handle sends: the kind's `end_time` alone.
fn set_end(s: &mut OfflineShow, n: u128, end: Option<f64>) {
    let fields = serde_json::json!({ "end_time": end });
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{fields}}}}}"#,
            uuid(n)
        ),
    );
}

/// Cue 10 plays two seconds of [`index_wav`] on output 0 (trimmed to `end`, its last slice
/// played as `last`) and auto-follows into cue 11, a tenth of a second of constant 0.5 on
/// output 1.
fn end_show(end: Option<f64>, last: PlayCount) -> OfflineShow {
    let path = index_wav(2 * R48 as usize);
    let mut c = with_counts(audio(10, &path, 0), &[], last);
    c.continue_mode = ContinueMode::AutoFollow;
    if let CueKind::Audio { end_time, .. } = &mut c.kind {
        *end_time = end;
    }
    app_show(&[c, audio(11, &dc_wav(4_800), 1)], R48)
}

/// Cue 11 was heard once, from sample `from`: its tenth of a second on output 1 and nothing
/// else there (a second continue would play it again).
fn followed_once_at(s: &OfflineShow, from: usize, what: &str) {
    let out = s.channel(1);
    assert_eq!(
        first_nonzero(&out),
        Some(from),
        "{what}: the next cue's start"
    );
    assert_eq!(
        last_nonzero(&out),
        Some(from + 4_799),
        "{what}: played once"
    );
}

/// Flow: playing Audio cue, end time dragged to a point still ahead of the playhead → the
/// sound stops at the new end time, the cue ends there and its auto-follow starts the next cue
/// on that sample, once (not again at the old end).
#[test]
fn playing_audio_cue_end_time_dragged_ahead_of_the_playhead() {
    let mut s = end_show(None, ONCE);
    let at = go_app(&mut s);
    s.run(2 * Q as u64);
    set_end(&mut s, 10, Some(1.0));
    assert_eq!(state(&s, 10), CueState::Running);
    s.run(3 * u64::from(R48));
    assert_plays(&s, at, std::slice::from_ref(&(0..48_000)), "to the new end");
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, at + 48_000, "ahead");
    assert_eq!(s.stalls(), 0);
}

/// An end moved ahead of the playhead to before the slice markers, in one edit with the markers
/// it leaves outside the trims (the model keeps no marker there): the slices after it are
/// dropped and the cue ends at the new end in the slice playing now.
#[test]
fn an_end_moved_back_past_slice_markers_ends_the_cue_in_the_slice_playing() {
    let c = three_slices(10, [ONCE, ONCE, ONCE], false);
    let mut s = app_show(std::slice::from_ref(&c), R48);
    let at = go_app(&mut s);
    s.run(Q as u64 / 2);
    let fields = serde_json::json!({ "end_time": 0.4, "slices": [] });
    command(
        &mut s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{fields}}}}}"#,
            uuid(10)
        ),
    );
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(0..19_200)),
        "slice 0 to 0.4 s",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(s.stalls(), 0);
}

/// An end dragged ahead of the playhead and the drag undone while the cue plays: the end goes
/// back where it was and the cue plays on to it, its auto-follow once there.
#[test]
fn an_end_time_drag_undone_while_the_cue_plays_puts_the_end_back() {
    let mut s = end_show(None, ONCE);
    let at = go_app(&mut s);
    s.run(2 * Q as u64);
    set_end(&mut s, 10, Some(1.0));
    s.run(Q as u64);
    let json = format!(r#"{{"type":"undo","id":{}}}"#, s.request_id().0);
    app(&mut s, &json);
    assert_eq!(state(&s, 10), CueState::Running);
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(0..96_000)),
        "the old end again",
    );
    followed_once_at(&s, at + 96_000, "undone");
    assert_eq!(s.stalls(), 0);
}

/// An end moved later within the block before the old end, after the cue engine has ended the
/// action there (its successor started, the cue shown idle): the voice plays out the old end,
/// never on into the new one under a cue that shows idle.
#[test]
fn an_end_moved_later_after_the_action_ended_leaves_the_old_end() {
    let mut s = end_show(Some(0.5), ONCE);
    let at = go_app(&mut s);
    s.run(93 * B);
    set_end(&mut s, 10, Some(1.5));
    assert_eq!(state(&s, 10), CueState::Idle, "the action had ended");
    s.run(3 * u64::from(R48));
    assert_plays(&s, at, std::slice::from_ref(&(0..24_000)), "the old end");
    followed_once_at(&s, at + 24_000, "already followed");
    assert_eq!(s.stalls(), 0);
}

/// An end moved, later or earlier, while the old end is already inside the window the next
/// tick commits and the control thread has not ticked since the last block (the edit is
/// handled before the block's tick): the old end is the cue engine's, so the sound ends there
/// too and the next cue follows on that sample, once. The sound never plays on past an action
/// that has ended (where a stop no longer reaches it) nor stops before it.
#[test]
fn an_end_moved_while_the_old_end_is_due_in_the_window_leaves_the_old_end() {
    for new_end in [0.45, 1.5] {
        let mut s = end_show(Some(0.5), ONCE);
        let at = go_app(&mut s);
        s.run(92 * B);
        s.render_only(B);
        assert_eq!(
            state(&s, 10),
            CueState::Running,
            "{new_end}: before the edit"
        );
        set_end(&mut s, 10, Some(new_end));
        s.run(3 * u64::from(R48));
        let what = format!("end moved to {new_end}");
        assert_plays(&s, at, std::slice::from_ref(&(0..24_000)), &what);
        followed_once_at(&s, at + 24_000, &what);
        assert_eq!(state(&s, 10), CueState::Idle);
        assert_eq!(s.stalls(), 0);
    }
}

/// Flow: playing Audio cue, end time moved to a point the playhead has already passed → the
/// cue's action ends at once: its sound stops on the edit's sample and its auto-follow starts
/// the next cue there.
#[test]
fn playing_audio_cue_end_time_moved_behind_the_playhead() {
    let mut s = end_show(None, ONCE);
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let edit = s.now() as usize;
    set_end(&mut s, 10, Some(0.5));
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(0..edit - at)),
        "until the edit",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, edit, "behind");
    assert_eq!(s.stalls(), 0);
}

/// Flow: playing cue, end time moved later (still within the file) → it plays on to the new
/// end time, though its stream had read all of the old end already.
#[test]
fn playing_cue_end_time_moved_later() {
    let mut s = end_show(Some(0.5), ONCE);
    let at = go_app(&mut s);
    s.run(Q as u64);
    set_end(&mut s, 10, Some(1.5));
    s.run(3 * u64::from(R48));
    assert_plays(&s, at, std::slice::from_ref(&(0..72_000)), "to the new end");
    followed_once_at(&s, at + 72_000, "later");
    assert_eq!(s.stalls(), 0);
}

/// Flow: paused cue, end time moved → the change holds on resume. Moved ahead of where it
/// paused, it plays on from there to the new end; moved behind it, it ends on the resume and
/// its auto-follow starts the next cue there.
#[test]
fn paused_cue_end_time_moved() {
    // (end before, end after, ahead of the pause point)
    for (before, end, ahead) in [
        (None, 1.0, true),
        (None, 0.1, false),
        (Some(0.5), 1.5, true),
    ] {
        let what = format!("end {before:?} to {end}");
        let mut s = end_show(before, ONCE);
        let at = go_app(&mut s);
        s.run(Q as u64);
        let paused = s.now() as usize;
        s.transport(TransportAction::Pause { cue: id(10) });
        s.run(Q as u64);
        set_end(&mut s, 10, Some(end));
        assert_eq!(state(&s, 10), CueState::Paused, "{what}");
        s.run(Q as u64);
        let resumed = s.now() as usize;
        s.transport(TransportAction::Resume { cue: id(10) });
        s.run(3 * u64::from(R48));
        let played = paused - at;
        let out = s.channel(0);
        let ends = if ahead {
            // Past the resume's declick, the frames after the pause point up to the new end.
            let full = (end * f64::from(R48)) as usize;
            let left = full - played;
            let heard = frames_heard(&out, resumed + 480, left - 480);
            let want: Vec<usize> = (played + 480..full).collect();
            assert_eq!(heard, want, "{what}");
            resumed + left
        } else {
            resumed
        };
        assert!(
            out[ends..].iter().all(|&v| v == 0.0),
            "{what}: after the end"
        );
        assert_eq!(state(&s, 10), CueState::Idle, "{what}");
        followed_once_at(&s, ends, &what);
    }
}

/// Undoes the last edit, as the app's Undo does.
fn undo_edit(s: &mut OfflineShow) {
    let json = format!(r#"{{"type":"undo","id":{}}}"#, s.request_id().0);
    app(s, &json);
}

/// Cue 10's fields `fields` change, as the Time & Loops tab sends them.
fn set_times(s: &mut OfflineShow, fields: &serde_json::Value) {
    command(
        s,
        &format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{{"type":"kind_fields","value":{fields}}}}}"#,
            uuid(10)
        ),
    );
}

/// Plays cue 10 of `c` (auto-following into cue 11) for `played` frames, pauses it, does
/// `meanwhile`, resumes it and lets it end. Returns its sound and the next cue's from the
/// resume on.
fn resumed_after(
    c: &Cue,
    played: usize,
    meanwhile: &dyn Fn(&mut OfflineShow),
) -> (Vec<f32>, Vec<f32>) {
    let mut c = c.clone();
    c.continue_mode = ContinueMode::AutoFollow;
    let mut s = app_show(&[c, audio(11, &dc_wav(4_800), 1)], R48);
    go_app(&mut s);
    s.run(played as u64);
    s.transport(TransportAction::Pause { cue: id(10) });
    s.run(B);
    meanwhile(&mut s);
    assert_eq!(state(&s, 10), CueState::Paused);
    s.run(Q as u64);
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(10) });
    s.run(6 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(s.stalls(), 0);
    let out = |ch: usize| s.channel(ch)[resumed..].to_vec();
    (out(0), out(1))
}

/// Flow: paused cue, its times edited behind where it paused and put back (undone or dragged
/// back), once or several times → the resume plays on from where it paused, as if nothing had
/// been edited, and the next cue follows at the old end. The end, the start, the slices with
/// it, the loop counts, at rate 1 and others, and with the playhead moved in between.
#[test]
fn a_paused_cue_whose_times_are_edited_and_put_back_resumes_where_it_was() {
    use serde_json::json;
    let plain = audio(10, &index_wav(2 * R48 as usize), 0);
    let sliced = three_slices(10, [ONCE, PlayCount::from_stored(2), ONCE], false);
    let rated = |rate: f64, keep: bool| {
        let mut c = plain.clone();
        if let CueKind::Audio {
            rate: r,
            preserve_pitch,
            ..
        } = &mut c.kind
        {
            (*r, *preserve_pitch) = (rate, keep);
        }
        c
    };
    let seek = |s: &mut OfflineShow, position: f64| {
        s.transport(TransportAction::Seek {
            cue: id(10),
            position,
        });
        s.run(B);
    };
    let end = json!({ "end_time": 0.1 });
    let cut = json!({ "end_time": 0.1, "slices": [] });
    let start = json!({ "start_time": 1.5 });
    let counts = json!({
        "slices": [{ "time": 0.5, "play_count": 1 }, { "time": 1.0, "play_count": 0 }],
    });
    // (what, the cue, frames played before the pause, the edits, a seek before and after them)
    type Case<'a> = (
        &'a str,
        Cue,
        usize,
        Vec<&'a serde_json::Value>,
        [Option<f64>; 2],
    );
    let none = [None, None];
    let cases: Vec<Case> = vec![
        ("end", plain.clone(), 48_128, vec![&end], none),
        ("end, thrice", plain.clone(), 48_128, vec![&end; 3], none),
        ("start", plain.clone(), 48_128, vec![&start], none),
        (
            "start and end",
            plain.clone(),
            48_128,
            vec![&start, &end],
            none,
        ),
        (
            "in the last slice",
            sliced.clone(),
            80_128,
            vec![&cut],
            none,
        ),
        (
            "in the first slice",
            sliced.clone(),
            12_032,
            vec![&cut],
            none,
        ),
        ("in the loop", sliced.clone(), 54_016, vec![&cut; 2], none),
        ("counts", sliced.clone(), 54_016, vec![&counts], none),
        (
            "counts and end",
            sliced.clone(),
            54_016,
            vec![&counts, &cut],
            none,
        ),
        ("rate 2", rated(2.0, false), 24_064, vec![&end; 2], none),
        (
            "rate 1.5, pitch kept",
            rated(1.5, true),
            24_064,
            vec![&end],
            none,
        ),
        (
            "seek, end",
            plain.clone(),
            24_064,
            vec![&end],
            [Some(1.0), None],
        ),
        (
            "end, seek",
            plain.clone(),
            24_064,
            vec![&end],
            [None, Some(1.0)],
        ),
        (
            "seek in slices",
            sliced,
            12_032,
            vec![&cut],
            [Some(1.25), None],
        ),
        (
            "seek at rate 2",
            rated(2.0, false),
            9_984,
            vec![&end],
            [Some(0.6), None],
        ),
    ];
    let mut wrong = Vec::new();
    for (what, c, played, edits, [before, after]) in cases {
        let seeks = |s: &mut OfflineShow, at: Option<f64>| {
            if let Some(at) = at {
                seek(s, at);
            }
        };
        let want = resumed_after(&c, played, &|s| {
            seeks(s, before);
            seeks(s, after);
        });
        let got = resumed_after(&c, played, &|s| {
            seeks(s, before);
            for e in &edits {
                set_times(s, e);
                s.run(B);
                undo_edit(s);
                s.run(B);
            }
            seeks(s, after);
        });
        // Past the resume's declick: a voice replaced meanwhile fades in another way.
        let differs = (480..want.0.len()).find(|&i| want.0[i] != got.0[i]);
        let next = (first_nonzero(&want.1), last_nonzero(&want.1));
        let followed = (first_nonzero(&got.1), last_nonzero(&got.1));
        assert!(next.0.is_some(), "{what}: the next cue is heard");
        if differs.is_some() || next != followed {
            wrong.push(format!(
                "{what}: differs at {differs:?}, next cue {followed:?} want {next:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Flow: paused cue, a Devamp cue fired at it, its end moved behind it (its later slices go)
/// and the edit undone → the resume plays on as it does with the devamp alone.
#[test]
fn a_devamp_and_an_undone_end_edit_while_paused_resume_as_the_devamp_alone() {
    let cut = serde_json::json!({ "end_time": 0.1, "slices": [] });
    let twice = PlayCount::from_stored(2);
    // Paused in a slice played once, and in the first pass of one played twice.
    for (counts, played) in [([ONCE; 3], 12_032), ([ONCE, twice, ONCE], 30_016)] {
        for stop in [false, true] {
            let run = |edited: bool| {
                resumed_after(&three_slices(10, counts, false), played, &|s| {
                    let devamp = cue(
                        12,
                        CueKind::Devamp {
                            target: Some(id(10)),
                            start_next_cue: false,
                            stop_target_when_slice_ends: stop,
                            devamp_mode: openlab_core::DevampMode::CurrentSlice,
                        },
                    );
                    add(s, &devamp, 2);
                    crate::show::start(s, 12);
                    s.run(B);
                    if edited {
                        set_times(s, &cut);
                        s.run(B);
                        undo_edit(s);
                    }
                    s.run(B);
                })
            };
            let (want, got) = (run(false), run(true));
            let what = format!("{counts:?} stop {stop}");
            let span = |x: &[f32]| (first_nonzero(x), last_nonzero(x));
            assert_eq!(span(&got.1), span(&want.1), "{what}: the next cue");
            assert!(span(&want.0).1 > Some(5_000), "{what}: it plays on");
            // Past the resume's declick.
            let differs = (480..want.0.len()).find(|&i| want.0[i] != got.0[i]);
            assert_eq!(differs, None, "{what}");
        }
    }
}

/// Flow: paused cue, its end moved behind it, back and behind it again → it ends on the
/// resume, once, and its auto-follow starts the next cue there. Playing, an end moved behind
/// it ends it there and then: moved back, it is over all the same.
#[test]
fn an_end_left_behind_a_paused_cue_ends_it_on_the_resume_and_a_playing_one_at_once() {
    let plain = audio(10, &index_wav(2 * R48 as usize), 0);
    let end = serde_json::json!({ "end_time": 0.5 });
    let (sound, next) = resumed_after(&plain, 48_128, &|s| {
        set_times(s, &end);
        s.run(B);
        undo_edit(s);
        s.run(B);
        set_times(s, &end);
    });
    assert_eq!(first_nonzero(&sound), None);
    assert_eq!(first_nonzero(&next), Some(0));
    assert_eq!(last_nonzero(&next), Some(4_799));

    // With slices after the one it is paused in, in a loop, in the last, and after other edits
    // of its times in the same pause.
    let sliced = three_slices(10, [ONCE, PlayCount::from_stored(2), ONCE], false);
    let cut = serde_json::json!({ "end_time": 0.1, "slices": [] });
    let start = serde_json::json!({ "start_time": 0.05 });
    let counts = serde_json::json!({
        "slices": [{ "time": 0.5, "play_count": 1 }, { "time": 1.0, "play_count": 3 }],
    });
    let mut wrong = Vec::new();
    for played in [12_032, 54_016, 80_128] {
        for edits in [vec![&cut], vec![&start, &cut], vec![&counts, &cut]] {
            let (sound, next) = resumed_after(&sliced, played, &|s| {
                for e in &edits {
                    set_times(s, e);
                    s.run(B);
                }
            });
            let heard = (first_nonzero(&sound), last_nonzero(&sound));
            let followed = (first_nonzero(&next), last_nonzero(&next));
            if heard != (None, None) || followed != (Some(0), Some(4_799)) {
                wrong.push(format!(
                    "paused at {played}, {edits:?}: heard {heard:?}, next cue {followed:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    let mut s = end_show(None, ONCE);
    let at = go_app(&mut s);
    s.run(u64::from(R48));
    let edit = s.now() as usize;
    set_end(&mut s, 10, Some(0.5));
    s.run(B);
    undo_edit(&mut s);
    s.run(3 * u64::from(R48));
    assert_plays(&s, at, std::slice::from_ref(&(0..edit - at)), "playing");
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, edit, "playing");
}

/// Decision: an end time moved while the last slice loops is heard from the next start. The
/// loop's passes are written ahead, so the loop under way keeps its length; the cue keeps
/// looping and the next start loops the new range.
#[test]
fn an_end_moved_while_the_last_slice_loops_is_heard_from_the_next_start() {
    let mut s = end_show(None, PlayCount::Endless);
    let at = go_app(&mut s);
    s.run(2 * Q as u64);
    set_end(&mut s, 10, Some(0.5));
    s.run(2 * u64::from(R48) + Q as u64);
    let out = s.channel(0);
    // The second pass starts from the top of the old two seconds.
    assert_eq!(
        frames_heard(&out, at + 96_000 + 100, 100),
        (100..200).collect::<Vec<_>>()
    );
    assert_eq!(
        frames_heard(&out, at + 60_000, 10),
        (60_000..60_010).collect::<Vec<_>>()
    );
    assert_eq!(state(&s, 10), CueState::Running);
    s.transport(TransportAction::HardStop { cue: id(10) });
    s.run(B);
    let again = crate::show::start(&mut s, 10) as usize;
    s.run(u64::from(R48));
    let out = s.channel(0);
    assert_eq!(
        frames_heard(&out, again + 24_000 + 100, 10),
        (100..110).collect::<Vec<_>>(),
        "the next start loops the new half second"
    );
}

/// Flow: a playlist whose current child's end time is dragged ahead of the playhead steps on to
/// its next child at the new end, as at a normal end.
#[test]
fn a_playlist_steps_on_at_its_childs_moved_end() {
    let path = index_wav(2 * R48 as usize);
    let kids = vec![audio(21, &path, 0), audio(22, &dc_wav(4_800), 1)];
    let mut s = app_show(&[group(10, playlist(false, false), kids)], R48);
    let at = go_app(&mut s);
    s.run(2 * Q as u64);
    set_end(&mut s, 21, Some(1.0));
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(0..48_000)),
        "the first child",
    );
    followed_once_at(&s, at + 48_000, "the playlist");
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// A cue loaded to a time (the stream ready at that point) whose end time is then moved: its
/// start plays from the point to the new end, not to the end it was loaded with.
#[test]
fn a_cue_loaded_to_a_time_plays_to_an_end_moved_after_the_load() {
    let mut s = end_show(None, ONCE);
    s.transport(TransportAction::Load {
        cue: id(10),
        at: 0.5,
    });
    s.run(B);
    assert_eq!(state(&s, 10), CueState::Loaded);
    set_end(&mut s, 10, Some(1.0));
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(2 * u64::from(R48));
    assert_plays(&s, at, std::slice::from_ref(&(24_000..48_000)), "loaded");
    followed_once_at(&s, at + 24_000, "loaded");
}

/// An end time moved while an earlier slice loops (the last slice plays once): a devamp then
/// leaves the loop into the slices after it and the cue ends at the new end, auto-following
/// once there.
#[test]
fn a_devamp_after_an_end_moved_during_a_loop_plays_on_to_the_new_end() {
    // 0–0.5 s until devamped, 0.5–1 s once, 1–2 s once, its end moved to 1.5 s.
    let mut vamp = three_slices(10, [PlayCount::Endless, ONCE, ONCE], false);
    vamp.continue_mode = ContinueMode::AutoFollow;
    let devamp = cue(
        12,
        CueKind::Devamp {
            target: Some(id(10)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = app_show(&[vamp, audio(11, &dc_wav(4_800), 1), devamp], R48);
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(Q as u64);
    set_end(&mut s, 10, Some(1.5));
    s.run(18_000);
    crate::show::start(&mut s, 12);
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        &[0..24_000, 0..24_000, 24_000..72_000],
        "two passes, then on to the new end",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, at + 96_000, "after the devamp");
    assert_eq!(s.stalls(), 0);
}

/// The end moved earlier while a counted loop plays (its stream has the whole cue written
/// ahead by then), a devamp out of the loop, then the end moved later: the last slice plays on
/// to the later end with no frame missed or played twice, and the cue follows on once there.
#[test]
fn an_end_moved_later_after_a_devamp_plays_on_without_a_jump() {
    // 0.5–1 s twice, 1–2 s once.
    let mut vamp = three_slices(10, [SKIP, PlayCount::from_stored(2), ONCE], false);
    vamp.continue_mode = ContinueMode::AutoFollow;
    let devamp = cue(
        12,
        CueKind::Devamp {
            target: Some(id(10)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = app_show(&[vamp, audio(11, &dc_wav(4_800), 1), devamp], R48);
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(4_800);
    set_end(&mut s, 10, Some(1.5));
    s.run(4_800);
    crate::show::start(&mut s, 12);
    s.run(24_000);
    set_end(&mut s, 10, Some(1.75));
    s.run(2 * u64::from(R48));
    assert_plays(
        &s,
        at,
        &[24_000..48_000, 48_000..84_000],
        "one pass, then on to the later end",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, at + 60_000, "after the later end");
    assert_eq!(s.stalls(), 0);
}

/// Flow: the first and the last slice can be skipped. GO starts at the second slice's first
/// frame; the cue ends at the last slice's start, and its integrated fade-out ends there: by
/// file position, so each of the two passes of the slice before it falls into it.
#[test]
fn the_first_and_the_last_slice_can_be_skipped() {
    let mut c = three_slices(10, [SKIP, PlayCount::from_stored(2), SKIP], false);
    let fout = 4_800usize;
    if let CueKind::Audio { fade_out, .. } = &mut c.kind {
        *fade_out = FadeSpec {
            duration: 0.1,
            curve: FadeCurve::Linear,
        };
    }
    let mut s = app_show(std::slice::from_ref(&c), R48);
    assert_eq!(lengths_told(&s, 10), (Some(0.5), Some(1.0)));
    let at = go_app(&mut s);
    s.run(2 * u64::from(R48));
    let out = s.channel(0);
    // 0.5–1 s twice, nothing before or after.
    let plan: Vec<usize> = (24_000..48_000).chain(24_000..48_000).collect();
    let len = plan.len();
    for (p, &frame) in plan.iter().enumerate() {
        let env = match (frame + fout + 1).checked_sub(48_000) {
            Some(k) => ramp(1.0, 0.0, k as f64 / fout as f64, FadeCurve::Linear),
            None => 1.0,
        };
        let (got, want) = (f64::from(out[at + p]), frame as f64 / 8_388_608.0 * env);
        if env == 1.0 {
            assert_eq!(got * 8_388_608.0, frame as f64, "sample {p}");
        } else {
            assert!(
                (got - want).abs() <= 2e-9 + 1.1e-6 * want,
                "sample {p}: {got}, want {want}"
            );
        }
    }
    assert_eq!(
        out[at + len - 1],
        0.0,
        "the fade-out ends on the last frame"
    );
    assert!(out[at + len..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// Flow: every slice 0 breaks the cue. It is broken before any GO with its own problem, GO
/// does not start it and moves on to the next cue, and one count above 0 clears it.
#[test]
fn every_slice_0_breaks_the_cue() {
    let c = three_slices(10, [ONCE, ONCE, ONCE], false);
    let next = three_slices(11, [ONCE, ONCE, ONCE], false);
    let mut s = app_show(&[c, next], R48);
    s.take_outbound();
    set_counts(&mut s, 10, [SKIP, SKIP, SKIP]);
    assert_eq!(state(&s, 10), CueState::Broken);
    assert_eq!(
        s.control().engine().problems(id(10)),
        [openlab_core::CueProblem::NothingPlays]
    );
    let told = |msgs: &[ServerMessage]| -> Vec<Vec<openlab_core::protocol::WireProblem>> {
        crate::show::changes(msgs)
            .into_iter()
            .filter_map(|c| match c {
                openlab_core::protocol::RuntimeChange::Problems { cue, problems }
                    if cue == id(10) =>
                {
                    Some(problems)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        told(&s.take_outbound()).last(),
        Some(&vec![openlab_core::protocol::WireProblem::NothingPlays]),
        "clients are told why"
    );
    // No length to show: nothing of it plays.
    assert_eq!(lengths_told(&s, 10), (None, None));
    // GO passes over it: nothing sounds from it and the playhead is on the next cue.
    let list = openlab_core::CueListId(uuid::Uuid::from_u128(900));
    assert_eq!(s.control().engine().playhead(list), Some(id(10)));
    go_app(&mut s);
    s.run(u64::from(R48) / 10);
    assert!(s.channel(0).iter().all(|&v| v == 0.0), "it made no sound");
    assert_ne!(state(&s, 10), CueState::Running);
    assert_eq!(s.control().engine().playhead(list), Some(id(11)));
    assert_eq!(s.control().live_voices(), 0);
    // One slice that plays mends it.
    set_counts(&mut s, 10, [SKIP, SKIP, PlayCount::from_stored(1)]);
    s.run(B);
    assert!(s.control().engine().problems(id(10)).is_empty());
    assert_eq!(told(&s.take_outbound()).last(), Some(&vec![]));
    assert_eq!(lengths_told(&s, 10), (Some(1.0), Some(1.0)));
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(2 * u64::from(R48));
    assert_plays(&s, at, std::slice::from_ref(&(48_000..96_000)), "mended");
}

/// Flow: devamp and load to time with a skipped slice. A devamp of a looping slice whose next
/// slice is skipped goes on, at the end of the pass, to the next slice that plays; a load to a
/// time counts only the slices that play; and a point inside a skipped slice (a click in the
/// waveform) loads the start of the next slice that plays.
#[test]
fn devamp_and_load_to_time_with_a_skipped_slice() {
    // 0–0.5 s until devamped, 0.5–1 s skipped, 1–2 s once.
    let vamp = three_slices(10, [PlayCount::Endless, SKIP, ONCE], false);
    let devamp = cue(
        11,
        CueKind::Devamp {
            target: Some(id(10)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = app_show(&[vamp, devamp], R48);
    let at = crate::show::start(&mut s, 10) as usize;
    // Into the second pass of the loop, then the devamp.
    s.run(30_000);
    crate::show::start(&mut s, 11);
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        &[0..24_000, 0..24_000, 48_000..96_000],
        "devamped past the skipped slice",
    );
    assert_eq!(state(&s, 10), CueState::Idle);

    // 0–0.5 s once, 0.5–1 s skipped, 1–2 s once: 0.75 s into the action is 0.25 s into the
    // last slice.
    let c = three_slices(10, [ONCE, SKIP, ONCE], false);
    let mut s = app_show(std::slice::from_ref(&c), R48);
    s.transport(openlab_core::protocol::TransportAction::Load {
        cue: id(10),
        at: 0.75,
    });
    s.run(2 * B);
    assert_eq!(state(&s, 10), CueState::Loaded);
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(2 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(60_000..96_000)),
        "loaded to 0.75 s",
    );

    // A point 0.75 s into the file is inside the skipped slice.
    let mut s = app_show(std::slice::from_ref(&c), R48);
    s.transport(openlab_core::protocol::TransportAction::Seek {
        cue: id(10),
        position: 0.75,
    });
    s.run(2 * B);
    assert_eq!(state(&s, 10), CueState::Loaded);
    let at = crate::show::start(&mut s, 10) as usize;
    s.run(2 * u64::from(R48));
    assert_plays(
        &s,
        at,
        std::slice::from_ref(&(48_000..96_000)),
        "a point inside the skipped slice",
    );
}

/// Flow: a playlist is loaded to a time by Load to Time or a Load cue, then GO. What
/// sounds on the GO's sample is the frame of the child the time falls in, with no gap and no late
/// start, and the rest follows as ever. The rows show the group and that child as far in as they are.
#[test]
fn a_playlist_loaded_to_a_time_sounds_from_there_on_the_go() {
    // The children play the file's first, second and third second, so a frame heard names its child.
    let path = index_wav(3 * R48 as usize);
    let part = |n: u128, second: u32| {
        let mut c = audio(n, &path, 0);
        if let CueKind::Audio {
            start_time,
            end_time,
            ..
        } = &mut c.kind
        {
            *start_time = second.into();
            *end_time = Some((second + 1).into());
        }
        c
    };
    let kids = || vec![part(21, 0), part(22, 1), part(23, 2)];
    let nested = || {
        let inner = group(11, playlist(false, false), vec![part(21, 0), part(22, 1)]);
        vec![inner, part(23, 2)]
    };
    let vamp = || {
        let vamp = with_counts(part(22, 1), &[], PlayCount::Endless);
        vec![part(21, 0), vamp]
    };
    let by_app = |s: &mut OfflineShow, at: f64| {
        s.transport(TransportAction::Load { cue: id(10), at });
    };
    let by_cue = |s: &mut OfflineShow, _: f64| {
        crate::show::start(s, 12);
    };
    type How<'a> = &'a dyn Fn(&mut OfflineShow, f64);
    type Case<'a> = (
        &'a str,
        Vec<Cue>,
        f64,
        How<'a>,
        &'a [(usize, usize)],
        u128,
        f64,
    );
    let cases: Vec<Case> = vec![
        (
            "in the first",
            kids(),
            0.25,
            &by_app,
            &[(12_000, 144_000)],
            21,
            0.25,
        ),
        (
            "in the second",
            kids(),
            1.25,
            &by_app,
            &[(60_000, 144_000)],
            22,
            0.25,
        ),
        (
            "at a join",
            kids(),
            2.0,
            &by_app,
            &[(96_000, 144_000)],
            23,
            0.0,
        ),
        (
            "a Load cue",
            kids(),
            1.25,
            &by_cue,
            &[(60_000, 144_000)],
            22,
            0.25,
        ),
        (
            "nested",
            nested(),
            1.25,
            &by_app,
            &[(60_000, 144_000)],
            22,
            0.25,
        ),
        (
            "endless",
            vamp(),
            3.25,
            &by_app,
            &[(60_000, 96_000), (48_000, 96_000)],
            22,
            2.25,
        ),
    ];
    for (what, kids, time, load, ranges, child, into) in cases {
        let ranges: Vec<_> = ranges.iter().map(|(from, to)| *from..*to).collect();
        let to_time = cue(
            12,
            CueKind::Load {
                target: Some(id(10)),
                load_to_time: time,
            },
        );
        let mut s = app_show(&[group(10, playlist(false, false), kids), to_time], R48);
        load(&mut s, time);
        s.run(2 * B);
        let ready = state(&s, child) == CueState::Loaded;
        s.take_outbound();
        let at = crate::show::start(&mut s, 10) as usize;
        s.run(u64::from(R48) / 4);
        let told: Vec<_> = (s.take_outbound().into_iter())
            .filter_map(|m| match m {
                ServerMessage::Progress { items, .. } => Some(items),
                _ => None,
            })
            .collect();
        let items = told.last().expect("progress");
        let row = |n: u128| items.iter().find(|i| i.cue == id(n)).expect("a row");
        let since = row(10).elapsed - time;
        assert!((0.0..=0.25).contains(&since), "{what}: {items:?}");
        close(row(child).elapsed, into + since, 2e-3, what);
        if let Some(left) = row(child).remaining {
            close(left, 1.0 - into - since, 2e-3, what);
        }
        s.run(3 * u64::from(R48));
        assert_heard(&s, at, &ranges, what);
        if what != "endless" {
            assert_plays(&s, at, &ranges, what);
            assert_eq!(state(&s, 10), CueState::Idle, "{what}");
        }
        assert!(ready, "{what}: loaded before the GO");
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// Flow: save and reopen. A slice skipped and a slice looping until devamped are written apart,
/// and the reopened show holds them as before.
#[test]
fn skipped_and_endless_slices_survive_save_and_reopen() {
    let env = crate::common::env();
    let path = env.show_path();
    let engine = || {
        let ws = workspace(vec![]);
        let mut c = config_at(&ws, R48, B);
        c.app_dirs = Some(env.dirs.clone());
        let mut s = OfflineShow::new(ws, mixer_config_at(R48, B), c).unwrap();
        s.settle_media();
        s
    };
    let request = |s: &mut OfflineShow, kind: &str| {
        let json = format!(
            r#"{{"type":"request","id":{},"request":{{"type":"{kind}","path":{}}}}}"#,
            s.request_id().0,
            serde_json::to_string(path.to_str().unwrap()).unwrap()
        );
        app(s, &json)
    };
    let mut s = engine();
    add(
        &mut s,
        &three_slices(10, [SKIP, ONCE, PlayCount::Endless], false),
        0,
    );
    request(&mut s, "save_as");
    let text = std::fs::read_to_string(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
    let kind = &saved["workspace"]["cue_lists"][0]["cues"][0]["kind"];
    assert_eq!(kind["slices"][0]["play_count"], "skip");
    assert_eq!(kind["slices"][1]["play_count"], 1);
    assert_eq!(kind["last_slice_play_count"], 0);

    let mut again = engine();
    request(&mut again, "open");
    again.settle_media();
    let doc = again
        .control()
        .doc_ids()
        .into_iter()
        .find(|&d| {
            again
                .control()
                .doc(d)
                .is_some_and(|d| d.workspace().find_cue(id(10)).is_some())
        })
        .expect("the saved show is open");
    let reopened = again.control().doc(doc).unwrap().workspace().clone();
    assert_eq!(
        reopened.find_cue(id(10)).map(|c| &c.kind),
        s.control().workspace().find_cue(id(10)).map(|c| &c.kind)
    );
}

/// Cue 10's levels after `edit` (sent as the app sends a levels edit) as they come back from a
/// save and reopen, from a copy pasted as cue 11 (as the app pastes a clipboard), and after the
/// paste is undone (cue 10's).
fn levels_saved_reopened_and_pasted(edit: impl Fn(&mut CueLevels)) -> [CueLevels; 3] {
    let env = crate::common::env();
    let path = env.show_path();
    let engine = || {
        let mut c = config_at(&workspace(vec![]), R48, B);
        c.app_dirs = Some(env.dirs.clone());
        let mut s = OfflineShow::new(workspace(vec![]), mixer_config_at(R48, B), c).unwrap();
        s.settle_media();
        s
    };
    let request = |s: &mut OfflineShow, kind: &str| {
        let json = format!(
            r#"{{"type":"request","id":{},"request":{{"type":"{kind}","path":{}}}}}"#,
            s.request_id().0,
            serde_json::to_string(path.to_str().unwrap()).unwrap()
        );
        app(s, &json)
    };
    let mut s = engine();
    add(&mut s, &audio(10, &dc_wav(R48 as usize), 0), 0);
    let mut levels = model_levels(&s, 10);
    edit(&mut levels);
    set_levels(&mut s, 10, &serde_json::to_string(&levels).unwrap());
    assert_eq!(model_levels(&s, 10), levels, "the edit is taken");
    request(&mut s, "save_as");
    let mut again = engine();
    request(&mut again, "open");
    let doc = again
        .control()
        .doc_ids()
        .into_iter()
        .find(|&d| {
            again
                .control()
                .doc(d)
                .is_some_and(|d| d.workspace().find_cue(id(10)).is_some())
        })
        .expect("the saved show is open");
    let reopened = again
        .control()
        .doc(doc)
        .unwrap()
        .workspace()
        .find_cue(id(10))
        .and_then(|c| c.kind.levels())
        .cloned()
        .unwrap();
    let mut copy = s.control().workspace().find_cue(id(10)).unwrap().clone();
    copy.id = id(11);
    command(
        &mut s,
        &format!(
            r#"{{"type":"paste_clipboard","at":{{"list":"{}","parent":null,"index":1}},"cues":[{}]}}"#,
            uuid(900),
            serde_json::to_string(&copy).unwrap()
        ),
    );
    let pasted = s
        .control()
        .workspace()
        .cue_lists
        .iter()
        .flat_map(|l| l.cues.iter())
        .find(|c| c.id != id(10))
        .and_then(|c| c.kind.levels())
        .cloned()
        .expect("the copy is pasted");
    let json = format!(r#"{{"type":"undo","id":{}}}"#, s.request_id().0);
    app(&mut s, &json);
    assert_eq!(
        s.control().workspace().cue_lists[0].cues.len(),
        1,
        "the paste is undone"
    );
    [reopened, pasted, model_levels(&s, 10)]
}

/// Trim (#953): a cue with trim set, the show saved and reopened (or the cue copied and pasted):
/// the trim is the same.
#[test]
fn a_cue_with_trim_set_saved_and_reopened_or_copied_and_pasted_keeps_the_same_trim() {
    let edit = |l: &mut CueLevels| {
        l.trim_db = -6.5;
        l.output_trim_db = vec![0.0, -12.0];
    };
    for (levels, how) in
        levels_saved_reopened_and_pasted(edit)
            .into_iter()
            .zip(["reopened", "pasted", "after undo"])
    {
        assert_eq!(
            (levels.trim_db, levels.output_trim_db),
            (-6.5, vec![0.0, -12.0]),
            "{how}"
        );
    }
}

/// Input levels (#803): input levels set, the show saved and reopened (and the cue copied and
/// pasted, then undo): the values are the same each time; a show file with no input levels loads
/// as 0 dB (none listed: each channel at 0 dB, heard at full level).
#[test]
fn input_levels_set_are_the_same_after_save_and_reopen_copy_and_paste_and_undo_and_none_is_0_db() {
    for (levels, how) in levels_saved_reopened_and_pasted(|l| l.input_db = vec![-6.0, -3.5])
        .into_iter()
        .zip(["reopened", "pasted", "after undo"])
    {
        assert_eq!(levels.input_db, vec![-6.0, -3.5], "{how}");
    }
    // The demo cue lists none: its one channel plays at 0 dB.
    let path = dc_wav(R48 as usize);
    let mut c = audio(1, &path, 0);
    assert!(levels(&mut c).input_db.is_empty());
    let mut s = app_show(std::slice::from_ref(&c), R48);
    let at = go_app(&mut s);
    s.run(4800);
    close(
        db(f64::from(s.channel(0)[at + 2400]) / 0.5),
        0.0,
        0.001,
        "no input levels: 0 dB",
    );
}

/// AUD-10: an integrated fade-in and fade-out set through the app follow each documented
/// curve sample by sample; the fade-out's last sample is the trimmed file's last.
#[test]
fn integrated_fades_follow_each_curve_sample_by_sample() {
    for curve in CURVES {
        let path = dc_wav(2 * R48 as usize);
        let c = audio(1, &path, 0);
        let mut s = app_show(std::slice::from_ref(&c), R48);
        let mut kind = c.kind.clone();
        if let CueKind::Audio {
            end_time,
            fade_in,
            fade_out,
            ..
        } = &mut kind
        {
            *end_time = Some(1.5);
            *fade_in = FadeSpec {
                duration: 0.25,
                curve,
            };
            *fade_out = FadeSpec {
                duration: 0.5,
                curve,
            };
        }
        set_kind(&mut s, 1, &kind);
        let at = go_app(&mut s);
        s.run(2 * u64::from(R48));
        let out = s.channel(0);
        let (n_in, n_out, len) = (R48 as usize / 4, R48 as usize / 2, 72_000);
        assert_envelope(&out, at, n_in, (0.0, 1.0), curve, 0);
        assert_envelope(&out, at + len - 1 - n_out, n_out, (1.0, 0.0), curve, 0);
        assert!(
            out[at + n_in..at + len - 1 - n_out]
                .iter()
                .all(|&v| (v - 0.5).abs() < 1e-7),
            "{curve:?}: full level between the fades"
        );
        assert!(out[at + len..].iter().all(|&v| v == 0.0), "{curve:?}");
    }
}

/// Cue 10 (see [`three_slices`]) with slice 1 played four times, auto-following cue 11 on
/// output 1, 6000 frames into slice 1's second pass, then `edit` made while it is paused or
/// just before the pause (`edit` pauses it, and returns the sample it paused on); resumed, it
/// must play `plan` (file frames) on from where it froze, end where that plan does and
/// auto-follow once there.
fn assert_resumed_in(
    edit: impl FnOnce(&mut OfflineShow) -> usize,
    plan: &[std::ops::Range<usize>],
) {
    let mut c = three_slices(10, [ONCE, PlayCount::from(4), ONCE], false);
    c.continue_mode = ContinueMode::AutoFollow;
    let mut s = app_show(&[c, audio(11, &dc_wav(4_800), 1)], R48);
    let at = go_app(&mut s);
    s.run(24_000 + 24_000 + 6_000);
    let paused = edit(&mut s);
    assert_eq!(state(&s, 10), CueState::Paused);
    let played = paused - at;
    let plan: Vec<usize> = plan.iter().cloned().flatten().collect();
    let left = plan.len() - played;
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(10) });
    s.run(4 * u64::from(R48));
    // Past the resume's declick, the frames after the pause point in the plan.
    let out = s.channel(0);
    let heard = frames_heard(&out, resumed + 480, left - 480);
    assert_eq!(heard, plan[played + 480..], "resumed in the plan");
    assert!(out[resumed + left..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
    followed_once_at(&s, resumed + left, "resumed");
    assert_eq!(s.stalls(), 0);
}

/// #886 review H2: two count changes while the cue is paused: the resume plays the second,
/// counted from the pass under way, and ends where it does. Set to loop until devamped by
/// the second, the cue loops on past every old end.
#[test]
fn a_second_loop_count_change_while_paused_is_the_one_heard_on_the_resume() {
    let plan = [0..24_000, 24_000..48_000, 24_000..48_000, 48_000..96_000];
    assert_resumed_in(
        |s| {
            let paused = s.now() as usize;
            s.transport(TransportAction::Pause { cue: id(10) });
            s.run(Q as u64);
            set_counts(s, 10, [ONCE, PlayCount::from(3), ONCE]);
            s.run(Q as u64);
            set_counts(s, 10, [ONCE, PlayCount::from(2), ONCE]);
            s.run(Q as u64);
            paused
        },
        &plan,
    );

    let c = three_slices(10, [ONCE, PlayCount::from(4), ONCE], false);
    let mut s = app_show(&[c], R48);
    go_app(&mut s);
    s.run(24_000 + 24_000 + 6_000);
    s.transport(TransportAction::Pause { cue: id(10) });
    s.run(Q as u64);
    set_counts(&mut s, 10, [ONCE, PlayCount::from(3), ONCE]);
    s.run(Q as u64);
    set_counts(&mut s, 10, [ONCE, ENDLESS, ONCE]);
    s.run(Q as u64);
    let resumed = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(10) });
    s.run(5 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Running, "loops past the old ends");
    let out = s.channel(0);
    assert_eq!(
        frames_heard(&out, resumed + 4 * u64::from(R48) as usize, 1)[0] / 24_000,
        1,
        "still in the loop"
    );
}

/// #886 review M1: a count changed, then the cue paused before the new plan takes over (0.1 s
/// after the edit): the resume plays the edit from where the sound froze, not the old plan.
#[test]
fn a_count_changed_then_paused_before_it_takes_over_is_heard_on_the_resume() {
    let plan = [0..24_000, 24_000..48_000, 24_000..48_000, 48_000..96_000];
    assert_resumed_in(
        |s| {
            set_counts(s, 10, [ONCE, PlayCount::from(2), ONCE]);
            s.run(B);
            let paused = s.now() as usize;
            s.transport(TransportAction::Pause { cue: id(10) });
            s.run(Q as u64);
            paused
        },
        &plan,
    );
}

/// #886 review M1: a devamp answered before a count edit takes over (0.1 s after the edit): the
/// sound leaves the loop at the end of the pass into the edited plan, here a slice now looping
/// until devamped, and the cue runs on there (the old plan's end is not kept).
#[test]
fn a_devamp_before_a_count_edit_takes_over_leaves_into_the_edited_plan() {
    let vamp = three_slices(10, [ENDLESS, ONCE, ONCE], false);
    let devamp = cue(
        12,
        CueKind::Devamp {
            target: Some(id(10)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = app_show(&[vamp, devamp], R48);
    let at = crate::show::start(&mut s, 10) as usize;
    // Into the second pass of the loop, the edit, then the devamp.
    s.run(30_000);
    set_counts(&mut s, 10, [ENDLESS, ENDLESS, ONCE]);
    s.run(B);
    crate::show::start(&mut s, 12);
    s.run(3 * u64::from(R48));
    assert_heard(
        &s,
        at,
        &[
            0..24_000,
            0..24_000,
            24_000..48_000,
            24_000..48_000,
            24_000..48_000,
        ],
        "the loop left into the edited plan",
    );
    assert_eq!(state(&s, 10), CueState::Running, "the old end is not kept");
    assert_eq!(s.stalls(), 0);
}

/// Two seconds of [`dc_wav`] (0.5) under a 2 s linear built-in fade-out, its slices `marks`
/// and `last`, with a Devamp cue (12) at it, started; returns the show and the cue's start.
fn linear_faded(marks: &[(f64, PlayCount)], last: PlayCount) -> (OfflineShow, usize) {
    let path = dc_wav(2 * R48 as usize);
    let mut c = with_counts(faded(10, &path, (0.0, None), (0.0, 2.0)), marks, last);
    if let CueKind::Audio { fade_out, .. } = &mut c.kind {
        fade_out.curve = FadeCurve::Linear;
    }
    let devamp = cue(
        12,
        CueKind::Devamp {
            target: Some(id(10)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = app_show(&[c, devamp], R48);
    let at = start(&mut s, 10);
    (s, at)
}

/// The level [`linear_faded`]'s cue plays file frame `f` at: its 2 s linear fade-out covers
/// the whole file, so frame `f` is at step `f + 1` of it (QLab 5: by file position).
fn by_file(f: usize) -> f64 {
    let len = 2 * R48 as usize;
    0.5 * (1.0 - (f + 1).min(len) as f64 / len as f64)
}

/// Checks `out` (from the cue's start) against [`by_file`] of the file frame `file(k)` each
/// output frame `k` plays, sample by sample (a voice taking over plays the same file frames at
/// the same level, so its crossfade is no step either), then silence from `end`.
fn assert_by_file(out: &[f32], end: usize, file: impl Fn(usize) -> usize) {
    for (k, &v) in out.iter().enumerate().take(end) {
        let want = by_file(file(k));
        assert!(
            (f64::from(v) - want).abs() <= 2e-6,
            "frame {k} (file frame {}): {v}, want {want}",
            file(k)
        );
    }
    assert!(out.iter().skip(end).all(|&v| v == 0.0), "silent after");
}

/// #922 flow 1 (QLab 5, qlab-behaviour Q980): the built-in fade-out on, the last slice set to
/// play twice while the fade-out falls (0.6 s in) → nothing changes at the edit; the second
/// pass replays the fall from the slice start's level, stepping back up at the seam, sample
/// by sample, and the cue ends with it.
#[test]
fn the_last_slice_played_twice_replays_the_fall_from_the_slice_starts_level() {
    let (mut s, at) = linear_faded(&[], ONCE);
    let edit = 3 * R48 as usize / 5;
    s.run((at + edit) as u64 - s.now());
    set_slices(&mut s, 10, &[], PlayCount::from(2));
    s.run(5 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(s.stalls(), 0);
    let out = s.channel(0)[at..].to_vec();
    let len = 2 * R48 as usize;
    assert_by_file(&out, 2 * len, |k| k % len);
    assert!(
        out[len] > 0.49 && out[len - 1] == 0.0,
        "back up at the seam"
    );
}

/// #922 flow 2: a loop set during the fade-out (0.6 s in: the first second until devamped,
/// the last three times) → the fall repeats on every pass of the loop; a devamp 3.2 s in, inside
/// the fade, leaves the loop 4 s in and each pass of the last slice falls by its file frames.
#[test]
fn a_loop_set_during_the_fade_out_repeats_the_fall_on_every_pass() {
    let (mut s, at) = linear_faded(&[(1.0, ONCE)], ONCE);
    let edit = 3 * R48 as usize / 5;
    s.run((at + edit) as u64 - s.now());
    set_slices(&mut s, 10, &[(1.0, ENDLESS)], PlayCount::from(3));
    s.run((at + 16 * R48 as usize / 5) as u64 - s.now());
    start(&mut s, 12);
    s.run(5 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(s.stalls(), 0);
    let out = s.channel(0)[at..].to_vec();
    let (sec, jump) = (R48 as usize, 4 * R48 as usize);
    assert_by_file(&out, jump + 3 * sec, |k| match k < jump {
        true => k % sec,
        false => sec + (k - jump) % sec,
    });
}

/// #922 flow 3: a play-count edit during the fade (0.5 s in, the first second set to play three
/// times) → no change at the edit: the pass under way falls on; at the next seam the level
/// follows the envelope at the new file position, back up at the first slice's start.
#[test]
fn a_play_count_edit_during_the_fade_is_heard_at_the_next_seam() {
    let (mut s, at) = linear_faded(&[(1.0, ONCE)], ONCE);
    let edit = R48 as usize / 2;
    s.run((at + edit) as u64 - s.now());
    set_slices(&mut s, 10, &[(1.0, PlayCount::from(3))], ONCE);
    s.run(5 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(s.stalls(), 0);
    let out = s.channel(0)[at..].to_vec();
    let sec = R48 as usize;
    assert_by_file(&out, 4 * sec, |k| match k < 3 * sec {
        true => k % sec,
        false => k - 2 * sec,
    });
    assert!(out[sec] > out[sec - 1] + 0.2, "steps back up at the seam");
}

/// #922: a panic during the fade-out of a slice's second pass fades the cue from the level the
/// envelope has there to silence over the panic's fade, never above the envelope, and the cue
/// ends.
#[test]
fn a_panic_during_the_fade_out_fades_from_its_level_to_silence() {
    let (mut s, at) = linear_faded(&[], PlayCount::from(2));
    let len = 2 * R48 as usize;
    s.run((at + len + len / 4) as u64 - s.now());
    let tp = s.now() as usize - at;
    s.transport(TransportAction::PANIC);
    s.run(u64::from(R48));
    let out = s.channel(0)[at..].to_vec();
    for (k, &v) in out.iter().enumerate().take(tp) {
        let want = by_file(k % len);
        assert!((f64::from(v) - want).abs() <= 2e-6, "frame {k}: {v}");
    }
    for (k, &v) in out.iter().enumerate().skip(tp) {
        assert!(
            f64::from(v) <= by_file(k % len) + 2e-6,
            "frame {k} above the envelope"
        );
    }
    assert!(out[tp] > 0.0, "the panic fades, it does not cut");
    assert!(out[tp + R48 as usize / 2..].iter().all(|&v| v == 0.0));
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// #922: a pause and resume inside the fade-out (the second pass of the slice) goes on by file
/// position: after the resume's declick the cue plays what it would have, as late as it paused,
/// each frame at the envelope's level for its file frame.
#[test]
fn a_pause_and_resume_inside_the_fade_out_goes_on_by_file_position() {
    let (mut s, at) = linear_faded(&[], PlayCount::from(2));
    let len = 2 * R48 as usize;
    s.run((at + len + len / 4) as u64 - s.now());
    s.transport(TransportAction::Pause { cue: id(10) });
    s.run(u64::from(R48) / 2);
    s.transport(TransportAction::Resume { cue: id(10) });
    s.run(3 * u64::from(R48));
    assert_eq!(state(&s, 10), CueState::Idle);
    let out = s.channel(0)[at..].to_vec();
    let tol = 2e-6;
    let paused = (0..)
        .find(|&k| (f64::from(out[k]) - by_file(k % len)).abs() > tol)
        .unwrap();
    assert!(paused > len, "paused in the second pass");
    let dezip = R48 as usize / 200;
    // The resume's fade-in is exactly 0 on its first sample.
    let resumed = (paused + dezip..).find(|&k| out[k] != 0.0).unwrap() - 1;
    let late = resumed - paused;
    let end = 2 * len + late;
    for (k, &v) in out.iter().enumerate().take(end).skip(resumed + dezip) {
        let want = by_file((k - late) % len);
        assert!(
            (f64::from(v) - want).abs() <= tol,
            "frame {k}: {v}, want {want}"
        );
    }
    assert!(out.iter().skip(end).all(|&v| v == 0.0));
}

/// A playing cue pointed at another file (a relink) plays its own file on to its end; a count
/// edited after that does not move it onto the new file mid-play: it plays its old file and
/// plan to their end, sample-exact.
#[test]
fn a_count_edited_after_a_relink_of_the_playing_file_plays_the_old_file_on() {
    let c = three_slices(10, [ONCE, PlayCount::from(4), ONCE], false);
    let mut s = app_show(&[c], R48);
    let at = go_app(&mut s);
    s.run(24_000 + 6_000);
    let other = dc_wav(4 * R48 as usize);
    let rid = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(10),
            property: openlab_core::CueProperty::Media {
                value: Some(openlab_core::MediaRef::new(other.to_str().unwrap())),
            },
        }),
        coalesce: None,
    });
    assert!(
        replies.iter().any(|m| matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )),
        "{replies:?}"
    );
    s.settle_media();
    set_counts(&mut s, 10, [ONCE, ENDLESS, ONCE]);
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        &[
            0..24_000,
            24_000..48_000,
            24_000..48_000,
            24_000..48_000,
            24_000..48_000,
            48_000..96_000,
        ],
        "the old file and plan",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// A count edit undone before it takes over (0.1 s after it): the cue plays its plan as it
/// was, and an end time moved after that cuts that plan where the new end is, sample-exact.
#[test]
fn a_count_edit_undone_before_it_takes_over_leaves_the_plan_as_it_was() {
    let c = three_slices(10, [ONCE, PlayCount::from(4), ONCE], false);
    let mut s = app_show(&[c], R48);
    let at = go_app(&mut s);
    s.run(24_000 + 24_000 + 6_000);
    set_counts(&mut s, 10, [ONCE, PlayCount::from(2), ONCE]);
    s.run(B);
    set_counts(&mut s, 10, [ONCE, PlayCount::from(4), ONCE]);
    s.run(u64::from(R48));
    set_end(&mut s, 10, Some(1.75));
    s.run(3 * u64::from(R48));
    assert_plays(
        &s,
        at,
        &[
            0..24_000,
            24_000..48_000,
            24_000..48_000,
            24_000..48_000,
            24_000..48_000,
            48_000..84_000,
        ],
        "the plan as it was, cut at the new end",
    );
    assert_eq!(state(&s, 10), CueState::Idle);
}

/// Six seconds of something to put effects on, stereo at 48 kHz: a drum pattern (its hits short,
/// so echoes and reverb show between them) under a plucked figure, silent for the last second.
fn phrase() -> Vec<f32> {
    let rate = f64::from(R48);
    let mut out = vec![0.0f64; R48 as usize * 6 * 2];
    let mut noise = 1u32;
    let mut add = |at: f64, secs: f64, pan: f64, f: &mut dyn FnMut(f64, f64) -> f64| {
        let from = (at * rate) as usize;
        for i in 0..(secs * rate) as usize {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = f64::from(noise >> 8) / f64::from(1 << 23) - 1.0;
            let x = f(i as f64 / rate, hiss);
            for (ch, gain) in [(0, 1.0 - pan), (1, pan)] {
                if let Some(o) = out.get_mut((from + i) * 2 + ch) {
                    *o += x * gain * 2.0;
                }
            }
        }
    };
    let tau = std::f64::consts::TAU;
    for beat in 0..10 {
        let at = f64::from(beat) * 0.5;
        if beat % 2 == 0 {
            // A kick: a sine that falls from 150 Hz.
            add(at, 0.3, 0.5, &mut |t, _| {
                let phase = tau * (50.0 * t + 100.0 / 30.0 * (1.0 - (-30.0 * t).exp()));
                0.3 * phase.sin() * (-12.0 * t).exp()
            });
        } else {
            add(at, 0.2, 0.45, &mut |t, hiss| {
                0.12 * hiss * (-25.0 * t).exp()
            });
        }
        for off in [0.0, 0.25] {
            add(at + off, 0.05, 0.6, &mut |t, hiss| {
                0.03 * hiss * (-90.0 * t).exp()
            });
        }
    }
    let notes = [220.0, 261.63, 329.63, 440.0, 392.0, 329.63, 293.66, 246.94];
    for (k, note) in notes.iter().chain(&notes[..5]).enumerate() {
        let pan = if k % 2 == 0 { 0.3 } else { 0.7 };
        add(k as f64 * 0.375, 0.6, pan, &mut |t, _| {
            // Its overtones die away sooner.
            let partial = |n: f64| (tau * note * n * t).sin() / n * (-(3.0 + 2.0 * n) * t).exp();
            0.12 * (1..=8).map(|n| partial(f64::from(n))).sum::<f64>() * (t * 400.0).min(1.0)
        });
    }
    out.into_iter().map(|x| x as f32).collect()
}

/// Not a test of anything but the ear: the same phrase played by the real engine through each
/// effect, and stopped after 2.7 s with a reverb (by Stop, by Hard Stop), as WAV files in the folder `OPENLAB_CLIPS`
/// names.
/// `OPENLAB_CLIPS=/some/folder cargo test -p openlab-engine --test control -- --ignored clips`
#[test]
#[ignore = "writes clips to listen to into the folder OPENLAB_CLIPS names"]
fn effect_clips_to_listen_to() {
    use serde_json::json;
    let folder = std::env::var_os("OPENLAB_CLIPS").expect("OPENLAB_CLIPS names no folder");
    let folder = PathBuf::from(folder);
    std::fs::create_dir_all(&folder).unwrap();
    let source = media::wav(&phrase(), 2, R48, Pcm::F32);
    let source = media::temp_file("phrase.wav", &source);
    let telephone = json!({
        "high_pass": { "on": true, "freq": 400.0, "slope": 24.0 },
        "band_2": { "on": true, "freq": 1500.0, "gain": 9.0, "q": 1.0 },
        "low_pass": { "on": true, "freq": 3000.0, "slope": 24.0 },
    });
    let squashed = json!({
        "threshold": -36.0, "ratio": 10.0, "attack": 2.0, "release": 150.0, "makeup": 14.0,
        "limiter_on": true, "ceiling": -1.0,
    });
    let echoes = json!({ "time": 375.0, "feedback": 45.0, "ping_pong": true, "mix": 40.0 });
    let hall = json!({ "size": 80.0, "decay": 3.5, "pre_delay": 30.0, "mix": 45.0 });
    let one = |kind, params: &serde_json::Value| vec![effect(1, kind, params.clone())];
    let (hall, echoes) = (one("reverb", &hall), one("delay", &echoes));
    let stop = || TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    };
    let clips = [
        ("1-dry", vec![], None),
        ("2-eq", one("eq", &telephone), None),
        ("3-compressor", one("compressor", &squashed), None),
        ("4-delay", echoes, None),
        ("5-reverb", hall.clone(), None),
        ("6-reverb-stop", hall.clone(), Some(stop())),
        (
            "7-reverb-hard-stop",
            hall,
            Some(TransportAction::HardStop { cue: id(1) }),
        ),
    ];
    for (name, effects, ending) in clips {
        let cue = with_effects(stereo(1, &source), &effects);
        let mut s = show_at(workspace(vec![cue]), R48, B);
        start(&mut s, 1);
        if let Some(ending) = ending {
            s.run(u64::from(R48) * 27 / 10);
            s.transport(ending);
        }
        s.run_until(u64::from(R48) * 9);
        assert!(s.audio().iter().all(|x| x.abs() < 1.0), "{name} is clipped");
        let clip = media::wav(s.audio(), 2, R48, Pcm::I24);
        let path = folder.join(format!("{name}.wav"));
        std::fs::write(&path, clip).unwrap();
        println!("{}", path.display());
    }
}
