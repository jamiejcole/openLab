// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// The stage host reads video on macOS and Windows; elsewhere it says it has no video (the
// engine's own tests cover that).
#![cfg(any(target_os = "macos", windows))]

//! Video cues (CT-03, VID-03) on the real engine with the real stage host: the first look at
//! their files. Media is made at test time by the test-support stage host
//! (`--make-test-media`: the system's encoders, openLab's own for HAP), every frame the test card
//! for its own frame number. Nothing is checked in.

#[path = "../../engine/tests/show/mod.rs"]
mod show;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use openlab_audio::MediaError;
use openlab_core::first_frame::{FirstFrame, HEAD, pixel_bytes};
use openlab_core::protocol::{
    ClientMessage, Outcome, Request, ResultData, ServerMessage, TransportAction,
};
use openlab_core::stage_link::{FileId, RouteState, ToStage};
use openlab_core::video_probe::{ProbeReport, StillFormat, VideoCodec};
use openlab_core::{
    Crosspoint, Cue, CueKind, CueLevels, CueOutput, CueProblem, CueState, DisplayChoice, MediaRef,
    OutputRoute, PatchId, Region, RegionId, RouteId, Stage, StageId, VideoClock, VideoGeometry,
    Workspace,
};
use openlab_engine::control::ControlConfig;
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::stage::{StageHostConfig, WriterGate};
use openlab_engine::stage_probe::{PROBE_PROCESS_LIMIT, probe_file};
use show::*;
use uuid::Uuid;

const STAGE_HOST: &str = env!("CARGO_BIN_EXE_openlab-stage");
/// How long a gated probe may be held before it goes ahead anyway (a hang guard).
const GATE_LIMIT: Duration = Duration::from_secs(30);
/// How long a test's stage host may take to answer `hello` and a ping: far beyond any
/// machine's slowness.
const SLOW_MACHINE: Duration = Duration::from_secs(120);

// The time limits a slow but working media framework can trip, six times the shipped ones in
// these tests (test-support settings; a shipped build has only the shipped limits). On CI's
// virtual machines Apple's media framework has stalled a good file's open past 10 s, a probe
// past 20 s and a frame past 5 s, though never on a real Mac however loaded. Six times leaves
// room for such a stall while a real hang still fails a test within minutes. The tests that
// prove a limit fires use fault-switch files, whose limits they set short themselves
// (`HAND_LIMITS`).

/// The stage host's limits on a good file's open and frames (`OPEN_MS,FRAME_MS`; shipped 10 s
/// and 5 s).
const GOOD_MEDIA_LIMITS: &str = "60000,30000";
/// The engine's limit on a Video cue's file's probe process (shipped 20 s).
const PICTURE_PROBE_LIMIT: Duration = Duration::from_secs(120);
/// The probe pool's watchdog, past the probe process's own limit so that limit answers first.
const PROBE_WATCHDOG: Duration = Duration::from_secs(150);
/// How long the stage host may take to make a test file or say which decoder a movie gets.
const MEDIA_TOOL_LIMIT: Duration = Duration::from_secs(120);
/// And how much longer it may take to make a movie for each of its frames.
const MEDIA_TOOL_PER_FRAME: Duration = Duration::from_millis(5);
/// The offline driver's waits: past a stage probe that waits for a picture's open and frame
/// (90 s at most) and a probe process at its limit.
const SETTLE: Duration = Duration::from_secs(180);

/// A test's stage host on virtual display V1 (1920 x 1080) with `extra` arguments, never failing
/// a good file or a slow answer that a slow machine can explain.
fn test_stage_host(extra: &[&str]) -> StageHostConfig {
    test_stage_host_on("V1:1920x1080", extra)
}

/// As [`test_stage_host`], on the virtual displays `displays` (`ID:WxH,...`).
fn test_stage_host_on(displays: &str, extra: &[&str]) -> StageHostConfig {
    let mut host = StageHostConfig::new(PathBuf::from(STAGE_HOST));
    host.args = ["--virtual-displays", displays]
        .iter()
        .chain(&["--good-media-limits", GOOD_MEDIA_LIMITS])
        .chain(extra)
        .map(|a| (*a).to_owned())
        .collect();
    // A stage host slow to start or to answer on a loaded machine (a probe waiting on a file's
    // open) is never killed as hung: the tests kill one when they mean to.
    host.hello_within = SLOW_MACHINE;
    host.answer_within = SLOW_MACHINE;
    host
}

/// The engine's limits on probing Video cues' files lengthened as the stage host's are.
fn slow_media_ok(c: &mut ControlConfig) {
    c.picture_probe_limit = PICTURE_PROBE_LIMIT;
    c.probe_timeout = PROBE_WATCHDOG;
}

fn stage_id() -> StageId {
    StageId(Uuid::from_u128(0x5_0001))
}

/// The route a test stage's one region is sent to: the same number as the stage.
fn route_of(stage: StageId) -> RouteId {
    RouteId(stage.0)
}

/// Gives `ws` these stages, each with one region covering it sent to a route of its own
/// ([`route_of`]) sized as the stage, filling its display.
fn set_stages(ws: &mut Workspace, stages: Vec<Stage>) {
    ws.routes.clear();
    ws.stages.clear();
    for mut stage in stages {
        let route = OutputRoute::new(route_of(stage.id), "Output", stage.width, stage.height);
        stage.regions = vec![Region::whole(
            RegionId(stage.id.0),
            Some(route.id),
            stage.width,
            stage.height,
        )];
        ws.routes.push(route);
        ws.stages.push(stage);
    }
}

/// Makes `name` in `dir`: a movie of `frames` frames at `fps` for a codec, or frame 0's card as
/// a still. Each kind of file is made once per test run by the stage host (`--make-test-media`)
/// and copied for each test, which may then move, damage or replace its copy.
fn make(dir: &Path, name: &str, kind: &str, frames_fps: Option<(u16, u16)>) -> PathBuf {
    let path = dir.join(name);
    std::fs::copy(fixture(kind, frames_fps), &path).unwrap();
    path
}

/// The run's one copy of a test file, made on first use. Made one at a time, so tests running
/// at once never encode together.
fn fixture(kind: &str, frames_fps: Option<(u16, u16)>) -> PathBuf {
    try_fixture(kind, frames_fps).unwrap_or_else(|why| panic!("{kind}: {why}"))
}

/// As [`fixture`], or why this machine cannot make it.
fn try_fixture(kind: &str, frames_fps: Option<(u16, u16)>) -> Result<PathBuf, String> {
    static MADE: std::sync::OnceLock<std::sync::Mutex<(PathBuf, Vec<PathBuf>)>> =
        std::sync::OnceLock::new();
    let made = MADE.get_or_init(|| {
        // Under the target's own temporary directory, one per test process: kept for the run.
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("video-cues-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Earlier runs' copies (ten-minute movies among them) would otherwise add up.
        prune_old_process_dirs(&dir, "video-cues-media-");
        std::sync::Mutex::new((dir, Vec::new()))
    });
    let mut made = made
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ext = match kind {
        "h264" | "hevc" | "prores" | "prores4444" => "mov",
        // HAP, written by openLab's own test writer (`hap`, `hap-alpha`, `hap-q`, `@<n>`).
        hap if hap.starts_with("hap") => "mov",
        // A movie with sound tracks (`h264+pcm:2:48000`), or one whose end is shaped
        // (`h264~still:100`).
        movie if movie.contains('+') || movie.contains('~') => "mov",
        "huge-png" | "wide-png" | "tall-png" | "alpha-png" | "tiny-png" => "png",
        other => other,
    };
    let name = match frames_fps {
        Some((frames, fps)) => format!("{}-{frames}-{fps}.{ext}", kind.replace(':', "_")),
        None => format!("{kind}.{ext}"),
    };
    let path = made.0.join(name);
    if made.1.contains(&path) {
        return Ok(path);
    }
    let mut command = Command::new(STAGE_HOST);
    command.arg("--make-test-media").arg(kind).arg(&path);
    if let Some((frames, fps)) = frames_fps {
        command.arg(frames.to_string()).arg(fps.to_string());
    }
    // A long movie takes its frames' time to encode, on top of the tool's own: a ten-minute
    // one at 60 fps has outrun the flat limit on a slower CI runner with other tests encoding
    // and decoding beside it.
    let frames = frames_fps.map_or(0, |(frames, _)| u32::from(frames));
    let limit = MEDIA_TOOL_LIMIT + MEDIA_TOOL_PER_FRAME * frames;
    let out = spin::output_within(&mut command, limit);
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    made.1.push(path.clone());
    Ok(path)
}

/// Whether a movie of codec `kind` is decoded reliably here, so a test may count on its
/// frames being drawn: by a software decoder (as the stage host's `--test-decoder` finds
/// the system picks for it), or by the video hardware of a machine that is not virtual. A
/// virtual machine's paravirtual video decoder has failed and stalled good movies on CI. A
/// Windows without the codec's encoder makes no such movie: it is recorded, and not played.
fn decodes_reliably(kind: &str) -> bool {
    static FOUND: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());
    let mut found = FOUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, ok)) = found.iter().find(|(k, _)| k == kind) {
        return *ok;
    }
    let movie = match try_fixture(kind, Some((10, 25))) {
        Err(why) if cfg!(windows) => {
            record(&format!("decoder {kind}: none ({why})"));
            found.push((kind.to_owned(), false));
            return false;
        }
        movie => movie.unwrap(),
    };
    let out = spin::output_within(
        Command::new(STAGE_HOST).arg("--test-decoder").arg(movie),
        MEDIA_TOOL_LIMIT,
    );
    let said = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        out.status.success() && (said == "software" || said == "hardware"),
        "{kind}: {said} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let vm = virtual_machine();
    let ok = said == "software" || !vm;
    record(&format!(
        "decoder {kind}: {said}{}",
        if vm { ", in a virtual machine" } else { "" }
    ));
    found.push((kind.to_owned(), ok));
    ok
}

/// Whether this machine's video hardware is a virtual one that cannot be relied on: a Mac
/// running under a hypervisor (a virtual Windows has none, or a real card passed through).
fn virtual_machine() -> bool {
    if cfg!(windows) {
        return false;
    }
    let out = Command::new("sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output()
        .unwrap();
    assert!(out.status.success(), "no kern.hv_vmm_present");
    String::from_utf8_lossy(&out.stdout).trim() == "1"
}

/// The codec for a movie a test plays and draws: H.264 where it decodes reliably
/// ([`decodes_reliably`]), else the first of ProRes and HEVC that does, or on a Windows with
/// neither (a bare server) HAP, which openLab reads itself.
fn play_codec() -> Option<&'static str> {
    let kinds: &[&str] = if cfg!(windows) {
        &["h264", "hevc", "hap"]
    } else {
        &["h264", "prores", "hevc"]
    };
    (kinds.iter().copied()).find(|kind| decodes_reliably(kind))
}

/// `made!(dir, name, kind, frames_fps)` is [`make`], except that where Windows cannot make the
/// file (no ProRes or HEVC encoder, no AAC test tracks) the test records a skip and ends.
macro_rules! made {
    ($dir:expr, $name:expr, $kind:expr, $frames_fps:expr) => {
        match try_fixture($kind, $frames_fps) {
            Ok(file) => {
                let path = $dir.join($name);
                std::fs::copy(file, &path).unwrap();
                path
            }
            Err(why) if cfg!(windows) => return skipped(&format!("{}: {why}", $kind)),
            Err(why) => panic!("{}: {why}", $kind),
        }
    };
}

/// `movie!(dir, name, (frames, fps))` makes a movie for a test to play in [`play_codec`];
/// `movie!(dir, name, (frames, fps), kind)` in codec `kind`. When no such codec decodes
/// reliably here, the test records a skip and ends ([`skipped`]), or fails where skips are
/// not recorded.
macro_rules! movie {
    ($dir:expr, $name:expr, $frames_fps:expr) => {
        match play_codec() {
            Some(kind) => make($dir, $name, kind, Some($frames_fps)),
            None => return skipped("no codec decodes reliably on this machine"),
        }
    };
    ($dir:expr, $name:expr, $frames_fps:expr, $kind:expr) => {
        if decodes_reliably($kind) {
            make($dir, $name, $kind, Some($frames_fps))
        } else {
            return skipped(concat!(
                $kind,
                " is not made here, or decodes in a virtual machine's video hardware"
            ));
        }
    };
}

/// The file a test run's skips (and what this machine decodes with) are recorded in, set by
/// `scripts/rust-checks.sh test`, which prints it after the run, passing or not.
const SKIPS_ENV: &str = "OPENLAB_TEST_SKIPS";

/// Records a skip of the running test and why, in the file [`SKIPS_ENV`] names. Without that
/// file a test that cannot run here fails: a skip happens only where it is reported.
fn skipped(why: &str) {
    let test = std::thread::current()
        .name()
        .unwrap_or("a video_cues test")
        .to_owned();
    if !record(&format!("skip {test}: {why}")) {
        panic!("{why} (set {SKIPS_ENV} to record this as a skip)");
    }
}

/// Appends `line` to the file [`SKIPS_ENV`] names; `false` when none is set.
fn record(line: &str) -> bool {
    use std::io::Write;
    let Some(file) = std::env::var_os(SKIPS_ENV) else {
        return false;
    };
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .unwrap();
    // One write per line: tests running at once never mix their lines.
    out.write_all(format!("{line}\n").as_bytes()).unwrap();
    true
}

fn probe(path: &Path) -> Result<ProbeReport, MediaError> {
    probe_file(Path::new(STAGE_HOST), path, PICTURE_PROBE_LIMIT)
}

/// As [`probe`], within the shipped limit: for damaged files, where an answer past the limit
/// (unsupported) is as good as any other, so a decoder that hangs on one costs the test only
/// the shipped limit.
fn probe_damaged(path: &Path) -> Result<ProbeReport, MediaError> {
    probe_file(Path::new(STAGE_HOST), path, PROBE_PROCESS_LIMIT)
}

/// H.264, HEVC and ProRes in a QuickTime movie, and PNG, JPEG and TIFF stills, each read with
/// their codec, pixel size, frame rate and length (VID-03).
#[test]
fn h264_hevc_and_prores_movies_and_png_jpeg_and_tiff_stills_are_read() {
    let dir = tempfile::tempdir().unwrap();
    for (kind, codec) in [
        ("h264", VideoCodec::H264),
        ("hevc", VideoCodec::Hevc),
        ("prores", VideoCodec::ProRes),
    ] {
        let file = match try_fixture(kind, Some((50, 25))) {
            Ok(file) => file,
            // Windows encodes neither (HEVC only with Microsoft's extension): their probes are
            // proved where they are made.
            Err(why) if cfg!(windows) => {
                skipped(&format!("{kind}: {why}"));
                continue;
            }
            Err(why) => panic!("{kind}: {why}"),
        };
        assert_eq!(
            probe(&file).unwrap(),
            ProbeReport::Video {
                codec,
                width: 288,
                height: 160,
                fps: 25.0,
                duration: 2.0,
            },
            "{kind}"
        );
    }
    for (kind, format) in [
        ("png", StillFormat::Png),
        ("jpeg", StillFormat::Jpeg),
        ("tiff", StillFormat::Tiff),
    ] {
        let file = make(dir.path(), &format!("still.{kind}"), kind, None);
        assert_eq!(
            probe(&file).unwrap(),
            ProbeReport::Still {
                format,
                width: 288,
                height: 160,
            },
            "{kind}"
        );
    }
}

fn unsupported(r: Result<ProbeReport, MediaError>) -> String {
    match r {
        Err(MediaError::Unsupported(why)) => why,
        other => panic!("{other:?}"),
    }
}

/// A file that is not a movie or still openLab plays gives a reason, never a crash or a hang:
/// noise, an empty file, a movie cut inside its index, a still cut short (PNG, JPEG, TIFF), a
/// still too large to hold, a still format it does not play, a missing file.
#[test]
fn damaged_or_unsupported_files_give_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let movie = std::fs::read(make(dir.path(), "good.mov", "h264", Some((25, 25)))).unwrap();
    // Cut just inside its index (`moov`): no track can be read, on every decoder. (A cut further
    // in may leave the index whole and the first frames playable: see the next test.)
    let index = movie
        .windows(4)
        .position(|w| w == b"moov")
        .expect("the test movie has an index");
    let cut = dir.path().join("cut.mov");
    std::fs::write(&cut, movie.get(..index + 16).unwrap()).unwrap();
    let empty = dir.path().join("empty.mov");
    std::fs::write(&empty, b"").unwrap();
    let noise = dir.path().join("noise.mp4");
    std::fs::write(
        &noise,
        (0..20_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    for file in [&cut, &empty, &noise] {
        let why = unsupported(probe(file));
        assert!(!why.is_empty(), "{}", file.display());
    }
    // Stills cut short: ImageIO reads their headers, so only decoding every pixel (and, for a
    // JPEG, finding its end) tells them from whole ones.
    for (kind, keep) in [("png", 3), ("jpeg", 2), ("tiff", 2)] {
        let whole = std::fs::read(make(dir.path(), &format!("whole.{kind}"), kind, None)).unwrap();
        let file = dir.path().join(format!("cut.{kind}"));
        std::fs::write(&file, whole.get(..whole.len() / keep).unwrap()).unwrap();
        let why = unsupported(probe(&file));
        assert!(why.contains("damaged"), "{kind}: {why}");
    }
    // A still with more pixels than a picture may have is refused before it is decoded.
    let huge = make(dir.path(), "huge.png", "huge-png", None);
    let why = unsupported(probe(&huge));
    assert!(why.contains("16384 x 8192"), "{why}");
    assert!(matches!(
        probe(&dir.path().join("gone.mov")),
        Err(MediaError::NotFound(_))
    ));
}

/// What `--frame <kind> <file>` writes, or why it ended as failed, having written nothing.
fn first_frame(kind: &str, file: &Path) -> Result<FirstFrame, String> {
    first_frame_within(kind, file, None)
}

fn first_frame_within(kind: &str, file: &Path, side: Option<&str>) -> Result<FirstFrame, String> {
    let mut command = Command::new(STAGE_HOST);
    command.arg("--frame").arg(kind).arg(file).args(side);
    let out = spin::output_within(&mut command, MEDIA_TOOL_LIMIT);
    if !out.status.success() {
        assert!(out.stdout.is_empty(), "{}", file.display());
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    let (head, pixels) = out.stdout.split_first_chunk::<HEAD>().unwrap();
    assert_eq!(pixel_bytes(head), Some(pixels.len()), "nothing after it");
    Ok(FirstFrame::from_bytes(head, pixels.to_vec()).unwrap())
}

/// `openlab-stage --frame` writes a movie's first frame, or a still, the right way up with its
/// colours in order; a file with nothing to draw gives nothing.
#[test]
fn a_files_first_frame_is_written_small_for_a_preview() {
    use openlab_video::card;
    let dir = tempfile::tempdir().unwrap();
    let at = |frame: &FirstFrame, [x, y]: [f32; 2]| {
        let (w, h) = frame.size();
        let (x, y) = ((x * w as f32) as usize, (y * h as f32) as usize);
        frame.rgba().as_chunks::<4>().0[y * w as usize + x]
    };
    let quadrants = |frame: &FirstFrame, what: &str| {
        let wanted = [card::RED, card::GREEN, card::BLUE, card::YELLOW];
        for (point, want) in card::quadrant_points().into_iter().zip(wanted) {
            let got = at(frame, point);
            let near = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 24);
            assert!(near, "{what} at {point:?}: {got:?}, not {want:?}");
        }
    };
    let mut files = vec![("still", "png"), ("still", "jpeg"), ("still", "tiff")];
    if cfg!(target_os = "macos") {
        files.extend([("movie", "hevc"), ("movie", "prores")]);
    }
    files.push(("movie", "h264"));
    for (kind, what) in files {
        if kind == "movie" && !decodes_reliably(what) {
            skipped(&format!(
                "the {what} part: a virtual machine's video hardware decodes it"
            ));
            continue;
        }
        let (name, frames) = match kind {
            "movie" => (format!("{what}.mov"), Some((50, 25))),
            _ => (format!("still.{what}"), None),
        };
        let file = make(dir.path(), &name, what, frames);
        let frame = first_frame(kind, &file).unwrap_or_else(|why| panic!("{what}: {why}"));
        assert_eq!(frame.size(), (288, 160), "{what}");
        quadrants(&frame, what);
        let cells = card::barcode_points().map(|p| at(&frame, p));
        assert_eq!(card::read_frame(&cells), Some(0), "{what}: its first frame");
        // As the engine asks for one to send to another computer.
        let small = first_frame_within(kind, &file, Some("144")).unwrap();
        assert_eq!(small.size(), (144, 80), "{what}");
        quadrants(&small, what);
        for side in ["0", "641", "wide"] {
            assert!(
                first_frame_within(kind, &file, Some(side)).is_err(),
                "{side}"
            );
        }
    }
    // What is see-through stays so.
    let half = first_frame("still", &make(dir.path(), "half.png", "alpha-png", None)).unwrap();
    assert_eq!(half.size(), (200, 100));
    assert_eq!(at(&half, [0.25, 0.5])[3], 255);
    assert_eq!(at(&half, [0.75, 0.5]), [0; 4]);

    let movie = make(dir.path(), "good.mov", "h264", Some((50, 25)));
    let cut = dir.path().join("cut.png");
    std::fs::write(&cut, b"\x89PNG\r\n\x1a\n not a picture").unwrap();
    for (kind, file) in [
        ("still", cut.clone()),
        ("movie", cut),
        ("still", dir.path().join("gone.png")),
        ("movie", dir.path().join("gone.mov")),
        ("movie", make(dir.path(), "hap.mov", "hap", Some((50, 25)))),
        ("still", make(dir.path(), "huge.png", "huge-png", None)),
        ("neither", movie),
    ] {
        assert!(
            first_frame(kind, &file).is_err(),
            "{kind} {}",
            file.display()
        );
    }
}

/// A movie cut short in its picture data gives an answer within the limit, never a crash or a
/// hang: where its index (`moov`) survives the cut its first frames still decode, so it may
/// play (its frames then run out on stage: `a_damaged_file_breaks_its_cue_with_no_loop_of_reopens`);
/// otherwise it is unsupported. Which depends on the encoder's output (Apple silicon and Intel
/// Macs encode the test movie to different sizes).
#[test]
fn a_movie_cut_short_gives_an_answer_within_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let movie = std::fs::read(make(dir.path(), "good.mov", "h264", Some((25, 25)))).unwrap();
    for keep in [2, 3, 4] {
        let cut = dir.path().join(format!("cut{keep}.mov"));
        std::fs::write(&cut, movie.get(..movie.len() * (keep - 1) / keep).unwrap()).unwrap();
        match probe_damaged(&cut) {
            Ok(ProbeReport::Video { .. }) | Err(MediaError::Unsupported(_)) => {}
            other => panic!("cut to {}/{keep}: {other:?}", keep - 1),
        }
    }
}

/// Mutated movies (a seeded walk over every part of a good file) each give an answer within
/// the limit: the file plays, or a reason. A decoder that crashed or hung on one would take
/// only its probe process (fuzzed; bounded time).
#[test]
fn mutated_movies_give_an_answer_within_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let good = std::fs::read(make(dir.path(), "good.mov", "h264", Some((10, 25)))).unwrap();
    let mut seed: u64 = 0x5eed;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..24 {
        let mut bytes = good.clone();
        for _ in 0..(1 + round % 8) {
            let at = (next() % bytes.len() as u64) as usize;
            if let Some(b) = bytes.get_mut(at) {
                *b = next() as u8;
            }
        }
        let file = dir.path().join(format!("m{round}.mov"));
        std::fs::write(&file, &bytes).unwrap();
        match probe_damaged(&file) {
            Ok(ProbeReport::Video { .. }) | Err(MediaError::Unsupported(_)) => {}
            other => panic!("round {round}: {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// HAP (VID-03): no platform decoder; openLab unwraps the frames and draws their textures. The
// movies are made by openLab's own HAP frame writer (`--make-test-media hap|hap-alpha|hap-q`),
// so they decode the same on every machine: no `movie!` reliability check.

/// The HAP flavours a Video cue plays, as the test media command names them.
const HAP_KINDS: [(&str, VideoCodec); 3] = [
    ("hap", VideoCodec::Hap),
    ("hap-alpha", VideoCodec::HapAlpha),
    ("hap-q", VideoCodec::HapQ),
];

/// Flow: a HAP, HAP Alpha and HAP Q file in a mov → the probe reports codec, size, rate and
/// length, and GO plays it on a stage in step, first frame to last: the frame shown is the one
/// the clock has reached, the quadrants are their colours (HAP Alpha's half-alpha half blended
/// once over the stage's black, HAP Q's YCoCg turned back into RGB), and the cue ends at its
/// last frame with the stage clear.
#[test]
fn a_hap_hap_alpha_and_hap_q_file_in_a_mov_probes_and_plays_in_step_first_frame_to_last() {
    let dir = tempfile::tempdir().unwrap();
    for (kind, codec) in HAP_KINDS {
        let movie = make(dir.path(), &format!("{kind}.mov"), kind, Some((50, 25)));
        assert_eq!(
            probe(&movie).unwrap(),
            ProbeReport::Video {
                codec,
                width: 288,
                height: 160,
                fps: 25.0,
                duration: 2.0,
            },
            "{kind}"
        );
        let mut s = video_show(vec![video_cue(1, Some(&movie))]);
        assert_eq!(problems(&s, 1), vec![], "{kind}");
        let at = go(&mut s);
        for want in [0u16, 1, 12, 25, 49] {
            run_to(&mut s, at + samples(f64::from(want) / 25.0) + samples(0.01));
            let position = (s.now() - at) as f64 / f64::from(RATE);
            let expected = frame_at(position);
            assert_eq!(shown(&mut s), Some(expected), "{kind} at {position} s");
            assert!(expected >= want);
        }
        let half = kind == "hap-alpha";
        let read = colours(
            &mut s,
            &[[0.25, 0.3], [0.75, 0.3], [0.25, 0.8], [0.75, 0.8]],
        );
        let want: [[u8; 3]; 4] = if half {
            [[255, 0, 0], [0, 128, 0], [0, 0, 255], [128, 128, 0]]
        } else {
            [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]]
        };
        let near = read
            .iter()
            .zip(want)
            .all(|(c, w)| c[..3].iter().zip(w).all(|(g, w)| g.abs_diff(w) <= 6));
        assert!(near, "{kind}: {read:?}");
        run_to(&mut s, at + samples(2.0) + BLOCK);
        expect_state(&s, 1, CueState::Idle, kind);
        assert_eq!(shown(&mut s), None, "{kind}");
        assert_eq!(s.control().pictures_live(), 0, "{kind}");
    }
}

/// Flow: a damaged HAP file → a broken cue with a reason, never a crash or hang. (a) Its first
/// frame damaged: the probe says why and the cue is broken before GO. (b) Damaged from frame 25
/// on (each flavour, each of the writer's four kinds of damage among them): it probes as
/// playable, plays up to there, and then only its cue breaks (`decode_failed`, a notice), with
/// the reason in the show log, while the stage host that drew it stays up.
#[test]
fn a_damaged_hap_file_breaks_its_cue_with_a_reason_never_a_crash_or_hang() {
    let dir = tempfile::tempdir().unwrap();
    for kind in ["hap@0", "hap-alpha@0", "hap-q@0"] {
        let file = make(dir.path(), "first.mov", kind, Some((10, 25)));
        let why = unsupported(probe(&file));
        assert!(why.contains("HAP frame is damaged"), "{kind}: {why}");
        let s = video_show(vec![video_cue(1, Some(&file))]);
        assert!(
            matches!(
                problems(&s, 1).as_slice(),
                [CueProblem::MediaUnsupported { reason, .. }] if reason.contains("damaged")
            ),
            "{kind}: {:?}",
            problems(&s, 1)
        );
    }
    for (n, kind) in ["hap@25", "hap-alpha@26", "hap-q@27", "hap@28"]
        .into_iter()
        .enumerate()
    {
        let file = make(dir.path(), &format!("late{n}.mov"), kind, Some((50, 25)));
        let mut s = video_show(vec![video_cue(1, Some(&file))]);
        assert_eq!(problems(&s, 1), vec![], "{kind}: probed as playable");
        let pid = s.control().stage_host_pid();
        s.take_outbound();
        let at = go(&mut s);
        run_to(&mut s, at + samples(0.5));
        assert_eq!(
            shown(&mut s),
            Some(frame_at(0.5)),
            "{kind}: plays up to the damage"
        );
        let mut broke = false;
        for step in 1..=12 {
            run_to(&mut s, at + samples(0.5 + 0.25 * f64::from(step)));
            shown(&mut s);
            s.run(BLOCK);
            if state(&s, 1) == CueState::Broken {
                broke = true;
                break;
            }
        }
        assert!(broke, "{kind}: the cue never broke\n{}", seen(&s));
        assert_eq!(
            s.control().engine().broken_reason(id(1)),
            Some(openlab_core::BrokenReason::DecodeFailed),
            "{kind}"
        );
        assert!(
            notices(&mut s).iter().any(|c| c == "video_decode_failed"),
            "{kind}"
        );
        let said = s
            .control()
            .show_log()
            .tail(2000)
            .into_iter()
            .any(|e| e.message.contains("HAP frame is damaged"));
        assert!(said, "{kind}: the reason is logged\n{}", seen(&s));
        assert_eq!(s.control().stage_host_pid(), pid, "{kind}: no crash");
    }
}

/// Fuzzed HAP movies (a seeded walk changing bytes anywhere in a good file, the frames' data
/// most of all) each give an answer within the probe limit, and each one that probes playable
/// plays on the stage host to its end or breaks only its cue: the stage host never crashes or
/// hangs (it answers every probe of the stage, and its pid stays the same).
#[test]
fn mutated_hap_movies_probe_and_play_or_break_their_cue_never_crashing_the_stage_host() {
    let dir = tempfile::tempdir().unwrap();
    let mut seed: u64 = 0x4a9_5eed;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut played = 0;
    for round in 0..18u64 {
        let (kind, _) = HAP_KINDS[(round % 3) as usize];
        let mut bytes = std::fs::read(make(dir.path(), "good.mov", kind, Some((10, 25)))).unwrap();
        // The test movies' index comes first; most changes land in the frames after it.
        let frames_from = bytes.windows(4).position(|w| w == b"mdat").unwrap_or(0);
        for _ in 0..(1 + round % 8) {
            let span = if next() % 4 == 0 { 0 } else { frames_from };
            let at = span + (next() % (bytes.len() - span) as u64) as usize;
            if let Some(b) = bytes.get_mut(at) {
                *b = next() as u8;
            }
        }
        let file = dir.path().join(format!("m{round}.mov"));
        std::fs::write(&file, &bytes).unwrap();
        match probe_damaged(&file) {
            Ok(ProbeReport::Video { .. }) => {}
            Err(MediaError::Unsupported(_)) => continue,
            other => panic!("round {round}: {other:?}"),
        }
        played += 1;
        let mut s = video_show(vec![video_cue(1, Some(&file))]);
        if !problems(&s, 1).is_empty() {
            continue;
        }
        let pid = s.control().stage_host_pid();
        let at = go(&mut s);
        for step in 1..=5 {
            run_to(&mut s, at + samples(0.1 * f64::from(step)));
            shown(&mut s);
        }
        run_to(&mut s, at + samples(0.4) + BLOCK);
        let end = state(&s, 1);
        assert!(
            matches!(end, CueState::Idle | CueState::Broken),
            "round {round}: {end:?}\n{}",
            seen(&s)
        );
        assert_eq!(s.control().stage_host_pid(), pid, "round {round}: no crash");
    }
    assert!(played > 0, "no mutated movie probed as playable");
}

fn video_cue(n: u128, media: Option<&Path>) -> Cue {
    cue(
        n,
        CueKind::Video {
            picture: Default::default(),
            media: media.map(|p| MediaRef::new(p.to_str().unwrap())),
            stage: Some(stage_id()),
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        },
    )
}

fn video_show(cues: Vec<Cue>) -> OfflineShow {
    video_show_of(workspace(cues))
}

/// An offline show of `ws` with stage 1 (1920 x 1080, keeping black) and the real stage host
/// on a virtual display.
fn video_show_of(ws: Workspace) -> OfflineShow {
    video_show_args(ws, &[])
}

/// As [`video_show_of`], the stage host given `extra` arguments too.
fn video_show_args(ws: Workspace, extra: &[&str]) -> OfflineShow {
    video_show_host(ws, extra, |_| {})
}

/// As [`video_show_args`], the stage host's supervision changed by `tweak`.
fn video_show_host(
    ws: Workspace,
    extra: &[&str],
    tweak: impl FnOnce(&mut StageHostConfig),
) -> OfflineShow {
    video_show_config(ws, extra, tweak, |_| {})
}

/// As [`video_show_host`], the engine's configuration changed by `engine` too.
fn video_show_config(
    ws: Workspace,
    extra: &[&str],
    tweak: impl FnOnce(&mut StageHostConfig),
    engine: impl FnOnce(&mut ControlConfig),
) -> OfflineShow {
    video_show_rate(ws, RATE, BLOCK, extra, tweak, engine)
}

/// As [`video_show_config`], on an offline device at `rate` Hz in blocks of `block` frames.
fn video_show_rate(
    mut ws: Workspace,
    rate: u32,
    block: u64,
    extra: &[&str],
    tweak: impl FnOnce(&mut StageHostConfig),
    engine: impl FnOnce(&mut ControlConfig),
) -> OfflineShow {
    let mut stage = Stage::new(stage_id(), "Stage 1", 1920, 1080);
    stage.keep_black = true;
    set_stages(&mut ws, vec![stage]);
    let mut c: ControlConfig = config_at(&ws, rate, block);
    slow_media_ok(&mut c);
    engine(&mut c);
    let mut host = test_stage_host(extra);
    tweak(&mut host);
    c.stage_host = Some(host);
    let mut s = OfflineShow::new(ws, mixer_config_at(rate, block), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_stages();
    // The files' probes are answered too: the tests read what they found.
    s.settle_media();
    s
}

fn problems(s: &OfflineShow, n: u128) -> Vec<CueProblem> {
    s.control().engine().problems(id(n)).to_vec()
}

/// A Video cue's file is looked at as soon as the show opens: one that plays leaves the cue
/// ready with its format known; one that is not there, or not a file openLab plays, breaks it
/// with that reason; and a cue with no file is broken with that reason, as an Audio cue is.
#[test]
fn a_video_cues_file_is_probed_and_a_bad_or_missing_one_breaks_it_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let good = make(dir.path(), "good.mov", "h264", Some((25, 25)));
    let gif = dir.path().join("bad.gif");
    std::fs::write(&gif, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").unwrap();
    let gone = dir.path().join("gone.mov");
    let s = video_show(vec![
        video_cue(1, Some(&good)),
        video_cue(2, Some(&gone)),
        video_cue(3, Some(&gif)),
        video_cue(4, None),
    ]);
    assert_eq!(problems(&s, 1), vec![]);
    let (_, report) = s
        .control()
        .picture_probe(MediaRef::new(good.to_str().unwrap()).as_str())
        .expect("probed");
    assert!(matches!(
        report,
        ProbeReport::Video {
            codec: VideoCodec::H264,
            width: 288,
            height: 160,
            ..
        }
    ));
    assert!(matches!(
        problems(&s, 2).as_slice(),
        [CueProblem::MediaMissing { .. }]
    ));
    assert!(matches!(
        problems(&s, 3).as_slice(),
        [CueProblem::MediaUnsupported { .. }]
    ));
    assert_eq!(problems(&s, 4), vec![CueProblem::NoMedia]);
}

/// The engine's limit on a Video cue's file's probe process is the one the test sets (these
/// tests lengthen it for slow machines): at no time at all, a good file's probe cannot answer
/// and its cue is broken as unreadable in time.
#[test]
fn a_video_files_probe_is_bounded_by_the_probe_limit_a_test_sets() {
    let dir = tempfile::tempdir().unwrap();
    let good = make(dir.path(), "good.mov", "h264", Some((25, 25)));
    let s = video_show_config(
        workspace(vec![video_cue(1, Some(&good))]),
        &[],
        |_| {},
        |c| c.picture_probe_limit = Duration::ZERO,
    );
    match problems(&s, 1).as_slice() {
        [CueProblem::MediaUnsupported { reason, .. }] => {
            assert!(reason.contains("could not be read in time"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
}

/// A Video cue's file that goes missing gets the missing-file mark at the media watch's next
/// pass, and comes back when the file does, as for audio.
#[test]
fn a_video_file_that_goes_missing_breaks_its_cue_until_it_is_back() {
    let dir = tempfile::tempdir().unwrap();
    let good = make(dir.path(), "good.mov", "h264", Some((25, 25)));
    let mut s = video_show(vec![video_cue(1, Some(&good))]);
    assert_eq!(problems(&s, 1), vec![]);
    let aside = dir.path().join("aside.mov");
    std::fs::rename(&good, &aside).unwrap();
    assert!(s.watch_pass());
    assert!(matches!(
        problems(&s, 1).as_slice(),
        [CueProblem::MediaMissing { .. }]
    ));
    std::fs::rename(&aside, &good).unwrap();
    // Back after two passes that see it the same, then probed again.
    s.watch_pass();
    s.watch_pass();
    s.settle_media();
    assert_eq!(problems(&s, 1), vec![]);
}

// ---------------------------------------------------------------------------------------------
// Playback: what the stage shows, read back as the test card's frame barcode.

/// The frame number stage 1 shows (its barcode), or `None` when it shows no card.
fn shown(s: &mut OfflineShow) -> Option<u16> {
    probe_at(s, &[[0.5, 0.5]]).0
}

/// The frame stage 1 shows, which the test expects there (`what`). When there is none the
/// failure says what the engine and the stage host saw ([`seen`]).
fn on_stage(s: &mut OfflineShow, what: &str) -> u16 {
    shown(s).unwrap_or_else(|| panic!("{what}: nothing on the stage\n{}", seen(s)))
}

/// Checks that cue `n` is in state `want`; when not, the failure says what the engine and the
/// stage host saw (as [`on_stage`]).
fn expect_state(s: &OfflineShow, n: u128, want: CueState, what: &str) {
    let got = state(s, n);
    if got != want {
        panic!("{what}: cue {n} is {got:?}, not {want:?}\n{}", seen(s));
    }
}

/// What the engine and the stage host saw: the sample, the pictures up and open, any wait that
/// gave up, every cue's problems (a cue broken before its GO says why: what its file's probe
/// answered) and the end of the show log (a picture failure, a stage host restart, a probe the
/// stage host could not draw).
fn seen(s: &OfflineShow) -> String {
    let c = s.control();
    let problems: Vec<String> = c
        .workspace()
        .cues()
        .map(|cue| (cue.id, c.engine().problems(cue.id)))
        .filter(|(_, problems)| !problems.is_empty())
        .map(|(cue, problems)| format!("cue {cue:?} has problems: {problems:?}"))
        .collect();
    let log: Vec<String> = c
        .show_log()
        .tail(30)
        .iter()
        .map(|e| format!("{:?} {:?} {}", e.level, e.kind, e.message))
        .collect();
    format!(
        "at sample {}; pictures up {}, open {}, waits given up {}\n{}\n{}",
        s.now(),
        c.pictures_live(),
        c.pictures_opened(),
        s.stalls(),
        problems.join("\n"),
        log.join("\n")
    )
}

/// The barcode stage 1 shows, and the colours at `points`.
fn probe_at(s: &mut OfflineShow, points: &[[f32; 2]]) -> (Option<u16>, Vec<[u8; 4]>) {
    let id = s.request_id();
    let request = Request::StageProbe {
        stage: stage_id(),
        points: points.to_vec(),
    };
    let replies = s.send_until(ClientMessage::Request { id, request }, |c| {
        c.stages_settled()
    });
    let outcome = replies
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no answer to the probe"));
    match outcome {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("probe refused: {e:?}\n{}", seen(s)),
    }
}

fn still_cue(n: u128, file: &Path, duration: Option<f64>) -> Cue {
    cue(
        n,
        CueKind::Video {
            picture: Default::default(),
            media: Some(MediaRef::new(file.to_str().unwrap())),
            stage: Some(stage_id()),
            duration,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        },
    )
}

/// Samples of `seconds` at the offline rate.
fn samples(seconds: f64) -> u64 {
    (seconds * f64::from(RATE)).round() as u64
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

/// Runs the show until sample `at` is reached.
fn run_to(s: &mut OfflineShow, at: u64) {
    s.run(at.saturating_sub(s.now()));
}

/// A still as target: GO shows it until the cue is stopped (QLab 5 manual p. 209).
#[test]
fn a_still_shows_from_go_until_the_cue_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![still_cue(1, &png, None)]);
    assert_eq!(shown(&mut s), None, "nothing before GO");
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), Some(0));
    // Much later it is still up: a still has no end of its own.
    s.run(samples(5.0));
    expect_state(&s, 1, CueState::Running, "");
    assert_eq!(shown(&mut s), Some(0));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None, "gone once stopped");
}

/// #842 V5: Preview of a Video cue (QLab 5 manual pp. 146, 160: starts the cue's action through
/// its normal output, skips its pre-wait, ignores continues, leaves the playhead): a still shows
/// on its stage with the cue itself idle, and Stop Preview takes it away.
#[test]
fn previewing_a_still_shows_it_on_its_stage_without_starting_the_cue() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut still = still_cue(1, &png, None);
    still.pre_wait = 30.0;
    let mut s = video_show(vec![still, video_cue(2, None)]);
    assert_eq!(shown(&mut s), None, "nothing before the preview");
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), Some(0), "the picture, with no pre-wait");
    expect_state(&s, 1, CueState::Idle, "a preview is no cue state");
    assert!(s.control().engine().is_previewing(id(1)));
    s.run(samples(5.0));
    assert_eq!(shown(&mut s), Some(0), "a still has no end of its own");
    s.transport(TransportAction::StopPreview { cue: Some(id(1)) });
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), None, "gone once stopped");
    assert!(!s.control().engine().is_previewing(id(1)));
    assert_eq!(s.control().pictures_live(), 0);
}

/// A movie previews from its first frame in step with the clock and ends on its last frame, the
/// cue itself never leaving idle.
#[test]
fn previewing_a_movie_plays_it_in_step_and_ends_on_its_last_frame() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    let at = s.now();
    for want in [1u16, 12, 25, 40] {
        run_to(&mut s, at + samples(f64::from(want) / 25.0) + samples(0.01));
        let position = (s.now() - at) as f64 / f64::from(RATE);
        let shown_frame = shown(&mut s).expect("a frame");
        assert!(
            shown_frame.abs_diff((position * 25.0).floor() as u16) <= 1 && shown_frame >= want - 1,
            "{shown_frame} at {position} s"
        );
        expect_state(&s, 1, CueState::Idle, "");
    }
    run_to(&mut s, at + samples(2.0) + samples(0.5));
    assert_eq!(shown(&mut s), None, "ended on its length");
    assert!(!s.control().engine().is_previewing(id(1)));
    assert_eq!(s.control().pictures_live(), 0);
}

/// Pause All / Resume All on a movie preview: it ends the time it had left, not its whole length
/// after the resume.
#[test]
fn a_movie_preview_paused_and_resumed_ends_when_its_rest_has_played() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    let at = s.now();
    run_to(&mut s, at + samples(1.5));
    s.transport(TransportAction::PauseAll);
    s.run(samples(0.3));
    s.transport(TransportAction::ResumeAll);
    let r = s.now();
    run_to(&mut s, r + samples(0.4));
    assert!(s.control().engine().is_previewing(id(1)), "0.1 s left");
    run_to(&mut s, r + samples(0.6));
    assert!(
        !s.control().engine().is_previewing(id(1)),
        "ended 0.5 s after the resume"
    );
    assert_eq!(shown(&mut s), None, "no frozen frame");
    assert_eq!(s.control().pictures_live(), 0);
}

/// The show run of a cue ending does not take the picture of the same cue's preview.
#[test]
fn a_cues_show_run_ending_leaves_its_preview_on_stage() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![still_cue(1, &png, Some(2.0))]);
    go(&mut s);
    let at = s.now();
    run_to(&mut s, at + samples(1.5));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    run_to(&mut s, at + samples(2.5));
    expect_state(&s, 1, CueState::Idle, "the run ended");
    assert!(s.control().engine().is_previewing(id(1)));
    assert_eq!(shown(&mut s), Some(0), "the preview's picture is still up");
    assert_eq!(s.control().pictures_live(), 1);
}

/// Panic takes a Video cue's preview away (a movie and a still), a second Panic cutting it at
/// once.
#[test]
fn panic_takes_a_video_preview_away() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let png = make(dir.path(), "card.png", "png", None);
    for (name, cue, twice) in [
        ("movie", video_cue(1, Some(&movie)), false),
        ("still", still_cue(1, &png, None), false),
        ("still, twice", still_cue(1, &png, None), true),
    ] {
        let mut ws: Workspace = workspace(vec![cue]);
        ws.settings.panic_duration = 1.0;
        let mut s = video_show_of(ws);
        s.transport(TransportAction::Preview {
            cue: id(1),
            audition: false,
        });
        s.run(samples(0.5));
        assert!(shown(&mut s).is_some(), "{name}: previewing");
        s.transport(TransportAction::PANIC);
        if twice {
            s.run(samples(0.1));
            s.transport(TransportAction::PANIC);
            s.run(samples(0.2));
        } else {
            s.run(samples(1.2));
        }
        assert!(!s.control().engine().is_previewing(id(1)), "{name}");
        assert_eq!(shown(&mut s), None, "{name}: picture gone");
        assert_eq!(s.control().pictures_live(), 0, "{name}");
    }
}

/// A still with a duration typed: GO shows it, and it ends after that time.
#[test]
fn a_still_with_a_duration_ends_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![still_cue(1, &png, Some(1.0))]);
    go(&mut s);
    s.run(samples(0.9));
    expect_state(&s, 1, CueState::Running, "");
    assert_eq!(shown(&mut s), Some(0));
    s.run(samples(0.2));
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
}

/// A still has built-in fades like a movie: in from its start; out to the end of its typed
/// duration, and none while it has no duration (it runs until stopped).
#[test]
fn a_stills_integrated_fades_rise_from_its_start_and_fall_to_the_end_of_its_duration() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let linear = |duration| openlab_core::FadeSpec {
        duration,
        curve: openlab_core::FadeCurve::Linear,
    };
    let faded = |duration: Option<f64>| {
        let mut c = still_cue(1, &png, duration);
        if let CueKind::Video { timing, .. } = &mut c.kind {
            timing.fade_in = linear(1.0);
            timing.fade_out = linear(1.0);
        }
        video_show(vec![c])
    };
    let mut s = faded(Some(4.0));
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.01));
    let start = red_at(&mut s);
    run_to(&mut s, at + samples(0.5));
    let half_in = red_at(&mut s);
    run_to(&mut s, at + samples(2.0));
    let full = red_at(&mut s);
    assert!(full >= 200, "between the fades: {full}");
    assert!(start < full / 10, "starts transparent: {start} of {full}");
    let half = |got: u8| (f64::from(got) / f64::from(full) - 0.5).abs() <= 0.06;
    assert!(
        half(half_in),
        "halfway into the fade in: {half_in} of {full}"
    );
    run_to(&mut s, at + samples(3.5));
    let half_out = red_at(&mut s);
    assert!(half(half_out), "halfway out: {half_out} of {full}");
    run_to(&mut s, at + samples(4.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended at its duration");
    assert_eq!(shown(&mut s), None);
    // No duration: faded in, and no fade out for ever (it runs until stopped).
    let mut s = faded(None);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    let half_in = red_at(&mut s);
    assert!(half(half_in), "in: {half_in} of {full}");
    run_to(&mut s, at + samples(30.0));
    let later = red_at(&mut s);
    assert!(later >= full - 10, "no end, no fade out: {later} of {full}");
}

/// GO: the picture plays on the cue's stage from its first frame in step with the engine's
/// clock, and the cue ends at its last frame (the file's length).
#[test]
fn go_plays_the_movie_from_its_first_frame_in_step_and_ends_at_its_last() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    let at = go(&mut s);
    // The frame shown is the one whose time the clock has reached.
    for want in [0u16, 1, 12, 25, 49] {
        run_to(&mut s, at + samples(f64::from(want) / 25.0) + samples(0.01));
        let position = (s.now() - at) as f64 / f64::from(RATE);
        let expected = (position * 25.0).floor() as u16;
        assert_eq!(shown(&mut s), Some(expected), "at {position} s");
        assert!(expected >= want);
    }
    // Two seconds long: idle (and the stage clear) once the clock passes its end.
    run_to(&mut s, at + samples(2.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().pictures_live(), 0);
}

/// Flow (#933): a device whose sound reaches the listener 100 ms after it is rendered (its
/// output latency) → GO: the stage shows the movie's frame for the sample being heard, not
/// for the sample the engine schedules a block ahead: nothing until its first sound is heard,
/// then in step with it, and its last frame until its last sound is heard. The latency grown
/// mid-play holds the frame until the heard sound reaches it; the picture never goes back.
#[test]
fn the_picture_follows_the_sample_heard_through_the_devices_output_latency() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let ws = workspace(vec![video_cue(1, Some(&movie))]);
    let latency = Duration::from_millis(100);
    let mut s = video_show_config(ws, &[], |_| {}, |c| c.output_latency = Some(latency));
    let heard = |s: &OfflineShow, late: f64| s.rendered() - samples(late);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.05));
    assert_eq!(shown(&mut s), None, "its first sound is not heard yet");
    for want in [0.5, 1.0, 1.5] {
        run_to(&mut s, at + samples(want));
        let played = (heard(&s, 0.1) - at) as f64 / f64::from(RATE);
        let ahead = (s.now() - at) as f64 / f64::from(RATE);
        let frame = on_stage(&mut s, "playing");
        assert_eq!(frame, frame_at(played), "heard {played} s in");
        assert!(
            frame_at(ahead) >= frame + 2,
            "{frame}: not the frame a block ahead ({ahead} s)"
        );
    }
    // Its latency grows by 200 ms: the frame holds, never back, until the heard sound is there.
    let before = on_stage(&mut s, "before the latency grows");
    s.control_mut()
        .set_output_latency(Some(Duration::from_millis(300)));
    for _ in 0..(samples(0.15) / BLOCK) {
        s.run(BLOCK);
        assert_eq!(on_stage(&mut s, "held"), before, "held, not taken back");
    }
    run_to(&mut s, at + samples(2.5));
    let played = (heard(&s, 0.3) - at) as f64 / f64::from(RATE);
    assert_eq!(on_stage(&mut s, "after"), frame_at(played), "{played} s");
    // Four seconds long: the cue ends then, its last frame up until its last sound is heard.
    run_to(&mut s, at + samples(4.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended at its length");
    let played = (heard(&s, 0.3) - at) as f64 / f64::from(RATE);
    assert_eq!(
        on_stage(&mut s, "its last sound not heard yet"),
        frame_at(played)
    );
    run_to(&mut s, at + samples(4.3) + 2 * BLOCK);
    assert_eq!(shown(&mut s), None, "gone once its last sound is heard");
    assert_eq!(s.control().pictures_live(), 0);
}

/// The frame the clock has reached `played` seconds into a 25 fps movie.
fn frame_at(played: f64) -> u16 {
    (played * 25.0 + 1e-9).floor() as u16
}

/// Pause holds the frame on the stage; resume plays on from it, and the cue ends when the
/// rest of the movie has played (its end moved by the pause).
#[test]
fn pause_holds_the_frame_and_resume_plays_on_from_it() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25), "prores");
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.81));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused_at = s.now();
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Paused, "");
    let held = on_stage(&mut s, "a frame while paused");
    let played = (paused_at - at) as f64 / f64::from(RATE);
    assert!(
        held.abs_diff(frame_at(played)) <= 1,
        "{held} held at {played} s"
    );
    // A second later the same frame.
    s.run(samples(1.0));
    assert_eq!(shown(&mut s), Some(held));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed_at = s.now();
    run_to(&mut s, resumed_at + samples(0.5));
    let now = on_stage(&mut s, "playing again");
    assert!(
        now >= held + 11 && now <= held + 14,
        "{now} half a second after {held}"
    );
    // Two seconds of play in all: still running just before, idle just after.
    let end = at + samples(2.0) + (resumed_at - paused_at);
    run_to(&mut s, end - samples(0.1));
    expect_state(&s, 1, CueState::Running, "");
    run_to(&mut s, end + samples(0.1));
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
}

/// Load to time: GO then starts the picture there, not at its first frame; a plain load
/// starts it from the top.
#[test]
fn load_to_time_starts_the_picture_there() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25), "hevc");
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 1.0,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Loaded, "");
    assert_eq!(shown(&mut s), None, "a loaded picture is not shown");
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(25));
    // It has a second left.
    run_to(&mut s, at + samples(1.1));
    expect_state(&s, 1, CueState::Idle, "");

    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    s.run(BLOCK);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(0));
}

/// A Load cue with a negative time loads a Video cue that long before its movie's end (QLab 5
/// manual pp. 680-681): GO then starts the picture there.
#[test]
fn a_load_cue_with_a_negative_time_counts_back_from_the_movies_end() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25), "hevc");
    let load = cue(
        2,
        CueKind::Load {
            target: Some(id(1)),
            load_to_time: -0.5,
        },
    );
    let mut s = video_show(vec![video_cue(1, Some(&movie)), load]);
    start(&mut s, 2);
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Loaded, "");
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.02));
    // 2 s of movie, from half a second before its end: 1.52 s in now.
    assert_eq!(shown(&mut s), Some(frame_at(1.52)));
    run_to(&mut s, at + samples(0.6));
    expect_state(&s, 1, CueState::Idle, "half a second left");
}

/// Two Video cues on one stage are both drawn, the later-started on top: stopping the top one
/// shows the one below, still playing.
#[test]
fn two_cues_on_one_stage_are_drawn_with_the_later_started_on_top() {
    let dir = tempfile::tempdir().unwrap();
    let a = movie!(dir.path(), "a.mov", (100, 25));
    let b = movie!(dir.path(), "b.mov", (100, 25), "prores");
    let mut s = video_show(vec![video_cue(1, Some(&a)), video_cue(2, Some(&b))]);
    let first = start(&mut s, 1);
    run_to(&mut s, first + samples(1.0));
    let second = start(&mut s, 2);
    run_to(&mut s, second + samples(0.22));
    let top = (s.now() - second) as f64 / f64::from(RATE);
    let shown_now = on_stage(&mut s, "a frame");
    assert!(
        shown_now.abs_diff(frame_at(top)) <= 1,
        "{shown_now}: cue 2's frame at {top} s is on top"
    );
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.run(BLOCK);
    let below = (s.now() - first) as f64 / f64::from(RATE);
    let shown_now = on_stage(&mut s, "cue 1 still plays");
    assert!(
        shown_now.abs_diff(frame_at(below)) <= 1,
        "{shown_now}: cue 1's frame at {below} s"
    );
    expect_state(&s, 1, CueState::Running, "");
}

/// Panic fades the picture out over the panic time and then stops the cue: halfway, the
/// card's red is about half as bright over the black stage; after it, nothing is shown.
#[test]
fn panic_fades_the_picture_over_the_panic_time() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws: Workspace = workspace(vec![still_cue(1, &png, None)]);
    ws.settings.panic_duration = 1.0;
    let mut s = video_show_of(ws);
    go(&mut s);
    s.run(samples(0.2));
    let red = [[0.25, 0.3]];
    assert_eq!(probe_at(&mut s, &red).1, vec![[255, 0, 0, 255]]);
    s.transport(TransportAction::PANIC);
    let at = s.now();
    run_to(&mut s, at + samples(0.5));
    let half = probe_at(&mut s, &red).1[0];
    assert!((100..=160).contains(&half[0]) && half[1] < 10, "{half:?}");
    run_to(&mut s, at + samples(1.1));
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(probe_at(&mut s, &red).1, vec![[0, 0, 0, 255]]);
}

// ---------------------------------------------------------------------------------------------
// Stages while cues play on them (#642, #674): two stages, stage 1 shown on V1 (1920 x 1080) and
// stage 2 on V2 (1280 x 720), as the operator chose on this machine.

fn stage_two() -> StageId {
    StageId(Uuid::from_u128(0x5_0002))
}

/// A still on stage 2.
fn still_on_two(n: u128, file: &Path, duration: Option<f64>) -> Cue {
    let mut cue = still_cue(n, file, duration);
    if let CueKind::Video { stage, .. } = &mut cue.kind {
        *stage = Some(stage_two());
    }
    cue
}

/// An offline show of `ws` whose stages 1 and 2 (1920 x 1080, keeping black as `keep_black`
/// says) are shown on V1 and V2.
fn two_stage_show(mut ws: Workspace, keep_black: [bool; 2]) -> OfflineShow {
    let mut one = Stage::new(stage_id(), "Stage 1", 1920, 1080);
    one.keep_black = keep_black[0];
    let mut two = Stage::new(stage_two(), "Stage 2", 1920, 1080);
    two.keep_black = keep_black[1];
    set_stages(&mut ws, vec![one, two]);
    let mut c: ControlConfig = config_at(&ws, RATE, BLOCK);
    slow_media_ok(&mut c);
    for (stage, display, (w, h)) in [
        (stage_id(), "V1", (1920, 1080)),
        (stage_two(), "V2", (1280, 720)),
    ] {
        let mapping = DisplayChoice {
            display: display.into(),
            name: format!("Virtual {display}"),
            width: w,
            height: h,
            partial: None,
        };
        c.machine
            .set_route_display(ws.id, route_of(stage), Some(mapping))
            .unwrap();
    }
    c.stage_host = Some(test_stage_host_on("V1:1920x1080,V2:1280x720", &[]));
    let mut s = OfflineShow::new(ws, mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_stages();
    s.settle_media();
    s
}

/// A request's outcome, the stage host settled first.
fn ask(s: &mut OfflineShow, request: Request) -> Outcome {
    let id = s.request_id();
    s.send_until(ClientMessage::Request { id, request }, |c| {
        c.stages_settled()
    })
    .into_iter()
    .find_map(|m| match m {
        ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
        _ => None,
    })
    .unwrap_or_else(|| panic!("no answer"))
}

/// What `stage` shows: the barcode, and the colours at `points`.
fn stage_shows(
    s: &mut OfflineShow,
    stage: StageId,
    points: &[[f32; 2]],
) -> (Option<u16>, Vec<[u8; 4]>) {
    let request = Request::StageProbe {
        stage,
        points: points.to_vec(),
    };
    match ask(s, request) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("probe refused: {e:?}"),
    }
}

/// What display `display` shows (every stage on it, stacked): the barcode, and the colours at
/// `points`.
fn display_shows(
    s: &mut OfflineShow,
    display: &str,
    points: &[[f32; 2]],
) -> (Option<u16>, Vec<[u8; 4]>) {
    let request = Request::DisplayProbe {
        display: display.into(),
        points: points.to_vec(),
    };
    match ask(s, request) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("probe refused: {e:?}"),
    }
}

/// Where the stage host says `stage` is now: asked after it has drawn the stage (a probe),
/// which brings its state up to date as a display's next frame would.
fn stage_state(s: &mut OfflineShow, stage: StageId) -> Option<RouteState> {
    stage_shows(s, stage, &[[0.5, 0.5]]);
    s.settle_stages();
    s.control().route_state(route_of(stage)).cloned()
}

fn shown_on(display: &str) -> Option<RouteState> {
    Some(RouteState::Shown {
        display: display.into(),
    })
}

/// A command's outcome.
fn edit(s: &mut OfflineShow, command: openlab_core::Command) -> Outcome {
    let id = s.request_id();
    s.send(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    })
    .into_iter()
    .find_map(|m| match m {
        ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
        _ => None,
    })
    .unwrap_or_else(|| panic!("no answer to the command"))
}

/// An undo's (`undo`) or a redo's outcome.
fn step(s: &mut OfflineShow, undo: bool) -> Outcome {
    let id = s.request_id();
    let message = if undo {
        ClientMessage::Undo { id }
    } else {
        ClientMessage::Redo { id }
    };
    s.send(message)
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no answer to the undo or redo"))
}

/// The reason a refused outcome gives.
fn refusal(outcome: Outcome) -> String {
    match outcome {
        Outcome::Error(e) => {
            assert_eq!(e.code, openlab_core::protocol::ErrorCode::CommandRefused);
            e.message
        }
        Outcome::Ok(_) => panic!("not refused"),
    }
}

/// Opens or closes `stage`'s monitor window, as the app's monitor buttons do.
fn set_monitor(s: &mut OfflineShow, stage: StageId, open: bool) {
    let outcome = ask(s, Request::SetStageMonitor { stage, open });
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
}

/// What `stage`'s monitor window shows at a content size of 640 x 360 (a 1920 x 1080 stage's
/// shape): the barcode, and the colours at `points`; no colours when it has none open.
fn monitor_shows(
    s: &mut OfflineShow,
    stage: StageId,
    points: &[[f32; 2]],
) -> (Option<u16>, Vec<[u8; 4]>) {
    let request = Request::MonitorProbe {
        stage,
        width: 640,
        height: 360,
        points: points.to_vec(),
    };
    match ask(s, request) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("monitor probe refused: {e:?}"),
    }
}

/// #648 flow: a cue plays on the stage → the monitor shows the same frames as the display,
/// from its first frame to its last.
#[test]
fn a_cue_playing_on_the_stage_shows_the_same_frames_on_its_monitor_as_on_the_display() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = two_stage_show(workspace(vec![video_cue(1, Some(&movie))]), [true, true]);
    set_monitor(&mut s, stage_id(), true);
    let at = go(&mut s);
    for want in [0u16, 1, 13, 25, 49] {
        run_to(&mut s, at + samples(f64::from(want) / 25.0) + samples(0.01));
        let expected = frame_at((s.now() - at) as f64 / f64::from(RATE));
        let display = display_shows(&mut s, "V1", &[RED_AT]);
        assert_eq!(display.0, Some(expected), "the display\n{}", seen(&s));
        assert_eq!(
            monitor_shows(&mut s, stage_id(), &[RED_AT]),
            display,
            "the monitor at frame {expected}\n{}",
            seen(&s)
        );
    }
    run_to(&mut s, at + samples(2.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    // Both black once it has ended (the stage keeps black).
    let black = vec![[0, 0, 0, 255]];
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT]),
        (None, black.clone())
    );
    assert_eq!(monitor_shows(&mut s, stage_id(), &[RED_AT]), (None, black));
}

/// #648 flow: a stage with no display → its monitor still shows what would be drawn, so a show
/// can be built on a laptop alone.
#[test]
fn a_stage_with_no_display_still_shows_what_would_be_drawn_on_its_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    assert_eq!(stage_state(&mut s, stage_id()), Some(RouteState::NoDisplay));
    set_monitor(&mut s, stage_id(), true);
    let at = go(&mut s);
    for want in [0u16, 12, 30] {
        run_to(&mut s, at + samples(f64::from(want) / 25.0) + samples(0.01));
        let expected = frame_at((s.now() - at) as f64 / f64::from(RATE));
        let monitor = monitor_shows(&mut s, stage_id(), &[RED_AT]);
        assert_eq!(monitor.0, Some(expected), "\n{}", seen(&s));
        // What the stage draws, read straight from it.
        assert_eq!(monitor, probe_at(&mut s, &[RED_AT]));
    }
    assert_eq!(
        stage_state(&mut s, stage_id()),
        Some(RouteState::NoDisplay),
        "still shown on no display"
    );
}

/// #648 flow: the monitor is closed and reopened mid-cue → playback is not interrupted. Closed
/// by its window's close button and by the app, and opened again each time, while the display
/// shows every checked frame in step, the cue runs on and ends on time.
#[test]
fn closing_and_reopening_the_monitor_mid_cue_does_not_interrupt_playback() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let mut s = two_stage_show(workspace(vec![video_cue(1, Some(&movie))]), [true, true]);
    set_monitor(&mut s, stage_id(), true);
    let at = go(&mut s);
    // The display at `t` seconds in: the frame the clock has reached, the cue running, the stage
    // up on V1.
    let plays_on = |s: &mut OfflineShow, t: f64| {
        run_to(s, at + samples(t));
        let expected = frame_at((s.now() - at) as f64 / f64::from(RATE));
        let (frame, _) = display_shows(s, "V1", &[RED_AT]);
        assert_eq!(frame, Some(expected), "the display at {t} s\n{}", seen(s));
        expect_state(s, 1, CueState::Running, "");
        assert_eq!(stage_state(s, stage_id()), shown_on("V1"));
        expected
    };
    let frame = plays_on(&mut s, 0.5);
    assert_eq!(monitor_shows(&mut s, stage_id(), &[RED_AT]).0, Some(frame));
    // The operator closes the window.
    s.control().close_monitor_window(stage_id());
    assert!(s.wait_for(|c| !c.monitor_open(stage_id())), "{}", seen(&s));
    plays_on(&mut s, 1.0);
    assert_eq!(monitor_shows(&mut s, stage_id(), &[RED_AT]), (None, vec![]));
    // Opened again: the same frame as the display at once.
    set_monitor(&mut s, stage_id(), true);
    let frame = plays_on(&mut s, 1.5);
    assert_eq!(monitor_shows(&mut s, stage_id(), &[RED_AT]).0, Some(frame));
    // Closed and opened from the app.
    set_monitor(&mut s, stage_id(), false);
    plays_on(&mut s, 2.0);
    assert_eq!(monitor_shows(&mut s, stage_id(), &[RED_AT]), (None, vec![]));
    set_monitor(&mut s, stage_id(), true);
    let frame = plays_on(&mut s, 2.5);
    assert_eq!(monitor_shows(&mut s, stage_id(), &[RED_AT]).0, Some(frame));
    plays_on(&mut s, 3.9);
    run_to(&mut s, at + samples(4.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "ends on time");
    assert_eq!(s.control().pictures_live(), 0);
}

/// The middle of the card's red quadrant on a stage it fills, and a point near the left edge
/// of the stage or display, inside that quadrant too.
const RED_AT: [f32; 2] = [0.25, 0.3];
const EDGE_AT: [f32; 2] = [0.05, 0.3];

/// #642 flow: a stage's display pop-up is changed while a cue plays on it → the picture moves
/// to that display at once and the cue plays on.
#[test]
fn a_stage_display_changed_while_a_cue_plays_moves_the_picture_there_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = two_stage_show(workspace(vec![still_cue(1, &png, None)]), [true, false]);
    go(&mut s);
    s.run(samples(0.2));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]).0, Some(0), "on V1");
    let outcome = ask(
        &mut s,
        Request::SetRouteDisplay {
            route: route_of(stage_id()),
            display: Some("V2".into()),
            partial: None,
        },
    );
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    s.settle_stages();
    assert_eq!(stage_state(&mut s, stage_id()), shown_on("V2"));
    let (frame, colours) = display_shows(&mut s, "V2", &[RED_AT]);
    assert_eq!((frame, colours), (Some(0), vec![RED]), "now on V2");
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT]).0,
        None,
        "gone from V1"
    );
    expect_state(&s, 1, CueState::Running, "the cue plays on");
    s.run(samples(0.5));
    assert_eq!(
        display_shows(&mut s, "V2", &[RED_AT]).0,
        Some(0),
        "still up on V2"
    );
}

/// #642 flow: remove is refused while a cue uses the stage, with the reason (the stage's
/// name and the cue), whether asked directly, in a transaction, or by an undo or redo; the
/// picture stays up. Once the cue has stopped the same removal goes ahead: a stage cues only
/// aim at may be removed.
#[test]
fn removing_a_stage_a_cue_plays_on_is_refused_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let ws = workspace(vec![still_cue(1, &png, None), still_on_two(2, &png, None)]);
    let mut s = two_stage_show(ws, [true, true]);
    let remove = |stage| openlab_core::Command::RemoveStage { id: stage };
    start(&mut s, 1);
    s.run(samples(0.2));
    let why = refusal(edit(&mut s, remove(stage_id())));
    assert!(
        why.contains("\"Stage 1\"") && why.contains("cue \"1\""),
        "{why}"
    );
    let why = refusal(edit(
        &mut s,
        openlab_core::Command::Transaction {
            commands: vec![remove(stage_two()), remove(stage_id())],
        },
    ));
    assert!(why.contains("\"Stage 1\""), "{why}");
    assert_eq!(s.control().workspace().stages.len(), 2, "nothing removed");
    assert_eq!(
        stage_shows(&mut s, stage_id(), &[RED_AT]).0,
        Some(0),
        "the picture stays up"
    );
    // A stage no cue plays on goes; undone, it is back, a cue plays on it, and the redo that
    // would remove it again is refused and kept for later.
    let two = s.control().workspace().stages[1].clone();
    assert!(matches!(edit(&mut s, remove(stage_two())), Outcome::Ok(_)));
    assert!(matches!(step(&mut s, true), Outcome::Ok(_)));
    let stop_two = |s: &mut OfflineShow| {
        s.transport(TransportAction::Stop {
            cue: id(2),
            fade_out: None,
        });
        s.run(BLOCK);
    };
    start(&mut s, 2);
    s.run(samples(0.2));
    let why = refusal(step(&mut s, false));
    assert!(
        why.contains("\"Stage 2\"") && why.contains("cue \"2\""),
        "{why}"
    );
    assert_eq!(
        stage_shows(&mut s, stage_two(), &[RED_AT]).0,
        Some(0),
        "stage 2 kept"
    );
    stop_two(&mut s);
    // The undo of an add, likewise.
    assert!(matches!(edit(&mut s, remove(stage_two())), Outcome::Ok(_)));
    let add = openlab_core::Command::AddStage {
        index: 1,
        stage: two,
    };
    assert!(matches!(edit(&mut s, add), Outcome::Ok(_)));
    s.settle_stages();
    start(&mut s, 2);
    s.run(samples(0.2));
    let why = refusal(step(&mut s, true));
    assert!(why.contains("\"Stage 2\""), "{why}");
    assert_eq!(
        stage_shows(&mut s, stage_two(), &[RED_AT]).0,
        Some(0),
        "stage 2 kept"
    );
    // Once its cue has stopped, the same step goes ahead.
    stop_two(&mut s);
    assert!(
        matches!(step(&mut s, true), Outcome::Ok(_)),
        "the add undone"
    );
    assert_eq!(s.control().workspace().stages.len(), 1);
    expect_state(&s, 1, CueState::Running, "cue 1 plays on throughout");
    // Cue 1 aimed at another stage while it plays: its picture stays on the stage it loaded
    // on, so that stage is still in use.
    let aim = openlab_core::Command::SetCueProperty {
        id: id(1),
        property: openlab_core::CueProperty::Stage {
            value: Some(StageId(Uuid::from_u128(0x5_0009))),
        },
    };
    assert!(matches!(edit(&mut s, aim), Outcome::Ok(_)));
    let why = refusal(edit(&mut s, remove(stage_id())));
    assert!(
        why.contains("\"Stage 1\"") && why.contains("cue \"1\""),
        "{why}"
    );
    assert_eq!(
        stage_shows(&mut s, stage_id(), &[RED_AT]).0,
        Some(0),
        "the picture stays up"
    );
    expect_state(&s, 1, CueState::Running, "cue 1 plays on");
}

/// Whether a stage's black was taken down by a panic, as clients are told.
fn panicked(s: &mut OfflineShow, stage: StageId) -> bool {
    match ask(s, Request::ListRouteDisplays) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::RouteDisplays { stages, .. }) => stages
                .into_iter()
                .find(|e| e.stage == stage)
                .is_some_and(|e| e.panicked),
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("{e:?}"),
    }
}

/// #642 flow: no cue playing on a stage that has played → its display shows black, never the
/// desktop or a frozen frame, with keep-black on; with it off the stage's window is hidden
/// (QLab 5 manual p. 227).
#[test]
fn a_stage_that_has_played_shows_black_between_cues_or_is_hidden_with_keep_black_off() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let ws = workspace(vec![
        still_cue(1, &png, Some(0.5)),
        still_on_two(2, &png, Some(0.5)),
    ]);
    let mut s = two_stage_show(ws, [true, false]);
    assert_eq!(stage_state(&mut s, stage_two()), Some(RouteState::Hidden));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.2));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]).0, Some(0));
    assert_eq!(display_shows(&mut s, "V2", &[RED_AT]).0, Some(0));
    assert_eq!(stage_state(&mut s, stage_two()), shown_on("V2"));
    s.run(samples(0.5));
    expect_state(&s, 1, CueState::Idle, "ended");
    expect_state(&s, 2, CueState::Idle, "ended");
    // Keep-black: the window stays up, black, no frame left over.
    assert_eq!(stage_state(&mut s, stage_id()), shown_on("V1"));
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT, EDGE_AT]),
        (None, vec![BLACK; 2])
    );
    // Keep-black off: the window is down.
    assert_eq!(stage_state(&mut s, stage_two()), Some(RouteState::Hidden));
    assert_eq!(display_shows(&mut s, "V2", &[RED_AT]).0, None);
    // Still so after a while (no frame comes back).
    s.run(samples(1.0));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]), (None, vec![BLACK]));
}

/// #642 flow: Panic → every stage goes to black over the panic time, and then its window
/// closes, a stage keeping black too (QLab 5 manual p. 227: black is kept until the workspace
/// panics). The next cue on a stage brings its black back for after it.
#[test]
fn panic_takes_every_stage_to_black_over_the_panic_time_and_closes_its_window() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![still_cue(1, &png, None), still_on_two(2, &png, None)]);
    ws.settings.panic_duration = 1.0;
    let mut s = two_stage_show(ws, [true, true]);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.2));
    for stage in [stage_id(), stage_two()] {
        assert_eq!(stage_shows(&mut s, stage, &[RED_AT]).1, vec![RED]);
    }
    s.transport(TransportAction::PANIC);
    let at = s.now();
    run_to(&mut s, at + samples(0.5));
    for stage in [stage_id(), stage_two()] {
        let half = stage_shows(&mut s, stage, &[RED_AT]).1[0];
        assert!((100..=160).contains(&half[0]) && half[1] < 10, "{half:?}");
    }
    run_to(&mut s, at + samples(1.1));
    expect_state(&s, 1, CueState::Idle, "panicked");
    expect_state(&s, 2, CueState::Idle, "panicked");
    for (stage, display) in [(stage_id(), "V1"), (stage_two(), "V2")] {
        assert_eq!(
            stage_state(&mut s, stage),
            Some(RouteState::Hidden),
            "{display}"
        );
        assert_eq!(display_shows(&mut s, display, &[RED_AT]).0, None);
        assert!(panicked(&mut s, stage), "clients told");
    }
    // A cue on stage 1 puts its black back up for after it; stage 2 stays down.
    start(&mut s, 1);
    s.run(samples(0.2));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    assert_eq!(stage_state(&mut s, stage_id()), shown_on("V1"));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]), (None, vec![BLACK]));
    assert!(!panicked(&mut s, stage_id()));
    assert_eq!(stage_state(&mut s, stage_two()), Some(RouteState::Hidden));
}

/// A show the engine opens (as the app's New and Open do, not a running one: `open_doc`) of
/// `ws` with stages 1 and 2 as a new workspace makes them (keeping black), shown on V1 and V2.
fn opened_show(mut ws: Workspace) -> OfflineShow {
    set_stages(
        &mut ws,
        vec![
            Stage::new(stage_id(), "Stage 1", 1920, 1080),
            Stage::new(stage_two(), "Stage 2", 1280, 720),
        ],
    );
    let mut c: ControlConfig = config_at(&ws, RATE, BLOCK);
    slow_media_ok(&mut c);
    for (stage, display, (w, h)) in [
        (stage_id(), "V1", (1920, 1080)),
        (stage_two(), "V2", (1280, 720)),
    ] {
        let mapping = DisplayChoice {
            display: display.into(),
            name: format!("Virtual {display}"),
            width: w,
            height: h,
            partial: None,
        };
        c.machine
            .set_route_display(ws.id, route_of(stage), Some(mapping))
            .unwrap();
    }
    // V1 has the menu bar (`*`): a laptop's only display.
    c.stage_host = Some(test_stage_host_on("V1:1920x1080*,V2:1280x720", &[]));
    let mut s = OfflineShow::empty(mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.open_doc(openlab_engine::control::DocSource::Workspace(Box::new(ws)))
        .unwrap();
    s.settle_stages();
    s.settle_media();
    s
}

/// Whether stage `stage` covers its display (`display`) with black: shown there, nothing of a
/// picture drawn, black at the middle and the edge.
fn covered_black(s: &mut OfflineShow, stage: StageId, display: &str) -> bool {
    stage_state(s, stage) == shown_on(display)
        && display_shows(s, display, &[RED_AT, EDGE_AT]) == (None, vec![BLACK; 2])
}

/// Whether stage `stage` covers nothing: its window is down and its black too, as clients are
/// told.
fn uncovered(s: &mut OfflineShow, stage: StageId) -> bool {
    stage_state(s, stage) == Some(RouteState::Hidden) && panicked(s, stage)
}

/// A movie cue of `movie` on `stage`.
fn movie_on(n: u128, movie: &Path, stage: StageId) -> Cue {
    let mut c = video_cue(n, Some(movie));
    if let CueKind::Video { stage: on, .. } = &mut c.kind {
        *on = Some(stage);
    }
    c
}

/// #708 flows on `stage` shown on `display`: GO → the picture covers the whole display; its
/// media ends → black that stays; Esc (the app's panic of every workspace) → the black goes;
/// the next cue covers the display again and black follows it again.
fn covers_then_black_until_esc(stage: StageId, display: &str) {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (25, 25));
    let mut s = opened_show(workspace(vec![movie_on(1, &movie, stage)]));
    let main: Vec<bool> = (s.control().displays().iter()).map(|d| d.main).collect();
    assert_eq!(main, [true, false], "V1 is the display with the menu bar");
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    assert_eq!(stage_state(&mut s, stage), shown_on(display));
    // The card fills the display, its red quadrant at the display's very edge.
    let (frame, colours) = display_shows(&mut s, display, &[EDGE_AT, [0.01, 0.95]]);
    assert!(frame.is_some(), "the picture on {display}");
    let &[red, blue] = colours.as_slice() else {
        panic!("two colours: {colours:?}")
    };
    assert!(
        red[0] > 200 && red[1] < 60 && blue[2] > 200 && blue[0] < 60,
        "the card's red and blue at the display's left edge, top and bottom: {colours:?}"
    );
    // The media ends: black, no last frame, and it stays.
    run_to(&mut s, at + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended");
    assert!(
        covered_black(&mut s, stage, display),
        "black after the media"
    );
    s.run(samples(2.0));
    assert!(covered_black(&mut s, stage, display), "and it stays black");
    // Esc with nothing playing: the black goes.
    s.panic_all();
    s.run(BLOCK);
    assert!(uncovered(&mut s, stage), "Esc took the black away");
    // The next cue covers the display again, and black follows it again.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    assert!(display_shows(&mut s, display, &[RED_AT]).0.is_some());
    assert!(!panicked(&mut s, stage));
    run_to(&mut s, at + samples(1.0) + 2 * BLOCK);
    assert!(
        covered_black(&mut s, stage, display),
        "black after it again"
    );
}

/// #708 flow (one display with the menu bar; the engine's side): GO a Video cue → the picture
/// covers the whole display; its media ends → black that stays; Esc → the black goes; the next
/// Video cue covers the display again and black follows it again. That the window is over
/// every app's windows, the menu bar and the Dock, over the screen's whole frame, is the
/// shipped present on the real display with the menu bar (`tests/output_window.rs`).
#[test]
fn one_display_go_covers_it_black_follows_the_media_and_esc_takes_the_black_away() {
    covers_then_black_until_esc(stage_id(), "V1");
}

/// #708 flow: two displays, the stage on the one without the menu bar → the same.
#[test]
fn two_displays_the_stage_on_the_one_without_the_menu_bar_behaves_the_same() {
    covers_then_black_until_esc(stage_two(), "V2");
}

/// #708 flow: Esc while the cue is still playing → the cue is panicked (fades out over the panic
/// time) and then the black goes.
#[test]
fn esc_while_the_cue_plays_panics_it_and_then_the_black_goes() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![still_cue(1, &png, None)]);
    ws.settings.panic_duration = 1.0;
    let mut s = opened_show(ws);
    start(&mut s, 1);
    s.run(samples(0.2));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]).1, vec![RED]);
    s.panic_all();
    let at = s.now();
    run_to(&mut s, at + samples(0.5));
    let half = stage_shows(&mut s, stage_id(), &[RED_AT]).1[0];
    assert!(
        (100..=160).contains(&half[0]) && half[1] < 10,
        "fading: {half:?}"
    );
    run_to(&mut s, at + samples(1.1));
    expect_state(&s, 1, CueState::Idle, "panicked");
    assert!(uncovered(&mut s, stage_id()), "then the black goes");
}

/// #708 flow: a new workspace, nothing played yet → no display is covered (the operator is never
/// locked out before the first cue plays), and a stage's black comes with the first picture
/// played on it, only on that stage's display.
#[test]
fn a_new_workspace_with_nothing_played_covers_no_display_until_its_first_picture() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = opened_show(workspace(vec![still_cue(1, &png, Some(0.5))]));
    for stage in [stage_id(), stage_two()] {
        assert!(
            s.control()
                .workspace()
                .stages
                .iter()
                .all(|st| st.keep_black)
        );
        assert!(uncovered(&mut s, stage), "nothing covered yet");
    }
    s.run(samples(1.0));
    assert!(
        uncovered(&mut s, stage_id()),
        "still nothing as time passes"
    );
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended");
    assert!(
        covered_black(&mut s, stage_id(), "V1"),
        "black came with the picture"
    );
    assert!(
        uncovered(&mut s, stage_two()),
        "the other display stays uncovered"
    );
}

/// #674 flows: a stage's size changed while a cue plays on it → the picture follows at once
/// (fitted to the new shape; the stage's region follows the stage and still fills its route,
/// #813 G6) without the cue stopping; one undo step puts it back. A size of 0 or past the limit is refused with the reason and the size
/// stays.
#[test]
fn a_stage_size_changed_while_a_cue_plays_redraws_the_picture_at_that_size() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = two_stage_show(workspace(vec![still_cue(1, &png, None)]), [true, false]);
    let size = |width, height| openlab_core::Command::SetStageProperty {
        id: stage_id(),
        property: openlab_core::StageProperty::Size {
            width,
            height,
            regions: None,
        },
    };
    let stage_size = |s: &OfflineShow| {
        let st = &s.control().workspace().stages[0];
        (st.width, st.height)
    };
    go(&mut s);
    s.run(samples(0.2));
    // The card fills the 16:9 stage on the 16:9 display: red near the display's left edge.
    assert_eq!(display_shows(&mut s, "V1", &[EDGE_AT]).1, vec![RED]);
    // Square: its region follows it, so the square stage still fills the display; the card is
    // fitted across it, black above and below.
    assert!(matches!(edit(&mut s, size(1080, 1080)), Outcome::Ok(_)));
    s.run(BLOCK);
    s.settle_stages();
    assert_eq!(stage_size(&s), (1080, 1080));
    let (frame, colours) = display_shows(&mut s, "V1", &[EDGE_AT, [0.25, 0.1]]);
    assert_eq!(colours[0], RED, "the picture reaches the display's edge");
    assert_eq!(colours[1], BLACK, "the square stage's black above the card");
    assert_eq!(
        frame, None,
        "the card's barcode is no longer across the display's top"
    );
    // On the square stage the card is fitted across it, black above and below.
    assert_eq!(
        stage_shows(&mut s, stage_id(), &[[0.25, 0.05], [0.25, 0.4]]).1,
        vec![BLACK, RED],
        "drawn on the square stage"
    );
    expect_state(&s, 1, CueState::Running, "the cue plays on");
    // One undo step back.
    assert!(matches!(step(&mut s, true), Outcome::Ok(_)));
    s.settle_stages();
    assert_eq!(stage_size(&s), (1920, 1080));
    assert_eq!(display_shows(&mut s, "V1", &[EDGE_AT]).1, vec![RED]);
    // Out of the limits: refused with the reason, the size kept.
    for (w, h) in [(0, 1080), (1920, 16_385)] {
        let why = refusal(edit(&mut s, size(w, h)));
        assert!(why.contains("1 to 16384 pixels"), "{why}");
        assert_eq!(stage_size(&s), (1920, 1080));
    }
    expect_state(&s, 1, CueState::Running, "the cue plays on");
}

/// The notices the doc's clients were sent since the last call, as (code, text).
fn notice_texts(s: &mut OfflineShow) -> Vec<(String, String)> {
    s.take_outbound()
        .into_iter()
        .flat_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => changes,
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            openlab_core::protocol::RuntimeChange::Warning {
                warning: openlab_core::protocol::WireWarning::Notice { code, message, .. },
            } => Some((code, message)),
            _ => None,
        })
        .collect()
}

/// The notices the doc's clients were sent since the last call, by code.
fn notices(s: &mut OfflineShow) -> Vec<String> {
    s.take_outbound()
        .into_iter()
        .flat_map(|m| match m {
            ServerMessage::Runtime { changes, .. } => changes,
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            openlab_core::protocol::RuntimeChange::Warning {
                warning: openlab_core::protocol::WireWarning::Notice { code, .. },
            } => Some(code),
            _ => None,
        })
        .collect()
}

/// The show log's lines saying a movie was opened again after its reader failed or stood still.
fn reopened(c: &openlab_engine::control::Control) -> Vec<String> {
    c.show_log()
        .tail(2000)
        .into_iter()
        .map(|e| e.message)
        .filter(|m| m.contains("opened it again"))
        .collect()
}

/// Flow: a damaged file (fails on open or on every read) → the cue breaks as before, with no
/// loop of re-opens. (a) A movie whose first frames are good, so it probes as playable, cut
/// short further in: its reader fails or its frames run out mid-play, it is opened again at
/// most once and fails again there, and only its own cue breaks, with `decode_failed` and a notice, while another cue
/// on the stage plays on. (b) A file that turns to noise after its probe fails at its open on
/// the stage host, which is never tried again. (c) One that turns to noise once it is open ahead
/// of its GO, before the media watch looks again, plays what was read of it and then breaks its
/// cue.
#[test]
fn a_damaged_file_breaks_its_cue_with_no_loop_of_reopens() {
    let dir = tempfile::tempdir().unwrap();
    // ProRes: every frame is whole in itself, so a cut removes the frames after it.
    let doomed = movie!(dir.path(), "doomed.mov", (250, 25), "prores");
    let fine = movie!(dir.path(), "fine.mov", (250, 25));
    // Cut short at a fifth: the index (at the start in the test movies) still promises
    // every frame, so the file probes as playable, but the frames past there are not in it.
    let mut bytes = std::fs::read(&doomed).unwrap();
    bytes.truncate(bytes.len() / 5);
    std::fs::write(&doomed, &bytes).unwrap();
    let mut s = video_show(vec![video_cue(1, Some(&fine)), video_cue(2, Some(&doomed))]);
    let problems_2 = problems(&s, 2);
    if !problems_2.is_empty() {
        panic!("the damaged movie must still probe as playable: {problems_2:?}");
    }
    let first = start(&mut s, 1);
    s.run(BLOCK);
    start(&mut s, 2);
    s.take_outbound();
    let mut broke = false;
    for step in 1..=20 {
        run_to(&mut s, first + samples(0.5 * f64::from(step)));
        shown(&mut s);
        s.run(BLOCK);
        if state(&s, 2) == CueState::Broken {
            broke = true;
            break;
        }
    }
    assert!(broke, "cue 2 never broke");
    assert_eq!(
        s.control().engine().broken_reason(id(2)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    assert!(notices(&mut s).iter().any(|c| c == "video_decode_failed"));
    expect_state(&s, 1, CueState::Running, "the other cue plays on");
    let at = (s.now() - first) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "cue 1 still shown");
    assert!(now.abs_diff(frame_at(at)) <= 1, "{now} at {at} s");
    s.run(samples(0.5));
    // At most one re-open: none when the movie opened again finds no frames there either, one
    // when the reader met the cut before the frames ran out (its read-ahead, under load) and
    // the movie opened again then ran out. Either way the failure says both.
    let lines = reopened(s.control());
    assert!(lines.len() <= 1, "no loop of re-opens: {lines:?}");
    let reason = s
        .control()
        .show_log()
        .tail(2000)
        .into_iter()
        .map(|e| e.message)
        .find(|m| m.contains("opening it again failed") || m.contains("after it was opened again"));
    assert!(
        reason.is_some(),
        "the failure says it was tried again\n{}",
        seen(&s)
    );

    // (b) Damaged after its probe: the stage host's open fails, and nothing is tried again.
    let noise = dir.path().join("noise.mov");
    std::fs::copy(&fine, &noise).unwrap();
    // Not opened ahead: the stage host would have the file open before it is damaged.
    let mut s = video_show_config(
        workspace(vec![video_cue(3, Some(&noise))]),
        &[],
        |_| {},
        |c| c.prime_cues = 0,
    );
    assert_eq!(problems(&s, 3), vec![], "probed as playable");
    std::fs::write(&noise, vec![0x5a; 64 * 1024]).unwrap();
    s.take_outbound();
    start(&mut s, 3);
    assert!(wait_broken(&mut s, 3), "cue 3 never broke\n{}", seen(&s));
    assert_eq!(
        s.control().engine().broken_reason(id(3)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    assert!(notices(&mut s).iter().any(|c| c == "video_decode_failed"));
    s.run(samples(0.5));
    assert_eq!(reopened(s.control()), Vec::<String>::new());
    assert!(
        !s.control()
            .show_log()
            .tail(2000)
            .iter()
            .any(|e| e.message.contains("opening it again")),
        "an open that fails is not tried again\n{}",
        seen(&s)
    );

    // (c) Damaged once it is open ahead of its GO.
    // Too large for its reader to have read it all by then.
    let late = movie!(dir.path(), "late.mov", (250, 25), "prores");
    let mut s = video_show(vec![video_cue(4, Some(&late))]);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "{}",
        seen(&s)
    );
    std::fs::write(&late, vec![0x5a; 64 * 1024]).unwrap();
    s.take_outbound();
    let at = go(&mut s);
    for step in 1..=36 {
        run_to(&mut s, at + samples(0.25 * f64::from(step)));
        shown(&mut s);
        s.run(BLOCK);
        if state(&s, 4) == CueState::Broken {
            break;
        }
    }
    expect_state(&s, 4, CueState::Broken, "damaged while open ahead");
    assert_eq!(
        s.control().engine().broken_reason(id(4)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    assert!(notices(&mut s).iter().any(|c| c == "video_decode_failed"));
    assert_eq!(s.stalls(), 0, "no wait gave up");
}

/// Flow: a Video cue plays; its decoder fails once mid-stream → the picture comes back at the
/// current position within the frame limit, the cue keeps running and is not broken, and the
/// show log has one entry saying the movie was re-opened. Drawn every fifth of a second, as
/// frames are read in order, through the failure at 1 s; a re-open slower than the frame limit
/// would fail the picture and break the cue.
#[test]
fn a_decoder_failing_once_mid_stream_brings_the_picture_back_at_the_clock_with_one_log_entry() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let flaky = faulty(dir.path(), &good, "openlab-test-fail-decode-once");
    let mut s = video_show(vec![video_cue(1, Some(&flaky))]);
    let at = go(&mut s);
    s.take_outbound();
    for step in 1..=15 {
        let played = 0.2 * f64::from(step);
        run_to(&mut s, at + samples(played));
        let now = on_stage(&mut s, &format!("{played} s after GO"));
        assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played} s");
        expect_state(&s, 1, CueState::Running, &format!("{played} s after GO"));
    }
    assert!(
        s.wait_for(|c| !reopened(c).is_empty()),
        "no log line\n{}",
        seen(&s)
    );
    s.run(samples(0.5));
    let lines = reopened(s.control());
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("openlab-test-fail-decode-once.mov") && lines[0].contains("at 1.00 s"),
        "{}",
        lines[0]
    );
    assert_eq!(problems(&s, 1), vec![]);
    assert_eq!(s.control().engine().broken_reason(id(1)), None);
    assert!(!notices(&mut s).iter().any(|c| c == "video_decode_failed"));
}

/// Flow: a Video cue plays; the system's movie reader never returns from a read (seen of a good
/// file on a Mac, moments after the movie was opened again) → the last frame stays up for half
/// the frame limit, then the picture is back in step, the cue keeps running and the show log
/// says so. So it is when that reader had been opened again after a failure.
#[test]
fn a_decoder_standing_still_once_mid_stream_brings_the_picture_back_at_the_clock() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    for fault in [
        "openlab-test-stall-decode-once",
        "openlab-test-fail-decode-once-openlab-test-stall-decode-once",
    ] {
        let stuck = faulty(dir.path(), &good, fault);
        let mut s = video_show_args(workspace(vec![video_cue(1, Some(&stuck))]), &HAND_LIMITS);
        let at = go(&mut s);
        s.take_outbound();
        for step in 1..=15 {
            let played = 0.2 * f64::from(step);
            run_to(&mut s, at + samples(played));
            let what = format!("{fault}, {played} s after GO");
            let now = on_stage(&mut s, &what);
            assert!(now.abs_diff(frame_at(played)) <= 1, "{what}: {now}");
            expect_state(&s, 1, CueState::Running, &what);
        }
        assert!(
            s.wait_for(|c| {
                let told = |m: &String| m.contains("stood still for 0.3 s");
                reopened(c).iter().filter(|m| told(m)).count() == 1
            }),
            "{fault}: {:?}",
            reopened(s.control())
        );
        assert_eq!(problems(&s, 1), vec![], "{fault}");
        assert!(!notices(&mut s).iter().any(|c| c == "video_decode_failed"));
    }
}

/// The stage host killed mid-play: the engine keeps running, the cue keeps its state, and a
/// relaunched stage host shows the picture again where the clock has got to.
#[test]
fn a_stage_host_killed_mid_play_shows_the_picture_again_when_relaunched() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (250, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    assert!(shown(&mut s).is_some());
    kill_stage_host(&mut s);
    expect_state(&s, 1, CueState::Running, "");
    run_to(&mut s, at + samples(2.0));
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the picture is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played} s");
}

/// What the app is told of a Video cue's file: a video's length and format (codec, pixel size,
/// frame rate), a still's format and size with its typed duration (none: until stopped), and
/// nothing for a file that does not play.
#[test]
fn clients_are_told_a_video_cues_length_and_format() {
    let dir = tempfile::tempdir().unwrap();
    let movie = made!(dir.path(), "clip.mov", "prores", Some((50, 25)));
    let png = make(dir.path(), "card.png", "png", None);
    let gone = dir.path().join("gone.mov");
    let mut s = video_show(vec![
        video_cue(1, Some(&movie)),
        still_cue(2, &png, Some(5.0)),
        still_cue(3, &png, None),
        video_cue(4, Some(&gone)),
    ]);
    let told = s.control().snapshot().media_durations;
    let of = |n: u128| told.iter().find(|m| m.cue == id(n)).cloned();
    let video = of(1).expect("the movie's lengths");
    assert_eq!((video.file, video.duration), (Some(2.0), Some(2.0)));
    assert!(matches!(
        video.picture,
        Some(ProbeReport::Video {
            codec: VideoCodec::ProRes,
            width: 288,
            height: 160,
            ..
        })
    ));
    let still = of(2).expect("the still's");
    assert_eq!((still.file, still.duration), (None, Some(5.0)));
    assert!(matches!(
        still.picture,
        Some(ProbeReport::Still {
            format: StillFormat::Png,
            ..
        })
    ));
    let until_stopped = of(3).expect("the untimed still's");
    assert_eq!(until_stopped.duration, None);
    assert!(until_stopped.picture.is_some());
    assert!(of(4).is_none_or(|m| m.picture.is_none() && m.duration.is_none()));
    // A duration typed on the still is told at once.
    s.take_outbound();
    let request = s.request_id();
    let kind = still_cue(3, &png, Some(2.5)).kind;
    s.send(ClientMessage::Command {
        id: request,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(3),
            property: openlab_core::CueProperty::Kind { value: kind },
        }),
        coalesce: None,
    });
    s.run(BLOCK);
    let changed = s.control().snapshot().media_durations;
    assert_eq!(
        changed
            .iter()
            .find(|m| m.cue == id(3))
            .and_then(|m| m.duration),
        Some(2.5)
    );
}

/// Files whose picture probe is held back until released (`gated_probe`).
static GATED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
static GATE_OPENED: std::sync::Condvar = std::sync::Condvar::new();

/// The real probe, held while its file is in `GATED` (bounded by `GATE_LIMIT`).
fn gated_probe(path: &Path) -> Result<ProbeReport, MediaError> {
    let mut gated = GATED.lock().unwrap();
    // A hang guard: at most `GATE_LIMIT` in waits of 50 ms.
    let mut rounds = GATE_LIMIT.as_millis() / 50;
    while gated.iter().any(|p| p == path) && rounds > 0 {
        rounds -= 1;
        gated = GATE_OPENED
            .wait_timeout(gated, Duration::from_millis(50))
            .unwrap()
            .0;
    }
    drop(gated);
    probe(path)
}

fn release_probe(path: &Path) {
    GATED.lock().unwrap().retain(|p| p != path);
    GATE_OPENED.notify_all();
}

/// A show like `video_show_of` whose picture probes go through `gated_probe`.
fn gated_video_show(cues: Vec<Cue>) -> OfflineShow {
    gated_video_show_of(workspace(cues))
}

/// As `gated_video_show`, of a whole workspace.
fn gated_video_show_of(ws: Workspace) -> OfflineShow {
    gated_video_show_host(ws, |_| {})
}

/// As `gated_video_show_of`, its stage host set up by `host` too.
fn gated_video_show_host(ws: Workspace, host: impl FnOnce(&mut StageHostConfig)) -> OfflineShow {
    gated_video_show_config(ws, host, |_| {})
}

/// As `gated_video_show_host`, its engine set up by `tweak` too.
fn gated_video_show_config(
    mut ws: Workspace,
    host: impl FnOnce(&mut StageHostConfig),
    tweak: impl FnOnce(&mut ControlConfig),
) -> OfflineShow {
    let mut stage = Stage::new(stage_id(), "Stage 1", 1920, 1080);
    stage.keep_black = true;
    set_stages(&mut ws, vec![stage]);
    let mut c: ControlConfig = config(&ws);
    slow_media_ok(&mut c);
    let mut h = test_stage_host(&[]);
    host(&mut h);
    c.stage_host = Some(h);
    c.picture_probe = Some(gated_probe);
    tweak(&mut c);
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_stages();
    // The files' probes are answered too: the tests read what they found.
    s.settle_media();
    s
}

/// Sets cue `n`'s file.
fn set_media(s: &mut OfflineShow, n: u128, file: &Path) {
    let request = s.request_id();
    s.send(ClientMessage::Command {
        id: request,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(n),
            property: openlab_core::CueProperty::Media {
                value: Some(MediaRef::new(file.to_str().unwrap())),
            },
        }),
        coalesce: None,
    });
}

/// A still with a 2 s duration whose GO waited 1 s for its file's probe, shown 0.5 s, paused
/// 1 s and resumed: it stays up for the 1.5 s it has left, its auto-follow fires then and not
/// before, and its remaining time after the resume counts down from 1.5 s.
#[test]
fn a_still_whose_go_was_held_keeps_its_whole_duration_over_a_pause_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let a = make(dir.path(), "a.png", "png", None);
    let b = make(dir.path(), "b.png", "png", None);
    let mut first = still_cue(1, &a, Some(2.0));
    first.continue_mode = openlab_core::ContinueMode::AutoFollow;
    let mut s = gated_video_show(vec![first, still_cue(2, &a, None)]);
    GATED.lock().unwrap().push(b.clone());
    set_media(&mut s, 1, &b);
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.0));
    expect_state(&s, 1, CueState::Running, "held by its probe");
    release_probe(&b);
    s.settle_media();
    let released = s.now();
    run_to(&mut s, released + samples(0.5));
    assert_eq!(shown(&mut s), Some(0), "the still is up");
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    run_to(&mut s, paused + samples(1.0));
    expect_state(&s, 1, CueState::Paused, "paused");
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let (elapsed, remaining, _) =
        progress_at(&mut s, 1, resumed + samples(0.5)).expect("progress after the resume");
    let remaining = remaining.expect("a still with a duration has an end");
    assert!(
        (elapsed - 1.0).abs() <= 0.1 && (remaining - 1.0).abs() <= 0.1,
        "0.5 s after the resume: {elapsed} s elapsed, {remaining} s left"
    );
    // 0.5 s shown before the pause: 1.5 s of its 2 s are left after the resume.
    run_to(&mut s, resumed + samples(1.3));
    expect_state(&s, 1, CueState::Running, "1.3 s after the resume");
    expect_state(&s, 2, CueState::Idle, "its auto-follow not yet");
    run_to(&mut s, resumed + samples(1.7));
    expect_state(&s, 1, CueState::Idle, "its 2 s shown");
    expect_state(&s, 2, CueState::Running, "its auto-follow fired");
}

/// GO on a Video cue whose new file is still being probed waits for the probe, as an Audio
/// cue does: it is not broken, the operator is told it waits, and the picture starts (late,
/// from its first frame) when the file is known to play. A file whose probe then fails breaks
/// the cue.
#[test]
fn go_on_a_video_cue_whose_file_is_being_probed_waits_and_then_plays() {
    let dir = tempfile::tempdir().unwrap();
    let a = movie!(dir.path(), "a.mov", (50, 25));
    let b = movie!(dir.path(), "b.mov", (50, 25));
    let gif = dir.path().join("bad.gif");
    std::fs::write(&gif, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").unwrap();
    let mut s = gated_video_show(vec![video_cue(1, Some(&a)), video_cue(2, Some(&a))]);
    assert_eq!(problems(&s, 1), vec![]);
    GATED.lock().unwrap().extend([b.clone(), gif.clone()]);
    set_media(&mut s, 1, &b);
    set_media(&mut s, 2, &gif);
    s.take_outbound();
    let at = go(&mut s);
    start(&mut s, 2);
    s.run(samples(1.0));
    expect_state(&s, 1, CueState::Running, "waits, not broken");
    expect_state(&s, 2, CueState::Running, "");
    assert!(notices(&mut s).iter().any(|c| c == "probe_wait"));
    assert_eq!(
        shown(&mut s),
        None,
        "nothing on stage before the file is read"
    );
    release_probe(&b);
    release_probe(&gif);
    s.settle_media();
    let released = s.now();
    expect_state(&s, 1, CueState::Running, "");
    assert_eq!(
        state(&s, 2),
        CueState::Broken,
        "a file that does not play breaks it"
    );
    run_to(&mut s, released + samples(0.5));
    let played = (s.now() - released) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the picture plays once its file is read");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played} s");
    // Its whole length from the late start.
    run_to(&mut s, released + samples(1.9));
    expect_state(&s, 1, CueState::Running, "");
    run_to(&mut s, released + samples(2.1));
    expect_state(&s, 1, CueState::Idle, "");
    assert!(s.now() > at);
}

/// A start held by its file's probe fails after the hold limit (sample time) with a notice,
/// as an Audio cue's does.
#[test]
fn a_video_start_held_by_its_probe_fails_after_the_hold_limit() {
    let dir = tempfile::tempdir().unwrap();
    let a = movie!(dir.path(), "a.mov", (50, 25));
    let b = movie!(dir.path(), "b.mov", (50, 25));
    let mut s = gated_video_show(vec![video_cue(1, Some(&a))]);
    GATED.lock().unwrap().push(b.clone());
    set_media(&mut s, 1, &b);
    let at = go(&mut s);
    run_to(&mut s, at + samples(4.9));
    expect_state(&s, 1, CueState::Running, "");
    s.take_outbound();
    run_to(&mut s, at + samples(5.1));
    expect_state(&s, 1, CueState::Broken, "");
    assert!(notices(&mut s).iter().any(|c| c == "probe_timeout"));
    release_probe(&b);
    s.settle_media();
    assert_eq!(
        s.control().pictures_live(),
        0,
        "nothing put up after the limit"
    );
}

/// A start waiting for its probe can be paused (the answer then loads the picture without
/// showing it, and resume plays it) or stopped (nothing goes up when the answer comes).
#[test]
fn a_video_start_waiting_for_its_probe_can_be_paused_resumed_and_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let a = movie!(dir.path(), "a.mov", (50, 25));
    let b = movie!(dir.path(), "b.mov", (50, 25));
    let c = movie!(dir.path(), "c.mov", (50, 25));
    let mut s = gated_video_show(vec![video_cue(1, Some(&a)), video_cue(2, Some(&a))]);
    GATED.lock().unwrap().extend([b.clone(), c.clone()]);
    set_media(&mut s, 1, &b);
    set_media(&mut s, 2, &c);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(BLOCK);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Paused, "");
    expect_state(&s, 2, CueState::Idle, "");
    release_probe(&b);
    release_probe(&c);
    s.settle_media();
    s.run(samples(0.5));
    assert_eq!(
        s.control().pictures_live(),
        1,
        "only the paused cue's picture"
    );
    assert_eq!(shown(&mut s), None, "paused before it ever played");
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.5));
    let now = on_stage(&mut s, "plays on resume");
    assert!(now.abs_diff(frame_at(0.5)) <= 1, "{now}");
}

/// Relink finds a Video cue's moved file like an Audio cue's: the cue points at it, the file
/// is probed, the missing mark goes, and GO shows the picture.
#[test]
fn relink_finds_a_video_cues_moved_file_and_it_plays() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let moved = movie!(&lib, "clip.mov", (50, 25));
    let gone = dir.path().join("gone").join("clip.mov");
    let mut s = video_show(vec![video_cue(1, Some(&gone))]);
    assert!(matches!(
        problems(&s, 1).as_slice(),
        [CueProblem::MediaMissing { .. }]
    ));
    let id_ = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id: id_,
        request: Request::Relink {
            folder: lib.to_str().unwrap().into(),
            preview: false,
        },
    });
    let relinked = replies.iter().find_map(|m| match m {
        ServerMessage::Result {
            outcome: Outcome::Ok(body),
            ..
        } => match &body.data {
            Some(ResultData::Relink(report)) => Some(report.relinked),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(relinked, Some(1), "{replies:?}");
    let media = openlab_core::media_of_cues(s.control().workspace());
    assert_eq!(
        std::fs::canonicalize(media[0].1.as_str()).unwrap(),
        std::fs::canonicalize(&moved).unwrap()
    );
    s.settle_media();
    assert_eq!(problems(&s, 1), vec![]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    let now = on_stage(&mut s, "the relinked picture plays");
    assert!(now.abs_diff(frame_at(0.5)) <= 1, "{now}");
}

/// A paused picture comes back, on its held frame, when the stage host is relaunched.
#[test]
fn a_paused_picture_is_shown_again_when_the_stage_host_is_relaunched() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (250, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(BLOCK);
    let held = on_stage(&mut s, "a frame while paused");
    kill_stage_host(&mut s);
    s.run(samples(1.0));
    expect_state(&s, 1, CueState::Paused, "");
    assert_eq!(shown(&mut s), Some(held), "the held frame is back");
}

/// Kills the stage host with SIGKILL and waits until its replacement has its stages.
fn kill_stage_host(s: &mut OfflineShow) {
    let pid = s.control().stage_host_pid().unwrap();
    process::kill(pid);
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != pid)));
    s.settle_stages();
}

/// A movie paused, resumed, then stopped with a long fade: a stage host relaunched during the
/// fade shows the frame the cue is at (its pause counted), fading on to the stop's end.
#[test]
fn a_stage_host_relaunched_during_a_stop_fade_after_a_pause_shows_the_frame_the_cue_is_at() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (75, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.5));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.2));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: Some(openlab_core::FadeSpec {
            duration: 3.0,
            curve: openlab_core::FadeCurve::Linear,
        }),
    });
    s.run(BLOCK);
    kill_stage_host(&mut s);
    run_to(&mut s, resumed + samples(0.5));
    expect_state(&s, 1, CueState::Stopping, "fading out");
    let played = (paused - at + s.now() - resumed) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "after the relaunch");
    assert!(
        now.abs_diff(frame_at(played)) <= 1,
        "frame {now} after {played} s of play"
    );
    run_to(&mut s, resumed + samples(3.2) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "the fade is over");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().pictures_live(), 0);
}

/// A movie held at its last frame (hold at end) is shown on that frame again by a relaunched
/// stage host, and its cue stays active.
#[test]
fn a_stage_host_relaunched_while_a_movie_holds_its_last_frame_shows_that_frame() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let held = timed_cue(1, &movie, |t| {
        t.end_time = Some(1.2);
        t.hold_at_end = true;
    });
    let mut s = video_show(vec![held]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.5));
    assert_eq!(shown(&mut s), Some(29), "held at its last frame");
    kill_stage_host(&mut s);
    s.run(samples(0.5));
    expect_state(&s, 1, CueState::Running, "held at its end");
    assert_eq!(shown(&mut s), Some(29), "the last frame is back");
}

/// The stage host's media limits measured on a clock the test moves (`advance_stage_media_clock`,
/// and each slow-decode frame), never on real time: a picture fails only when the test moves
/// that clock past a limit, however slow the machine. The limits given apply to the files a
/// fault switch names; every other file gets `GOOD_MEDIA_LIMITS`.
const HAND_LIMITS: [&str; 3] = ["--media-limits", "400,400", "--media-clock-by-hand"];

/// A copy of a good movie under a name that makes the test-support decoder hang or crash.
fn faulty(dir: &Path, good: &Path, fault: &str) -> PathBuf {
    let path = dir.join(format!("{fault}.mov"));
    std::fs::copy(good, &path).unwrap();
    path
}

/// Waits (bounded, ticking) until cue `n` is broken.
fn wait_broken(s: &mut OfflineShow, n: u128) -> bool {
    s.wait_for(|c| c.engine().state(id(n)) == CueState::Broken)
}

/// A picture whose file's open hangs (a stalled volume) holds up nothing else: the stage host
/// keeps answering (it is not killed and relaunched), its keep-black stage stays black, another
/// picture plays on it, and only the hung cue breaks, with the reason.
#[test]
fn a_picture_whose_open_hangs_fails_alone_and_the_stage_host_answers() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let hung = faulty(dir.path(), &good, "openlab-test-hang-open");
    let ws = workspace(vec![video_cue(1, Some(&good)), video_cue(2, Some(&hung))]);
    let mut s = video_show_args(ws, &HAND_LIMITS);
    let pid = s.control().stage_host_pid().unwrap();
    // The hung open's start never stops waiting: the clock moves on meanwhile, as live.
    s.wait_for_pictures(false);
    s.take_outbound();
    start(&mut s, 2);
    s.run(BLOCK);
    let (frame, colours) = probe_at(&mut s, &[[0.5, 0.5]]);
    assert_eq!(frame, None, "nothing drawn for the hung picture");
    assert_eq!(
        colours,
        vec![[0, 0, 0, 255]],
        "the keep-black stage is black"
    );
    let at = start(&mut s, 1);
    // The other picture opens before the clock moves on: it starts on its sample.
    assert!(s.wait_for(|c| c.pictures_waiting() == 1));
    run_to(&mut s, at + samples(0.5));
    let now = on_stage(&mut s, "the other picture plays");
    assert!(now.abs_diff(frame_at(0.5)) <= 1, "{now}");
    assert_eq!(
        state(&s, 2),
        CueState::Running,
        "not failed before its limit"
    );
    // Past the open's limit.
    s.control().advance_stage_media_clock(500);
    assert!(wait_broken(&mut s, 2), "the hung cue breaks");
    assert_eq!(
        s.control().engine().broken_reason(id(2)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    let texts = notice_texts(&mut s);
    assert!(
        texts.iter().any(|(c, t)| c == "video_decode_failed"
            && t.contains("to open (reading the movie's tracks)")),
        "{texts:?}"
    );
    expect_state(&s, 1, CueState::Running, "the other cue plays on");
    assert_eq!(
        s.control().stage_host_pid(),
        Some(pid),
        "never killed as hung"
    );
}

/// A picture whose frame decode hangs, and hangs again in the movie opened again, fails alone
/// after the frame limit; the stage host keeps running and answering.
#[test]
fn a_picture_whose_decode_hangs_fails_alone() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let hung = faulty(dir.path(), &good, "openlab-test-hang-decode");
    let ws = workspace(vec![video_cue(1, Some(&good)), video_cue(2, Some(&hung))]);
    let mut s = video_show_args(ws, &HAND_LIMITS);
    let pid = s.control().stage_host_pid().unwrap();
    // Both opened ahead (standing by), so both start on their GO's sample in that order.
    assert!(
        s.wait_for(|c| c.pictures_primed() == (2, 2)),
        "{}",
        seen(&s)
    );
    // The hung one first, so the good one is drawn over it.
    start(&mut s, 2);
    let at = start(&mut s, 1);
    // Both open (the hung one hangs only at the frames after its open).
    assert!(s.wait_for(|c| c.pictures_opened() == 2));
    s.take_outbound();
    run_to(&mut s, at + samples(0.5));
    // Drawing asks the hung decoder for a frame.
    let now = on_stage(&mut s, "the good picture is drawn");
    assert!(now.abs_diff(frame_at(0.5)) <= 1, "{now}");
    assert_eq!(
        state(&s, 2),
        CueState::Running,
        "not failed before its limit"
    );
    // Past half the frame limit with no frame read: the movie is opened again, once.
    s.control().advance_stage_media_clock(250);
    assert!(
        s.wait_for(|c| reopened(c).len() == 1),
        "not opened again\n{}",
        seen(&s)
    );
    expect_state(&s, 2, CueState::Running, "its movie opened again");
    // It hangs again: past the frame limit it fails.
    s.control().advance_stage_media_clock(250);
    s.control().advance_stage_media_clock(250);
    assert!(wait_broken(&mut s, 2), "the hung cue breaks");
    assert_eq!(reopened(s.control()).len(), 1);
    let texts = notice_texts(&mut s);
    assert!(
        texts
            .iter()
            .any(|(c, t)| c == "video_decode_failed" && t.contains("to decode")),
        "{texts:?}"
    );
    expect_state(&s, 1, CueState::Running, "");
    assert_eq!(s.control().stage_host_pid(), Some(pid));
}

/// A decoder standing still in a movie exported again meanwhile: what is there now is not put
/// beside the old movie's sound; the cue waits for its decoder and breaks at the frame limit.
#[test]
fn a_decoder_standing_still_never_gives_way_to_another_movie_put_in_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let hung = faulty(dir.path(), &good, "openlab-test-hang-decode");
    // A movie of its own, not the one `hung` is a copy of: Windows tells files apart by their
    // times and length, which a copy put over its copy can keep.
    let new = movie!(dir.path(), "new.mov", (100, 50));
    let mut s = video_show_args(workspace(vec![video_cue(1, Some(&hung))]), &HAND_LIMITS);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    on_stage(&mut s, "its first frame");
    let id = || FileId::of(&std::fs::metadata(&hung).unwrap());
    let before = id();
    export_over(&new, &hung, false);
    assert_ne!(id(), before, "the system tells the two movies apart");
    s.control().advance_stage_media_clock(250);
    for _ in 0..5 {
        on_stage(&mut s, "its first frame stays up");
    }
    expect_state(&s, 1, CueState::Running, "not at its limit");
    s.control().advance_stage_media_clock(250);
    assert!(
        wait_broken(&mut s, 1),
        "the cue breaks at the limit\n{}",
        seen(&s)
    );
    assert_eq!(reopened(s.control()), Vec::<String>::new());
}

/// Draws stage 1 (a probe) and, if that stopped the stage host, waits for the next one; the
/// stage host pids seen are kept in `pids`.
fn probe_through_crashes(s: &mut OfflineShow, pids: &mut Vec<u32>) {
    let id_ = s.request_id();
    s.send_until(
        ClientMessage::Request {
            id: id_,
            request: Request::StageProbe {
                stage: stage_id(),
                points: vec![[0.5, 0.5]],
            },
        },
        |c| c.stages_settled(),
    );
    s.settle_stages();
    if let Some(pid) = s.control().stage_host_pid()
        && pids.last() != Some(&pid)
    {
        pids.push(pid);
    }
}

/// Plays on through stage host crashes, drawing the stage every quarter second (so pictures
/// are decoded), until cue `n` is broken; the stage host pids seen are in `pids`.
fn play_until_broken(s: &mut OfflineShow, n: u128, pids: &mut Vec<u32>) -> bool {
    for _ in 0..120 {
        if state(s, n) == CueState::Broken {
            return true;
        }
        probe_through_crashes(s, pids);
        s.run(samples(0.25));
        s.wait_for(|c| c.stages_settled());
    }
    state(s, n) == CueState::Broken
}

/// After a run of crashes: the stage host stays up for `seconds` more of playing, drawing
/// every quarter second.
fn stays_up(s: &mut OfflineShow, seconds: f64) {
    let pid = s.control().stage_host_pid();
    let until = s.now() + samples(seconds);
    while s.now() < until {
        shown(s);
        s.run(samples(0.25));
    }
    assert_eq!(
        s.control().stage_host_pid(),
        pid,
        "the stage host crashed again"
    );
}

/// A file that crashes the stage host as it opens (its first frame decoded) while a good movie
/// plays is isolated: the two are held back and tried one at a time, so only the bad file's cue
/// breaks, and the good movie comes back in step and plays on.
#[test]
fn a_picture_that_crashes_the_stage_host_as_it_opens_breaks_only_its_cue() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-open");
    let ws = workspace(vec![video_cue(1, Some(&good)), video_cue(2, Some(&bomb))]);
    let mut s = video_show_of(ws);
    // Standing by, the bad file is opened ahead after cue 1's: it crashes the stage host twice,
    // alone, and is not opened ahead again.
    assert!(
        s.wait_for(|c| stage_host_stops(c) == 2
            && c.stage_host_pid().is_some()
            && c.pictures_primed() == (1, 1)),
        "{}",
        seen(&s)
    );
    s.settle_stages();
    let mut pids = vec![s.control().stage_host_pid().unwrap()];
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.2));
    on_stage(&mut s, "cue 1 shown");
    start(&mut s, 2);
    assert!(play_until_broken(&mut s, 2, &mut pids), "{pids:?}");
    stays_up(&mut s, 6.0);
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the good picture is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
    expect_state(&s, 1, CueState::Running, "");
}

/// A movie that crashes the stage host decoding a frame after its open, while a good movie
/// plays: both are suspects, so after a second crash they are tried one at a time, and only
/// the crashing one's cue breaks.
#[test]
fn of_two_movies_playing_only_the_one_crashing_the_stage_host_breaks() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-decode");
    let ws = workspace(vec![video_cue(1, Some(&good)), video_cue(2, Some(&bomb))]);
    let mut s = video_show_of(ws);
    let mut pids = vec![s.control().stage_host_pid().unwrap()];
    // The bomb first, so the good movie is drawn on top and its frame read.
    start(&mut s, 2);
    let at = start(&mut s, 1);
    s.wait_for(|c| c.pictures_opened() == 2);
    assert!(play_until_broken(&mut s, 2, &mut pids), "{pids:?}");
    stays_up(&mut s, 6.0);
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the good picture is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
    expect_state(&s, 1, CueState::Running, "");
}

/// A stage host killed from outside, or by the supervisor for not answering, has not crashed:
/// each time, every picture (a movie and a still) comes back on the next one. At the restart
/// limit (5 starts within a minute of the supervisor's clock) video output pauses, the cues
/// running on, and after the retry time it starts again with the pictures shown.
#[test]
fn pictures_come_back_after_kills_and_after_the_pause_at_the_restart_limit() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (1500, 25));
    let png = make(dir.path(), "card.png", "png", None);
    let ws = workspace(vec![still_cue(1, &png, None), video_cue(2, Some(&movie))]);
    let hand = HandClock::new();
    let mut s = video_show_host(ws, &[], |host| {
        hand.drive(host);
        host.answer_within = Duration::from_secs(5);
        host.max_restarts = 5;
        host.restart_window = Duration::from_secs(60);
        host.retry_after = Duration::from_secs(30);
    });
    start(&mut s, 1);
    let at = start(&mut s, 2);
    s.run(BLOCK);
    let back = |s: &mut OfflineShow, round: &str| {
        s.settle_stages();
        s.run(samples(0.5));
        expect_state(s, 1, CueState::Running, "{round}");
        expect_state(s, 2, CueState::Running, "{round}");
        let played = (s.now() - at) as f64 / f64::from(RATE);
        let now = on_stage(s, "the movie is back");
        assert!(
            now.abs_diff(frame_at(played)) <= 1,
            "{round}: {now} at {played}"
        );
    };
    let kill = |s: &mut OfflineShow| {
        let pid = s.control().stage_host_pid().unwrap();
        process::kill(pid);
        pid
    };
    // Four stops: two kills from outside, two hangs the supervisor kills.
    for round in 0..4 {
        let pid = if round % 2 == 0 {
            kill(&mut s)
        } else {
            hand.hang_until_killed(&mut s, 5)
        };
        assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != pid)));
        back(&mut s, &format!("round {round}"));
    }
    // A fifth stop within the minute: video output pauses; the cues run on.
    let pid = kill(&mut s);
    assert!(s.wait_for(|c| c.stage_host_pid().is_none_or(|p| p != pid)));
    s.run(samples(0.5));
    assert_eq!(s.control().stage_host_pid(), None, "paused, not restarted");
    expect_state(&s, 2, CueState::Running, "");
    assert_eq!(s.control().pictures_live(), 2);
    // After the retry time it starts again, with the pictures.
    hand.advance(&mut s, 31);
    assert!(s.wait_for(|c| c.stage_host_pid().is_some()));
    back(&mut s, "after the pause");
    assert_eq!(s.control().pictures_live(), 2);
}

/// A movie that crashes the stage host decoding a frame after its open, playing alone, is
/// sent again once; at a second crash it is the only picture that was decoding both times, so
/// its cue breaks; video output carries on: the next stage host stays up and the next GO
/// plays.
#[test]
fn a_picture_that_crashes_the_stage_host_twice_is_not_sent_a_third_time() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-decode");
    let mut s = video_show(vec![video_cue(1, Some(&bomb)), video_cue(2, Some(&good))]);
    let mut pids = vec![s.control().stage_host_pid().unwrap()];
    start(&mut s, 1);
    s.run(BLOCK);
    for _ in 0..4 {
        if state(&s, 1) == CueState::Broken {
            break;
        }
        // Open on this stage host (its first frame decoded), so only a frame after it crashes.
        s.wait_for(|c| c.pictures_opened() == 1);
        probe_through_crashes(&mut s, &mut pids);
        s.run(BLOCK);
    }
    expect_state(&s, 1, CueState::Broken, "{pids:?}");
    assert_eq!(
        pids.len(),
        3,
        "two crashes, then a stage host that stays: {pids:?}"
    );
    s.take_outbound();
    let at = start(&mut s, 2);
    // Its file open on the stage host before it is drawn (not the probe's own wait for it).
    assert!(
        s.wait_for(|c| c.pictures_opened() == 1),
        "the next cue's file never opened"
    );
    run_to(&mut s, at + samples(0.5));
    let shown_now = shown(&mut s);
    if shown_now.is_none() {
        // Say what the engine saw, so a failure on a CI runner can be read from its log.
        let logs: Vec<String> = s
            .take_outbound()
            .iter()
            .filter_map(|m| match m {
                ServerMessage::Log { message, .. } => Some(message.clone()),
                ServerMessage::LogEntry { entry, .. } => Some(entry.message.clone()),
                _ => None,
            })
            .collect();
        panic!(
            "the next cue shows nothing: stage hosts {pids:?}, pictures up {}, opened {}, \
             cue 2 {:?}, log {logs:?}",
            s.control().pictures_live(),
            s.control().pictures_opened(),
            state(&s, 2)
        );
    }
    let now = shown_now.expect("the next cue plays");
    assert!(now.abs_diff(frame_at(0.5)) <= 1, "{now}");
    assert_eq!(s.control().stage_host_pid(), pids.last().copied());
}

/// A still with more pixels than a picture may have (its file swapped after the probe passed)
/// is refused by the stage host before it allocates the picture: only its cue breaks, with
/// the reason.
#[test]
fn a_still_too_large_to_hold_is_refused_by_the_stage_host() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let huge = make(dir.path(), "huge.png", "huge-png", None);
    // Not opened ahead: the file is swapped under the cue with no media watch to see it, and a
    // picture opened ahead would show what it opened.
    let mut s = video_show_config(
        workspace(vec![still_cue(1, &png, None)]),
        &[],
        |_| {},
        |c| c.prime_cues = 0,
    );
    let pid = s.control().stage_host_pid().unwrap();
    std::fs::rename(&huge, &png).unwrap();
    s.take_outbound();
    start(&mut s, 1);
    s.run(BLOCK);
    shown(&mut s);
    assert!(wait_broken(&mut s, 1));
    let texts = notice_texts(&mut s);
    assert!(
        texts
            .iter()
            .any(|(c, t)| c == "video_decode_failed" && t.contains("16384 x 8192")),
        "{texts:?}"
    );
    assert_eq!(s.control().stage_host_pid(), Some(pid));
}

/// Cue `n`'s last progress item since the last call: (elapsed, remaining, position).
fn progress_of(s: &mut OfflineShow, n: u128) -> Option<(f64, Option<f64>, Option<f64>)> {
    s.take_outbound()
        .into_iter()
        .filter_map(|m| match m {
            ServerMessage::Progress { items, .. } => items.into_iter().find(|i| i.cue == id(n)),
            _ => None,
        })
        .next_back()
        .map(|i| (i.elapsed, i.remaining, i.position))
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.05
}

/// Runs to `until` and returns cue `n`'s last progress item, read from the last tenth of a
/// second only (progress is dropped for a client that does not keep up).
fn progress_at(
    s: &mut OfflineShow,
    n: u128,
    until: u64,
) -> Option<(f64, Option<f64>, Option<f64>)> {
    run_to(s, until.saturating_sub(samples(0.1)));
    s.take_outbound();
    run_to(s, until);
    progress_of(s, n)
}

/// Clients are told a running Video cue's progress, as an Audio cue's: elapsed on the engine
/// clock from its start with the time left of its movie, held while paused, on from there when
/// resumed, from the load-to-time point when loaded there; a still with no duration counts up
/// with no end.
#[test]
fn clients_are_told_a_video_cues_progress_playing_paused_resumed_and_loaded_to_time() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![video_cue(1, Some(&movie)), still_cue(2, &png, None)]);
    let at = start(&mut s, 1);
    let (elapsed, remaining, position) =
        progress_at(&mut s, 1, at + samples(1.0)).expect("playing");
    assert!(near(elapsed, 1.0), "{elapsed}");
    assert!(near(remaining.unwrap(), 3.0), "{remaining:?}");
    assert!(near(position.unwrap(), elapsed));
    s.transport(TransportAction::Pause { cue: id(1) });
    let now = s.now();
    // A tenth of a second: at least one report period, wherever its phase.
    let paused = progress_at(&mut s, 1, now + samples(0.1))
        .expect("paused")
        .0;
    let (still_paused, _, _) =
        progress_at(&mut s, 1, now + samples(1.0)).expect("still told while paused");
    assert!(
        (still_paused - paused).abs() < 1e-9,
        "{still_paused} {paused}"
    );
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let (on, left, _) = progress_at(&mut s, 1, resumed + samples(0.5)).expect("resumed");
    assert!(near(on, paused + 0.5), "{on} after {paused}");
    assert!(near(left.unwrap(), 4.0 - on));
    // Load to time, then GO: counts from there.
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 2.5,
    });
    s.run(BLOCK);
    let at = start(&mut s, 1);
    let (from_there, left, _) = progress_at(&mut s, 1, at + samples(0.5)).expect("loaded to time");
    assert!(near(from_there, 3.0), "{from_there}");
    assert!(near(left.unwrap(), 1.0));
    // A still with no duration: elapsed with no end and no file position.
    let at = start(&mut s, 2);
    let (shown_for, end, position) = progress_at(&mut s, 2, at + samples(0.5)).expect("the still");
    assert!(near(shown_for, 0.5), "{shown_for}");
    assert_eq!((end, position), (None, None));
}

/// A decoder slower than the frame limit allows for a whole catch-up, but making progress
/// frame by frame, keeps its picture up (the limit times a decoder that stopped, not one that
/// is slow): the picture shows the frames it gets to and its cue runs on. One that stops
/// decoding still fails alone (`a_picture_whose_decode_hangs_fails_alone`).
#[test]
fn a_slow_decoder_that_keeps_decoding_keeps_its_picture_up() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let slow = faulty(dir.path(), &good, "openlab-test-slow-decode");
    let ws = workspace(vec![video_cue(1, Some(&slow))]);
    // Each slow frame moves the media clock on 400 ms, a catch-up of a third of a second
    // (8 frames) 3.2 s, past the 2.5 s limit in all; no frame takes longer than 400 ms.
    let mut s = video_show_args(
        ws,
        &["--media-limits", "2500,2500", "--media-clock-by-hand"],
    );
    let at = start(&mut s, 1);
    s.take_outbound();
    for step in 1..=4 {
        let played = f64::from(step) * 0.33;
        run_to(&mut s, at + samples(played));
        let now = on_stage(&mut s, "the slow picture is drawn");
        assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
        expect_state(&s, 1, CueState::Running, "");
    }
    assert!(
        !notices(&mut s).iter().any(|c| c == "video_decode_failed"),
        "the slow picture was failed"
    );
    assert_eq!(s.control().pictures_live(), 1);
}

// Geometry (VID-04; QLab 5 manual pp. 212-214). The stage is 1920 x 1080; the test PNGs are
// made by `--make-test-media` (`wide-png`, `tall-png`, `alpha-png`, `tiny-png`).

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const YELLOW: [u8; 4] = [255, 255, 0, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// A still shown until stopped, with `geometry`.
fn placed_still(n: u128, file: &Path, geometry: VideoGeometry) -> Cue {
    let mut c = still_cue(n, file, None);
    if let CueKind::Video { geometry: g, .. } = &mut c.kind {
        *g = geometry;
    }
    c
}

/// Sets geometry fields of cue `n` as the app does (`kind_fields`), and lets the edit through;
/// the replies.
fn set_geometry(s: &mut OfflineShow, n: u128, fields: serde_json::Value) -> Vec<ServerMessage> {
    let request = s.request_id();
    let serde_json::Value::Object(value) = fields else {
        panic!("fields are an object");
    };
    let replies = s.send(ClientMessage::Command {
        id: request,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(n),
            property: openlab_core::CueProperty::KindFields { value },
        }),
        coalesce: None,
    });
    s.run(BLOCK);
    replies
}

/// An orientation as a kind field: `degrees` about `axis`.
fn turned(axis: openlab_core::Axis, degrees: f64) -> serde_json::Value {
    serde_json::to_value(openlab_core::Orientation::about_axis(axis, degrees)).unwrap()
}

fn colours(s: &mut OfflineShow, points: &[[f32; 2]]) -> Vec<[u8; 4]> {
    probe_at(s, points).1
}

fn style(name: &str) -> serde_json::Value {
    serde_json::json!({ "fill_style": name })
}

fn stretched(layer: u16) -> VideoGeometry {
    VideoGeometry {
        fill_style: openlab_core::FillStyle::Stretch,
        layer,
        ..VideoGeometry::default()
    }
}

/// Fill stage: fit shows the whole picture as large as the stage allows with its shape kept
/// (the stage's black beside it); fill covers the stage and cuts the overflow; stretch takes
/// the stage's shape. For a wide and a tall picture.
#[test]
fn geometry_tab_fill_stage_fit_fill_and_stretch() {
    let dir = tempfile::tempdir().unwrap();
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let tall = make(dir.path(), "tall.png", "tall-png", None);
    let mut s = video_show(vec![
        placed_still(1, &wide, VideoGeometry::default()),
        placed_still(2, &tall, VideoGeometry::default()),
    ]);
    // Wide (4:1, bands left to right) on a 16:9 stage. Fit: 1920 x 480, rows 300 to 780.
    start(&mut s, 1);
    s.run(samples(0.3));
    let pts = [[0.1, 0.1], [0.1, 0.5], [0.3, 0.5], [0.9, 0.5]];
    assert_eq!(colours(&mut s, &pts), vec![BLACK, RED, GREEN, YELLOW]);
    // Fill: 4320 wide from x -1200: x 0.1 falls in the second band.
    set_geometry(&mut s, 1, style("fill"));
    assert_eq!(colours(&mut s, &pts), vec![GREEN, GREEN, GREEN, BLUE]);
    // Stretch: the whole picture over the whole stage.
    set_geometry(&mut s, 1, style("stretch"));
    assert_eq!(colours(&mut s, &pts), vec![RED, RED, GREEN, YELLOW]);
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    // Tall (1:4, bands top to bottom). Fit: 270 x 1080 in the middle.
    start(&mut s, 2);
    s.run(samples(0.3));
    let pts = [[0.1, 0.6], [0.5, 0.1], [0.5, 0.3], [0.5, 0.9]];
    assert_eq!(colours(&mut s, &pts), vec![BLACK, RED, GREEN, YELLOW]);
    // Fill: 7680 high from y -3300: y 0.1 falls in the second band.
    set_geometry(&mut s, 2, style("fill"));
    assert_eq!(colours(&mut s, &pts), vec![BLUE, GREEN, GREEN, BLUE]);
    set_geometry(&mut s, 2, style("stretch"));
    assert_eq!(colours(&mut s, &pts), vec![BLUE, RED, GREEN, YELLOW]);
}

/// Custom: the picture at its own pixel size in the middle of the stage; moved, scaled about
/// its anchor, rotated, cropped.
#[test]
fn geometry_tab_custom_mode_with_position_scale_rotation_crop_and_anchor() {
    let dir = tempfile::tempdir().unwrap();
    // 400 x 100, bands of 100 px (red, green, blue, yellow): on the stage x 760 to 1160, y 490
    // to 590.
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let custom = VideoGeometry {
        fill_stage: false,
        ..VideoGeometry::default()
    };
    let mut s = video_show(vec![placed_still(1, &wide, custom)]);
    go(&mut s);
    s.run(samples(0.3));
    let x = |px: f32| px / 1920.0;
    let y = |px: f32| px / 1080.0;
    let row = |py: f32| [[x(700.0), y(py)], [x(810.0), y(py)], [x(1110.0), y(py)]];
    assert_eq!(colours(&mut s, &row(540.0)), vec![BLACK, RED, YELLOW]);
    assert_eq!(colours(&mut s, &[[0.5, y(470.0)]]), vec![BLACK]);
    // Moved 500 px right and 200 up.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"translation": {"x": 500, "y": 200}}),
    );
    assert_eq!(
        colours(&mut s, &[[x(810.0), y(540.0)], [x(1310.0), y(340.0)]]),
        vec![BLACK, RED]
    );
    // Scaled 2 x about the middle: 800 x 200, x 560 to 1360, y 440 to 640.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"translation": {"x": 0, "y": 0}, "scale": {"x": 2, "y": 2}}),
    );
    assert_eq!(
        colours(&mut s, &[[x(600.0), y(460.0)], [x(1340.0), y(620.0)]]),
        vec![RED, YELLOW]
    );
    // Half a turn: yellow now on the left.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"scale": {"x": 1, "y": 1},
            "orientation": turned(openlab_core::Axis::Z, 180.0)}),
    );
    assert_eq!(colours(&mut s, &row(540.0)), vec![BLACK, YELLOW, RED]);
    // A quarter turn about the middle of its left end: it stands up from there.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"orientation": turned(openlab_core::Axis::Z, 90.0),
            "anchor": {"x": -200, "y": 0}}),
    );
    assert_eq!(
        colours(
            &mut s,
            &[
                [x(760.0), y(530.0)],
                [x(760.0), y(200.0)],
                [x(1000.0), y(540.0)]
            ]
        ),
        vec![RED, YELLOW, BLACK]
    );
    // 100 px cropped off the left: the red band goes, the rest stays where it was.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"orientation": turned(openlab_core::Axis::Z, 0.0),
            "anchor": {"x": 0, "y": 0},
            "crop": {"top": 0, "bottom": 0, "left": 100, "right": 0}}),
    );
    assert_eq!(
        colours(&mut s, &[[x(810.0), y(540.0)], [x(900.0), y(540.0)]]),
        vec![BLACK, GREEN]
    );
}

/// A value changed while the cue plays reaches the stage at once, and the picture runs on
/// from where it was: it is not restarted.
#[test]
fn geometry_value_changed_while_the_cue_plays_follows_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let a = movie!(dir.path(), "a.mov", (100, 25));
    let mut s = video_show(vec![video_cue(1, Some(&a))]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.0));
    on_stage(&mut s, "playing");
    // Moved off the stage: nothing there.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"fill_stage": false, "translation": {"x": 5000, "y": 0}}),
    );
    assert_eq!(shown(&mut s), None, "moved off the stage at once");
    expect_state(&s, 1, CueState::Running, "still playing");
    // Back to filling the stage: the frame due now, not the first.
    run_to(&mut s, at + samples(2.0));
    set_geometry(&mut s, 1, serde_json::json!({"fill_stage": true}));
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let frame = on_stage(&mut s, "back on the stage");
    assert!(
        frame.abs_diff(frame_at(played)) <= 1,
        "{frame}: the frame at {played} s, not restarted"
    );
}

/// Opacity: at 100 % a picture's transparent pixels show what is below; at 50 % its opaque
/// pixels are mixed half over it; at 0 % it is not seen.
#[test]
fn geometry_opacity_blends_and_keeps_transparent_pixels_transparent() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let alpha = make(dir.path(), "alpha.png", "alpha-png", None);
    let mut s = video_show(vec![
        placed_still(1, &card, stretched(1)),
        placed_still(2, &alpha, stretched(2)),
    ]);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.3));
    // Bottom left: the red half over the card's blue; bottom right: transparent, the card's
    // yellow.
    let pts = [[0.25, 0.8], [0.75, 0.8]];
    assert_eq!(colours(&mut s, &pts), vec![RED, YELLOW]);
    set_geometry(&mut s, 2, serde_json::json!({"opacity": 0.5}));
    let read = colours(&mut s, &pts);
    let [r, g, b, _] = read[0];
    assert!(
        (120..=135).contains(&r) && g < 5 && (120..=135).contains(&b),
        "half red over blue: {read:?}"
    );
    assert_eq!(read[1], YELLOW);
    set_geometry(&mut s, 2, serde_json::json!({"opacity": 0}));
    assert_eq!(colours(&mut s, &pts), vec![BLUE, YELLOW]);
}

/// Layer: the higher layer is on top whatever the start order; on one layer the later-started
/// is on top (QLab 5 manual p. 213).
#[test]
fn geometry_layer_higher_on_top_and_on_one_layer_the_later_started() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    // At (0.3, 0.5) the card is red, the wide picture green.
    let point = [[0.3, 0.5]];
    let mut s = video_show(vec![
        placed_still(1, &card, stretched(10)),
        placed_still(2, &wide, stretched(5)),
    ]);
    start(&mut s, 1);
    s.run(samples(0.2));
    start(&mut s, 2);
    s.run(samples(0.2));
    assert_eq!(
        colours(&mut s, &point),
        vec![RED],
        "layer 10 over layer 5 started later"
    );
    set_geometry(&mut s, 2, serde_json::json!({"layer": 10}));
    assert_eq!(
        colours(&mut s, &point),
        vec![GREEN],
        "same layer: the later-started"
    );
    set_geometry(&mut s, 1, serde_json::json!({"layer": 11}));
    assert_eq!(colours(&mut s, &point), vec![RED], "raised while playing");
}

/// The smooth box off: a picture scaled up keeps hard pixel edges; on, its edges blend.
#[test]
fn geometry_smooth_off_keeps_hard_pixel_edges() {
    let dir = tempfile::tempdir().unwrap();
    let tiny = make(dir.path(), "tiny.png", "tiny-png", None);
    let hard = VideoGeometry {
        smooth: false,
        ..stretched(1)
    };
    let mut s = video_show(vec![placed_still(1, &tiny, hard)]);
    go(&mut s);
    s.run(samples(0.3));
    let pts = [[0.45, 0.5], [0.55, 0.5]];
    assert_eq!(colours(&mut s, &pts), vec![RED, BLUE]);
    set_geometry(&mut s, 1, serde_json::json!({"smooth": true}));
    let read = colours(&mut s, &pts);
    assert!(read[0][2] > 0 && read[1][0] > 0, "blended: {read:?}");
}

/// A geometry value out of range sent by a client is refused, the workspace keeps what it
/// had and the stage what it showed.
#[test]
fn geometry_values_outside_their_ranges_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![still_cue(1, &card, None)]);
    go(&mut s);
    s.run(samples(0.3));
    let before = s.control().workspace().clone();
    for fields in [
        serde_json::json!({"opacity": 1.5}),
        serde_json::json!({"layer": 1001}),
        serde_json::json!({"crop": {"top": -1, "bottom": 0, "left": 0, "right": 0}}),
        serde_json::json!({"orientation": {"w": 2, "x": 0, "y": 0, "z": 0}}),
        // The orientation is the stored form: a rotation in degrees is no field of it.
        serde_json::json!({"rotation": 40}),
    ] {
        let replies = set_geometry(&mut s, 1, fields.clone());
        assert!(
            replies.iter().any(|m| matches!(
                m,
                ServerMessage::Result {
                    outcome: Outcome::Error(e),
                    ..
                } if e.code == openlab_core::protocol::ErrorCode::CommandRefused
            )),
            "{fields} refused: {replies:?}"
        );
    }
    assert_eq!(s.control().workspace(), &before);
    assert_eq!(colours(&mut s, &[[0.25, 0.3]]), vec![RED]);
}

/// A geometry edited while the picture is up is kept when the stage host is relaunched: the
/// picture comes back placed as last edited, not as it was loaded.
#[test]
fn geometry_edited_while_up_survives_a_stage_host_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let mut s = video_show(vec![placed_still(1, &wide, stretched(1))]);
    go(&mut s);
    s.run(samples(0.3));
    let pts = [[0.1, 0.5], [0.9, 0.5]];
    assert_eq!(colours(&mut s, &pts), vec![RED, YELLOW]);
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"orientation": turned(openlab_core::Axis::Z, 180.0),
            "fill_stage": false}),
    );
    kill_stage_host(&mut s);
    s.run(samples(0.5));
    let x = |px: f32| px / 1920.0;
    // Custom, half a turn: 400 x 100 in the middle, yellow on the left.
    assert_eq!(
        colours(&mut s, &[[x(810.0), 0.5], [x(1110.0), 0.5], [0.1, 0.5]]),
        vec![YELLOW, RED, BLACK]
    );
}

/// A movie with its own alpha (ProRes 4444; the card's right half at half alpha, straight, as
/// the file holds it) over the stage's black: the opaque half shows its colour, the half-alpha
/// half its colour at half strength (255 x 128 / 255 = 128, by hand): not at full strength
/// (alpha ignored) and not at a quarter (multiplied twice).
#[test]
fn geometry_a_movies_own_alpha_blends_once_over_what_is_below() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "alpha.mov", (25, 25), "prores4444");
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    go(&mut s);
    s.run(samples(0.2));
    let read = colours(&mut s, &[[0.25, 0.3], [0.75, 0.3], [0.75, 0.8]]);
    let near = |c: [u8; 4], want: [u8; 3]| {
        c[..3]
            .iter()
            .zip(want)
            .all(|(got, want)| got.abs_diff(want) <= 6)
    };
    assert!(near(read[0], [255, 0, 0]), "opaque: {read:?}");
    assert!(
        near(read[1], [0, 128, 0]),
        "half green over black: {read:?}"
    );
    assert!(
        near(read[2], [128, 128, 0]),
        "half yellow over black: {read:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Time and loops (VID-07; QLab 5 manual p. 214). The movies are 25 fps
// test cards, so the barcode read back is the frame's number in the file.

/// A movie cue with its time and loops set by `edit`.
fn timed_cue(n: u128, movie: &Path, edit: impl Fn(&mut openlab_core::VideoTiming)) -> Cue {
    let mut c = video_cue(n, Some(movie));
    if let CueKind::Video { timing, .. } = &mut c.kind {
        edit(timing);
    }
    c
}

/// The lengths clients are told for cue `n` (the Duration column's): (trimmed pass, duration).
fn told_lengths(s: &OfflineShow, n: u128) -> (Option<f64>, Option<f64>) {
    let told = s.control().snapshot().media_durations;
    let m = told
        .iter()
        .find(|m| m.cue == id(n))
        .expect("the movie's lengths");
    (m.trimmed, m.duration)
}

/// The frames stage 1 shows from `from` to `to` seconds after `at`, every `step` seconds: a
/// stage that shows no frame at any of them (a black frame) fails the test there.
fn frames_between(s: &mut OfflineShow, at: u64, from: f64, to: f64, step: f64) -> Vec<u16> {
    let mut out = Vec::new();
    let mut t = from;
    while t <= to + 1e-9 {
        run_to(s, at + samples(t));
        out.push(on_stage(s, &format!("{t} s after GO")));
        t += step;
    }
    out
}

/// Start and end trims → GO plays only that range, and the Duration cell shows its length.
#[test]
fn start_and_end_trims_go_plays_only_that_range_and_the_duration_cell_shows_its_length() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
    })]);
    assert_eq!(told_lengths(&s, 1), (Some(0.8), Some(0.8)));
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(10), "the start trim's frame first");
    run_to(&mut s, at + samples(0.5));
    assert_eq!(shown(&mut s), Some(frame_at(0.9)));
    run_to(&mut s, at + samples(0.78));
    assert_eq!(
        shown(&mut s),
        Some(frame_at(1.18)),
        "the last frame before the end trim"
    );
    expect_state(&s, 1, CueState::Running, "inside the range");
    run_to(&mut s, at + samples(0.8) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "the range is played");
    assert_eq!(shown(&mut s), None);
    // An edit of the trims is told at once: the Duration cell follows.
    set_geometry(&mut s, 1, serde_json::json!({"end_time": 1.6}));
    assert_eq!(told_lengths(&s, 1), (Some(1.2), Some(1.2)));
}

/// A play count above one, and infinite loop → the range repeats without a black frame at the
/// seam; a Devamp cue ends the loop at the end of the pass.
#[test]
fn a_play_count_and_infinite_loop_repeat_the_range_without_a_black_frame_and_a_devamp_cue_ends_the_loop_at_the_end_of_the_pass()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    // Played three times: 0.4 to 1.2 s of the file, three passes, then the cue ends.
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.last_slice_play_count = 3.into();
    })]);
    assert_eq!(told_lengths(&s, 1), (Some(0.8), Some(2.4)));
    let at = go(&mut s);
    // Across the first seam a frame is up at every look: the pass's last frames, then the
    // range's first again.
    let seam = frames_between(&mut s, at, 0.74, 0.90, 0.04);
    assert_eq!(seam, vec![28, 29, 10, 11, 12], "across the seam");
    run_to(&mut s, at + samples(1.6) + samples(0.02));
    assert_eq!(shown(&mut s), Some(10), "the third pass");
    run_to(&mut s, at + samples(2.4) - samples(0.05));
    expect_state(&s, 1, CueState::Running, "in the third pass");
    run_to(&mut s, at + samples(2.4) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "three passes played");
    assert_eq!(shown(&mut s), None);

    // Infinite loop over 0.4 to 0.8 s, then 0.8 to 1.2 s once; a Devamp cue leaves the loop at
    // the end of the pass under way and the movie plays on into the next slice.
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let looping = timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
        t.last_slice_play_count = 1.into();
    });
    let mut s = video_show(vec![looping, devamp]);
    assert_eq!(told_lengths(&s, 1), (Some(0.8), None), "loops for ever");
    let at = start(&mut s, 1);
    // Many passes later it still loops, with a frame up across each seam.
    let seam = frames_between(&mut s, at, 4.34, 4.46, 0.04);
    assert_eq!(seam, vec![18, 19, 10, 11], "a seam ten passes in");
    expect_state(&s, 1, CueState::Running, "looping");
    // The Devamp cue a tenth of a second into a pass: the pass plays out, then the next slice.
    run_to(&mut s, at + samples(4.5));
    start(&mut s, 2);
    run_to(&mut s, at + samples(4.78));
    assert_eq!(shown(&mut s), Some(19), "the pass under way plays out");
    run_to(&mut s, at + samples(4.82));
    assert_eq!(shown(&mut s), Some(20), "into the slice after the loop");
    run_to(&mut s, at + samples(5.18));
    assert_eq!(shown(&mut s), Some(29));
    expect_state(&s, 1, CueState::Running, "in the last slice");
    run_to(&mut s, at + samples(5.2) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "the cue ends after the last slice");
    assert_eq!(shown(&mut s), None);
}

/// A Devamp cue set to stop the target when the slice ends: the loop's pass plays out and the
/// cue ends there, its picture gone.
#[test]
fn a_devamp_that_stops_its_target_ends_the_video_cue_at_the_end_of_the_pass() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let looping = timed_cue(1, &movie, |t| {
        t.end_time = Some(0.8);
        t.last_slice_play_count = 0.into();
    });
    let mut s = video_show(vec![looping, devamp]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2);
    run_to(&mut s, at + samples(1.58));
    assert_eq!(shown(&mut s), Some(19), "the second pass plays out");
    run_to(&mut s, at + samples(1.6) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped at the end of the pass");
    assert_eq!(shown(&mut s), None);
}

/// Cue 1 loops file 0 to 0.8 s for ever; Devamp cue 2 stops it at the end of the pass under
/// way, and with `start_next` starts cue 3 (a long Wait) then.
fn devamp_stop_show(movie: &Path, start_next: bool) -> OfflineShow {
    let looping = timed_cue(1, movie, |t| {
        t.end_time = Some(0.8);
        t.last_slice_play_count = 0.into();
    });
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: start_next,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let wait = cue(3, CueKind::Wait { duration: 5.0 });
    video_show(vec![looping, devamp, wait])
}

/// Paused while a devamp that stops it is pending, and kept paused past the sample the pass
/// would have ended on: the frame stays and the cue stays paused. The resume plays the rest
/// of the pass, the picture leaves when it ends, the cue ends then, and the Devamp cue starts
/// the next cue then.
#[test]
fn a_pause_past_a_pending_devamp_stop_holds_the_frame_and_the_resume_plays_the_pass_out() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = devamp_stop_show(&movie, true);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the pass under way ends at 1.6 s
    run_to(&mut s, at + samples(1.1));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(BLOCK);
    let held = on_stage(&mut s, "the frame held");
    let into_pass = (paused - at) as f64 / f64::from(RATE) - 0.8;
    assert!(held.abs_diff(frame_at(into_pass)) <= 1, "{held} held");
    run_to(&mut s, at + samples(2.4));
    expect_state(
        &s,
        1,
        CueState::Paused,
        "paused past the pass's planned end",
    );
    assert_eq!(shown(&mut s), Some(held), "the frame stays while paused");
    expect_state(&s, 3, CueState::Idle, "the loop is not left yet");
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let leaves = at + samples(1.6) + (resumed - paused);
    run_to(&mut s, resumed + samples(0.2));
    expect_state(&s, 1, CueState::Running, "after the resume");
    let now = on_stage(&mut s, "playing on after the resume");
    assert!(now.abs_diff(frame_at(into_pass + 0.2)) <= 1, "{now}");
    run_to(&mut s, leaves - samples(0.05));
    let now = on_stage(&mut s, "the end of the pass");
    assert!(now.abs_diff(frame_at(0.75)) <= 1, "{now}");
    expect_state(&s, 3, CueState::Idle, "the loop is not left yet");
    run_to(&mut s, leaves + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped at the end of the pass");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().pictures_live(), 0);
    expect_state(&s, 3, CueState::Running, "started as the loop was left");
}

/// A short pause before a pending devamp stop is reached moves the end of the pass by the
/// time paused: the pass plays out whole and the cue ends with its picture.
#[test]
fn a_short_pause_before_a_pending_devamp_stop_moves_the_end_by_the_time_paused() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = devamp_stop_show(&movie, false);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the pass under way ends at 1.6 s
    run_to(&mut s, at + samples(1.1));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.2));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let leaves = at + samples(1.6) + (resumed - paused);
    run_to(&mut s, at + samples(1.65));
    expect_state(
        &s,
        1,
        CueState::Running,
        "past the planned end, before the moved one",
    );
    on_stage(&mut s, "past the planned end, before the moved one");
    run_to(&mut s, leaves - samples(0.05));
    let now = on_stage(&mut s, "the end of the pass");
    assert!(now.abs_diff(frame_at(0.75)) <= 1, "{now}");
    run_to(&mut s, leaves + 2 * BLOCK);
    expect_state(
        &s,
        1,
        CueState::Idle,
        "stopped at the moved end of the pass",
    );
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().pictures_live(), 0);
}

/// With hold at end on, a devamp that stops the cue still ends it, and its picture, at the
/// end of the pass.
#[test]
fn a_devamp_stop_ends_a_hold_at_end_cue_and_its_picture_with_the_pass() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let looping = timed_cue(1, &movie, |t| {
        t.end_time = Some(0.8);
        t.last_slice_play_count = 0.into();
        t.hold_at_end = true;
    });
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = video_show(vec![looping, devamp]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the pass under way ends at 1.6 s
    run_to(&mut s, at + samples(1.58));
    assert_eq!(shown(&mut s), Some(19), "the pass plays out");
    run_to(&mut s, at + samples(1.6) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped at the end of the pass");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().pictures_live(), 0);
}

/// "Hold at end" on → at the last frame the picture stays and the cue stays active until
/// stopped; off → the cue ends and its picture leaves the stage.
#[test]
fn hold_at_end_on_keeps_the_last_frame_and_the_cue_until_stopped_and_off_ends_the_cue_and_clears_the_stage()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![
        timed_cue(1, &movie, |t| {
            t.end_time = Some(1.2);
            t.hold_at_end = true;
        }),
        timed_cue(2, &movie, |t| t.end_time = Some(1.2)),
    ]);
    // The Duration cell still shows the movie's played length.
    assert_eq!(told_lengths(&s, 1), (Some(1.2), Some(1.2)));
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.2) + BLOCK);
    expect_state(&s, 1, CueState::Running, "held at its end");
    assert_eq!(
        shown(&mut s),
        Some(29),
        "the last frame before the end trim"
    );
    run_to(&mut s, at + samples(10.0));
    expect_state(&s, 1, CueState::Running, "still held");
    assert_eq!(shown(&mut s), Some(29));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped");
    assert_eq!(shown(&mut s), None, "gone once stopped");

    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(1.18));
    assert_eq!(shown(&mut s), Some(29));
    run_to(&mut s, at + samples(1.2) + BLOCK);
    expect_state(&s, 2, CueState::Idle, "hold off: it ends");
    assert_eq!(shown(&mut s), None, "and its picture leaves the stage");
}

/// The red of stage 1's picture at the card's top-left quadrant (the movie fills the stage).
fn red_at(s: &mut OfflineShow) -> u8 {
    colours(s, &[[0.25, 0.4]]).first().unwrap()[0]
}

/// Integrated fade in and out → opacity follows the fade lengths (the sound's half is
/// `integrated_fades_shape_the_sound_with_the_picture`).
#[test]
fn integrated_fade_in_and_out_opacity_follows_the_fade_lengths() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let linear = |duration| openlab_core::FadeSpec {
        duration,
        curve: openlab_core::FadeCurve::Linear,
    };
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.fade_in = linear(0.5);
        t.fade_out = linear(0.5);
    })]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.25));
    let half_in = red_at(&mut s);
    run_to(&mut s, at + samples(1.0));
    // The encoder's red, at full opacity between the fades.
    let full = red_at(&mut s);
    assert!(full >= 200, "between the fades: {full}");
    let half = |got: u8| (f64::from(got) / f64::from(full) - 0.5).abs() <= 0.06;
    assert!(
        half(half_in),
        "halfway into the fade in: {half_in} of {full}"
    );
    run_to(&mut s, at + samples(1.75));
    let half_out = red_at(&mut s);
    assert!(
        half(half_out),
        "halfway through the fade out: {half_out} of {full}"
    );
    // A loop's fades follow the file position (QLab 5, qlab-behaviour Q980): every pass
    // falls into the end of the file, 3.9 s in 1.9 s into the file, a fifth of the way up.
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.fade_out = linear(0.5);
        t.last_slice_play_count = 0.into();
    })]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(2.5));
    let looping = red_at(&mut s);
    assert!(
        looping >= full - 10,
        "a loop's next pass starts at full: {looping} of {full}"
    );
    run_to(&mut s, at + samples(3.9));
    let falling = red_at(&mut s);
    assert!(
        (f64::from(falling) / f64::from(full) - 0.2).abs() <= 0.06,
        "falling into the pass's end: {falling} of {full}"
    );
}

/// The tab's playhead line follows playback inside a loop: the cue's position in its file, as
/// clients are told it, is the loop's pass, not time since GO; held at the last frame.
#[test]
fn the_playhead_follows_playback_inside_a_loop() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.last_slice_play_count = 0.into();
    })]);
    let at = start(&mut s, 1);
    let (elapsed, remaining, position) =
        progress_at(&mut s, 1, at + samples(2.0)).expect("looping");
    assert!(near(elapsed, 2.0), "{elapsed}");
    assert_eq!(remaining, None, "a loop has no end");
    assert!(
        near(position.unwrap(), 0.8),
        "two seconds in: 0.4 into the third pass, {position:?}"
    );
    let (_, _, position) = progress_at(&mut s, 1, at + samples(2.7)).expect("looping");
    assert!(near(position.unwrap(), 0.7), "{position:?}");
}

/// Load to time inside the range → GO starts on that frame (the time counted in the cue's
/// action: from the start trim, through its passes).
#[test]
fn load_to_time_inside_the_range_go_starts_on_that_frame() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.last_slice_play_count = 2.into();
    })]);
    // 0.5 s into the action: 0.9 s into the file.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.5,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Loaded, "");
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(frame_at(0.92)), "that frame first");
    // 1.1 s left of the action (two passes of 0.8 s): through the seam into the second pass.
    run_to(&mut s, at + samples(0.32));
    assert_eq!(shown(&mut s), Some(10), "the second pass");
    run_to(&mut s, at + samples(1.1) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "the rest of the action played");
    // Into the second pass: 1.0 s into the action is 0.6 s into the file's second pass.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 1.0,
    });
    s.run(BLOCK);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(
        on_stage(&mut s, "loaded into the second pass"),
        frame_at(0.62)
    );
}

/// A slice with a count of 0 is skipped, as an Audio cue's: the picture goes from the end of
/// the slice before it to the start of the next that plays with no black frame, the Duration
/// cell counts only what plays, and a movie every slice of which is skipped is broken with its
/// own problem until one plays.
#[test]
fn a_skipped_slice_is_jumped_over_without_a_black_frame_and_all_skipped_breaks_the_cue() {
    use openlab_core::{PlayCount, SliceMarker};
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    // 0–0.4 s once, 0.4–1.2 s skipped, 1.2–2 s once.
    let marks = |middle| {
        vec![
            SliceMarker {
                time: 0.4,
                play_count: PlayCount::ONCE,
            },
            SliceMarker {
                time: 1.2,
                play_count: middle,
            },
        ]
    };
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.slices = marks(PlayCount::Skip);
    })]);
    assert_eq!(told_lengths(&s, 1), (Some(1.2), Some(1.2)));
    let at = go(&mut s);
    let seen = frames_between(&mut s, at, 0.02, 1.14, 0.04);
    assert!(
        seen.iter()
            .all(|f| !(frame_at(0.44)..frame_at(1.16)).contains(f)),
        "no frame of the skipped slice: {seen:?}"
    );
    // 0.30 s and 0.62 s after GO (the 8th and 16th looks).
    assert_eq!(seen[7], frame_at(0.3), "in the first slice: {seen:?}");
    assert_eq!(seen[15], frame_at(1.42), "in the last slice: {seen:?}");
    run_to(&mut s, at + samples(1.2) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "what plays is played");

    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.slices = marks(PlayCount::Skip);
        t.slices[0].play_count = PlayCount::Skip;
        t.last_slice_play_count = PlayCount::Skip;
    })]);
    assert_eq!(problems(&s, 1), vec![CueProblem::NothingPlays]);
    go(&mut s);
    s.run(samples(0.2));
    assert_eq!(shown(&mut s), None, "nothing plays");
    set_geometry(&mut s, 1, serde_json::json!({"last_slice_play_count": 1}));
    assert_eq!(problems(&s, 1), vec![]);
}

/// Trims the movie cannot play (a start trim past its end) break the cue with why, as an Audio
/// cue's slices that cannot play do; GO plays nothing. Fixed, it plays.
#[test]
fn trims_past_the_movies_end_break_the_cue_with_why_until_fixed() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![timed_cue(1, &movie, |t| t.start_time = 3.0)]);
    assert!(
        matches!(
            problems(&s, 1).as_slice(),
            [CueProblem::SlicesUnplayable { .. }]
        ),
        "{:?}",
        problems(&s, 1)
    );
    go(&mut s);
    s.run(samples(0.2));
    assert_eq!(shown(&mut s), None, "nothing plays");
    set_geometry(&mut s, 1, serde_json::json!({"start_time": 1.0}));
    assert_eq!(problems(&s, 1), vec![]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(25));
}

/// #842 V6: a start trim typed after the cue standing by was opened ahead (opened, or still
/// opening on a slow disk) → GO starts on the trim's frame, never the movie's first: the picture
/// opened ahead at the old point is not the one played.
fn trim_typed_after_the_cue_was_opened_ahead(finish_opening_first: bool) {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (50, 25));
    let slow = slow_to_open(dir.path(), &good);
    let mut s = video_show_config(
        workspace(vec![video_cue(1, Some(&slow))]),
        &HAND_LIMITS,
        |_| {},
        |c| c.prime_cues = 1,
    );
    s.wait_for_pictures(false);
    assert!(s.wait_for(|c| c.pictures_primed().0 == 1), "{}", seen(&s));
    if finish_opening_first {
        s.control().advance_stage_media_clock(SLOW_OPEN_MS);
        assert!(
            s.wait_for(|c| c.pictures_primed() == (1, 1)),
            "opened ahead\n{}",
            seen(&s)
        );
    }
    set_geometry(&mut s, 1, serde_json::json!({"start_time": 1.0}));
    let at = go(&mut s);
    // Whatever was opened ahead and whatever opens now finishes on the hand-moved clock.
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(
        s.wait_for(|c| c.pictures_waiting() == 0),
        "the start played\n{}",
        seen(&s)
    );
    run_to(&mut s, at + samples(0.5));
    let frame = on_stage(&mut s, "half a second after GO");
    assert!(
        (25..=40).contains(&frame),
        "half a second after GO on the 1 s start trim is frame 25 + 12, not {frame}\n{}",
        seen(&s)
    );
}

#[test]
fn a_start_trim_typed_after_the_cue_was_opened_ahead_starts_on_the_trims_frame() {
    trim_typed_after_the_cue_was_opened_ahead(true);
}

#[test]
fn a_start_trim_typed_while_the_cue_is_still_opening_ahead_starts_on_the_trims_frame() {
    trim_typed_after_the_cue_was_opened_ahead(false);
}

/// A stage host that starts again while a devamped loop plays is sent the plan as the devamp
/// left it: the picture goes on into the slice after the loop, not round the loop again.
#[test]
fn a_devamped_loop_survives_a_stage_host_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let looping = timed_cue(1, &movie, |t| {
        t.end_time = Some(1.6);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
    });
    let mut s = video_show(vec![looping, devamp]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2);
    s.run(BLOCK);
    kill_stage_host(&mut s);
    run_to(&mut s, at + samples(1.62));
    assert_eq!(
        on_stage(&mut s, "after the relaunch, past the loop"),
        frame_at(0.82)
    );
}

// ---------------------------------------------------------------------------------------------
// A held movie, a file probed again, short loops and the stage host started again.

/// A movie held at its end (or played past it) never runs on into the file past its end trim:
/// pause and resume, Pause All and Resume All, and a load past the end then GO all hold the
/// range's last frame with hold at end on; with it off the cue ends and its picture leaves.
#[test]
fn a_held_movie_never_plays_past_its_end_trim_after_pause_resume_or_a_load_past_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let held = |n| {
        timed_cue(n, &movie, |t| {
            t.start_time = 0.4;
            t.end_time = Some(1.2);
            t.hold_at_end = true;
        })
    };
    let ends = timed_cue(3, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
    });
    let mut s = video_show(vec![held(1), held(2), ends]);
    // Held, then paused and resumed: still the range's last frame, however long after.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.2));
    assert_eq!(shown(&mut s), Some(29), "held at its end");
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.2));
    s.transport(TransportAction::Resume { cue: id(1) });
    let r = s.now();
    for later in [0.4, 0.8, 2.0] {
        run_to(&mut s, r + samples(later));
        assert_eq!(shown(&mut s), Some(29), "{later} s after the resume");
    }
    expect_state(&s, 1, CueState::Running, "held");
    // Pause All and Resume All, the same.
    s.transport(TransportAction::PauseAll);
    s.run(samples(0.2));
    s.transport(TransportAction::ResumeAll);
    let r = s.now();
    run_to(&mut s, r + samples(0.6));
    assert_eq!(shown(&mut s), Some(29), "after Resume All");
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    assert_eq!(shown(&mut s), None);
    // Loaded past its end, then GO: the range's last frame, held.
    s.transport(TransportAction::Load {
        cue: id(2),
        at: 1.5,
    });
    s.run(BLOCK);
    let at = start(&mut s, 2);
    for later in [0.02, 0.5, 1.0] {
        run_to(&mut s, at + samples(later));
        assert_eq!(
            shown(&mut s),
            Some(29),
            "{later} s after GO, loaded past the end"
        );
    }
    expect_state(&s, 2, CueState::Running, "held");
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.run(BLOCK);
    // Without hold at end: loaded past its end, GO ends it at once and shows nothing.
    s.transport(TransportAction::Load {
        cue: id(3),
        at: 1.5,
    });
    s.run(BLOCK);
    let at = start(&mut s, 3);
    run_to(&mut s, at + samples(0.3));
    expect_state(&s, 3, CueState::Idle, "nothing left to play");
    assert_eq!(shown(&mut s), None);
}

/// GO on a loaded Video cue whose file was changed while loaded (its new file still being
/// probed) waits for the probe as a fresh start does: once the file is known to play, the new
/// file plays from its head and the cue ends at its end; a file that does not play breaks it.
/// Never running with nothing on the stage for ever.
#[test]
fn go_on_a_loaded_video_cue_whose_file_is_probed_again_plays_it_or_breaks_once_answered() {
    let dir = tempfile::tempdir().unwrap();
    let a = movie!(dir.path(), "a.mov", (50, 25));
    let b = movie!(dir.path(), "b.mov", (25, 25));
    let gif = dir.path().join("bad.gif");
    std::fs::write(&gif, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").unwrap();
    let mut s = gated_video_show(vec![video_cue(1, Some(&a)), video_cue(2, Some(&a))]);
    for n in [1, 2] {
        s.transport(TransportAction::Load {
            cue: id(n),
            at: 0.0,
        });
    }
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Loaded, "");
    GATED.lock().unwrap().extend([b.clone(), gif.clone()]);
    set_media(&mut s, 1, &b);
    set_media(&mut s, 2, &gif);
    s.run(BLOCK);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), None, "the old file is not played");
    release_probe(&b);
    release_probe(&gif);
    s.settle_media();
    let released = s.now();
    expect_state(
        &s,
        2,
        CueState::Broken,
        "a file that does not play breaks it",
    );
    run_to(&mut s, released + samples(0.5));
    let now = on_stage(&mut s, "the new file plays once read");
    assert!(now.abs_diff(frame_at(0.5)) <= 1, "{now}");
    // The new file is one second long: the cue ends then.
    run_to(&mut s, released + samples(1.1));
    expect_state(&s, 1, CueState::Idle, "ended at the new file's end");
    assert_eq!(shown(&mut s), None);
}

/// The shortest loop allowed (50 ms: at 25 fps frame 10, then 10 ms of frame 11), a loop of
/// two whole frames and one of three go round: looked at every block (8 ms) for a while, each
/// shows all its frames and keeps coming back to its first. A seam steps back by a frame or
/// less here, which must not be held as a clock correction.
#[test]
fn the_shortest_loops_jump_back_at_each_seam() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    for (end, frames) in [
        (0.45, vec![10u16, 11]),
        (0.48, vec![10, 11]),
        (0.52, vec![10, 11, 12]),
    ] {
        let mut s = video_show(vec![timed_cue(1, &movie, |t| {
            t.start_time = 0.4;
            t.end_time = Some(end);
            t.last_slice_play_count = 0.into();
        })]);
        let at = start(&mut s, 1);
        run_to(&mut s, at + samples(0.5));
        let mut seen = Vec::new();
        for _ in 0..60 {
            s.run(BLOCK);
            seen.push(on_stage(&mut s, "looping"));
        }
        let mut shown: Vec<u16> = seen.clone();
        shown.sort_unstable();
        shown.dedup();
        assert_eq!(shown, frames, "a loop to {end} s: {seen:?}");
        let rounds = seen.windows(2).filter(|w| w[1] == 10 && w[0] != 10).count();
        assert!(rounds >= 4, "a loop to {end} s goes round: {seen:?}");
    }
}

/// A start time edited while the cue is paused takes effect at its next start, not at the
/// resume: the run plays on with the plan it started with, as a paused Audio cue's voice does
/// (an end time edited then holds on the resume instead:
/// `the_same_end_time_edits_on_a_video_cues_sound_and_picture`).
#[test]
fn a_resume_plays_on_with_the_plan_the_run_started_with() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
    })]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(BLOCK);
    let paused = s.now();
    set_geometry(&mut s, 1, serde_json::json!({"start_time": 0.2}));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let end = at + samples(0.8) + (resumed - paused);
    run_to(&mut s, end - samples(0.02));
    assert_eq!(shown(&mut s), Some(29), "the end trim's last frame");
    run_to(&mut s, end + BLOCK);
    expect_state(&s, 1, CueState::Idle, "the old range played out");
    // The next start plays the new range.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    assert_eq!(shown(&mut s), Some(frame_at(0.5)));
}

/// A Devamp cue of cue 1 that lets it play on.
fn devamp_cue(n: u128) -> Cue {
    cue(
        n,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    )
}

/// A devamp is done once the picture has left its loop: the next one in the same run is of the
/// loop under way then, not an echo of the first.
#[test]
fn a_second_devamp_in_the_same_run_leaves_the_second_loop() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    // File 0.0 to 0.4 s for ever, 0.4 to 0.8 s for ever, then 0.8 to 1.2 s once.
    let looping = timed_cue(1, &movie, |t| {
        t.end_time = Some(1.2);
        t.slices = vec![
            openlab_core::SliceMarker {
                time: 0.4,
                play_count: 0.into(),
            },
            openlab_core::SliceMarker {
                time: 0.8,
                play_count: 0.into(),
            },
        ];
        t.last_slice_play_count = 1.into();
    });
    let mut s = video_show(vec![looping, devamp_cue(2), devamp_cue(3)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the first loop is left at 1.2 s
    run_to(&mut s, at + samples(1.3));
    assert_eq!(shown(&mut s), Some(frame_at(0.5)), "in the second loop");
    run_to(&mut s, at + samples(1.7));
    start(&mut s, 3); // its pass under way is 1.6 to 2.0 s
    run_to(&mut s, at + samples(2.1));
    assert_eq!(shown(&mut s), Some(frame_at(0.9)), "in the last slice");
    run_to(&mut s, at + samples(2.6));
    expect_state(&s, 1, CueState::Idle, "the last slice played out");
    assert_eq!(shown(&mut s), None);
}

/// A devamp not yet carried out when its target pauses is asked again at the resume.
#[test]
fn a_devamp_pending_at_a_pause_leaves_the_loop_after_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let looping = timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
        t.last_slice_play_count = 1.into();
    });
    let mut s = video_show(vec![looping, devamp_cue(2)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the loop is left at 1.2 s
    run_to(&mut s, at + samples(1.1));
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.2));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    // 0.1 s of the pass is left, then the slice after the loop (file 0.8 s on).
    run_to(&mut s, resumed + samples(0.2));
    assert_eq!(shown(&mut s), Some(frame_at(0.9)));
}

/// A devamp carried out stays carried out over a pause: the resume plays on in the slice after
/// the loop, to the end the cue was told.
#[test]
fn a_resume_in_the_slice_after_a_devamped_loop_plays_on_and_ends() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let looping = timed_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.6);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
        t.last_slice_play_count = 1.into();
    });
    let mut s = video_show(vec![looping, devamp_cue(2)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the loop is left at 1.2 s, the action ends at 2.0 s
    run_to(&mut s, at + samples(1.42));
    assert_eq!(shown(&mut s), Some(frame_at(1.02)), "in the slice after");
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.2));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.2));
    assert_eq!(shown(&mut s), Some(frame_at(1.22)), "plays on from there");
    run_to(&mut s, resumed + samples(0.7));
    expect_state(&s, 1, CueState::Idle, "ended where the devamp put its end");
    assert_eq!(shown(&mut s), None);
}

// A Video cue's sound (VID-06): its movie's audio track through the mixer, in step with its
// picture. The test movies' sound tracks say where in the file they are (`--make-test-media`):
// channel 0 rises from 0 to 0.5 over each second, channel 1 holds the second's number.

/// A movie of `frames_fps` in [`play_codec`] with the sound tracks `sound` names
/// (`pcm:2:48000`, `aac:2:44100+pcm:6:48000`), or `None` when no codec decodes reliably here
/// (the test then records a skip).
fn sound_movie(dir: &Path, name: &str, frames_fps: (u16, u16), sound: &str) -> Option<PathBuf> {
    let kind = format!("{}+{sound}", play_codec()?);
    Some(make(dir, name, &kind, Some(frames_fps)))
}

/// `sound_movie!(dir, name, (frames, fps), sound)`: [`sound_movie`], or the test ends skipped.
macro_rules! sound_movie {
    ($dir:expr, $name:expr, $frames_fps:expr, $sound:expr) => {
        match sound_movie($dir, $name, $frames_fps, $sound) {
            Some(movie) => movie,
            None => return skipped("no codec decodes reliably on this machine"),
        }
    };
}

/// A Video cue on `movie` whose sound plays on the test patch: file channel 0 to output 0,
/// channel 1 to output 1, every level 0 dB.
fn sounding_cue(n: u128, movie: &Path) -> Cue {
    let mut c = video_cue(n, Some(movie));
    if let CueKind::Video { sound, .. } = &mut c.kind {
        sound.patch = Some(patch_id());
        sound.levels = straight_levels();
    }
    c
}

fn straight_levels() -> CueLevels {
    let out = CueOutput {
        db: 0.0,
        mute: false,
    };
    let to = |input, output| Crosspoint {
        input,
        output,
        db: 0.0,
        mute: false,
    };
    CueLevels {
        master_db: 0.0,
        outputs: vec![out; 2],
        crosspoints: vec![to(0, 0), to(1, 1)],
        gangs: vec![],
        input_db: vec![],
        trim_db: 0.0,
        output_trim_db: vec![],
    }
}

/// The two outputs' values on rendered sample `at`.
fn outputs_at(s: &OfflineShow, at: u64) -> (f32, f32) {
    let i = usize::try_from(at).unwrap() * 2;
    match s.audio().get(i..i + 2) {
        Some(&[left, right]) => (left, right),
        _ => panic!("sample {at} is not rendered yet"),
    }
}

/// Where in its file the test track heard on rendered sample `at` is, in seconds (`None`:
/// silence there), read from the two outputs at unity.
fn sound_at(s: &OfflineShow, at: u64) -> Option<f64> {
    let (rise, second) = outputs_at(s, at);
    let second = (f64::from(second) * 2048.0).round() - 1.0;
    (second >= 0.0).then(|| second + f64::from(rise) * 2.0)
}

/// Where the sound will be on the sample the stage shows now (the picture is drawn for the
/// first sample not yet rendered, a block ahead of the last one heard), at `rate`.
fn sound_now(s: &OfflineShow, rate: u32) -> Option<f64> {
    let heard = s.rendered().checked_sub(1)?;
    let ahead = (s.now() - heard) as f64 / f64::from(rate);
    sound_at(s, heard).map(|p| p + ahead)
}

/// Picture and sound are within one frame of each other now: the frame on the stage is the
/// one whose time the sound has reached (`fps` frames a second; the sound may be anywhere in
/// that frame, so the two are less than a frame period apart). Returns the sound's position.
fn in_step(s: &mut OfflineShow, rate: u32, fps: f64, what: &str) -> f64 {
    let sound = sound_now(s, rate).unwrap_or_else(|| panic!("{what}: no sound\n{}", seen(s)));
    let frame = f64::from(on_stage(s, what));
    let apart = sound - frame / fps;
    // A millisecond of slack for the resampled ramp the position is read from.
    assert!(
        (-0.001..1.0 / fps + 0.001).contains(&apart),
        "{what}: frame {frame} with the sound at {sound} s ({apart} s apart)"
    );
    sound
}

/// `movie` as an old QuickTime file, written to `to`: its `ftyp` box made a `free` one, so the
/// file has no file-type box and every offset in it stays right.
fn without_file_type(movie: &Path, to: &Path) -> PathBuf {
    let mut bytes = std::fs::read(movie).unwrap();
    let kind = bytes.get_mut(4..8).expect("a first box");
    assert_eq!(kind, b"ftyp");
    kind.copy_from_slice(b"free");
    std::fs::write(to, &bytes).unwrap();
    to.to_path_buf()
}

/// The audio decoder reads a movie's sound tracks: PCM and AAC, each track's format, and its
/// samples where the file has them (AAC without its encoder's priming).
#[test]
fn a_movies_sound_tracks_are_probed_with_their_format() {
    let dir = tempfile::tempdir().unwrap();
    let silent = make(dir.path(), "silent.mov", "h264", Some((25, 25)));
    assert!(openlab_audio::probe_movie(&silent).unwrap().is_empty());
    let kind = "h264+aac:2:44100+pcm:6:48000";
    let two = made!(dir.path(), "two.mov", kind, Some((50, 25)));
    let tracks = openlab_audio::probe_movie(&two).unwrap();
    let found: Vec<(&str, u16, u32)> = tracks
        .iter()
        .map(|t| {
            let info = t.probed.as_ref().unwrap().info;
            (t.codec.as_str(), info.channels, info.sample_rate)
        })
        .collect();
    assert_eq!(found, [("mp4a", 2, 44_100), ("lpcm", 6, 48_000)]);
    assert_eq!(tracks[1].probed.as_ref().unwrap().info.frames, 96_000);
    // Each track's samples are where the file has them: half a second in, channel 0 is half
    // way up its rise, in the AAC track too (to its coding's accuracy).
    for (track, rate, slack) in [(0u32, 44_100usize, 0.01f32), (1, 48_000, 0.0001)] {
        let media = openlab_audio::Media::Track(openlab_audio::MovieTrack {
            path: two.clone(),
            track,
            fit: None,
            kept: openlab_audio::KeptFile::default(),
        });
        let all = openlab_audio::preload(media).unwrap();
        let channels = usize::from(all.info().channels);
        let rise = all.samples()[rate / 2 * channels];
        assert!((rise - 0.25).abs() < slack, "track {track}: {rise}");
    }
    assert!(openlab_audio::probe_movie(&dir.path().join("gone.mov")).is_err());
    // An old QuickTime file has no file-type box: its tracks are read all the same.
    let old = without_file_type(&two, &dir.path().join("old.mov"));
    let tracks = openlab_audio::probe_movie(&old).unwrap();
    let frames: Vec<u64> = (tracks.iter())
        .map(|t| t.probed.as_ref().unwrap().info.frames)
        .collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1], 96_000);
    // Fitted to a movie's length a track reads as exactly that long: silence after its own
    // end, or cut short.
    let fitted = |frames: u64| {
        let media = openlab_audio::Media::Track(openlab_audio::MovieTrack {
            path: two.clone(),
            track: 1,
            fit: Some(openlab_audio::Fit {
                real: 96_000,
                frames,
            }),
            kept: openlab_audio::KeptFile::default(),
        });
        openlab_audio::preload(media).unwrap()
    };
    let longer = fitted(96_500);
    assert_eq!(longer.samples().len(), 96_500 * 6);
    assert!(longer.samples()[95_999 * 6 + 2] != 0.0);
    assert!(longer.samples()[96_000 * 6..].iter().all(|x| *x == 0.0));
    assert_eq!(fitted(48_000).samples().len(), 48_000 * 6);
}

/// Flow 1 (engine): a movie with sound on a patch → GO puts its picture on the stage and its
/// sound on the patch's outputs, in step, and both end at the movie's end.
#[test]
fn a_movie_with_sound_gets_a_levels_tab_and_is_heard_on_its_patch() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    assert_eq!(problems(&s, 1), vec![]);
    let at = go(&mut s);
    for t in [0.1, 0.5, 1.5, 2.5, 2.9] {
        run_to(&mut s, at + samples(t));
        let sound = in_step(&mut s, RATE, 25.0, &format!("{t} s after GO"));
        assert!(
            (sound - t).abs() < 0.02,
            "the sound is at {sound} s, {t} s after GO"
        );
    }
    // Three seconds long: picture and sound end together, once.
    run_to(&mut s, at + samples(3.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.2));
    let end = usize::try_from(at + samples(3.0)).unwrap();
    let last = last_nonzero(&s.channel(1)).unwrap();
    assert!(
        (end - 8..end).contains(&last),
        "the last sample heard is {last}, the movie's end {end}"
    );
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(s.stalls(), 0);
    // Its sound was ready before the GO, as an Audio cue's at the playhead is.
    assert_eq!(s.control().prime_hits(), 1);
}

/// A Video cue's sound is kept ready as an Audio cue's is, and a Video cue with nothing to
/// hear (a silent movie, though it has a patch) takes no place among the primed cues from one
/// that has.
#[test]
fn a_silent_movie_takes_no_prime_from_a_movie_with_sound() {
    let dir = tempfile::tempdir().unwrap();
    let quiet = movie!(dir.path(), "quiet.mov", (50, 25));
    let loud = sound_movie!(dir.path(), "loud.mov", (50, 25), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &quiet), sounding_cue(2, &loud)]);
    let mut s = video_show_rate(ws, RATE, BLOCK, &[], |_| {}, |c| c.max_primes = 1);
    s.run(BLOCK * 4);
    assert_eq!(s.control().primed(), vec![id(2)]);
}

/// A Video cue with sound and the time and loops `edit` gives it.
fn timed_sounding_cue(n: u128, movie: &Path, edit: impl Fn(&mut openlab_core::VideoTiming)) -> Cue {
    let mut c = sounding_cue(n, movie);
    if let CueKind::Video { timing, .. } = &mut c.kind {
        edit(timing);
    }
    c
}

/// Whether nothing is heard on rendered samples `from..to`.
fn silent(s: &OfflineShow, from: u64, to: u64) -> bool {
    let (from, to) = (usize::try_from(from).unwrap(), usize::try_from(to).unwrap());
    let heard = s.audio().get(from * 2..to * 2).expect("rendered samples");
    heard.iter().all(|x| *x == 0.0)
}

/// The sound's file position `after` samples past sample `at` is `want` seconds, to half a
/// millisecond.
fn sound_is(s: &OfflineShow, at: u64, want: f64, what: &str) {
    let got = sound_at(s, at).unwrap_or_else(|| panic!("{what}: silence"));
    assert!(
        (got - want).abs() < 0.0005,
        "{what}: the sound is at {got} s, not {want} s"
    );
}

/// Flow "Video cues: picture and sound together at the rate": at 2 and at 0.5 both are at the same
/// place in the file, the length told and the cue's end are the range's over the rate, a pause
/// holds the frame and both resume from it, and hold at end stands on the last frame.
#[test]
fn a_video_cue_at_a_rate_keeps_picture_and_sound_together_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    for rate in [2.0, 0.5] {
        let cue = |n, hold| {
            timed_sounding_cue(n, &movie, |t| {
                (t.start_time, t.end_time) = (0.4, Some(2.8));
                (t.rate, t.hold_at_end) = (rate, hold);
            })
        };
        let mut s = video_show(vec![cue(1, false), cue(2, true)]);
        let long = 2.4 / rate;
        assert_eq!(told_lengths(&s, 1), (Some(long), Some(long)));
        let at = start(&mut s, 1);
        // `played` seconds into the action: the sound there, the picture within a frame of it
        // (a block of the engine's is `rate` blocks of the file).
        let together = |s: &mut OfflineShow, played: f64, what: &str| {
            let what = format!("rate {rate}, {what}");
            let heard = s.rendered() - 1;
            let sound = sound_at(s, heard).unwrap_or_else(|| panic!("{what}: silence"));
            let ahead = (s.now() - heard) as f64 / f64::from(RATE) * rate;
            let want = 0.4 + played * rate - ahead;
            assert!((sound - want).abs() < 0.01, "{what}: {sound} s, not {want}");
            let frame = on_stage(s, &what);
            let apart = sound + ahead - f64::from(frame) / 25.0;
            assert!((-0.005..0.045).contains(&apart), "{what}: {apart} s apart");
        };
        run_to(&mut s, at + samples(long / 4.0));
        let played = (s.now() - at) as f64 / f64::from(RATE);
        together(&mut s, played, "playing");
        s.transport(TransportAction::Pause { cue: id(1) });
        let paused = s.now();
        s.run(samples(0.5));
        let held = on_stage(&mut s, "the frame held");
        let want = frame_at(0.4 + (paused - at) as f64 / f64::from(RATE) * rate);
        assert!(held.abs_diff(want) <= 1, "{held} held, not {want}");
        s.transport(TransportAction::Resume { cue: id(1) });
        let resumed = s.now();
        run_to(&mut s, resumed + samples(long / 3.0));
        let played = (s.now() - at - (resumed - paused)) as f64 / f64::from(RATE);
        together(&mut s, played, "resumed");
        let end = at + samples(long) + (resumed - paused);
        run_to(&mut s, end - samples(0.05));
        expect_state(&s, 1, CueState::Running, "before its end");
        run_to(&mut s, end + 2 * BLOCK);
        expect_state(&s, 1, CueState::Idle, "at its end");
        assert_eq!(shown(&mut s), None);

        let at = start(&mut s, 2);
        run_to(&mut s, at + samples(long + 1.0));
        expect_state(&s, 2, CueState::Running, "held at its end");
        assert_eq!(
            shown(&mut s),
            Some(69),
            "the last frame before the end trim"
        );
        assert!(silent(&s, at + samples(long) + 2, s.rendered()));
        assert_eq!(s.stalls(), 0);
    }
}

/// How long after a Fade's GO a playing cue's rate starts to move (the engine's lead for a voice
/// to take over).
const MOVE_LEAD_S: f64 = 0.1;

/// A Fade of cue `target`'s rate to `to` over `seconds`, straight (AUD-13, QLab 5 manual p. 203).
fn rate_fade(n: u128, target: u128, seconds: f64, to: f64, stop: bool) -> Cue {
    let mut c = picture_fade(
        n,
        target,
        seconds,
        openlab_core::FadeCurve::Linear,
        openlab_core::FadeMode::default(),
        |_| {},
    );
    if let CueKind::Fade {
        rate,
        stop_target_when_done,
        ..
    } = &mut c.kind
    {
        **rate = openlab_core::FadeRate { on: true, to };
        *stop_target_when_done = stop;
    }
    c
}

/// Picture and sound are at one place in the file now (a 25 fps movie): the sound as heard over
/// the last few hundredths of a second, moved on to the sample the stage draws by the rate it was
/// heard moving at, and the frame on the stage the one it has reached. Returns that place. Medians,
/// so a reading across a whole second of the test track (its two channels smeared by the
/// resampler at a rate other than 1) is passed over.
fn together_gliding(s: &mut OfflineShow, what: &str) -> f64 {
    let heard = s.rendered() - 1;
    let back = samples(0.01);
    let read = |j: u64| {
        let at = heard - j * back;
        let sound = sound_at(s, at).unwrap_or_else(|| panic!("{what}: silence\n{}", seen(s)));
        (at, sound)
    };
    let reads: Vec<(u64, f64)> = (0..5).map(read).collect();
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
    };
    let rate = median(
        reads
            .iter()
            .zip(reads.iter().skip(1))
            .map(|(a, b)| (a.1 - b.1) / 0.01)
            .collect(),
    );
    let place = median(
        (reads.iter())
            .map(|&(at, sound)| sound + (s.now() - at) as f64 / f64::from(RATE) * rate)
            .collect(),
    );
    let frame = f64::from(on_stage(s, what));
    let apart = place - frame / 25.0;
    assert!(
        (-0.006..0.046).contains(&apart),
        "{what}: frame {frame} with the sound at {place} s ({apart} s apart, rate {rate})"
    );
    place
}

/// Flow "Fade cues fade the rate", on a Video cue: a Fade from 1 to 2 over 2 s speeds picture and
/// sound up together, smoothly from 1 to 2 over its time (begun a lead after its GO, as an Audio
/// cue's), and both hold 2 after it; the cue's end comes as much sooner.
#[test]
fn fade_cues_fade_the_rate_of_a_video_cue_picture_and_sound_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let mut s = video_show(vec![
        sounding_cue(1, &movie),
        rate_fade(2, 1, 2.0, 2.0, false),
    ]);
    assert_eq!(
        problems(&s, 2),
        vec![],
        "a Video cue's rate is the Fade's to move"
    );
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    together_gliding(&mut s, "before the Fade");
    let faded = start(&mut s, 2);
    // Every tenth of a second from the Fade's GO to well after its end.
    let mut places = Vec::new();
    for k in 1..=30 {
        run_to(&mut s, faded + samples(0.1 * f64::from(k)));
        places.push(together_gliding(
            &mut s,
            &format!("{k} tenths into the Fade"),
        ));
    }
    // Speeds over a fifth of a second (each place is good to a few milliseconds).
    let speed = |k: usize| (places[k + 2] - places[k]) / 0.2;
    assert!(
        (speed(0) - 1.05).abs() < 0.05,
        "about 1 as it begins: {}",
        speed(0)
    );
    for k in 0..places.len() - 3 {
        assert!(
            speed(k + 1) > speed(k) - 0.05,
            "never slower: {k} {places:?}"
        );
    }
    let mid = speed(10);
    assert!(mid > 1.3 && mid < 1.7, "half way up a second in: {mid}");
    for k in 23..places.len() - 2 {
        assert!((speed(k) - 2.0).abs() < 0.03, "held at 2: {}", speed(k));
    }
    // A straight glide from 1 to 2 over 2 s moves on 3 s of the file: the place reached is the
    // one before it, plus 3, plus 2 a second after it.
    let before = places[0] - 0.1;
    let want = before + MOVE_LEAD_S + 3.0 + 2.0 * (3.0 - (MOVE_LEAD_S + 2.0));
    assert!(
        (places[29] - want).abs() < 0.03,
        "{} s into the file, not {want}",
        places[29]
    );
    // Its end comes at 2, picture and sound together.
    let left = (10.0 - places[29]) / 2.0;
    let ends = s.now() + samples(left);
    run_to(&mut s, ends - samples(0.1));
    expect_state(&s, 1, CueState::Running, "before its end at 2");
    together_gliding(&mut s, "near its end");
    run_to(&mut s, ends + 4 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "at its end at 2");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(s.stalls(), 0);
}

/// Flow "Fade cues fade the rate", on a Video cue: a second Fade takes the rate over from where
/// the first has it, picture and sound together; a Fade with "stop target when done" ends the
/// cue with it. A movie with no sound glides its picture alone.
#[test]
fn a_later_fade_takes_a_video_cues_rate_over_and_one_that_stops_it_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let quiet = movie!(dir.path(), "quiet.mov", (250, 25));
    let mut s = video_show(vec![
        sounding_cue(1, &movie),
        rate_fade(2, 1, 2.0, 2.0, false),
        rate_fade(3, 1, 1.0, 0.5, false),
        rate_fade(4, 1, 0.5, 2.0, true),
        video_cue(5, Some(&quiet)),
        rate_fade(6, 5, 1.0, 3.0, false),
    ]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    let up = start(&mut s, 2);
    run_to(&mut s, up + samples(1.0));
    let mut places = vec![together_gliding(&mut s, "half way up")];
    // Taken over a second in: from about 1.45 down to 0.5 over 1 s.
    let down = start(&mut s, 3);
    for k in 1..=15 {
        run_to(&mut s, down + samples(0.1 * f64::from(k)));
        places.push(together_gliding(
            &mut s,
            &format!("{k} tenths into the takeover"),
        ));
    }
    let speed = |k: usize| (places[k + 2] - places[k]) / 0.2;
    assert!(
        speed(0) > 1.3,
        "on from where the first had it: {}",
        speed(0)
    );
    for k in 0..places.len() - 3 {
        assert!(speed(k + 1) < speed(k) + 0.05, "never faster: {places:?}");
    }
    let last = places.len() - 3;
    assert!(
        (speed(last) - 0.5).abs() < 0.03,
        "held at 0.5: {}",
        speed(last)
    );
    // Up to 2 in half a second, and the cue stops with it.
    let stop = start(&mut s, 4);
    run_to(&mut s, stop + samples(0.3));
    together_gliding(&mut s, "speeding up to stop");
    run_to(&mut s, stop + samples(0.5 + MOVE_LEAD_S) + 4 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped by the Fade");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().live_voices(), 0);
    // A movie with nothing to hear glides its picture: 3 s at 3 a second, once the Fade is done.
    let quiet_at = start(&mut s, 5);
    run_to(&mut s, quiet_at + samples(0.5));
    let glide = start(&mut s, 6);
    run_to(&mut s, glide + samples(1.5));
    let a = on_stage(&mut s, "the silent movie gliding");
    run_to(&mut s, glide + samples(2.5));
    let b = on_stage(&mut s, "the silent movie at 3");
    assert!(
        (i32::from(b) - i32::from(a) - 75).abs() <= 1,
        "{a} then {b}"
    );
    assert_eq!(s.stalls(), 0);
}

/// Picture and sound move on together at `rate` over the half second from `from`: returns the
/// place in the file they reach.
fn gliding_at(s: &mut OfflineShow, from: u64, rate: f64, what: &str) -> f64 {
    run_to(s, from);
    let a = together_gliding(s, what);
    run_to(s, from + samples(0.5));
    let b = together_gliding(s, what);
    let speed = (b - a) / 0.5;
    assert!(
        (speed - rate).abs() < 0.03,
        "{what}: at {speed}, not {rate} ({a} s then {b} s)"
    );
    b
}

/// Flow "a Video cue's sound and picture": its rate edited while it plays moves both at once and
/// together, dragged through many values they settle on the last, an undo takes both back, the pitch
/// switched on and off leaves them in step, and the cue ends with the file at its last rate.
#[test]
fn a_rate_edited_while_a_video_cue_plays_moves_picture_and_sound_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (500, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    let before = together_gliding(&mut s, "before the edit");
    let edited = s.now();
    set_geometry(&mut s, 1, serde_json::json!({ "rate": 2.0 }));
    let place = gliding_at(&mut s, edited + samples(0.25), 2.0, "edited");
    // 0.75 s after the edit, at 2 for all but the lead of it.
    let lead = 2.0 * 0.75 - (place - before);
    assert!((0.05..0.15).contains(&lead), "at 2 from {lead} s after it");
    let undone = s.now();
    let id = s.request_id();
    s.send(ClientMessage::Undo { id });
    gliding_at(&mut s, undone + samples(0.25), 1.0, "undone");
    for k in 1..=30 {
        let rate = 1.0 + 0.05 * f64::from(k);
        set_geometry(&mut s, 1, serde_json::json!({ "rate": rate }));
        s.run(samples(0.02));
        together_gliding(&mut s, "dragged");
    }
    let dragged = s.now();
    gliding_at(&mut s, dragged + samples(0.3), 2.5, "dragged to 2.5");
    set_geometry(&mut s, 1, serde_json::json!({ "preserve_pitch": true }));
    s.run(samples(0.3));
    // The place cannot be heard from this track while its pitch is kept (its slow levels are not
    // a note): the picture goes on at the rate, and the two are together once it is off again.
    let from = on_stage(&mut s, "the pitch kept");
    s.run(samples(0.4));
    let moved = on_stage(&mut s, "the pitch kept") - from;
    assert!((24..=26).contains(&moved), "{moved} frames in 0.4 s at 2.5");
    let switched = s.now();
    set_geometry(&mut s, 1, serde_json::json!({ "preserve_pitch": false }));
    gliding_at(&mut s, switched + samples(0.3), 2.5, "the pitch let go");
    set_geometry(&mut s, 1, serde_json::json!({ "rate": 4.0 }));
    let switched = s.now();
    run_to(&mut s, switched + samples(0.9));
    together_gliding(&mut s, "at 4");
    // Read off the sound itself: this fast, `gliding_at` is out by more than it allows.
    let [a, b] = [0.5, 0.85].map(|t| sound_at(&s, switched + samples(t)).unwrap());
    let speed = (b - a) / 0.35;
    assert!((speed - 4.0).abs() < 0.01, "at {speed}, not 4");
    let ends = switched + samples(0.85 + (20.0 - b) / 4.0);
    run_to(&mut s, ends - samples(0.1));
    expect_state(&s, 1, CueState::Running, "before its end at 4");
    run_to(&mut s, ends + samples(0.05));
    expect_state(&s, 1, CueState::Idle, "at its end at 4");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.stalls(), 0);
}

/// Edited while it is paused, a Video cue goes on at the new rate from the frame it held.
#[test]
fn a_rate_edited_while_a_video_cue_is_paused_is_there_on_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.2));
    for rate in [3.0, 0.5, 2.0] {
        set_geometry(&mut s, 1, serde_json::json!({ "rate": rate }));
    }
    s.run(samples(0.2));
    assert!(on_stage(&mut s, "held").abs_diff(25) <= 1);
    s.transport(TransportAction::Resume { cue: id(1) });
    let on = s.now();
    let place = gliding_at(&mut s, on + samples(0.1), 2.0, "resumed");
    assert!((place - 2.2).abs() < 0.05, "at {place} s");
    assert_eq!(s.stalls(), 0);
}

/// A rate Fade fired while its Video cue's file still opens (a cue not opened ahead, started by
/// a Start cue, a hotkey or OSC away from the playhead): once the file is open, picture and
/// sound glide to the Fade's rate together and hold it.
#[test]
fn a_rate_fade_of_a_video_cue_still_opening_glides_it_once_it_plays() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (250, 25), "pcm:2:48000");
    let slow = slow_to_open(dir.path(), &good);
    let ws = workspace(vec![
        sounding_cue(1, &slow),
        rate_fade(2, 1, 0.5, 2.0, false),
        rate_fade(3, 1, 0.5, 0.5, false),
    ]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    s.take_outbound();
    let at = start(&mut s, 1);
    // A Fade to 0.5 and, in the same tick, one to 2: the later one is the rate it takes.
    start(&mut s, 3);
    start(&mut s, 2);
    run_to(&mut s, at + samples(0.7));
    assert_eq!(
        s.control().pictures_waiting(),
        1,
        "still opening\n{}",
        seen(&s)
    );
    expect_state(
        &s,
        2,
        CueState::Idle,
        "the Fade is done before the file opens",
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(
        s.wait_for(|c| c.pictures_waiting() == 0),
        "the open is answered\n{}",
        seen(&s)
    );
    s.wait_for_pictures(true);
    let started = s.now();
    // Up to 2 over the Fade's time from a lead after it plays, then held there.
    let place = gliding_at(&mut s, started + samples(1.0), 2.0, "once open");
    assert!(place > 2.0, "on at 2 from its start: {place} s");
    expect_state(&s, 1, CueState::Running, "plays on");
    assert_eq!(s.stalls(), 0);
}

/// A pause of a Video cue in the block a rate Fade's glide waits for its sound to take it over:
/// the glide goes on from where the cue paused once it is resumed, picture and sound together,
/// to the Fade's rate.
#[test]
fn a_pause_as_a_rate_fade_begins_keeps_the_glide_of_picture_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let mut s = video_show(vec![
        sounding_cue(1, &movie),
        rate_fade(2, 1, 0.5, 2.0, false),
    ]);
    // GO on the Fade, then a pause before its glide is taken over; resumed 0.3 s later.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    together_gliding(&mut s, "before the Fade");
    start(&mut s, 2);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.3));
    expect_state(&s, 1, CueState::Paused, "paused");
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let place = gliding_at(&mut s, resumed + samples(1.0), 2.0, "after the resume");
    // From 0.5 s in: the glide moves on 0.75 s of the file, then 2 a second.
    assert!(place > 2.5, "glided from where it paused: {place} s");
    expect_state(&s, 1, CueState::Running, "plays on after the resume");
    assert_eq!(s.stalls(), 0);
}

/// A rate Fade goes on while its Video cue is paused, as it does for an Audio cue: resumed half
/// way through it or after it, begun before the pause or during it, picture and sound go on
/// together from the frame they paused on, at the rate the Fade has then, and hold its last
/// from the sample the Fade ends on.
#[test]
fn a_rate_fade_of_a_paused_video_cue_is_there_on_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    for (begun, held) in [(false, 0.5), (false, 1.5), (true, 0.25), (true, 1.5)] {
        let what = format!("begun before the pause {begun}, held {held} s");
        let mut s = video_show(vec![
            sounding_cue(1, &movie),
            rate_fade(2, 1, 1.0, 2.0, false),
        ]);
        let at = start(&mut s, 1);
        run_to(&mut s, at + samples(0.5));
        let mut fade = s.now();
        if begun {
            start(&mut s, 2);
            run_to(&mut s, at + samples(0.75));
        }
        s.transport(TransportAction::Pause { cue: id(1) });
        if !begun {
            fade = s.now();
            start(&mut s, 2);
        }
        s.run(samples(held));
        s.transport(TransportAction::Resume { cue: id(1) });
        let resumed = s.now();
        // The Fade's end, a lead after its GO if it began on a playing cue.
        let end = (fade + samples(1.0 + if begun { MOVE_LEAD_S } else { 0.0 })).max(resumed);
        run_to(&mut s, resumed + samples(0.15));
        together_gliding(&mut s, &what);
        // At once, with no wait for a stream: a stem beside it stays in step.
        let soon = sound_at(&s, resumed + samples(0.02));
        assert!(soon.is_some_and(|at| at < 0.85), "{what}: {soon:?}");
        gliding_at(&mut s, end + samples(0.15), 2.0, &what);
        expect_state(&s, 1, CueState::Running, &what);
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// A seek of a Video cue in the block a rate Fade's glide waits for its sound to take it over:
/// the glide goes on from the point, picture and sound together, to the Fade's rate.
#[test]
fn a_seek_as_a_rate_fade_begins_keeps_the_glide_of_picture_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let mut s = video_show(vec![
        sounding_cue(1, &movie),
        rate_fade(2, 1, 0.5, 2.0, false),
    ]);
    // The Fade's GO and a seek to 3 s in the same block.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    start(&mut s, 2);
    seek(&mut s, 1, 3.0);
    let moved = s.now();
    let place = gliding_at(&mut s, moved + samples(1.0), 2.0, "after the seek");
    assert!(place > 5.0, "glided on from the point: {place} s");
    assert_eq!(s.stalls(), 0);
}

/// A Devamp cue and a rate Fade of the same looping Video cue fired together: the cue leaves its
/// loop at the end of the pass and picture and sound glide to the Fade's rate together.
#[test]
fn a_devamp_fired_with_a_rate_fade_keeps_the_glide_of_picture_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    // File 0 to 2 s for ever, then the rest once.
    let looping = timed_sounding_cue(1, &movie, |t| {
        t.slices = vec![openlab_core::SliceMarker {
            time: 2.0,
            play_count: 0.into(),
        }];
        t.last_slice_play_count = 1.into();
    });
    let mut s = video_show(vec![
        looping,
        rate_fade(2, 1, 0.5, 2.0, false),
        devamp_cue(3),
    ]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    start(&mut s, 2);
    start(&mut s, 3);
    // The loop is left at 2 s in the file, a little before 1.5 s: read well past it.
    let place = gliding_at(&mut s, at + samples(2.0), 2.0, "past the loop");
    assert!(place > 3.5, "left the loop at 2: {place} s");
    assert_eq!(s.stalls(), 0);
}

/// Flow: the re-opened movie fails again → only that cue breaks with its notice; other cues on
/// the stage and the sound keep playing. Cue 2's movie fails at 1 s and, opened again, at the
/// next frame drawn; cue 1, a movie with sound on the same stage, is seen and heard throughout.
#[test]
fn a_reopened_movie_failing_again_breaks_only_its_cue_and_the_rest_plays_on() {
    let dir = tempfile::tempdir().unwrap();
    let fine = sound_movie!(dir.path(), "fine.mov", (250, 25), "pcm:2:48000");
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let doomed = faulty(dir.path(), &good, "openlab-test-fail-decode-again");
    let mut s = video_show(vec![sounding_cue(1, &fine), video_cue(2, Some(&doomed))]);
    // Cue 2 first, so cue 1 is drawn over it; both are decoded at each draw.
    start(&mut s, 2);
    let at = start(&mut s, 1);
    s.take_outbound();
    let mut broke = false;
    for step in 1..=15 {
        let played = 0.2 * f64::from(step);
        run_to(&mut s, at + samples(played));
        in_step(&mut s, RATE, 25.0, &format!("cue 1, {played} s after GO"));
        s.run(BLOCK);
        if state(&s, 2) == CueState::Broken {
            broke = true;
            break;
        }
    }
    assert!(broke, "cue 2 never broke\n{}", seen(&s));
    assert_eq!(
        s.control().engine().broken_reason(id(2)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    let texts = notice_texts(&mut s);
    assert!(
        texts
            .iter()
            .any(|(c, t)| c == "video_decode_failed" && t.contains("opened again")),
        "{texts:?}"
    );
    assert_eq!(
        reopened(s.control()).len(),
        1,
        "opened again once, not a third time"
    );
    expect_state(&s, 1, CueState::Running, "cue 1 plays on");
    let later = s.now() + samples(0.5);
    run_to(&mut s, later);
    in_step(&mut s, RATE, 25.0, "cue 1 after cue 2 broke");
    heard_throughout(&s, at, at + samples(0.1), s.rendered());
}

/// Cue sound started at sample `at` from its file's start is heard at its place on every
/// hundredth of a second of `from..to`: never interrupted, never moved. (Not within 5 ms of a
/// whole second, where the test track's ramp wraps and the resampled read is not exact.)
fn heard_throughout(s: &OfflineShow, at: u64, from: u64, to: u64) {
    for k in (from..to).step_by(usize::try_from(RATE / 100).unwrap()) {
        let want = (k - at) as f64 / f64::from(RATE);
        if (want - want.round()).abs() > 0.005 {
            sound_is(s, k, want, "heard throughout");
        }
    }
}

// Starts that wait for the picture's file to open: a cue starts once it is ready (QLab 5
// manual p. 680), so its opening frames are shown and its sound starts with them.

/// A copy of `good` whose open takes `SLOW_OPEN` (300 ms) of the hand-moved media clock: a
/// file on a slow disk, however fast the machine.
fn slow_to_open(dir: &Path, good: &Path) -> PathBuf {
    faulty(dir, good, "openlab-test-slow-open")
}

/// The slow open's time on the hand-moved media clock (`SLOW_OPEN` in the stage host).
const SLOW_OPEN_MS: u64 = 300;

/// Flow: a Video cue that was never loaded, its file on a slow disk → GO → the first picture on
/// stage is its first frame, no opening frames skipped, and its sound starts with that frame.
#[test]
fn a_video_cue_never_loaded_its_file_on_a_slow_disk_go_shows_its_first_frame_with_its_sound() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (75, 25), "pcm:2:48000");
    let slow = slow_to_open(dir.path(), &good);
    // Nothing is kept ready ahead: the cue is opened only at its GO.
    let ws = workspace(vec![sounding_cue(1, &slow)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    // The clock moves on while the file opens, as it does live.
    s.wait_for_pictures(false);
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.4));
    expect_state(&s, 1, CueState::Running, "its action has begun");
    assert_eq!(shown(&mut s), None, "nothing on stage while the file opens");
    assert!(silent(&s, at, s.rendered()), "nothing heard while it opens");
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(
        s.wait_for(|c| c.pictures_waiting() == 0),
        "the open is answered\n{}",
        seen(&s)
    );
    let started = s.now();
    s.wait_for_pictures(true);
    assert_eq!(on_stage(&mut s, "once open"), 0, "its first frame first");
    run_to(&mut s, started + samples(0.1));
    let sound = in_step(&mut s, RATE, 25.0, "0.1 s after it opened");
    assert!(
        (sound - 0.1).abs() < 0.02,
        "the sound began with the first frame: at {sound} s"
    );
    assert!(silent(&s, at, started), "no sound before the first frame");
    sound_is(&s, started + samples(0.05), 0.05, "the sound's start");
    assert!(notices(&mut s).iter().any(|c| c == "cold_start"));
    // Its whole three seconds from its first frame: the wait moved its end.
    run_to(&mut s, started + samples(2.9));
    expect_state(&s, 1, CueState::Running, "plays its last frames");
    run_to(&mut s, started + samples(3.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ends after its last frame");
    assert_eq!(s.stalls(), 0);
}

/// Flow: a Video cue whose file is slow to open → GO → another picture on the same layer → GO →
/// the first cue's file opens → the second cue's picture stays on top, as it was started later
/// (QLab 5 manual p. 213), however close the two GOs; also with the first cue paused and resumed,
/// or moved in time, while its file opens, and on a stage host started since. With its start
/// put off past the second's by its pre-wait, the first cue lies on top.
#[test]
fn a_cue_slow_to_open_lies_under_the_one_started_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "a.mov", (200, 25));
    let slow = slow_to_open(dir.path(), &movie);
    let png = make(dir.path(), "b.png", "png", None);
    for (gap, how) in [
        (0.02, ""),
        (0.25, ""),
        (1.0, ""),
        (0.1, "paused and resumed"),
        (0.1, "moved in time"),
        (0.1, "pre-wait"),
    ] {
        let mut first = video_cue(1, Some(&slow));
        first.pre_wait = if how == "pre-wait" { 0.2 } else { 0.0 };
        let ws = workspace(vec![first, still_cue(2, &png, None)]);
        let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
        s.wait_for_pictures(false);
        let at = start(&mut s, 1);
        run_to(&mut s, at + samples(gap));
        if how == "paused and resumed" {
            s.transport(TransportAction::Pause { cue: id(1) });
        }
        let b = start(&mut s, 2);
        assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
        run_to(&mut s, b + samples(0.15));
        if how == "paused and resumed" {
            s.transport(TransportAction::Resume { cue: id(1) });
        }
        if how == "moved in time" {
            s.transport(TransportAction::Seek {
                cue: id(1),
                position: 1.0,
            });
        }
        let what = format!("{gap} s apart, {how}");
        assert_eq!(on_stage(&mut s, &what), 0, "the still alone: {what}");
        s.control().advance_stage_media_clock(SLOW_OPEN_MS);
        assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
        let started = s.now();
        run_to(&mut s, started + samples(1.0));
        let on_top = on_stage(&mut s, &what);
        if how == "pre-wait" {
            assert!((20..=30).contains(&on_top), "{what}: {on_top}");
            continue;
        }
        assert_eq!(on_top, 0, "the still, started later: {what}\n{}", seen(&s));
        if gap == 0.25 {
            kill_stage_host(&mut s);
            s.control().advance_stage_media_clock(SLOW_OPEN_MS);
            assert!(s.wait_for(|c| c.pictures_opened() == 2), "{}", seen(&s));
            s.run(BLOCK);
            assert_eq!(on_stage(&mut s, &what), 0, "after a relaunch: {what}");
        }
        s.transport(TransportAction::HardStop { cue: id(2) });
        s.run(2 * BLOCK);
        let below = on_stage(&mut s, &what);
        assert!(below >= 24, "the movie plays on below: {what}: {below}");
    }
}

/// Flow: the same cue loaded first (standing by, or by a Load) → GO → its first frame is on
/// stage at once, within a refresh of the GO, with its sound: nothing waits for the slow disk.
#[test]
fn the_same_cue_loaded_first_go_shows_its_first_frame_at_once_with_its_sound() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (75, 25), "pcm:2:48000");
    let slow = slow_to_open(dir.path(), &good);
    let ws = workspace(vec![sounding_cue(1, &slow), sounding_cue(2, &slow)]);
    // Only the cue standing by is kept ready.
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 1);
    s.wait_for_pictures(false);
    // Standing by: its picture is opened ahead.
    assert!(s.wait_for(|c| c.pictures_primed().0 == 1), "{}", seen(&s));
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "the cue standing by is opened ahead\n{}",
        seen(&s)
    );
    let at = go(&mut s);
    assert_eq!(s.control().pictures_waiting(), 0, "GO waits for nothing");
    assert_eq!(on_stage(&mut s, "at its GO"), 0, "its first frame at once");
    run_to(&mut s, at + samples(0.1));
    let sound = in_step(&mut s, RATE, 25.0, "0.1 s after GO");
    assert!((sound - 0.1).abs() < 0.02, "the sound is at {sound} s");
    sound_is(&s, at + samples(0.05), 0.05, "its sound from the GO");
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    // Loaded by a Load (it is not standing by now): opened then, played at once.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(
        s.wait_for(|c| c.pictures_opened() == 1),
        "the loaded cue's file opens\n{}",
        seen(&s)
    );
    let at = start(&mut s, 1);
    assert_eq!(
        s.control().pictures_waiting(),
        0,
        "the start waits for nothing"
    );
    assert_eq!(
        on_stage(&mut s, "at its start"),
        0,
        "its first frame at once"
    );
    run_to(&mut s, at + samples(0.1));
    let sound = in_step(&mut s, RATE, 25.0, "0.1 s after the start");
    assert!((sound - 0.1).abs() < 0.02, "the sound is at {sound} s");
    sound_is(&s, at + samples(0.05), 0.05, "its sound from the start");
    assert_eq!(s.stalls(), 0);
}

/// Exports `new` over `movie` as an editor does: renamed into its place, or (`in_place`)
/// written over the file that is there.
fn export_over(new: &Path, movie: &Path, in_place: bool) {
    if in_place {
        std::fs::write(movie, std::fs::read(new).unwrap()).unwrap();
    } else {
        std::fs::rename(new, movie).unwrap();
    }
}

/// The media watch finds a file changed since its last pass: it says so once two passes in a
/// row saw the same new file.
fn watch_sees_the_change(s: &mut OfflineShow) {
    assert!(!s.watch_pass(), "told only once it has settled");
    assert!(s.watch_pass(), "the change is seen");
}

/// The one cue standing by has its picture and its sound open ahead.
fn stands_by(s: &mut OfflineShow) {
    assert!(
        s.wait_for(
            |c| c.pictures_primed() == (1, 1) && c.prepared_streams().iter().all(|h| h.is_primed())
        ),
        "opened ahead\n{}",
        seen(s)
    );
}

/// Two seconds of 50 frames a second play from `at`, picture and sound together, to their end:
/// the new file, where the old one has 25 frames a second and lasts three seconds.
fn plays_the_new_movie(s: &mut OfflineShow, at: u64, what: &str) {
    for t in [0.5, 1.0, 1.5] {
        run_to(s, at + samples(t));
        expect_state(s, 1, CueState::Running, what);
        let sound = in_step(s, RATE, 50.0, &format!("{what}, {t} s after GO"));
        assert!((sound - t).abs() < 0.03, "{what}: {sound} s at {t} s");
    }
    run_to(s, at + samples(2.1));
    expect_state(s, 1, CueState::Idle, &format!("{what}: ends with the new"));
    assert_eq!(shown(s), None, "{what}");
}

/// Flow: a Video cue stands by, its picture open ahead → its movie is exported again under the
/// same name, renamed into place, or written over the old file with a picture of another size →
/// GO shows the new movie, with its sound, to the new movie's end.
#[test]
fn a_movie_exported_again_while_its_cue_stands_by_go_plays_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    for in_place in [false, true] {
        let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
        let (what, new) = if in_place {
            let kind = "hap-half+pcm:2:48000";
            let new = make(dir.path(), "new.mov", kind, Some((100, 50)));
            ("written over", new)
        } else {
            let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
            ("renamed over", new)
        };
        let mut s = video_show(vec![sounding_cue(1, &movie)]);
        stands_by(&mut s);
        assert!(!s.watch_pass(), "nothing has changed yet");
        export_over(&new, &movie, in_place);
        watch_sees_the_change(&mut s);
        s.settle_media();
        stands_by(&mut s);
        let at = go(&mut s);
        plays_the_new_movie(&mut s, at, what);
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// A show of `cues`, the picture of the first (its `movie`) open ahead and its sound's open held
/// back by a slow disk, and `new` put in the movie's place since.
fn exported_between_opens(cues: Vec<Cue>, movie: &Path, new: &Path) -> OfflineShow {
    gate(movie);
    let set = |c: &mut ControlConfig| c.streamer.before_open = gated_open;
    let count = cues.len();
    let mut s = video_show_config(workspace(cues), &[], |_| {}, set);
    s.wait_for_pictures(false);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (count, count)),
        "{}",
        seen(&s)
    );
    let sounds = s.control().prepared_streams();
    assert!(sounds.len() == 1 && sounds.iter().all(|h| !h.is_primed()));
    export_over(new, movie, false);
    s
}

/// The disk answers: the sound finds the new movie, and its cue's picture is let go and opened
/// again with it (`left` pictures of other cues stay up).
fn opened_again(s: &mut OfflineShow, movie: &Path, left: usize) {
    release(movie);
    assert!(s.wait_for(|c| c.pictures_live() == left), "{}", seen(s));
    assert!(
        s.wait_for(|c| c.pictures_waiting() == 0 && c.pictures_opened() == left + 1),
        "{}",
        seen(s)
    );
}

/// Flow: a Video cue is being made ready, its picture open ahead and its sound still to be opened
/// (a slow disk) → its movie is exported again under the same name → GO before the media watch
/// has looked, while the sound is still being opened or once it is: GO waits for no disk, the old
/// picture is never up with the new sound, and the new movie plays whole, picture and sound.
#[test]
fn a_movie_exported_again_between_its_pictures_open_and_its_sounds_plays_as_one_movie() {
    let dir = tempfile::tempdir().unwrap();
    // The new sound is of the old one's kind, or of another (its rate).
    for (go_meanwhile, sound) in [
        (true, "pcm:2:48000"),
        (true, "pcm:2:44100"),
        (false, "pcm:2:48000"),
    ] {
        let what = format!("GO meanwhile {go_meanwhile}, new sound {sound}");
        let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
        let new = sound_movie!(dir.path(), "new.mov", (100, 50), sound);
        let mut s = exported_between_opens(vec![sounding_cue(1, &movie)], &movie, &new);
        let at = if go_meanwhile {
            let at = go(&mut s);
            s.run_unsettled(samples(0.05));
            assert!(shown(&mut s).is_some(), "{what}: the picture is up at GO");
            opened_again(&mut s, &movie, 0);
            assert!(silent(&s, at, s.rendered()), "{what}: with no sound");
            s.now()
        } else {
            release(&movie);
            stands_by(&mut s);
            s.settle_media();
            stands_by(&mut s);
            go(&mut s)
        };
        plays_the_new_movie(&mut s, at, &what);
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// The same with another cue's picture over it, started with it: the movie opened again stays
/// under that one.
#[test]
fn a_movie_opened_again_lies_where_it_did_among_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let still = make(dir.path(), "over.png", "png", None);
    let cues = vec![sounding_cue(1, &movie), still_cue(2, &still, None)];
    let mut s = exported_between_opens(cues, &movie, &new);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run_unsettled(samples(0.1));
    assert_eq!(shown(&mut s), Some(0), "the still is on top");
    opened_again(&mut s, &movie, 1);
    let at = s.now();
    run_to(&mut s, at + samples(0.5));
    assert_eq!(shown(&mut s), Some(0), "and stays there");
    s.transport(TransportAction::HardStop { cue: id(2) });
    s.run(2 * BLOCK);
    assert!(on_stage(&mut s, "the still gone") > 10, "the movie below");
}

/// The disk answers so late that the old movie's length passes while the new one is opened: the cue
/// does not end by it, and ends with the new movie, nothing of it left up.
#[test]
fn a_movie_exported_again_ends_by_its_own_length_when_the_old_one_passes_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let mut s = exported_between_opens(vec![sounding_cue(1, &movie)], &movie, &new);
    go(&mut s);
    s.run_unsettled(samples(2.9));
    release(&movie);
    assert!(s.wait_for(|c| c.pictures_live() == 0), "{}", seen(&s));
    s.run_unsettled(samples(0.2));
    expect_state(&s, 1, CueState::Running, "the new movie is still to play");
    assert!(
        s.wait_for(|c| c.pictures_waiting() == 0 && c.pictures_opened() == 1),
        "{}",
        seen(&s)
    );
    s.run(samples(1.5));
    expect_state(&s, 1, CueState::Running, "plays the new movie");
    s.run(samples(1.0));
    expect_state(&s, 1, CueState::Idle, "ends with it");
    assert_eq!(shown(&mut s), None, "nothing is left up");
    assert_eq!(s.stalls(), 0);
}

/// One GO starts four Video cues of one movie, exported again once before their sounds are opened:
/// that is one replacement, and all four play the new movie.
#[test]
fn a_movie_exported_again_once_is_opened_again_for_every_cue_started_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let mut cues: Vec<Cue> = (1..=4).map(|i| sounding_cue(i, &movie)).collect();
    for c in cues.iter_mut().take(3) {
        c.continue_mode = openlab_core::ContinueMode::AutoContinue;
    }
    gate(&movie);
    let set = |c: &mut ControlConfig| c.streamer.before_open = gated_open;
    let mut s = video_show_config(workspace(cues), &[], |_| {}, set);
    s.wait_for_pictures(false);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (4, 4)),
        "{}",
        seen(&s)
    );
    export_over(&new, &movie, false);
    go(&mut s);
    s.run_unsettled(samples(0.05));
    release(&movie);
    assert!(s.wait_for(|c| c.pictures_live() == 0), "{}", seen(&s));
    assert!(
        s.wait_for(|c| c.pictures_waiting() == 0 && c.pictures_opened() == 4),
        "{}",
        seen(&s)
    );
    s.run(samples(0.5));
    for i in 1..=4 {
        expect_state(&s, i, CueState::Running, "plays the new movie");
        assert_eq!(problems(&s, i), vec![], "nor broken");
    }
    assert_eq!(s.stalls(), 0);
}

/// The same with the cue paused, or stopped with a fade, while its sound is still being opened:
/// paused, it holds and its resume plays the new movie on from there, both together; stopped, it
/// goes, never heard.
#[test]
fn a_cue_paused_or_stopped_before_its_sound_finds_another_movie_keeps_to_that() {
    let dir = tempfile::tempdir().unwrap();
    for stopped in [false, true] {
        let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
        let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
        let mut s = exported_between_opens(vec![sounding_cue(1, &movie)], &movie, &new);
        let at = go(&mut s);
        s.run_unsettled(samples(0.5));
        if stopped {
            s.transport(TransportAction::Stop {
                cue: id(1),
                fade_out: Some(openlab_core::FadeSpec {
                    duration: 0.5,
                    curve: openlab_core::FadeCurve::Linear,
                }),
            });
            s.run_unsettled(samples(0.1));
            release(&movie);
            s.run(samples(0.6));
            expect_state(&s, 1, CueState::Idle, "stopped");
            assert_eq!(shown(&mut s), None, "stopped");
            assert!(silent(&s, at, s.rendered()), "never heard");
            assert_eq!(problems(&s, 1), vec![], "nor broken");
            continue;
        }
        s.transport(TransportAction::Pause { cue: id(1) });
        s.run_unsettled(samples(0.1));
        release(&movie);
        assert!(s.wait_for(|c| c.pictures_live() == 0), "{}", seen(&s));
        assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
        s.run(samples(0.1));
        expect_state(&s, 1, CueState::Paused, "still");
        assert!(silent(&s, at, s.rendered()), "nothing heard yet");
        s.wait_for_pictures(true);
        s.transport(TransportAction::Resume { cue: id(1) });
        s.run(samples(0.4));
        let sound = in_step(&mut s, RATE, 50.0, "resumed");
        assert!((0.8..1.0).contains(&sound), "the sound is at {sound} s");
        s.run(samples(1.3));
        expect_state(&s, 1, CueState::Idle, "ends with the new movie");
        assert_eq!(s.stalls(), 0);
    }
}

/// Flow: the same the other way round, the sound open ahead and the picture still opening: the
/// new picture is never shown with the old sound.
#[test]
fn a_movie_exported_again_between_its_sounds_open_and_its_pictures_plays_as_one_movie() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let movie = slow_to_open(dir.path(), &good);
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |_| {});
    s.wait_for_pictures(false);
    assert!(
        s.wait_for(
            |c| c.pictures_primed() == (1, 0) && c.prepared_streams().iter().all(|h| h.is_primed())
        ),
        "{}",
        seen(&s)
    );
    export_over(&new, &movie, false);
    let at = go(&mut s);
    s.run(samples(0.05));
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    s.settle_media();
    // The new movie's own open is slow too.
    if s.control().pictures_waiting() == 1 {
        s.control().advance_stage_media_clock(SLOW_OPEN_MS);
        assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    }
    let started = s.now();
    assert!(silent(&s, at, s.rendered()), "nothing of the old sound");
    plays_the_new_movie(&mut s, started, "the sound open first");
    assert_eq!(s.stalls(), 0);
}

/// One GO starts two Video cues, the movie of the first exported again between its picture's open
/// and its sound's: the other plays on untouched while the first is opened again.
#[test]
fn a_movie_exported_again_between_its_opens_leaves_the_cue_started_with_it_playing() {
    let dir = tempfile::tempdir().unwrap();
    let a = sound_movie!(dir.path(), "a.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let b = movie!(dir.path(), "b.mov", (75, 25));
    let mut first = sounding_cue(1, &a);
    first.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let mut s = exported_between_opens(vec![first, movie_on(2, &b, stage_id())], &a, &new);
    let at = go(&mut s);
    s.run_unsettled(samples(0.05));
    opened_again(&mut s, &a, 1);
    assert!(silent(&s, at, s.rendered()), "nothing heard before");
    let started = s.now();
    run_to(&mut s, started + samples(1.0));
    let sound = sound_at(&s, started + samples(0.9)).unwrap();
    assert!((sound - 0.9).abs() < 0.03, "the sound is at {sound} s");
    run_to(&mut s, started + samples(2.1));
    expect_state(&s, 1, CueState::Idle, "ends with the new movie");
    expect_state(&s, 2, CueState::Running, "started at the GO");
    run_to(&mut s, at + samples(3.1));
    expect_state(&s, 2, CueState::Idle, "as long as ever");
    assert_eq!(s.stalls(), 0);
}

/// Flow: a Video cue is loaded by a Load → its movie is exported again under the same name → a
/// start shows the new movie, with its sound, to the new movie's end.
#[test]
fn a_movie_exported_again_while_its_cue_is_loaded_a_start_plays_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
    assert!(!s.watch_pass(), "nothing has changed yet");
    export_over(&new, &movie, false);
    watch_sees_the_change(&mut s);
    s.settle_media();
    expect_state(&s, 1, CueState::Loaded, "");
    let at = start(&mut s, 1);
    plays_the_new_movie(&mut s, at, "loaded");
    assert_eq!(s.stalls(), 0);
}

/// A still replaced by one of another size while its cue stands by: GO shows the new one.
#[test]
fn a_still_exported_again_at_another_size_while_its_cue_stands_by_go_shows_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let still = make(dir.path(), "card.png", "png", None);
    let wide = make(dir.path(), "new.png", "wide-png", None);
    let mut s = video_show(vec![still_cue(1, &still, None)]);
    stands_by(&mut s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    export_over(&wide, &still, true);
    watch_sees_the_change(&mut s);
    s.settle_media();
    stands_by(&mut s);
    go(&mut s);
    s.run(samples(0.2));
    let (card, colours) = probe_at(&mut s, &[[0.1, 0.5], [0.9, 0.5]]);
    assert_eq!(card, None, "the old card is not shown");
    let [[r, g, b, _], [r2, g2, b2, _]] = colours.as_slice() else {
        panic!("{colours:?}")
    };
    // The new still is bands: red at its left end, yellow at its right.
    assert!(*r > 150 && *g < 100 && *b < 100, "{colours:?}");
    assert!(*r2 > 150 && *g2 > 150 && *b2 < 100, "{colours:?}");
    expect_state(&s, 1, CueState::Running, "a good file never breaks its cue");
}

/// GO on a cue with nothing open yet while its replaced movie's new probe is still running:
/// nothing of the old movie is shown or heard, the operator is told the cue waits, and the new
/// one plays from its head once it is known.
#[test]
fn go_on_a_cue_not_ready_whose_movie_is_exported_again_waits_and_plays_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = gated_video_show_config(ws, |_| {}, |c| c.prime_cues = 0);
    assert!(!s.watch_pass(), "nothing has changed yet");
    export_over(&new, &movie, false);
    GATED.lock().unwrap().push(movie.clone());
    watch_sees_the_change(&mut s);
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    expect_state(&s, 1, CueState::Running, "waits, not broken");
    assert_eq!(shown(&mut s), None, "the old movie is not shown");
    assert!(silent(&s, at, s.rendered()), "nor heard");
    assert!(notices(&mut s).iter().any(|c| c == "probe_wait"));
    release_probe(&movie);
    s.settle_media();
    let released = s.now();
    plays_the_new_movie(&mut s, released, "once read");
}

/// GO on the very tick the new answer is in, before anything of the new movie is open: the new
/// one plays, whole.
#[test]
fn go_as_the_answer_about_a_movie_exported_again_lands_plays_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let mut s = gated_video_show(vec![sounding_cue(1, &movie)]);
    stands_by(&mut s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    export_over(&new, &movie, false);
    GATED.lock().unwrap().push(movie.clone());
    watch_sees_the_change(&mut s);
    release_probe(&movie);
    s.settle_media();
    go(&mut s);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let started = s.now();
    plays_the_new_movie(&mut s, started, "at once");
}

/// Only the modified time of `file` moves (a touch, a folder copied over itself).
fn touch(file: &Path) {
    let was = std::fs::metadata(file).unwrap().modified().unwrap();
    let f = std::fs::File::options().write(true).open(file).unwrap();
    f.set_modified(was + Duration::from_secs(60)).unwrap();
}

/// Flow: a Video cue stands by → its file is touched, or exported again → GO while the new probe
/// is still running plays what stands by at once, picture and sound together, on past the limit
/// a start waits for a probe; and the answer changes nothing in what plays.
#[test]
fn go_on_a_ready_cue_whose_file_is_being_read_again_plays_it_at_once() {
    let dir = tempfile::tempdir().unwrap();
    for replaced in [false, true] {
        let what = if replaced { "replaced" } else { "touched" };
        let movie = sound_movie!(dir.path(), "clip.mov", (175, 25), "pcm:2:48000");
        let mut s = gated_video_show(vec![sounding_cue(1, &movie)]);
        stands_by(&mut s);
        assert_eq!(s.control().prepared_streams().len(), 1, "its sound too");
        assert!(!s.watch_pass(), "nothing has changed yet");
        if replaced {
            let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcmb:2:48000");
            export_over(&new, &movie, false);
        } else {
            touch(&movie);
        }
        GATED.lock().unwrap().push(movie.clone());
        watch_sees_the_change(&mut s);
        s.run(samples(0.3));
        assert_eq!(s.control().pictures_primed(), (1, 1), "{what}: still ready");
        s.take_outbound();
        let at = go(&mut s);
        assert_eq!(
            s.control().pictures_waiting(),
            0,
            "{what}: waits for nothing"
        );
        for t in [0.1, 2.5, 5.5] {
            run_to(&mut s, at + samples(t));
            expect_state(&s, 1, CueState::Running, what);
            let sound = in_step(&mut s, RATE, 25.0, &format!("{what}, {t} s after GO"));
            assert!((sound - t).abs() < 0.03, "{what}: {sound} s at {t} s");
        }
        sound_is(&s, at + samples(0.05), 0.05, "its sound from the start");
        assert!(!notices(&mut s).iter().any(|c| c == "probe_wait"), "{what}");
        release_probe(&movie);
        s.settle_media();
        run_to(&mut s, at + samples(6.5));
        in_step(&mut s, RATE, 25.0, &format!("{what}, after the answer"));
        run_to(&mut s, at + samples(7.1));
        expect_state(&s, 1, CueState::Idle, "ended at its end");
        if replaced {
            let at = start(&mut s, 1);
            run_to(&mut s, at + samples(1.0));
            let frame = on_stage(&mut s, "the next start plays the new one");
            assert!((49..=50).contains(&frame), "{frame}");
            assert!(outputs_at(&s, at + samples(0.9)).1 < 0.0, "the new sound");
        }
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// A preview of a cue standing by while its replaced file is being read again plays what stands
/// by at once, picture and sound together, as a GO does.
#[test]
fn a_preview_of_a_cue_whose_file_is_being_read_again_plays_what_stands_by() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcmb:2:48000");
    let mut s = gated_video_show(vec![sounding_cue(1, &movie)]);
    stands_by(&mut s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    export_over(&new, &movie, false);
    GATED.lock().unwrap().push(movie.clone());
    watch_sees_the_change(&mut s);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(samples(0.6));
    in_step(&mut s, RATE, 25.0, "the preview");
    let heard = heard(&s).1;
    assert!(
        heard > 0.0,
        "the sound of the file its picture shows: {heard}"
    );
    release_probe(&movie);
    s.settle_media();
    s.run(samples(0.5));
    in_step(&mut s, RATE, 25.0, "the preview after the answer");
    assert_eq!(s.stalls(), 0);
}

/// Files touched again and again while their cue stands by open nothing again and leave
/// nothing behind. (Windows gives no file id, so there it may be another file: opened again.)
#[cfg(unix)]
#[test]
fn a_touched_movie_is_not_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    stands_by(&mut s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    for _ in 0..3 {
        touch(&movie);
        watch_sees_the_change(&mut s);
        s.settle_media();
        s.run(samples(0.1));
    }
    assert_eq!(s.control().picture_opens_ahead(), 1, "opened once");
    let hits = s.control().prime_hits();
    let at = go(&mut s);
    assert_eq!(s.control().prime_hits(), hits + 1, "its sound stood by too");
    run_to(&mut s, at + samples(0.5));
    in_step(&mut s, RATE, 25.0, "as it was");
}

/// Movies exported again and again while their cue stands by leave one picture open.
#[test]
fn a_movie_exported_again_and_again_leaves_nothing_open_behind() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    stands_by(&mut s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    for n in 0..4 {
        let new = sound_movie!(dir.path(), "new.mov", (100 + n, 50), "pcm:2:48000");
        export_over(&new, &movie, false);
        watch_sees_the_change(&mut s);
        s.settle_media();
        stands_by(&mut s);
    }
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.0));
    in_step(&mut s, RATE, 50.0, "the last one");
    assert_eq!(s.control().pictures_live(), 1);
    assert_eq!(s.control().live_voices(), 1);
}

/// One GO starts two Video cues, the file of the first being read again: both play at once.
#[test]
fn one_go_of_two_cues_is_not_held_by_the_file_of_one_being_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let a = sound_movie!(dir.path(), "a.mov", (175, 25), "pcm:2:48000");
    let b = movie!(dir.path(), "b.mov", (175, 25));
    let mut first = sounding_cue(1, &a);
    first.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let mut s = gated_video_show(vec![first, movie_on(2, &b, stage_id())]);
    assert!(
        s.wait_for(
            |c| c.pictures_primed() == (2, 2) && c.prepared_streams().iter().all(|h| h.is_primed())
        ),
        "{}",
        seen(&s)
    );
    assert!(!s.watch_pass(), "nothing has changed yet");
    touch(&a);
    GATED.lock().unwrap().push(a.clone());
    watch_sees_the_change(&mut s);
    s.run(samples(0.1));
    let at = go(&mut s);
    assert_eq!(s.control().pictures_waiting(), 0, "neither waits");
    run_to(&mut s, at + samples(5.5));
    for n in [1, 2] {
        expect_state(&s, n, CueState::Running, "");
    }
    in_step(&mut s, RATE, 25.0, "both at once");
    release_probe(&a);
    s.settle_media();
}

/// GO on a cue with nothing open yet while its file, replaced, is read again: it waits, told to
/// the operator, and at the limit plays, picture and sound of the file that is there: a file that
/// played at its last answer never breaks its cue for a slow probe. (A file read for the first
/// time still does.)
#[test]
fn go_on_a_cue_not_ready_whose_files_probe_is_slow_plays_it_at_the_hold_limit() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = gated_video_show_config(ws, |_| {}, |c| c.prime_cues = 0);
    assert!(!s.watch_pass(), "nothing has changed yet");
    let new = sound_movie!(dir.path(), "new.mov", (150, 50), "pcmb:2:48000");
    export_over(&new, &movie, false);
    GATED.lock().unwrap().push(movie.clone());
    watch_sees_the_change(&mut s);
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(4.9));
    expect_state(&s, 1, CueState::Running, "waits");
    assert_eq!(shown(&mut s), None, "nothing shown yet");
    assert!(silent(&s, at, s.rendered()), "nor heard");
    assert!(notices(&mut s).iter().any(|c| c == "probe_wait"));
    run_to(&mut s, at + samples(5.0) + BLOCK);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let started = s.now();
    run_to(&mut s, started + samples(1.1));
    expect_state(&s, 1, CueState::Running, "plays, not broken");
    let heard = heard(&s).1;
    let frame = on_stage(&mut s, "the new movie");
    assert!((53..=56).contains(&frame) && heard < 0.0, "{frame} {heard}");
    release_probe(&movie);
    s.settle_media();
    run_to(&mut s, started + samples(3.2));
    expect_state(&s, 1, CueState::Idle, "to its end");
}

/// GO on a cue with nothing open yet whose movie was only touched, while it is read again: it is
/// the same movie, so the cue starts at once, picture and sound, and no answer it gets meanwhile
/// moves it. (Windows gives no file id to tell a touched file by: the cue waits there.)
#[cfg(unix)]
#[test]
fn go_on_a_cue_not_ready_whose_movie_was_only_touched_starts_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = gated_video_show_config(ws, |_| {}, |c| c.prime_cues = 0);
    assert!(!s.watch_pass(), "nothing has changed yet");
    touch(&movie);
    GATED.lock().unwrap().push(movie.clone());
    watch_sees_the_change(&mut s);
    assert_eq!(s.control().probes_pending(), 1, "being read again");
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.0));
    expect_state(&s, 1, CueState::Running, "");
    let sound = in_step(&mut s, RATE, 25.0, "at once");
    assert!((sound - 1.0).abs() < 0.03, "{sound}");
    assert_eq!(notices(&mut s), Vec::<String>::new());
    release_probe(&movie);
    s.settle_media();
    run_to(&mut s, at + samples(2.0));
    in_step(&mut s, RATE, 25.0, "after the answer");
    run_to(&mut s, at + samples(3.0) + 3 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "to its end");
}

/// Cues that played to their natural end, the playhead still at them, are opened ahead again, so
/// their next GO waits for nothing.
#[test]
fn cues_that_played_to_their_end_are_opened_ahead_again() {
    let dir = tempfile::tempdir().unwrap();
    let a = sound_movie!(dir.path(), "a.mov", (25, 25), "pcm:2:48000");
    let b = movie!(dir.path(), "b.mov", (25, 25));
    let mut s = video_show(vec![sounding_cue(1, &a), video_cue(2, Some(&b))]);
    let ready = |s: &mut OfflineShow| {
        let ready = s.wait_for(|c| c.pictures_primed() == (2, 2));
        assert!(ready, "{}", seen(s));
    };
    ready(&mut s);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(1.5));
    expect_state(&s, 1, CueState::Idle, "ended");
    expect_state(&s, 2, CueState::Idle, "ended");
    ready(&mut s);
}

/// Flow: a Video cue is loaded → its file is touched, or exported again, and is being read again
/// → a start plays what is loaded at once, and so do a pause and a resume. A cue loaded
/// meanwhile takes what stands by.
#[test]
fn a_loaded_or_paused_cue_whose_file_is_being_read_again_starts_at_once() {
    let dir = tempfile::tempdir().unwrap();
    for (replaced, before) in [(false, true), (true, true), (true, false)] {
        let what = format!("replaced {replaced}, loaded before {before}");
        let movie = sound_movie!(dir.path(), "clip.mov", (175, 25), "pcm:2:48000");
        let mut s = gated_video_show(vec![sounding_cue(1, &movie)]);
        stands_by(&mut s);
        let to = if before { 1.0 } else { 0.0 };
        let load = |s: &mut OfflineShow| {
            s.transport(TransportAction::Load { cue: id(1), at: to });
            assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(s));
            s.run(samples(0.2));
        };
        if before {
            load(&mut s);
        }
        assert!(!s.watch_pass(), "nothing has changed yet");
        if replaced {
            let new = sound_movie!(dir.path(), "new.mov", (250, 50), "pcmb:2:48000");
            export_over(&new, &movie, false);
        } else {
            touch(&movie);
        }
        GATED.lock().unwrap().push(movie.clone());
        watch_sees_the_change(&mut s);
        if !before {
            load(&mut s);
        }
        let at = start(&mut s, 1);
        run_to(&mut s, at + samples(0.5));
        let sound = in_step(&mut s, RATE, 25.0, &what);
        assert!((sound - to - 0.5).abs() < 0.03, "{what}: {sound}");
        s.transport(TransportAction::Pause { cue: id(1) });
        s.run(samples(0.2));
        s.transport(TransportAction::Resume { cue: id(1) });
        s.run(samples(0.7));
        in_step(&mut s, RATE, 25.0, &format!("{what}, resumed"));
        release_probe(&movie);
        s.settle_media();
        s.transport(TransportAction::Pause { cue: id(1) });
        s.run(samples(0.2));
        s.transport(TransportAction::Resume { cue: id(1) });
        s.run(samples(0.7));
        in_step(
            &mut s,
            RATE,
            25.0,
            &format!("{what}, resumed after the answer"),
        );
    }
}

/// Files of cues near the playhead are read again first, whether they have sound or not: a
/// silent movie and a still, last of many changed files, are answered while the others wait.
#[test]
fn a_silent_movie_and_a_still_near_the_playhead_are_read_before_other_changed_files() {
    let dir = tempfile::tempdir().unwrap();
    let others: Vec<PathBuf> = (0..5)
        .map(|n| make(dir.path(), &format!("a{n}.png"), "png", None))
        .collect();
    let silent = movie!(dir.path(), "y.mov", (75, 25));
    let still = make(dir.path(), "z.png", "png", None);
    let mut cues = vec![video_cue(1, Some(&silent)), still_cue(2, &still, None)];
    cues.extend((others.iter().zip(10..)).map(|(file, n)| still_cue(n, file, None)));
    let ws = workspace(cues);
    let mut s = gated_video_show_config(ws, |_| {}, |c| c.prime_cues = 2);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (2, 2)),
        "{}",
        seen(&s)
    );
    assert!(!s.watch_pass(), "nothing has changed yet");
    let new = movie!(dir.path(), "new.mov", (100, 50));
    export_over(&new, &silent, false);
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    export_over(&wide, &still, false);
    others.iter().for_each(|f| touch(f));
    GATED.lock().unwrap().extend(others.iter().cloned());
    watch_sees_the_change(&mut s);
    s.run(samples(0.1));
    // One of the workers held by the others is free again: what it takes next is the urgent.
    release_probe(&others[0]);
    release_probe(&others[1]);
    let opens = s.control().picture_opens_ahead();
    assert!(
        s.wait_for(|c| c.picture_opens_ahead() == opens + 2 && c.pictures_primed() == (2, 2)),
        "both opened again on their new files\n{}",
        seen(&s)
    );
    assert_eq!(s.stalls(), 0, "no wait ran out");
    others.iter().for_each(|f| release_probe(f));
    s.settle_media();
}

/// The new movies a playing one is replaced by in the tests below: shorter, as long, and with
/// its sound at another rate. Each has 50 frames a second and says it is the new one.
const REPLACEMENTS: [((u16, u16), &str); 3] = [
    ((100, 50), "pcmb:2:48000"),
    ((250, 50), "pcmb:2:48000"),
    ((250, 50), "pcmb:2:44100"),
];

/// Cue 1 plays a movie of 5 s from `at`, 25 frames a second; a second in, its movie is exported
/// again (`new`), and the watch has `noticed` it or not yet.
fn replace_while_playing(s: &mut OfflineShow, movie: &Path, new: &Path, noticed: bool) -> u64 {
    stands_by(s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    let at = go(s);
    run_to(s, at + samples(1.0));
    export_over(new, movie, false);
    if noticed {
        watch_sees_the_change(s);
        s.settle_media();
    }
    s.take_outbound();
    at
}

/// Flow: a Video cue plays → its movie is exported again under the same name → a seek, playing
/// or paused: the cue plays on from the point in the movie it started with, its picture and its
/// sound, to that movie's end.
#[test]
fn a_seek_of_a_playing_movie_exported_again_stays_in_the_movie_it_started_with() {
    let dir = tempfile::tempdir().unwrap();
    for noticed in [true, false] {
        for (n, (size, sound)) in REPLACEMENTS.into_iter().enumerate() {
            let what = format!("noticed {noticed}, new movie {n}");
            let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000");
            let new = sound_movie!(dir.path(), "new.mov", size, sound);
            let mut s = video_show(vec![sounding_cue(1, &movie)]);
            replace_while_playing(&mut s, &movie, &new, noticed);
            seek(&mut s, 1, 0.5);
            let moved = s.now();
            run_to(&mut s, moved + samples(0.5));
            expect_state(&s, 1, CueState::Running, &what);
            let at = in_step(&mut s, RATE, 25.0, &what);
            assert!((at - 1.0).abs() < 0.03, "{what}: the sound at {at} s");
            s.transport(TransportAction::Pause { cue: id(1) });
            s.run(samples(0.2));
            seek(&mut s, 1, 3.0);
            s.run(samples(0.3));
            assert_eq!(shown(&mut s), Some(75), "{what}: held on the frame at 3 s");
            s.transport(TransportAction::Resume { cue: id(1) });
            let resumed = s.now();
            run_to(&mut s, resumed + samples(1.5));
            let at = in_step(&mut s, RATE, 25.0, &what);
            assert!((at - 4.5).abs() < 0.03, "{what}: the sound at {at} s");
            run_to(&mut s, resumed + samples(2.0) + 2 * BLOCK);
            expect_state(&s, 1, CueState::Idle, &what);
            assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
        }
    }
}

/// A movie that holds at its end has no sound left to go on from: a seek back plays picture and
/// sound of the movie it started with, though another has taken its place.
#[test]
fn a_seek_back_from_a_held_end_stays_in_the_movie_it_started_with() {
    let dir = tempfile::tempdir().unwrap();
    for noticed in [true, false] {
        let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
        let new = sound_movie!(dir.path(), "new.mov", (50, 50), "pcmb:2:48000");
        let cue = timed_sounding_cue(1, &movie, |t| t.hold_at_end = true);
        let mut s = video_show(vec![cue]);
        let at = replace_while_playing(&mut s, &movie, &new, noticed);
        run_to(&mut s, at + samples(2.5));
        expect_state(&s, 1, CueState::Running, "held at its end");
        assert_eq!(s.control().live_voices(), 0, "its sound is over");
        seek(&mut s, 1, 0.5);
        s.run(samples(1.0));
        let sound = in_step(&mut s, RATE, 25.0, "back in the old movie");
        assert!((sound - 1.5).abs() < 0.03, "{sound}");
        assert_eq!(notices(&mut s), Vec::<String>::new());
    }
}

/// Flow: as above → its slices are edited: the cue follows the edit in the movie it started
/// with, picture and sound.
#[test]
fn a_slice_edit_of_a_playing_movie_exported_again_stays_in_the_movie_it_started_with() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    for noticed in [true, false] {
        for (n, (size, sound)) in REPLACEMENTS.into_iter().enumerate() {
            let what = format!("noticed {noticed}, new movie {n}");
            let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000");
            let new = sound_movie!(dir.path(), "new.mov", size, sound);
            let mut s = video_show(vec![sounding_cue(1, &movie)]);
            let at = replace_while_playing(&mut s, &movie, &new, noticed);
            let twice = PlayCount::Times(std::num::NonZeroU32::new(2).unwrap());
            set_slices(
                &mut s,
                1,
                &[(1.5, PlayCount::ONCE), (1.9, twice)],
                PlayCount::ONCE,
            );
            run_to(&mut s, at + samples(2.1));
            let sound = in_step(&mut s, RATE, 25.0, &what);
            assert!((sound - 1.7).abs() < 0.03, "{what}: the sound at {sound} s");
            run_to(&mut s, at + samples(4.9));
            in_step(&mut s, RATE, 25.0, &what);
            run_to(&mut s, at + samples(5.4) + 2 * BLOCK);
            expect_state(&s, 1, CueState::Idle, &what);
            assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
        }
    }
}

/// Another audio track chosen while the cue plays is heard from its next seek, still of the
/// movie it started with.
#[test]
fn a_seek_after_another_audio_track_was_chosen_plays_it_in_the_movie_it_started_with() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000+pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (75, 50), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    replace_while_playing(&mut s, &movie, &new, true);
    assert!(set_fields(
        &mut s,
        1,
        serde_json::json!({ "audio_track": 1 })
    ));
    seek(&mut s, 1, 2.0);
    s.run(samples(0.5));
    let frame = on_stage(&mut s, "the old movie");
    let (rise, second) = heard(&s);
    assert!(second < 0.0, "its second track: {second}");
    // A later track carries only how far into its second it is.
    let sound = 2.0 + f64::from(rise) * 2.0 + (s.now() + 1 - s.rendered()) as f64 / f64::from(RATE);
    let apart = sound - f64::from(frame) / 25.0;
    assert!(
        (-0.001..0.041).contains(&apart),
        "frame {frame} with the sound at {sound} s"
    );
    assert!((61..=62).contains(&frame), "{frame}");
}

/// A tool writes tags into the movie in its place: a box nothing reads, after everything else.
fn append_metadata(movie: &Path) {
    use std::io::Write as _;
    let mut tags = 1024u32.to_be_bytes().to_vec();
    tags.extend_from_slice(b"free");
    tags.resize(1024, 7);
    let mut file = std::fs::File::options().append(true).open(movie).unwrap();
    file.write_all(&tags).unwrap();
}

/// Flow: a Video cue plays → a tool writes metadata into its movie, noticed by the watch or not
/// yet → a seek (playing, paused, or back from the end it holds), a slice edit: each is carried
/// out, picture and sound.
#[test]
fn metadata_written_into_a_movie_never_breaks_the_cue_that_plays_it() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    for act in ["seek", "paused seek", "held end", "slices"] {
        for noticed in [true, false] {
            let what = format!("{act}, noticed {noticed}");
            let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
            let held = act == "held end";
            let cue = timed_sounding_cue(1, &movie, |t| t.hold_at_end = held);
            let mut s = video_show(vec![cue]);
            stands_by(&mut s);
            assert!(!s.watch_pass(), "nothing has changed yet");
            let at = go(&mut s);
            run_to(&mut s, at + samples(1.0));
            append_metadata(&movie);
            if noticed {
                watch_sees_the_change(&mut s);
                s.settle_media();
            }
            s.take_outbound();
            let to = match act {
                "seek" => {
                    seek(&mut s, 1, 0.5);
                    1.0
                }
                "paused seek" => {
                    s.transport(TransportAction::Pause { cue: id(1) });
                    s.run(samples(0.2));
                    seek(&mut s, 1, 2.0);
                    s.run(samples(0.2));
                    assert_eq!(shown(&mut s), Some(50), "{what}");
                    s.transport(TransportAction::Resume { cue: id(1) });
                    2.5
                }
                "held end" => {
                    run_to(&mut s, at + samples(3.5));
                    assert_eq!(s.control().live_voices(), 0, "{what}: its sound is over");
                    seek(&mut s, 1, 0.5);
                    1.0
                }
                _ => {
                    let twice = PlayCount::Times(std::num::NonZeroU32::new(2).unwrap());
                    set_slices(&mut s, 1, &[(1.3, twice)], PlayCount::ONCE);
                    0.2
                }
            };
            let acted = s.now();
            run_to(&mut s, acted + samples(0.5));
            expect_state(&s, 1, CueState::Running, &what);
            let sound = in_step(&mut s, RATE, 25.0, &what);
            assert!((sound - to).abs() < 0.03, "{what}: the sound at {sound} s");
            assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
        }
    }
}

/// Flow: a Video cue plays, or is paused → its movie is deleted, half of a new export is there,
/// or another movie took its place → it is resumed, sought, its end time is edited, or it is
/// stopped: it goes on in the file it holds open, to that file's end, with no notice. Only then
/// does the cue show that its file is missing.
#[test]
fn a_cue_whose_movie_went_or_is_half_exported_goes_on_in_the_file_it_holds() {
    let dir = tempfile::tempdir().unwrap();
    for how in ["gone", "half written", "replaced"] {
        for act in ["resume", "seek", "end time", "stop"] {
            let what = format!("{how}, {act}");
            let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
            let new = sound_movie!(dir.path(), "new.mov", (150, 50), "pcmb:2:48000");
            let mut s = video_show(vec![sounding_cue(1, &movie)]);
            stands_by(&mut s);
            assert!(!s.watch_pass(), "nothing has changed yet");
            let at = go(&mut s);
            run_to(&mut s, at + samples(1.0));
            let paused = act != "end time";
            if paused {
                s.transport(TransportAction::Pause { cue: id(1) });
                s.run(samples(0.2));
            }
            match how {
                "replaced" => export_over(&new, &movie, false),
                _ => std::fs::remove_file(&movie).unwrap(),
            }
            if how == "half written" {
                let whole = std::fs::read(&new).unwrap();
                std::fs::write(&movie, &whole[..whole.len() / 2]).unwrap();
            }
            for _ in 0..3 {
                s.watch_pass();
            }
            s.settle_media();
            s.take_outbound();
            let held = shown(&mut s);
            let mut left = 3.0;
            match act {
                "stop" => {
                    s.transport(TransportAction::HardStop { cue: id(1) });
                    s.run(samples(0.1));
                    let over = if how == "replaced" {
                        CueState::Idle
                    } else {
                        CueState::Broken
                    };
                    expect_state(&s, 1, over, &what);
                    assert_eq!(shown(&mut s), None, "{what}");
                    assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
                    continue;
                }
                "seek" => {
                    seek(&mut s, 1, 2.0);
                    s.run(samples(0.2));
                    assert_eq!(shown(&mut s), Some(50), "{what}");
                    left = 2.0;
                }
                "end time" => {
                    set_geometry(&mut s, 1, serde_json::json!({ "end_time": 2.0 }));
                    left = 1.0;
                }
                _ => assert!(matches!(held, Some(24..=26)), "{what}: {held:?}"),
            }
            if paused {
                expect_state(&s, 1, CueState::Paused, &what);
                s.transport(TransportAction::Resume { cue: id(1) });
            }
            let from = if paused { s.now() } else { at + samples(1.0) };
            run_to(&mut s, from + samples(0.6));
            expect_state(&s, 1, CueState::Running, &what);
            let sound = in_step(&mut s, RATE, 25.0, &what);
            let expected = if act == "seek" { 2.6 } else { 1.6 };
            assert!((sound - expected).abs() < 0.03, "{what}: {sound}");
            run_to(&mut s, from + samples(left - 0.1));
            expect_state(&s, 1, CueState::Running, &what);
            run_to(&mut s, from + samples(left) + 3 * BLOCK);
            assert_ne!(state(&s, 1), CueState::Running, "{what}: ended");
            assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
        }
    }
}

/// Flow: a Video cue plays or is paused → its movie is exported again into the same file, with
/// the same kind of sound → it is sought, its slices are edited or a Fade changes its rate: it
/// goes on in what the file holds now, picture and sound in step.
#[test]
fn a_movie_exported_again_in_its_place_is_in_step_after_a_seek_a_slice_edit_or_a_rate_fade() {
    for size in [(200, 25), (250, 50)] {
        goes_on_in_the_new_export("pcm:2:48000", size, false);
    }
}

/// So it does with AAC sound. Windows makes no AAC test track: skipped there.
#[test]
fn a_movie_with_aac_sound_exported_again_in_its_place_is_in_step_after_any_edit_of_it() {
    if cfg!(windows)
        && let Some(codec) = play_codec()
        && let Err(why) = try_fixture(&format!("{codec}+aac:2:48000"), Some((125, 25)))
    {
        return skipped(&format!("{codec}+aac:2:48000: {why}"));
    }
    goes_on_in_the_new_export("aac:2:48000", (200, 25), false);
}

/// Flow: a Video cue plays or is paused → its movie is half written over in its place, then the
/// whole export is renamed there → it is sought, its slices are edited or a Fade changes its rate:
/// it goes on in the whole export, picture and sound in step.
#[test]
fn a_whole_export_renamed_over_a_half_written_movie_is_in_step_after_any_edit_of_it() {
    goes_on_in_the_new_export("pcm:2:48000", (200, 25), true);
}

/// A movie with sound `sound` played, or paused, as another of `size` (frames, a second) takes its
/// place in the same file, or renamed over it once the file is `cut` short: after a seek, a slice
/// edit and a rate fade, the change noticed or not yet, picture and sound go on in step.
fn goes_on_in_the_new_export(sound: &str, size: (u16, u16), cut: bool) {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let mut noticed = false;
    for paused in [true, false] {
        for act in ["seek", "slices", "rate"] {
            noticed = !noticed;
            let what =
                format!("{size:?} {sound}, cut {cut}, paused {paused}, {act}, noticed {noticed}");
            let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), sound);
            let new = sound_movie!(dir.path(), "new.mov", size, sound);
            let fade = rate_fade(2, 1, 0.5, 2.0, false);
            let mut s = video_show(vec![sounding_cue(1, &movie), fade]);
            stands_by(&mut s);
            assert!(!s.watch_pass(), "nothing has changed yet");
            let at = go(&mut s);
            run_to(&mut s, at + samples(0.6));
            if paused {
                s.transport(TransportAction::Pause { cue: id(1) });
                s.run(samples(0.2));
            }
            if cut {
                let bytes = std::fs::read(&new).unwrap();
                std::fs::write(&movie, bytes.get(..bytes.len() / 2).unwrap()).unwrap();
            }
            export_over(&new, &movie, !cut);
            if noticed {
                watch_sees_the_change(&mut s);
                s.settle_media();
            }
            s.take_outbound();
            match act {
                "seek" => seek(&mut s, 1, 1.0),
                "slices" => {
                    let twice = PlayCount::Times(std::num::NonZeroU32::new(2).unwrap());
                    set_slices(&mut s, 1, &[(1.9, PlayCount::ONCE)], twice);
                }
                _ => {
                    start(&mut s, 2);
                }
            }
            s.run(samples(0.2));
            if paused {
                s.transport(TransportAction::Resume { cue: id(1) });
            }
            for _ in 0..3 {
                s.run(samples(0.4));
                expect_state(&s, 1, CueState::Running, &what);
                let sound = sound_now(&s, RATE).unwrap_or(f64::NAN);
                let frame = f64::from(on_stage(&mut s, &what)) / f64::from(size.1);
                // An AAC ramp is not read to the millisecond.
                let apart = sound - frame;
                assert!(
                    (-0.02..0.06).contains(&apart),
                    "{what}: picture at {frame} s, sound at {sound} s"
                );
            }
            assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
        }
    }
}

/// A file written over in its place with sound of another kind, or only half written: the sound
/// cannot go on, so an action that opens it again breaks the cue at once and says why, never
/// leaving it with noise, or with sound and picture apart. (Half written, a playing cue is left
/// out: its picture meets the cut and breaks it moments later, whatever is asked.)
#[test]
fn a_movie_written_over_with_another_kind_of_sound_never_breaks_its_cue_in_silence() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    for half in [false, true] {
        for (paused, act) in [
            (false, "seek"),
            (true, "seek"),
            (false, "slices"),
            (true, "slices"),
            (false, "rate"),
            (true, "rate"),
        ] {
            if half && !paused && act != "seek" {
                continue;
            }
            let what = format!("half {half}, paused {paused}, {act}");
            let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000");
            let new = sound_movie!(dir.path(), "new.mov", (250, 25), "pcm:2:44100");
            let fade = rate_fade(2, 1, 0.5, 2.0, false);
            let mut s = video_show(vec![sounding_cue(1, &movie), fade]);
            let at = go(&mut s);
            run_to(&mut s, at + samples(0.5));
            if paused {
                s.transport(TransportAction::Pause { cue: id(1) });
                s.run(samples(0.1));
            }
            s.take_outbound();
            let bytes = std::fs::read(if half { &movie } else { &new }).unwrap();
            let kept = if half { bytes.len() / 2 } else { bytes.len() };
            std::fs::write(&movie, &bytes[..kept]).unwrap();
            match act {
                "seek" => seek(&mut s, 1, 1.0),
                "slices" => {
                    let twice = PlayCount::Times(std::num::NonZeroU32::new(2).unwrap());
                    set_slices(&mut s, 1, &[(0.65, twice)], PlayCount::ONCE);
                }
                _ => {
                    start(&mut s, 2);
                }
            }
            s.run(samples(0.1));
            if paused {
                s.transport(TransportAction::Resume { cue: id(1) });
            }
            s.run(samples(0.2));
            expect_state(&s, 1, CueState::Broken, &what);
            assert_eq!(notices(&mut s), ["movie_lost"], "{what}");
            s.run(samples(0.1));
            assert_eq!(outputs_at(&s, s.rendered() - 1), (0.0, 0.0), "{what}");
        }
    }
}

/// Flow: a Video cue plays or is paused, its movie on a volume slow to open files → it is
/// sought: its picture is at the point at once. Its sound joins it there once it is open.
#[test]
fn a_seek_on_a_slow_volume_shows_its_picture_at_once() {
    let dir = tempfile::tempdir().unwrap();
    for paused in [false, true] {
        let what = format!("paused {paused}");
        let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000");
        let ws = workspace(vec![sounding_cue(1, &movie)]);
        let set = |c: &mut ControlConfig| c.streamer.before_open = gated_open;
        let mut s = video_show_config(ws, &[], |_| {}, set);
        let at = go(&mut s);
        run_to(&mut s, at + samples(0.5));
        if paused {
            s.transport(TransportAction::Pause { cue: id(1) });
            s.run(samples(0.1));
        }
        s.wait_for_pictures(false);
        gate(&movie);
        seek(&mut s, 1, 3.0);
        s.run_holding_prepared(samples(0.03));
        let frame = on_stage(&mut s, &what);
        assert!((75..=76).contains(&frame), "{what}: frame {frame}");
        s.run_holding_prepared(samples(0.1));
        release(&movie);
        s.wait_for_pictures(true);
        if paused {
            s.transport(TransportAction::Resume { cue: id(1) });
        }
        s.run(samples(0.5));
        in_step(&mut s, RATE, 25.0, &what);
        assert_eq!(notices(&mut s), Vec::<String>::new(), "{what}");
    }
}

/// Flow: a Video cue plays → its movie is exported again under the same name → its patch is
/// moved to another device: the sound of the movie it started with goes on there, in step with
/// its picture. So it does once metadata was written into the movie, or it was deleted.
#[test]
fn a_device_move_of_a_playing_movie_exported_again_stays_in_the_movie_it_started_with() {
    let dir = tempfile::tempdir().unwrap();
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", 44_100)];
    for noticed in [true, false] {
        for n in 0..REPLACEMENTS.len() + 2 {
            let what = format!("noticed {noticed}, change {n}");
            let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000");
            let ws = workspace(vec![sounding_cue(1, &movie)]);
            let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 1")]);
            assert!(!s.watch_pass(), "nothing has changed yet");
            s.transport(TransportAction::Start {
                cue: id(1),
                audition: false,
            });
            s.wait_until(|c| c.pictures_waiting() == 0);
            s.run(samples(1.0));
            match REPLACEMENTS.get(n) {
                Some(&(size, sound)) => {
                    let new = sound_movie!(dir.path(), "new.mov", size, sound);
                    export_over(&new, &movie, false);
                }
                None if n == REPLACEMENTS.len() => append_metadata(&movie),
                None => std::fs::remove_file(&movie).unwrap(),
            }
            if noticed {
                for _ in 0..3 {
                    s.watch_pass();
                }
                s.wait_until(|c| c.probes_pending() == 0);
            }
            s.move_patch(patch_id(), "Fake 2");
            s.run(samples(1.5));
            let running = s.control().engine().state(id(1));
            assert_eq!(running, CueState::Running, "{what}");
            device_in_step(&mut s, "Fake 2", "fake:2", 25.0, &what);
        }
    }
}

/// The same with its movie exported again into the same file, playing and paused: it goes on
/// there in what the file holds now, in step.
#[test]
fn a_device_move_of_a_movie_exported_again_in_its_place_is_in_step_on_the_new_device() {
    let dir = tempfile::tempdir().unwrap();
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", 44_100)];
    for paused in [true, false] {
        for size in [(200, 25), (250, 50)] {
            let what = format!("paused {paused}, {size:?}");
            let movie = sound_movie!(dir.path(), "clip.mov", (125, 25), "pcm:2:48000");
            let new = sound_movie!(dir.path(), "new.mov", size, "pcm:2:48000");
            let ws = workspace(vec![sounding_cue(1, &movie)]);
            let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 1")]);
            s.transport(TransportAction::Start {
                cue: id(1),
                audition: false,
            });
            s.wait_until(|c| c.pictures_waiting() == 0);
            s.run(samples(1.0));
            if paused {
                s.transport(TransportAction::Pause { cue: id(1) });
                s.run(samples(0.2));
            }
            export_over(&new, &movie, true);
            s.move_patch(patch_id(), "Fake 2");
            if paused {
                s.run(samples(0.2));
                s.transport(TransportAction::Resume { cue: id(1) });
            }
            s.run(samples(1.5));
            let running = s.control().engine().state(id(1));
            assert_eq!(running, CueState::Running, "{what}");
            device_in_step(&mut s, "Fake 2", "fake:2", f64::from(size.1), &what);
        }
    }
}

/// A movie exported again after its probe read it and before the watch first looked at it is
/// noticed all the same: its cue then plays the new one.
#[test]
fn a_movie_exported_again_before_the_watch_first_looked_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    stands_by(&mut s);
    export_over(&new, &movie, false);
    watch_sees_the_change(&mut s);
    s.settle_media();
    stands_by(&mut s);
    let at = go(&mut s);
    plays_the_new_movie(&mut s, at, "noticed");
}

/// A movie exported again while its cue plays: the cue plays the file it started with to that
/// file's end, over a pause and resume too; its next start plays the new one.
#[test]
fn a_movie_exported_again_while_its_cue_plays_leaves_it_playing_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let new = sound_movie!(dir.path(), "new.mov", (100, 50), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    stands_by(&mut s);
    assert!(!s.watch_pass(), "nothing has changed yet");
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    export_over(&new, &movie, false);
    watch_sees_the_change(&mut s);
    s.settle_media();
    run_to(&mut s, at + samples(1.0));
    in_step(&mut s, RATE, 25.0, "the old movie plays on");
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.5));
    s.transport(TransportAction::Resume { cue: id(1) });
    let moved = s.now() - paused;
    run_to(&mut s, at + moved + samples(2.5));
    in_step(&mut s, RATE, 25.0, "resumed, past the new movie's length");
    run_to(&mut s, at + moved + samples(3.1));
    expect_state(&s, 1, CueState::Idle, "ended at the old movie's end");
    let at = start(&mut s, 1);
    plays_the_new_movie(&mut s, at, "its next start");
}

/// A picture ready ahead of its GO is not lost for nothing: watch passes over an unchanged file
/// open nothing again, and a cue loaded on a file probed again with nothing changed in it (its
/// file set to another and back) starts at once on the picture it has open.
#[test]
fn an_unchanged_movie_is_not_opened_again_while_its_cue_waits() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let other = movie!(dir.path(), "other.mov", (50, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    stands_by(&mut s);
    for _ in 0..4 {
        assert!(!s.watch_pass(), "nothing has changed");
        s.settle_media();
    }
    assert_eq!(s.control().pictures_primed(), (1, 1));
    assert_eq!(s.control().picture_opens_ahead(), 1, "opened once");
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
    set_media(&mut s, 1, &other);
    s.settle_media();
    set_media(&mut s, 1, &movie);
    s.settle_media();
    expect_state(&s, 1, CueState::Loaded, "");
    start(&mut s, 1);
    assert_eq!(s.control().pictures_waiting(), 0, "waits for no open");
    assert_eq!(on_stage(&mut s, "at its start"), 0);
}

/// Flow: an unloaded cue whose file cannot be opened in time → GO → the cue breaks with its
/// notice, as a start that failed (nothing was seen or heard); the other cue plays on.
#[test]
fn an_unloaded_cue_whose_file_cannot_be_opened_in_time_go_breaks_it_and_other_cues_play_on() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (250, 25), "pcm:2:48000");
    let hung = faulty(dir.path(), &good, "openlab-test-hang-open");
    let ws = workspace(vec![sounding_cue(1, &hung), sounding_cue(2, &good)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    let other = start(&mut s, 2);
    s.run(BLOCK);
    // The hung open never answers: the clock moves on while it waits, as live.
    s.wait_for_pictures(false);
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    expect_state(
        &s,
        1,
        CueState::Running,
        "not failed before the open's limit",
    );
    in_step(&mut s, RATE, 25.0, "the other cue while it waits");
    // Past the open's limit.
    s.control().advance_stage_media_clock(500);
    assert!(wait_broken(&mut s, 1), "the cue breaks\n{}", seen(&s));
    assert_eq!(
        s.control().engine().broken_reason(id(1)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    let texts = notice_texts(&mut s);
    assert!(
        texts
            .iter()
            .any(|(c, t)| c == "video_decode_failed" && t.contains("to open")),
        "{texts:?}"
    );
    assert_eq!(s.control().pictures_live(), 1, "its picture is gone");
    let later = s.now() + samples(0.5);
    run_to(&mut s, later);
    expect_state(&s, 2, CueState::Running, "the other cue plays on");
    in_step(&mut s, RATE, 25.0, "the other cue after the break");
    heard_throughout(&s, other, other + samples(0.1), s.rendered());
}

/// A start waiting for its slow open can be paused (nothing shown or heard, even once the file
/// is open), moved by a seek while paused (it opens again there), and resumed: picture and
/// sound then start together from the point it was moved to.
#[test]
fn a_start_waiting_for_its_open_can_be_paused_moved_and_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (75, 25), "pcm:2:48000");
    let slow = slow_to_open(dir.path(), &good);
    let ws = workspace(vec![sounding_cue(1, &slow)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    let at = go(&mut s);
    s.run(BLOCK);
    s.transport(TransportAction::Pause { cue: id(1) });
    run_to(&mut s, at + samples(0.3));
    expect_state(&s, 1, CueState::Paused, "paused while it opens");
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
    s.run(samples(0.2));
    assert_eq!(shown(&mut s), None, "paused before it ever played");
    // Moved to 1 s into its file while paused: opened again there, still paused.
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 1.0,
    });
    s.run(BLOCK);
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
    s.run(samples(0.2));
    expect_state(&s, 1, CueState::Paused, "still paused");
    assert_eq!(shown(&mut s), None, "still nothing shown");
    assert!(
        silent(&s, at, s.rendered()),
        "nothing heard before the resume"
    );
    s.wait_for_pictures(true);
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    assert_eq!(on_stage(&mut s, "resumed"), 25, "the frame it was moved to");
    run_to(&mut s, resumed + samples(0.1));
    let sound = in_step(&mut s, RATE, 25.0, "0.1 s after the resume");
    assert!((sound - 1.1).abs() < 0.02, "the sound is at {sound} s");
}

/// A start waiting for its open, then a panic: nothing is ever shown or heard of it, and the
/// open answering later puts nothing up.
#[test]
fn a_panic_while_a_start_waits_for_its_open_shows_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (75, 25), "pcm:2:48000");
    let slow = slow_to_open(dir.path(), &good);
    let ws = workspace(vec![sounding_cue(1, &slow)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    let at = go(&mut s);
    s.run(samples(0.1));
    s.transport(TransportAction::PANIC);
    s.run(samples(3.0));
    expect_state(&s, 1, CueState::Idle, "the panic ended it");
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), None, "nothing put up when the open answers");
    assert!(silent(&s, at, s.rendered()), "never heard");
    assert_eq!(s.control().pictures_live(), 0);
}

/// A start whose open the stage host never answers (a hung volume, the stage host's own open
/// limit not reached) breaks its cue after the engine's wait limit, with a notice, as a start
/// that failed: it never runs on unseen and unheard for ever.
#[test]
fn a_start_whose_open_is_never_answered_breaks_after_the_wait_limit() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (50, 25));
    let hung = faulty(dir.path(), &good, "openlab-test-hang-open");
    let ws = workspace(vec![video_cue(1, Some(&hung))]);
    // The stage host's own open limit runs on a media clock nothing moves: it never fires.
    let mut s = video_show_config(ws, &["--media-clock-by-hand"], |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    s.take_outbound();
    let at = go(&mut s);
    run_to(&mut s, at + samples(14.9));
    expect_state(&s, 1, CueState::Running, "waits up to the limit");
    run_to(&mut s, at + samples(15.1));
    expect_state(&s, 1, CueState::Broken, "broken at the limit");
    assert_eq!(
        s.control().engine().broken_reason(id(1)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    let texts = notice_texts(&mut s);
    assert!(
        texts
            .iter()
            .any(|(c, t)| c == "video_decode_failed" && t.contains("longer than 15 s to open")),
        "{texts:?}"
    );
    assert_eq!(s.control().pictures_live(), 0);
}

/// Times the stage host stopped, from the show log.
fn stage_host_stops(c: &openlab_engine::control::Control) -> usize {
    (c.show_log().tail(200).iter())
        .filter(|e| e.message.starts_with("video output stopped"))
        .count()
}

/// A file that crashes the stage host as it is opened ahead for the cue standing by is not
/// opened ahead again once it has crashed it twice alone, not at every playhead move; the
/// other cue standing by is still opened ahead.
#[test]
fn a_file_that_crashes_the_stage_host_opened_ahead_is_not_opened_ahead_again() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (50, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-open");
    let ws = workspace(vec![video_cue(1, Some(&bomb)), video_cue(2, Some(&good))]);
    let mut s = video_show_of(ws);
    assert!(s.wait_for(|c| stage_host_stops(c) == 2), "{}", seen(&s));
    assert!(
        s.wait_for(|c| c.stage_host_pid().is_some() && c.pictures_primed() == (1, 1)),
        "the other cue is opened ahead again\n{}",
        seen(&s)
    );
    for cue in [Some(id(2)), Some(id(1))] {
        s.transport(TransportAction::SetPlayhead {
            list: list_id(),
            cue,
        });
        s.run(samples(0.5));
    }
    s.settle_stages();
    assert_eq!(stage_host_stops(s.control()), 2, "{}", seen(&s));
    assert_eq!(s.control().pictures_primed(), (1, 1));
}

/// A file that crashes the stage host as it is opened ahead, while another cue plays: the crash
/// is the file's, so the playing cue is never suspected; the file's own GO then breaks only its
/// cue (two crashes of its own), and the playing cue plays on.
#[test]
fn a_crash_opening_ahead_is_not_held_against_the_cue_playing() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-open");
    let ws = workspace(vec![video_cue(1, Some(&good)), video_cue(2, Some(&bomb))]);
    // Only the cue standing by is opened ahead: cue 2 once the GO moves the playhead onto it.
    let mut s = video_show_config(ws, &[], |_| {}, |c| c.prime_cues = 1);
    let mut pids = vec![s.control().stage_host_pid().unwrap()];
    let at = go(&mut s);
    assert!(s.wait_for(|c| stage_host_stops(c) == 1), "{}", seen(&s));
    s.settle_stages();
    go(&mut s);
    assert!(
        play_until_broken(&mut s, 2, &mut pids),
        "{pids:?}\n{}",
        seen(&s)
    );
    expect_state(&s, 1, CueState::Running, "the playing cue is never blamed");
    stays_up(&mut s, 6.0);
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the good picture is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
}

/// The losing order of a crash while a picture opens ahead: the playing cue, suspected with the
/// file at two crashes, is being tried alone when a GO opens that file and crashes the stage
/// host again. Something else was opening, so the cue on trial is not blamed: the bad file's
/// cue breaks and the playing cue plays on.
#[test]
fn a_crash_while_a_cue_is_tried_alone_and_another_opens_is_not_blamed_on_the_cue_tried() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-open");
    let ws = workspace(vec![video_cue(1, Some(&good)), video_cue(2, Some(&bomb))]);
    let mut s = video_show_config(ws, &[], |_| {}, |c| c.prime_cues = 1);
    // The GO plays cue 1 at once only if its open ahead has answered. Otherwise its start
    // waits for the open, and a crash the stage host reports with that open (before the tick
    // that plays it) finds cue 1 open and not yet played, with no decoder running: not a
    // suspect, so the bad file, alone at both crashes, is barred and nothing is tried.
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "{}",
        seen(&s)
    );
    let at = go(&mut s);
    // Opened ahead once the playhead is on it, the bad file crashes the stage host twice
    // beside the playing cue: both are suspects, and the playing cue is tried alone.
    assert!(
        s.wait_for(|c| stage_host_stops(c) == 2 && c.picture_trials() == 1),
        "{}",
        seen(&s)
    );
    go(&mut s);
    let mut pids = vec![];
    assert!(play_until_broken(&mut s, 2, &mut pids), "{}", seen(&s));
    expect_state(
        &s,
        1,
        CueState::Running,
        "the cue tried alone is not blamed",
    );
    stays_up(&mut s, 6.0);
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the good picture is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
}

/// A cue whose file crashes the stage host as it opens, started while four other cues are
/// opened ahead: each relaunched stage host is sent one of those again, opening when the bad
/// file crashes it once more. The bad cue still breaks within three crashes, without the video
/// output being paused at its restart limit, and every cue opened ahead is opened ahead again.
/// That holds whichever file's probe answers first: a bad file probed first is opened ahead
/// and crashes the stage host before the GO, and its GO takes those crashes over.
#[test]
fn a_cue_crashing_the_stage_host_as_it_opens_breaks_within_three_crashes_beside_cues_opened_ahead()
{
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-open");
    let cues: Vec<Cue> = (1..=8u128)
        .map(|n| video_cue(n, Some(&good)))
        .chain([video_cue(9, Some(&bomb))])
        .collect();
    let mut s = video_show_of(workspace(cues));
    assert!(
        s.wait_for(|c| c.pictures_primed() == (4, 4)),
        "{}",
        seen(&s)
    );
    let mut pids = vec![s.control().stage_host_pid().unwrap()];
    start(&mut s, 9);
    assert!(
        play_until_broken(&mut s, 9, &mut pids),
        "{pids:?}\n{}",
        seen(&s)
    );
    let stops = stage_host_stops(s.control());
    assert!(stops <= 3, "{stops} crashes\n{}", seen(&s));
    let paused = (s.control().show_log().tail(200).iter())
        .any(|e| e.message.contains("stages are not shown"));
    assert!(!paused, "{}", seen(&s));
    assert!(
        s.wait_for(|c| c.pictures_primed() == (4, 4)),
        "every cue is opened ahead again\n{}",
        seen(&s)
    );
}

/// A cue whose file crashed the stage host twice as it was opened ahead (it is first of the
/// cues standing by, so it is opened ahead before the others): its GO takes the two crashes
/// over, so the GO's own crash breaks it. Three crashes in all, the video output never paused
/// at its restart limit, and the other cues are opened ahead again.
#[test]
fn a_cue_whose_file_crashed_twice_opened_ahead_breaks_at_its_gos_first_crash() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-open");
    let cues: Vec<Cue> = [video_cue(1, Some(&bomb))]
        .into_iter()
        .chain((2..=9u128).map(|n| video_cue(n, Some(&good))))
        .collect();
    let mut s = video_show_of(workspace(cues));
    assert!(
        s.wait_for(|c| stage_host_stops(c) == 2 && c.pictures_primed() == (4, 4)),
        "{}",
        seen(&s)
    );
    let mut pids = vec![s.control().stage_host_pid().unwrap()];
    start(&mut s, 1);
    assert!(
        play_until_broken(&mut s, 1, &mut pids),
        "{pids:?}\n{}",
        seen(&s)
    );
    assert_eq!(stage_host_stops(s.control()), 3, "{}", seen(&s));
    let paused = (s.control().show_log().tail(200).iter())
        .any(|e| e.message.contains("stages are not shown"));
    assert!(!paused, "{}", seen(&s));
    assert!(
        s.wait_for(|c| c.pictures_primed() == (4, 4)),
        "every other cue is opened ahead again\n{}",
        seen(&s)
    );
}

/// A file whose open hangs past the stage host's open limit, its decoder let go and then
/// crashing the stage host: the crash is that decoder's, never the movie playing beside it.
/// Opened ahead and then started twice (the second time while the playing movie is tried alone
/// after the crashes), it fails and crashes the stage host each time; the playing movie plays
/// on unbroken and in step, and only the hung file's cues break.
#[test]
fn a_crash_of_a_decoder_let_go_after_its_open_limit_is_never_blamed_on_the_movie_playing() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (1500, 25));
    let bad = faulty(dir.path(), &good, "openlab-test-crash-after-hang");
    let ws = workspace(vec![
        video_cue(1, Some(&good)),
        video_cue(2, Some(&bad)),
        video_cue(3, Some(&bad)),
    ]);
    // Only the cue standing by is opened ahead: cue 2 once the GO moves the playhead onto it.
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 1);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "{}",
        seen(&s)
    );
    let first = s.control().stage_host_pid().unwrap();
    let at = go(&mut s);
    // The hung opens' starts never stop waiting: the clock moves on meanwhile, as live.
    s.wait_for_pictures(false);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 0)),
        "the hung file is opened ahead\n{}",
        seen(&s)
    );
    // Past the open's limit the open ahead fails; then its decoder crashes the stage host.
    s.control().advance_stage_media_clock(500);
    assert!(
        s.wait_for(|c| (c.show_log().tail(200).iter())
            .any(|e| e.message.contains("could not be opened ahead"))),
        "{}",
        seen(&s)
    );
    s.control().advance_stage_media_clock(10);
    assert!(
        s.wait_for(|c| stage_host_stops(c) == 1 && c.stage_host_pid().is_some_and(|p| p != first)),
        "{}",
        seen(&s)
    );
    s.settle_stages();
    expect_state(&s, 1, CueState::Running, "after the first crash");
    // Its own GO, and again while the playing movie is tried alone after the second crash.
    for (n, crashes) in [(2u128, 2usize), (3, 3)] {
        go(&mut s);
        s.run(BLOCK);
        s.control().advance_stage_media_clock(500);
        assert!(wait_broken(&mut s, n), "cue {n}\n{}", seen(&s));
        assert_eq!(
            s.control().engine().broken_reason(id(n)),
            Some(openlab_core::BrokenReason::DecodeFailed)
        );
        let pid = s.control().stage_host_pid();
        s.control().advance_stage_media_clock(10);
        assert!(
            s.wait_for(|c| stage_host_stops(c) == crashes
                && c.stage_host_pid().is_some_and(|p| Some(p) != pid)),
            "crash {crashes}\n{}",
            seen(&s)
        );
        s.settle_stages();
        expect_state(
            &s,
            1,
            CueState::Running,
            &format!("the playing movie is never blamed for crash {crashes}"),
        );
        assert!(
            s.wait_for(|c| c.picture_trials() == 1),
            "the playing movie is tried alone\n{}",
            seen(&s)
        );
    }
    stays_up(&mut s, 6.0);
    assert_eq!(s.control().picture_trials(), 0, "its trial passed");
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the playing movie is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
    expect_state(&s, 1, CueState::Running, "");
    assert_eq!(stage_host_stops(s.control()), 3, "{}", seen(&s));
}

/// As above, with the hung opens dropped by the engine before the stage host answers them: a
/// stop during the open, the engine's own open-wait limit, then a stop again while the playing
/// movie is tried alone after those two crashes. Each decoder so let go crashes the stage host;
/// the movie playing beside them plays on unbroken and in step.
#[test]
fn a_crash_of_a_decoder_the_engine_let_go_before_its_open_answered_is_never_blamed_on_the_movie_playing()
 {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (1500, 25));
    let bad = faulty(dir.path(), &good, "openlab-test-crash-after-hang");
    let ws = workspace(vec![
        video_cue(1, Some(&good)),
        video_cue(2, Some(&bad)),
        video_cue(3, Some(&bad)),
    ]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    let at = start(&mut s, 1);
    assert!(s.wait_for(|c| c.pictures_opened() == 1), "{}", seen(&s));
    // The hung opens' starts never stop waiting: the clock moves on meanwhile, as live.
    s.wait_for_pictures(false);
    let crash = |s: &mut OfflineShow, crashes: usize| {
        let pid = s.control().stage_host_pid();
        s.control().advance_stage_media_clock(10);
        assert!(
            s.wait_for(|c| stage_host_stops(c) == crashes
                && c.stage_host_pid().is_some_and(|p| Some(p) != pid)),
            "crash {crashes}\n{}",
            seen(s)
        );
        s.settle_stages();
        expect_state(
            s,
            1,
            CueState::Running,
            &format!("the playing movie is never blamed for crash {crashes}"),
        );
    };
    // Stopped while its open hangs: let go, then it crashes the stage host.
    let stopped_while_open = |s: &mut OfflineShow| {
        start(s, 2);
        s.run(BLOCK);
        s.transport(TransportAction::Stop {
            cue: id(2),
            fade_out: None,
        });
        s.run(BLOCK);
        assert!(s.wait_for(|c| c.pictures_live() == 1), "{}", seen(s));
    };
    let tried_alone = |s: &mut OfflineShow| {
        assert!(
            s.wait_for(|c| c.picture_trials() == 1),
            "the playing movie is tried alone\n{}",
            seen(s)
        );
    };
    stopped_while_open(&mut s);
    crash(&mut s, 1);
    // Given up by the engine at its open-wait limit (the stage host's own limit never passes).
    start(&mut s, 3);
    s.run(samples(15.1));
    assert!(wait_broken(&mut s, 3), "{}", seen(&s));
    crash(&mut s, 2);
    tried_alone(&mut s);
    // Stopped while its open hangs during that trial: the crash is counted, not blamed on the
    // movie tried alone, which is tried alone again.
    stopped_while_open(&mut s);
    crash(&mut s, 3);
    tried_alone(&mut s);
    stays_up(&mut s, 6.0);
    assert_eq!(s.control().picture_trials(), 0, "its trial passed");
    let played = (s.now() - at) as f64 / f64::from(RATE);
    let now = on_stage(&mut s, "the playing movie is back");
    assert!(now.abs_diff(frame_at(played)) <= 1, "{now} at {played}");
    expect_state(&s, 1, CueState::Running, "");
    assert_eq!(stage_host_stops(s.control()), 3, "{}", seen(&s));
}

/// A file that crashes every stage host, opened ahead until it is not opened ahead again (two
/// crashes), then started on a stage host that has had another file's open fail first: that
/// let-go decoder may be the crash's cause, so the GO's crash holds the file back instead of
/// breaking it, and its trial alone on the next stage host breaks its cue. Four crashes in
/// all, the video output never paused, and none after.
#[test]
fn a_file_crashing_every_stage_host_after_a_failure_there_breaks_at_its_trial_alone() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (500, 25));
    // Its open goes on as the hand-moved media clock moves, then crashes the stage host.
    let bomb = faulty(
        dir.path(),
        &good,
        "openlab-test-slow-open-openlab-test-crash-open",
    );
    let hung = faulty(dir.path(), &good, "openlab-test-hang-open");
    // Cue 2 is given its file once the bomb is not opened ahead any more: given it now, its
    // probe could answer first and its open ahead, never failed by a clock moved short of its
    // limit, would hold the one open ahead there is.
    let ws = workspace(vec![video_cue(1, Some(&bomb)), video_cue(2, None)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |_| {});
    s.wait_for_pictures(false);
    // The bomb's open, sent before the clock moves, goes on inside the open limit and crashes.
    let crash = |s: &mut OfflineShow, crashes: usize| {
        let pid = s.control().stage_host_pid();
        s.control().advance_stage_media_clock(300);
        assert!(
            s.wait_for(|c| stage_host_stops(c) == crashes
                && c.stage_host_pid().is_some_and(|p| Some(p) != pid)),
            "crash {crashes}\n{}",
            seen(s)
        );
        s.settle_stages();
    };
    for crashes in [1, 2] {
        assert!(
            s.wait_for(|c| c.pictures_primed() == (1, 0)),
            "the bomb is opened ahead\n{}",
            seen(&s)
        );
        crash(&mut s, crashes);
    }
    // The hung file is opened ahead now, and fails past the open limit on this stage host.
    set_media(&mut s, 2, &hung);
    s.settle_media();
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 0)),
        "the hung file is opened ahead\n{}",
        seen(&s)
    );
    s.control().advance_stage_media_clock(500);
    assert!(
        s.wait_for(|c| (c.show_log().tail(200).iter())
            .any(|e| e.message.contains("could not be opened ahead"))
            && c.pictures_primed() == (0, 0)),
        "{}",
        seen(&s)
    );
    start(&mut s, 1);
    s.run(BLOCK);
    crash(&mut s, 3);
    expect_state(
        &s,
        1,
        CueState::Running,
        "held back at the crash after a failure",
    );
    assert!(
        s.wait_for(|c| c.picture_trials() == 1),
        "the bomb is tried alone\n{}",
        seen(&s)
    );
    crash(&mut s, 4);
    assert!(
        s.wait_for(|c| c.engine().state(id(1)) == CueState::Broken || c.picture_trials() == 1),
        "{}",
        seen(&s)
    );
    expect_state(&s, 1, CueState::Broken, "broken at its trial's crash");
    assert_eq!(
        s.control().engine().broken_reason(id(1)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    stays_up(&mut s, 6.0);
    assert_eq!(stage_host_stops(s.control()), 4, "{}", seen(&s));
    let paused = (s.control().show_log().tail(200).iter())
        .any(|e| e.message.contains("stages are not shown"));
    assert!(!paused, "{}", seen(&s));
}

/// A Video cue standing by in a second open workspace, made while the first workspace's cue
/// was being opened ahead (one open ahead at a time), is opened ahead once that open answers.
#[test]
fn a_second_workspaces_cue_standing_by_is_opened_ahead_after_the_first_ones() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (50, 25));
    let slow = slow_to_open(dir.path(), &good);
    let mut s = video_show_args(workspace(vec![video_cue(1, Some(&slow))]), &HAND_LIMITS);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 0)),
        "{}",
        seen(&s)
    );
    let mut other = workspace(vec![]);
    other.id = openlab_core::WorkspaceId(Uuid::from_u128(0x2000));
    let stage = StageId(Uuid::from_u128(0x2001));
    other.stages = vec![Stage::new(stage, "Stage B", 1920, 1080)];
    let mut b = video_cue(1, Some(&good));
    if let CueKind::Video { stage: on, .. } = &mut b.kind {
        *on = Some(stage);
    }
    other.cue_lists[0].cues = vec![b];
    s.open_doc(openlab_engine::control::DocSource::Workspace(Box::new(
        other,
    )))
    .unwrap();
    s.settle_media();
    s.settle_stages();
    s.run(samples(0.2));
    assert_eq!(
        s.control().pictures_primed(),
        (1, 0),
        "one open ahead at a time"
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (2, 2)),
        "the second workspace's cue is opened ahead too\n{}",
        seen(&s)
    );
}

/// A file opened ahead on a volume that does not answer (its open hangs): letting it go (the
/// playhead moves on and back) asks for no further opens while it has not answered, so a dead
/// volume holds one decoder of the stage host, not one per playhead move. Once the stage host's
/// open limit answers it, the file is not opened ahead again and the next cue is.
#[test]
fn a_hung_open_ahead_is_not_asked_again_while_it_has_not_answered() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (50, 25));
    let hung = faulty(dir.path(), &good, "openlab-test-hang-open");
    let ws = workspace(vec![video_cue(1, Some(&hung)), video_cue(2, Some(&good))]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 1);
    assert!(s.wait_for(|c| c.picture_opens_ahead() == 1), "{}", seen(&s));
    for _ in 0..5 {
        for cue in [id(2), id(1)] {
            s.transport(TransportAction::SetPlayhead {
                list: list_id(),
                cue: Some(cue),
            });
            s.run(samples(0.1));
        }
    }
    assert_eq!(
        s.control().picture_opens_ahead(),
        1,
        "no open asked while one hangs"
    );
    assert_eq!(s.control().pictures_primed(), (1, 0));
    // The stage host's open limit answers the hung open; the cue standing by is opened next.
    s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(2)),
    });
    s.control().advance_stage_media_clock(500);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "the next cue is opened ahead once the hung open answers\n{}",
        seen(&s)
    );
    assert_eq!(s.control().picture_opens_ahead(), 2);
    assert!(
        (s.control().show_log().tail(30).iter()).any(|e| {
            e.message.contains("openlab-test-hang-open")
                && e.message.contains("could not be opened ahead")
        }),
        "the log says why it is not opened ahead\n{}",
        seen(&s)
    );
}

/// The volume a file is on is held back as stalled (two other files' probes are stuck on it):
/// its Video cue, standing by again, is not opened ahead again, so the stage host never adds a
/// decoder stuck on that volume.
#[test]
fn a_cue_standing_by_on_a_stalled_volume_is_not_opened_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (50, 25));
    let stuck: Vec<PathBuf> = (0..2).map(|_| wav(&dc(200, 0.5))).collect();
    for p in &stuck {
        gate(p);
    }
    let cues: Vec<Cue> = std::iter::once(video_cue(1, Some(&good)))
        .chain((stuck.iter().zip(2u128..)).map(|(p, n)| audio(n, p, 0)))
        .collect();
    let mut ws = workspace(cues);
    let mut stage = Stage::new(stage_id(), "Stage 1", 1920, 1080);
    stage.keep_black = true;
    set_stages(&mut ws, vec![stage]);
    let time = ProbeTime::new();
    let mut c: ControlConfig = config_at(&ws, RATE, BLOCK);
    slow_media_ok(&mut c);
    c.prime_cues = 1;
    c.probe = show::gated_probe;
    c.probe_clock = time.clock();
    // Every file is on one share.
    c.probe_volume = Some(|_| "/Volumes/Share".to_owned());
    c.stage_host = Some(test_stage_host(&[]));
    let timeout = c.probe_timeout;
    let mut s = OfflineShow::new(ws, mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_stages();
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "standing by before the share stalls, it is opened ahead\n{}",
        seen(&s)
    );
    wait_probed(&stuck, 2);
    time.advance(timeout + Duration::from_secs(1));
    assert!(
        s.wait_for(|c| c.abandoned_probe_workers() >= 2),
        "two stuck probes stall the share"
    );
    for cue in [id(2), id(1)] {
        s.transport(TransportAction::SetPlayhead {
            list: list_id(),
            cue: Some(cue),
        });
        s.run(samples(0.5));
    }
    s.settle_stages();
    assert_eq!(
        s.control().picture_opens_ahead(),
        1,
        "not opened ahead again there"
    );
    assert_eq!(s.control().pictures_primed(), (0, 0));
    for p in &stuck {
        release(p);
    }
}

/// Flow (#750): five Video cues fired together by a group, more than are opened ahead, one of
/// them still opening at the GO → they all start together once it is open, in step.
#[test]
fn five_video_cues_fired_together_start_in_step_when_one_is_still_opening() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (100, 25));
    let children: Vec<Cue> = (1..=5u128)
        .map(|n| {
            let sub = dir.path().join(format!("m{n}"));
            std::fs::create_dir(&sub).unwrap();
            video_cue(n, Some(&slow_to_open(&sub, &good)))
        })
        .collect();
    let group = cue(
        10,
        CueKind::Group {
            mode: openlab_core::GroupMode::Timeline,
            crossfade: Default::default(),
            children,
        },
    );
    let mut s = video_show_args(workspace(vec![group]), &HAND_LIMITS);
    s.wait_for_pictures(false);
    // Opened ahead one at a time, up to the cap: one of the five is left to open at the GO.
    for _ in 0..4 {
        s.control().advance_stage_media_clock(SLOW_OPEN_MS);
        let opened = s.control().pictures_primed().1;
        assert!(
            s.wait_for(|c| c.pictures_primed().1 > opened),
            "{}",
            seen(&s)
        );
    }
    assert_eq!(s.control().pictures_primed(), (4, 4), "{}", seen(&s));
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    assert_eq!(shown(&mut s), None, "none of them starts while one opens");
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let started = s.now();
    s.wait_for_pictures(true);
    assert_eq!(on_stage(&mut s, "together"), 0, "from their first frame");
    run_to(&mut s, started + samples(0.5));
    s.take_outbound();
    s.run(samples(0.1));
    let items: Vec<(u128, f64)> = (s.take_outbound().into_iter())
        .filter_map(|m| match m {
            ServerMessage::Progress { items, .. } => Some(items),
            _ => None,
        })
        .next_back()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| {
            (1..=5u128)
                .find(|n| id(*n) == i.cue)
                .map(|n| (n, i.elapsed))
        })
        .collect();
    assert_eq!(items.len(), 5, "{items:?}");
    let first = items[0].1;
    assert!(
        items.iter().all(|(_, e)| (e - first).abs() < 1e-9),
        "all in step: {items:?}"
    );
    let since = (s.rendered() - started) as f64 / f64::from(RATE);
    assert!(
        (first - since).abs() < 0.05,
        "{first} s, started {since} s ago"
    );
}

/// Flow (#750): a Video cue not opened ahead, auto-continuing into an Audio cue with post-wait
/// 0 → GO → the Audio cue starts with the Video cue's first frame, not before it, and its end
/// moves with it.
#[test]
fn a_video_cue_not_opened_ahead_auto_continuing_into_an_audio_cue_go_starts_the_audio_with_its_first_frame()
 {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (75, 25));
    let slow = slow_to_open(dir.path(), &good);
    let mut v = video_cue(1, Some(&slow));
    v.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let tone = wav(&dc(20_000, 0.5));
    let ws = workspace(vec![v, audio(2, &tone, 0)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    expect_state(&s, 2, CueState::Running, "the Audio cue's action has begun");
    assert!(
        silent(&s, at, s.rendered()),
        "not heard while the picture opens"
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let started = s.now();
    s.wait_for_pictures(true);
    assert_eq!(on_stage(&mut s, "its first frame"), 0);
    s.run(samples(0.2));
    let heard = first_nonzero(&s.channel(0)).expect("the Audio cue is heard");
    assert_eq!(heard as u64, started, "heard from the first frame's sample");
    // Its 2.5 s from there.
    run_to(&mut s, started + samples(2.4));
    expect_state(&s, 2, CueState::Running, "");
    run_to(&mut s, started + samples(2.6));
    expect_state(&s, 2, CueState::Idle, "");
}

/// An Audio cue held with a Video cue's sequence that is stopped while the picture opens ends
/// at once (it is not left stopping, nor heard once the picture opens); the picture then plays.
#[test]
fn a_held_audio_cue_stopped_while_its_sequence_waits_ends_and_is_never_heard_after() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (75, 25));
    let slow = slow_to_open(dir.path(), &good);
    let mut v = video_cue(1, Some(&slow));
    v.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let tone = wav(&dc(20_000, 0.5));
    let ws = workspace(vec![v, audio(2, &tone, 0)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.2));
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.run(samples(0.1));
    expect_state(&s, 2, CueState::Idle, "stopped");
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let stopped = s.rendered();
    s.wait_for_pictures(true);
    s.run(samples(0.5));
    assert_eq!(
        shown(&mut s).map(|f| f > 0),
        Some(true),
        "the picture plays"
    );
    assert!(
        silent(&s, stopped, s.rendered()),
        "the stopped cue is never heard"
    );
}

/// A Video cue whose file opens slowly auto-continuing into an Audio cue (a 0.5 tone on output
/// 0), GO'd and still waiting for the open 0.2 s later: the show and the GO's sample.
fn held_sequence() -> (OfflineShow, u64, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let good = make(
        dir.path(),
        "good.mov",
        play_codec().unwrap_or("h264"),
        Some((75, 25)),
    );
    let slow = slow_to_open(dir.path(), &good);
    let mut v = video_cue(1, Some(&slow));
    v.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let tone = wav(&dc(20_000, 0.5));
    let ws = workspace(vec![v, audio(2, &tone, 0)]);
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.2));
    (s, at, dir)
}

/// Opens the held sequence's picture and lets the show run `seconds` on.
fn release_held(s: &mut OfflineShow, seconds: f64) {
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(s));
    s.wait_for_pictures(true);
    s.run(samples(seconds));
}

/// A panic with a fade while the sequence waits: the held Audio cue ends with nothing heard,
/// then or ever.
#[test]
fn a_panic_while_a_sequence_waits_never_lets_its_held_audio_cue_be_heard() {
    if play_codec().is_none() {
        return skipped("no codec decodes reliably on this machine");
    }
    let (mut s, at, _dir) = held_sequence();
    s.transport(TransportAction::PANIC);
    s.run(samples(3.0));
    expect_state(&s, 2, CueState::Idle, "the panic ended it");
    release_held(&mut s, 0.5);
    assert!(silent(&s, at, s.rendered()), "never heard");
}

/// A stop with a fade-out of the held Audio cue while the sequence waits: it ends with nothing
/// heard, and is not heard once the picture opens.
#[test]
fn a_stop_with_a_fade_while_a_sequence_waits_ends_its_held_audio_cue_unheard() {
    if play_codec().is_none() {
        return skipped("no codec decodes reliably on this machine");
    }
    let (mut s, at, _dir) = held_sequence();
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: Some(openlab_core::FadeSpec {
            duration: 1.0,
            curve: openlab_core::FadeCurve::Linear,
        }),
    });
    s.run(samples(1.5));
    expect_state(&s, 2, CueState::Idle, "stopped");
    release_held(&mut s, 0.5);
    assert_eq!(
        shown(&mut s).map(|f| f > 0),
        Some(true),
        "the picture plays"
    );
    assert!(silent(&s, at, s.rendered()), "never heard");
}

/// A pause of the held Audio cue while the sequence waits, then its resume before the picture
/// opens: nothing is heard until the picture's first frame, and it starts with it.
#[test]
fn a_held_audio_cue_paused_and_resumed_while_its_sequence_waits_starts_with_the_first_frame() {
    if play_codec().is_none() {
        return skipped("no codec decodes reliably on this machine");
    }
    let (mut s, at, _dir) = held_sequence();
    s.transport(TransportAction::Pause { cue: id(2) });
    s.run(samples(0.2));
    expect_state(&s, 2, CueState::Paused, "");
    s.transport(TransportAction::Resume { cue: id(2) });
    s.run(samples(0.2));
    assert!(
        silent(&s, at, s.rendered()),
        "not heard while the picture opens"
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let started = s.now();
    s.wait_for_pictures(true);
    s.run(samples(0.2));
    let heard = first_nonzero(&s.channel(0)).expect("heard once the picture opens");
    assert_eq!(heard as u64, started, "with the first frame");
}

/// A level change of the held Audio cue while the sequence waits: nothing heard before the
/// picture opens, and the cue is heard at the new level from its start.
#[test]
fn a_level_change_of_a_held_audio_cue_is_heard_from_its_start() {
    if play_codec().is_none() {
        return skipped("no codec decodes reliably on this machine");
    }
    let (mut s, at, _dir) = held_sequence();
    let levels = serde_json::json!({"levels": {
        "master_db": -6.0206,
        "outputs": [{"db": 0.0, "mute": false}, {"db": 0.0, "mute": false}],
        "crosspoints": [{"input": 0, "output": 0, "db": 0.0, "mute": false}],
        "gangs": []}});
    assert!(set_fields(&mut s, 2, levels));
    s.run(samples(0.2));
    assert!(
        silent(&s, at, s.rendered()),
        "not heard while the picture opens"
    );
    release_held(&mut s, 0.3);
    let left = s.channel(0);
    let first = first_nonzero(&left).expect("heard once the picture opens");
    let level = left[first + 100];
    assert!(
        (level - 0.25).abs() < 0.01,
        "heard at the new level from its start: {level}"
    );
}

/// Flow: a Video cue with sound → its decoder fails once mid-stream; the sound is not
/// interrupted by the re-open, and picture and sound stay together afterwards.
#[test]
fn a_movie_with_sound_is_heard_unbroken_through_a_reopen_and_stays_in_step() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "openlab-test-fail-decode-once.mov",
        (250, 25),
        "pcm:2:48000"
    );
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    let at = go(&mut s);
    for step in 1..=15 {
        let played = 0.2 * f64::from(step);
        run_to(&mut s, at + samples(played));
        in_step(&mut s, RATE, 25.0, &format!("{played} s after GO"));
    }
    assert!(
        s.wait_for(|c| reopened(c).len() == 1),
        "opened again once\n{}",
        seen(&s)
    );
    expect_state(&s, 1, CueState::Running, "after the re-open");
    run_to(&mut s, at + samples(4.0));
    in_step(&mut s, RATE, 25.0, "a second after the re-open");
    heard_throughout(&s, at, at + samples(0.1), s.rendered());
}

/// Flow 8 (a), (b), (d): pause holds the frame and stops the sound, resume goes on from the
/// same place for both; load to time then GO starts both there; with hold at end the picture
/// stays, the sound has ended and none restarts.
#[test]
fn pause_resume_load_to_time_and_a_loop_seam_keep_them_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let mut s = video_show(vec![
        sounding_cue(1, &movie),
        timed_sounding_cue(2, &movie, |t| {
            t.end_time = Some(1.2);
            t.hold_at_end = true;
        }),
    ]);
    // (a) Pause and resume.
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.0));
    in_step(&mut s, RATE, 25.0, "before the pause");
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.5));
    expect_state(&s, 1, CueState::Paused, "");
    let held = on_stage(&mut s, "the frame held");
    assert!(held.abs_diff(frame_at((paused - at) as f64 / f64::from(RATE))) <= 1);
    // The sound stopped with the pause's short ramp, and stays stopped.
    assert!(silent(&s, paused + samples(0.01), s.rendered()));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.5));
    let sound = in_step(&mut s, RATE, 25.0, "after the resume");
    let played = (s.now() - at - (resumed - paused)) as f64 / f64::from(RATE);
    assert!(
        (sound - played).abs() < 0.002,
        "{sound} s after {played} s of play"
    );
    // Both end when the rest has played.
    let end = at + samples(4.0) + (resumed - paused);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    assert!(silent(&s, end, s.rendered()));

    // (b) Load to time, then GO: the first frame and the first sound are from there.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 3.0,
    });
    s.run(BLOCK);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.1));
    sound_is(&s, at + 40, 3.0 + 40.0 / f64::from(RATE), "the first sound");
    let sound = in_step(&mut s, RATE, 25.0, "after a load to time");
    assert!((sound - 3.1).abs() < 0.01);
    run_to(&mut s, at + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");

    // (d) Hold at end: the last frame stays, the sound has ended, the cue stays active.
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(1.1));
    in_step(&mut s, RATE, 25.0, "before its end");
    run_to(&mut s, at + samples(3.0));
    expect_state(&s, 2, CueState::Running, "held at its end");
    assert_eq!(shown(&mut s), Some(29));
    assert!(
        silent(&s, at + samples(1.2), s.rendered()),
        "no sound after the end"
    );
    assert_eq!(s.control().live_voices(), 0);
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.run(BLOCK);
    expect_state(&s, 2, CueState::Idle, "");
    assert_eq!(s.stalls(), 0);
}

/// Flow 8 (c): with trims and a play count the sound jumps back to the range's start on the
/// sample the picture's plan does, with no gap and nothing heard twice, for a seam on a frame
/// boundary and one off it; a Devamp ends picture and sound at the end of the same pass.
#[test]
fn each_loop_seam_and_a_devamp_keep_picture_and_sound_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    for (start_time, end_time) in [(0.4, 1.2), (0.41, 1.23)] {
        let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
            t.start_time = start_time;
            t.end_time = Some(end_time);
            t.last_slice_play_count = 3.into();
        })]);
        let at = go(&mut s);
        let pass = samples(end_time) - samples(start_time);
        for seam in [at + pass, at + 2 * pass] {
            run_to(&mut s, seam - samples(0.1));
            in_step(&mut s, RATE, 25.0, "before the seam");
            run_to(&mut s, seam + samples(0.1));
            in_step(&mut s, RATE, 25.0, "after the seam");
            // Two milliseconds each side of the seam the sound is that far from the range's
            // end and start: nothing missing, nothing twice.
            sound_is(&s, seam - 16, end_time - 0.002, "before the seam");
            sound_is(&s, seam + 16, start_time + 0.002, "after the seam");
        }
        // Three passes, then both end on the same sample.
        let end = at + 3 * pass;
        run_to(&mut s, end + 2 * BLOCK);
        expect_state(&s, 1, CueState::Idle, "three passes played");
        assert_eq!(shown(&mut s), None);
        s.run(samples(0.1));
        sound_is(&s, end - 16, end_time - 0.002, "the last pass's end");
        assert!(silent(&s, end + 8, s.rendered()));
    }

    // A loop until devamped over 0.4 to 0.8 s, then 0.8 to 1.2 s once.
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let looping = timed_sounding_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
    });
    let mut s = video_show(vec![looping, devamp]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(4.5));
    in_step(&mut s, RATE, 25.0, "ten passes in");
    start(&mut s, 2);
    // The pass under way (the twelfth) plays out to 4.8 s; then the slice after the loop.
    let leaves = at + samples(4.8);
    run_to(&mut s, leaves + samples(0.2));
    sound_is(&s, leaves - 16, 0.798, "the end of the last pass");
    sound_is(&s, leaves + 16, 0.802, "into the slice after the loop");
    let sound = in_step(&mut s, RATE, 25.0, "after the devamp");
    assert!((sound - 1.0).abs() < 0.01);
    let end = at + samples(5.2);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended after the last slice");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    assert!(silent(&s, end + 8, s.rendered()));
    assert_eq!(s.stalls(), 0);
}

/// Flow: the same end time edits on a Video cue's sound and picture (they share Time & Loops).
/// Dragged ahead of the playhead, the picture and the sound end together at the new end; moved
/// behind it, both end at once; moved later, both play on to it; moved while paused, the new
/// end holds on the resume.
#[test]
fn the_same_end_time_edits_on_a_video_cues_sound_and_picture() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let silent_movie = movie!(dir.path(), "silent.mov", (50, 25));
    // (end before, when the edit comes, end after, paused for)
    let cases = [
        ("ahead", None, 0.5, 0.9, 0.0),
        ("behind", None, 1.2, 0.6, 0.0),
        ("later", Some(0.6), 0.3, 1.4, 0.0),
        ("paused", None, 0.5, 0.9, 0.5),
        ("paused, later", Some(1.2), 0.5, 1.4, 0.5),
        // A Video cue without sound: its picture alone.
        ("silent, paused, later", Some(1.2), 0.5, 1.8, 0.5),
        // Moved later within the block before the old end, after the cue engine ended the
        // action there: the picture and sound keep the old end.
        ("after its end", Some(0.6), 0.6 - 0.004, 1.4, 0.0),
    ];
    for (what, before, edit_at, end, paused) in cases {
        let silent_cue = what.starts_with("silent");
        let mut s = video_show(vec![if silent_cue {
            timed_cue(1, &silent_movie, |t| t.end_time = before)
        } else {
            timed_sounding_cue(1, &movie, |t| t.end_time = before)
        }]);
        let at = go(&mut s);
        run_to(&mut s, at + samples(edit_at));
        if paused > 0.0 {
            s.transport(TransportAction::Pause { cue: id(1) });
        }
        let edited = s.now();
        set_geometry(&mut s, 1, serde_json::json!({ "end_time": end }));
        let late = what == "after its end";
        if late {
            expect_state(&s, 1, CueState::Idle, "the action had ended");
        }
        let end = if late { before.unwrap_or(end) } else { end };
        // Where the action ends; a pause moves it by the time paused, give or take how the
        // pause and the resume are dated.
        let mut ends = (at + samples(end)).max(edited);
        let mut slack = 2 * BLOCK;
        if paused > 0.0 {
            s.run(samples(paused));
            expect_state(&s, 1, CueState::Paused, what);
            s.transport(TransportAction::Resume { cue: id(1) });
            ends += samples(paused);
            slack = samples(0.02);
        }
        if ends > s.now() + samples(0.2) {
            run_to(&mut s, ends - samples(0.1));
            expect_state(&s, 1, CueState::Running, what);
            if silent_cue {
                let want = frame_at(end - 0.1);
                let frame = on_stage(&mut s, what);
                assert!(
                    frame.abs_diff(want) <= 1,
                    "{what}: frame {frame} near the end"
                );
            } else {
                in_step(&mut s, RATE, 25.0, what);
            }
        }
        run_to(&mut s, ends + slack);
        expect_state(&s, 1, CueState::Idle, what);
        assert_eq!(shown(&mut s), None, "{what}: the picture is gone");
        s.run(samples(0.1));
        if silent_cue {
            assert_eq!(s.stalls(), 0, "{what}");
            continue;
        }
        // The sound's last sample: on the action's end, and (when it played up to it) the new
        // end's place in the file.
        let last = (at..s.rendered())
            .rev()
            .find(|&k| sound_at(&s, k).is_some())
            .unwrap_or_else(|| panic!("{what}: never heard"));
        assert!(
            last + slack >= ends && last < ends + slack,
            "{what}: the sound's last sample {last}, the end {ends}"
        );
        if what != "behind" {
            sound_is(&s, last - 15, end - 0.002, what);
        }
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// An end time moved, later or earlier, while the old end is already inside the window the
/// next tick commits and the control thread has not ticked since the last block (the edit is
/// handled before the block's tick): the old end is the cue engine's, so picture and sound end
/// there with the action. Neither plays on under a cue that shows idle, nor stops before it.
#[test]
fn an_end_moved_while_the_old_end_is_due_in_the_window_keeps_picture_and_sound_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    for new_end in [1.4, 0.55] {
        let what = format!("end moved to {new_end}");
        let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
            t.end_time = Some(0.605)
        })]);
        let at = go(&mut s);
        // (Off a block boundary, so it falls inside a window, not on its edge.)
        let ends = at + samples(0.605);
        // The last tick commits up to a block ahead; the next block renders with no tick, so
        // the old end lies in the window of the tick the edit now comes before.
        while s.now() + 2 * BLOCK <= ends {
            s.run(BLOCK);
        }
        s.render_only(BLOCK);
        expect_state(&s, 1, CueState::Running, &what);
        set_geometry(&mut s, 1, serde_json::json!({ "end_time": new_end }));
        run_to(&mut s, ends + 2 * BLOCK);
        expect_state(&s, 1, CueState::Idle, &what);
        assert_eq!(shown(&mut s), None, "{what}: the picture is gone");
        s.run(samples(0.1));
        let last = (at..s.rendered())
            .rev()
            .find(|&k| sound_at(&s, k).is_some())
            .unwrap_or_else(|| panic!("{what}: never heard"));
        assert!(
            last < ends && last + 2 * BLOCK >= ends,
            "{what}: the sound's last sample {last}, the old end {ends}"
        );
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

// Slice markers and play counts edited while a Video cue plays (Q886): picture and sound follow
// the new plan from where they are, together.

/// Cue `n`'s slice markers and play counts become `marks` (time in seconds, count of the slice
/// the marker ends) and `last`, as the app's waveform and count fields send them. Nothing is
/// rendered: the caller runs the show on (settled or not).
fn set_slices(
    s: &mut OfflineShow,
    n: u128,
    marks: &[(f64, openlab_core::PlayCount)],
    last: openlab_core::PlayCount,
) {
    let slices: Vec<serde_json::Value> = (marks.iter())
        .map(|(time, count)| serde_json::json!({ "time": time, "play_count": count }))
        .collect();
    let mut value = serde_json::Map::new();
    value.insert("slices".into(), slices.into());
    value.insert("last_slice_play_count".into(), serde_json::json!(last));
    let request = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id: request,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(n),
            property: openlab_core::CueProperty::KindFields { value },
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
        "the edit is taken: {replies:?}"
    );
}

/// Slice markers at `marks` (time in seconds, count of the slice the marker ends).
fn markers(marks: &[(f64, openlab_core::PlayCount)]) -> Vec<openlab_core::SliceMarker> {
    (marks.iter())
        .map(|&(time, play_count)| openlab_core::SliceMarker { time, play_count })
        .collect()
}

/// The sound started at sample `at` is heard where `plan` says (the file's second at each second
/// of play) on every hundredth of a second from `from` to `to` seconds of play, 2.5 ms off the
/// hundredths (off every seam here): nothing missing, nothing twice, never interrupted. Not
/// within 5 ms of a whole second of the file, where the test track's ramp wraps.
fn heard_as(
    s: &OfflineShow,
    at: u64,
    (from, to): (f64, f64),
    plan: impl Fn(f64) -> f64,
    what: &str,
) {
    for j in 0u32.. {
        let t = 0.0025 + 0.01 * f64::from(j);
        if t >= to {
            break;
        }
        let want = plan(t);
        if t < from || (want - want.round()).abs() <= 0.005 {
            continue;
        }
        sound_is(s, at + samples(t), want, &format!("{what}, {t} s after GO"));
    }
}

/// Where a movie with slices 0–0.5 s once, 0.5–1 s three times and 1–2 s once is, `t` seconds
/// after its GO.
fn three_passes(t: f64) -> f64 {
    if t < 0.5 {
        t
    } else if t < 2.0 {
        0.5 + (t - 0.5) % 0.5
    } else {
        t - 1.0
    }
}

/// Flow: a Video cue playing before a new slice boundary, slice set to infinite loops → picture
/// and sound loop that slice together. A marker put at 1 s of a 2 s movie, ahead of where it
/// plays, the slice it ends set to loop until devamped: the movie plays on to the marker and
/// both jump back to its start on each pass, a frame up at every look across each seam and the
/// sound never interrupted; the cue runs on past the movie's end.
#[test]
fn a_video_cue_playing_before_a_new_slice_boundary_set_to_infinite_loops_loops_it_in_picture_and_sound()
 {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |_| {})]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    set_slices(&mut s, 1, &[(1.0, PlayCount::Endless)], PlayCount::ONCE);
    for seam in [1.0, 2.0, 3.0] {
        // (Half a frame off the frames' edges, where the plan's seconds round either way.)
        let frames = frames_between(&mut s, at, seam - 0.06, seam + 0.06, 0.04);
        assert_eq!(
            frames,
            vec![23, 24, 0, 1],
            "across the seam {seam} s after GO"
        );
        run_to(&mut s, at + samples(seam + 0.5));
        in_step(&mut s, RATE, 25.0, &format!("{} s after GO", seam + 0.5));
    }
    expect_state(&s, 1, CueState::Running, "it loops on past the movie's end");
    s.run(samples(0.1));
    heard_as(&s, at, (0.0, 3.5), |t| t % 1.0, "looped");
    assert_eq!(s.stalls(), 0);
}

/// Flow: a loop count changed on the slice being played → the new count applies from the
/// current pass, picture and sound in step. The movie's middle slice (0.5–1 s) plays four
/// times; in its second pass the count becomes three: one pass more, then on into the last
/// slice, the cue ending where the new plan does. Looping until devamped, in its third pass,
/// set to two: the pass under way is its last.
#[test]
fn a_loop_count_changed_on_the_slice_being_played_applies_from_the_current_pass_in_picture_and_sound()
 {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    for (from, to, edit_at) in [
        (PlayCount::from(4), PlayCount::from(3), 1.125),
        (PlayCount::Endless, PlayCount::from(2), 1.625),
    ] {
        let what = format!("{from:?} to {to:?}");
        let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
            t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, from)]);
        })]);
        let at = go(&mut s);
        run_to(&mut s, at + samples(edit_at));
        set_slices(
            &mut s,
            1,
            &[(0.5, PlayCount::ONCE), (1.0, to)],
            PlayCount::ONCE,
        );
        run_to(&mut s, at + samples(1.75));
        in_step(&mut s, RATE, 25.0, &format!("{what}: in the last pass"));
        // After the third pass the movie goes on into the last slice, not back.
        let frames = frames_between(&mut s, at, 1.94, 2.06, 0.04);
        assert_eq!(
            frames,
            vec![23, 24, 25, 26],
            "{what}: on into the last slice"
        );
        run_to(&mut s, at + samples(2.5));
        in_step(&mut s, RATE, 25.0, &format!("{what}: in the last slice"));
        let end = at + samples(3.0);
        run_to(&mut s, end - samples(0.1));
        expect_state(&s, 1, CueState::Running, &what);
        run_to(&mut s, end + 2 * BLOCK);
        expect_state(
            &s,
            1,
            CueState::Idle,
            &format!("{what}: ended with the new plan"),
        );
        assert_eq!(shown(&mut s), None, "{what}: the picture is gone");
        s.run(samples(0.1));
        heard_as(&s, at, (0.0, 3.0), three_passes, &what);
        assert!(
            silent(&s, end + 8, s.rendered()),
            "{what}: heard past the end"
        );
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// A loop count changed while the Video cue is paused in the slice: it stays paused, holding its
/// frame, and its resume plays on from where it froze with the new count from the pass under
/// way, picture and sound together, ending where the new plan does.
#[test]
fn a_loop_count_changed_while_a_video_cue_is_paused_applies_on_the_resume() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
        t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, PlayCount::from(4))]);
    })]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.125));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.1));
    let held = on_stage(&mut s, "paused");
    set_slices(
        &mut s,
        1,
        &[(0.5, PlayCount::ONCE), (1.0, PlayCount::from(3))],
        PlayCount::ONCE,
    );
    s.run(samples(0.1));
    expect_state(&s, 1, CueState::Paused, "after the edit");
    assert_eq!(shown(&mut s), Some(held), "the frame held");
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    // Play is counted from GO with the pause left out.
    let gap = resumed - paused;
    run_to(&mut s, at + gap + samples(1.9));
    let sound = in_step(&mut s, RATE, 25.0, "in the third pass");
    assert!((sound - 0.9).abs() < 0.02, "in the third pass: {sound}");
    run_to(&mut s, at + gap + samples(2.25));
    let sound = in_step(&mut s, RATE, 25.0, "after the third pass");
    assert!(
        (sound - 1.25).abs() < 0.02,
        "on into the last slice: {sound}"
    );
    let end = at + gap + samples(3.0);
    run_to(&mut s, end - samples(0.1));
    expect_state(&s, 1, CueState::Running, "before the new end");
    run_to(&mut s, end + samples(0.02));
    expect_state(&s, 1, CueState::Idle, "ended with the new plan");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.stalls(), 0);
}

/// Flow: a slice removed while it loops → playback continues forward from where it is, no
/// black frame, no audio gap. The middle slice (0.5–1 s) loops; in its third pass the marker
/// that ends it is removed: picture and sound go on forward from where they are, through 1 s
/// of the file to its end, a frame up at every look and the sound never interrupted, and the
/// cue ends there. A movie without sound too: its picture alone.
#[test]
fn a_slice_removed_while_it_loops_plays_on_forward_with_no_black_frame_and_no_audio_gap() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let loud = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let quiet = movie!(dir.path(), "quiet.mov", (50, 25));
    let looping = |t: &mut openlab_core::VideoTiming| {
        t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, PlayCount::Endless)]);
    };
    for with_sound in [true, false] {
        let what = if with_sound {
            "with sound"
        } else {
            "without sound"
        };
        let mut s = video_show(vec![if with_sound {
            timed_sounding_cue(1, &loud, looping)
        } else {
            timed_cue(1, &quiet, looping)
        }]);
        let at = go(&mut s);
        run_to(&mut s, at + samples(1.625));
        set_slices(&mut s, 1, &[(0.5, PlayCount::ONCE)], PlayCount::ONCE);
        // Where the loop would have jumped back (2 s after GO) the movie goes on forward.
        let frames = frames_between(&mut s, at, 1.86, 2.14, 0.04);
        assert_eq!(
            frames,
            (21..=28).collect::<Vec<u16>>(),
            "{what}: on forward"
        );
        run_to(&mut s, at + samples(2.5));
        if with_sound {
            in_step(&mut s, RATE, 25.0, &format!("{what}: after the old seam"));
        }
        let end = at + samples(3.0);
        run_to(&mut s, end - samples(0.1));
        expect_state(&s, 1, CueState::Running, what);
        run_to(&mut s, end + 2 * BLOCK);
        expect_state(
            &s,
            1,
            CueState::Idle,
            &format!("{what}: ended at the file's end"),
        );
        assert_eq!(shown(&mut s), None, "{what}: the picture is gone");
        if with_sound {
            s.run(samples(0.1));
            heard_as(
                &s,
                at,
                (0.0, 3.0),
                |t| if t < 1.5 { three_passes(t) } else { t - 1.0 },
                what,
            );
            assert!(
                silent(&s, end + 8, s.rendered()),
                "{what}: heard past the end"
            );
        }
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// The marker ending a loop removed just before the end of one of its passes, the edit coming
/// at points two milliseconds apart from where it takes over a little before the crossfade to
/// right on the pass's end: the old sound would jump back while it fades out under the new one
/// going on, so the new plan takes over on the pass's end instead. Whether the loop's last pass
/// is the one under way or the next, the sound is where the new plan says on every millisecond
/// across the seam (nothing blended), and the picture with it.
#[test]
fn a_slice_removed_just_before_the_end_of_a_pass_takes_over_on_that_end_in_picture_and_sound() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    // 0–0.4 s once, 0.4–0.8 s looping (its fourth pass ends 1.6 s after GO); the marker at
    // 0.8 s removed, 0.4–2 s once.
    let looping = |t: &mut openlab_core::VideoTiming| {
        t.slices = markers(&[(0.4, PlayCount::ONCE), (0.8, PlayCount::Endless)]);
    };
    let seam = 1.6;
    let mut taken = Vec::new();
    for early in (0..=10u64).map(|k| k * 16) {
        let what = format!("taken over {early} samples before the pass's end");
        let mut s = video_show(vec![timed_sounding_cue(1, &movie, looping)]);
        let at = go(&mut s);
        run_to(&mut s, at + samples(seam - 0.1) - early);
        set_slices(&mut s, 1, &[(0.4, PlayCount::ONCE)], PlayCount::ONCE);
        run_to(&mut s, at + samples(seam + 0.2));
        // On forward from the pass under way, or from the start of the next one.
        let on = sound_at(&s, at + samples(seam + 0.1)).expect("heard");
        let from = if (on - 0.9).abs() < 0.01 {
            0.8
        } else {
            assert!((on - 0.5).abs() < 0.01, "{what}: at {on} s");
            0.4
        };
        taken.push(from);
        let plan = |t: f64| {
            if t < seam {
                0.4 + (t - 0.4) % 0.4
            } else {
                from + (t - seam)
            }
        };
        for k in (at + samples(seam - 0.03)..at + samples(seam + 0.03)).step_by(8) {
            let t = (k - at) as f64 / f64::from(RATE);
            if (t - seam).abs() > 0.001 {
                sound_is(&s, k, plan(t), &format!("{what}, {t} s after GO"));
            }
        }
        in_step(&mut s, RATE, 25.0, &what);
        assert_eq!(s.stalls(), 0, "{what}");
    }
    // Both happen: taken over before the pass's end, and moved onto it.
    assert!(taken.contains(&0.8) && taken.contains(&0.4), "{taken:?}");
}

/// A slice edit whose sound's new stream is slow to open (held 0.15 s, past the hand-over):
/// picture and sound play on with the old plan meanwhile, and both take the new one on the
/// sample the new stream swaps in, so the two go on forward together, where the new plan
/// says (nothing played twice), and end together.
#[test]
fn a_slice_edit_whose_sound_is_slow_to_open_keeps_picture_and_sound_together() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let ws = workspace(vec![timed_sounding_cue(1, &movie, |t| {
        t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, PlayCount::Endless)]);
    })]);
    let mut s = video_show_config(
        ws,
        &[],
        |_| {},
        |c| {
            c.prime_cues = 0;
            c.streamer.before_open = gated_open;
        },
    );
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.625));
    gate(&movie);
    set_slices(&mut s, 1, &[(0.5, PlayCount::ONCE)], PlayCount::ONCE);
    s.run_unsettled(samples(0.15));
    release(&movie);
    run_to(&mut s, at + samples(2.3));
    let sound = in_step(&mut s, RATE, 25.0, "after the swap");
    // On forward (1.3 s into the file), not looped back nor held back by the slow open.
    assert!((sound - 1.3).abs() < 0.01, "the sound at {sound} s");
    run_to(&mut s, at + samples(2.9));
    expect_state(&s, 1, CueState::Running, "still playing");
    in_step(&mut s, RATE, 25.0, "near the end");
    run_to(&mut s, at + samples(3.5));
    expect_state(&s, 1, CueState::Idle, "ended with its sound");
    assert_eq!(shown(&mut s), None);
    let last = (at..s.rendered())
        .rev()
        .find(|&k| sound_at(&s, k).is_some())
        .expect("heard");
    // Heard on to the file's end, not cut before it.
    sound_is(
        &s,
        last - 100,
        2.0 - 100.0 / f64::from(RATE),
        "the file's end last",
    );
}

/// Where a movie with slices 0–0.5 s once and 0.5–1 s looping is `t` seconds after its GO,
/// once the marker ending the loop is removed before 2 s: on forward from where it is.
fn loop_then_forward(t: f64) -> f64 {
    if t < 0.5 {
        t
    } else if t < 1.5 {
        0.5 + (t - 0.5) % 0.5
    } else {
        t - 1.0
    }
}

/// A slice edit whose sound's new stream opens only 0.2 s after it, past the first hand-over
/// planned for it: the hand-over moves on until that stream is ready, picture and sound playing
/// on meanwhile, and neither ever goes back over what it has shown or played. Every frame shown
/// across the hand-over is at or after the one before it, and the sound is where the plan says
/// on every hundredth of a second (one going back would be heard twice).
#[test]
fn a_slice_edit_whose_sound_is_slow_to_open_never_shows_or_plays_anything_twice() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let ws = workspace(vec![timed_sounding_cue(1, &movie, |t| {
        t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, PlayCount::Endless)]);
    })]);
    let mut s = video_show_config(
        ws,
        &[],
        |_| {},
        |c| {
            c.prime_cues = 0;
            c.streamer.before_open = gated_open;
        },
    );
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.605));
    s.take_outbound();
    gate(&movie);
    set_slices(&mut s, 1, &[(0.5, PlayCount::ONCE)], PlayCount::ONCE);
    // Looked at every 20 ms while the stream is held, and on after it opens.
    let mut frames = Vec::new();
    for k in 1..=10 {
        s.run_unsettled(at + samples(1.605 + 0.02 * f64::from(k)) - s.now());
        frames.push(on_stage(&mut s, "while the stream is held"));
    }
    release(&movie);
    frames.extend(frames_between(&mut s, at, 1.825, 2.405, 0.02));
    assert!(
        frames.windows(2).all(|w| w[0] <= w[1]),
        "a frame shown again: {frames:?}"
    );
    in_step(&mut s, RATE, 25.0, "after the hand-over");
    s.run(samples(0.1));
    heard_as(&s, at, (0.0, 2.45), loop_then_forward, "slow to open");
    assert!(
        !notices(&mut s).iter().any(|c| c == "move_delayed"),
        "it was ready in time"
    );
    assert_eq!(s.stalls(), 0);
}

/// A slice edit whose sound cannot take the new plan (its stream cannot be made at the
/// open-stream limit, or is not ready within its wait): picture and sound both play on with
/// the old plan, still looping together, and the operator is told why; the cue is not broken.
/// A stream that is ready later takes the edit then, picture and sound together.
#[test]
fn a_slice_edit_whose_sound_cannot_follow_leaves_picture_and_sound_on_their_old_plan() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let looping = |t: &mut openlab_core::VideoTiming| {
        t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, PlayCount::Endless)]);
    };
    let old_plan = |t: f64| if t < 0.5 { t } else { 0.5 + (t - 0.5) % 0.5 };
    for no_stream in [true, false] {
        let what = if no_stream {
            "no stream"
        } else {
            "never ready"
        };
        let ws = workspace(vec![timed_sounding_cue(1, &movie, looping)]);
        let mut s = video_show_config(
            ws,
            &[],
            |_| {},
            |c| {
                c.prime_cues = 0;
                c.streamer.before_open = gated_open;
                if no_stream {
                    c.streamer.max_streams = 1;
                }
            },
        );
        let at = go(&mut s);
        run_to(&mut s, at + samples(1.625));
        s.take_outbound();
        if !no_stream {
            gate(&movie);
        }
        set_slices(&mut s, 1, &[(0.5, PlayCount::ONCE)], PlayCount::ONCE);
        if no_stream {
            // Back to 0.5 s where the loop's pass ends, picture and sound.
            let frames = frames_between(&mut s, at, 1.94, 2.06, 0.04);
            assert_eq!(frames, vec![23, 24, 13, 14], "{what}: still looping");
            run_to(&mut s, at + samples(2.3));
            let sound = in_step(&mut s, RATE, 25.0, what);
            assert!((sound - 0.8).abs() < 0.01, "{what}: the sound at {sound} s");
            s.run(samples(0.1));
            heard_as(&s, at, (0.0, 2.35), old_plan, what);
        } else {
            // Past the hand-over's wait (and the loop's seam at 2 s) before it opens. The old
            // sound's own loop is waited for, so a slow machine cannot starve it.
            s.run_holding_prepared(samples(0.45));
            release(&movie);
            s.run(samples(0.1));
            heard_as(&s, at, (0.0, 2.05), old_plan, what);
            // Tried again once it is ready: both on forward from where they are.
            run_to(&mut s, at + samples(3.0));
            let sound = in_step(&mut s, RATE, 25.0, &format!("{what}: tried again"));
            assert!(sound > 1.0, "{what}: on forward at {sound} s");
        }
        expect_state(&s, 1, CueState::Running, what);
        let told: Vec<(String, String)> = (notice_texts(&mut s).into_iter())
            .filter(|(code, _)| code == "move_delayed")
            .collect();
        assert_eq!(told.len(), 1, "{what}: {told:?}");
        let cause = if no_stream {
            "could not be streamed"
        } else {
            "in time"
        };
        assert!(told[0].1.contains(cause), "{what}: {told:?}");
        assert_eq!(s.stalls(), 0, "{what}");
    }
}

/// A slice edit, then a pause or a devamp of the cue before picture and sound have taken it
/// over: the pause holds both where they are and the resume plays the new plan from there,
/// together; the devamp leaves the loop under way at the end of its pass with both, and the
/// new slices after it follow, as if it had come before the edit.
#[test]
fn a_pause_or_a_devamp_before_a_slice_edit_is_taken_over_keeps_picture_and_sound_together() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    // Paused in the loop's third pass, 25 ms after the marker ending it is removed (the
    // hand-over is a tenth of a second after the edit): on the resume, forward from there.
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
        t.slices = markers(&[(0.5, PlayCount::ONCE), (1.0, PlayCount::Endless)]);
    })]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.6));
    set_slices(&mut s, 1, &[(0.5, PlayCount::ONCE)], PlayCount::ONCE);
    s.run(samples(0.025));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.2));
    expect_state(&s, 1, CueState::Paused, "paused");
    s.transport(TransportAction::Resume { cue: id(1) });
    let gap = s.now() - paused;
    run_to(&mut s, at + gap + samples(2.3));
    let sound = in_step(&mut s, RATE, 25.0, "after the resume");
    assert!((sound - 1.3).abs() < 0.01, "on forward: {sound}");
    // Devamped 25 ms after a marker is added in the last slice and the slice after it set to
    // loop, in the loop's third pass (1.2–1.6 s after GO).
    let mut s = video_show(vec![
        timed_sounding_cue(1, &movie, |t| {
            t.slices = markers(&[(0.4, PlayCount::ONCE), (0.8, PlayCount::Endless)]);
        }),
        devamp_cue(2),
    ]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.3));
    set_slices(
        &mut s,
        1,
        &[
            (0.4, PlayCount::ONCE),
            (0.8, PlayCount::Endless),
            (1.4, PlayCount::ONCE),
        ],
        PlayCount::Endless,
    );
    s.run(samples(0.025));
    start(&mut s, 2);
    // 0.8–1.4 s once from 1.6 s, then 1.4–2 s looping from 2.2 s.
    let plan = |t: f64| {
        if t < 0.4 {
            t
        } else if t < 1.6 {
            0.4 + (t - 0.4) % 0.4
        } else if t < 2.2 {
            0.8 + (t - 1.6)
        } else {
            1.4 + (t - 2.2) % 0.6
        }
    };
    let frames = frames_between(&mut s, at, 2.74, 2.86, 0.04);
    assert_eq!(frames, vec![48, 49, 35, 36], "the new loop's seam");
    run_to(&mut s, at + samples(3.1));
    in_step(&mut s, RATE, 25.0, "in the new loop");
    s.run(samples(0.1));
    heard_as(&s, at, (0.0, 3.1), plan, "edited, then devamped");
    expect_state(&s, 1, CueState::Running, "looping");
    assert_eq!(s.stalls(), 0);
}

/// A devamp under way when the slices are edited still leaves its loop at the end of the pass
/// under way, and the new slices after the loop follow: a marker added in the last slice with
/// the slice after it set to loop. Picture and sound leave together, play the new slice once
/// and loop the next, past where the old plan ended.
#[test]
fn a_devamp_under_way_when_the_slices_are_edited_still_leaves_at_the_end_of_its_pass() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let looping = timed_sounding_cue(1, &movie, |t| {
        t.slices = markers(&[(0.4, PlayCount::ONCE), (0.8, PlayCount::Endless)]);
    });
    let mut s = video_show(vec![looping, devamp_cue(2)]);
    let at = go(&mut s);
    // In the loop's third pass (1.2–1.6 s after GO): the devamp leaves it at 1.6 s.
    run_to(&mut s, at + samples(1.3));
    start(&mut s, 2);
    run_to(&mut s, at + samples(1.4));
    set_slices(
        &mut s,
        1,
        &[
            (0.4, PlayCount::ONCE),
            (0.8, PlayCount::Endless),
            (1.4, PlayCount::ONCE),
        ],
        PlayCount::Endless,
    );
    // 0.8–1.4 s once from 1.6 s, then 1.4–2 s looping from 2.2 s: the old plan ended at 2.8 s.
    let plan = |t: f64| {
        if t < 0.4 {
            t
        } else if t < 1.6 {
            0.4 + (t - 0.4) % 0.4
        } else if t < 2.2 {
            0.8 + (t - 1.6)
        } else {
            1.4 + (t - 2.2) % 0.6
        }
    };
    let frames = frames_between(&mut s, at, 2.74, 2.86, 0.04);
    assert_eq!(frames, vec![48, 49, 35, 36], "the new loop's seam");
    run_to(&mut s, at + samples(3.1));
    let sound = in_step(&mut s, RATE, 25.0, "in the new loop");
    assert!((sound - plan(3.1)).abs() < 0.01, "in the new loop: {sound}");
    expect_state(&s, 1, CueState::Running, "past the old plan's end");
    s.run(samples(0.1));
    heard_as(&s, at, (0.0, 3.1), plan, "devamped and edited");
    assert_eq!(s.stalls(), 0);
}

/// A pause while a devamp that stops the cue is pending, kept past the pass's planned end:
/// picture and sound both hold, both play the rest of the pass after the resume, and both end
/// on the pass's moved end.
#[test]
fn a_pause_with_a_pending_devamp_stop_keeps_picture_and_sound_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let looping = timed_sounding_cue(1, &movie, |t| {
        t.end_time = Some(0.8);
        t.last_slice_play_count = 0.into();
    });
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = video_show(vec![looping, devamp]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // the pass under way ends at 1.6 s
    run_to(&mut s, at + samples(1.1));
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    run_to(&mut s, at + samples(2.0));
    expect_state(
        &s,
        1,
        CueState::Paused,
        "paused past the pass's planned end",
    );
    on_stage(&mut s, "the frame held");
    assert!(silent(&s, paused + samples(0.01), s.rendered()));
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    let leaves = at + samples(1.6) + (resumed - paused);
    run_to(&mut s, resumed + samples(0.2));
    in_step(&mut s, RATE, 25.0, "after the resume");
    run_to(&mut s, leaves - samples(0.05));
    let sound = in_step(&mut s, RATE, 25.0, "the end of the pass");
    assert!((sound - 0.75).abs() < 0.01, "the sound at {sound} s");
    run_to(&mut s, leaves + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "both ended at the end of the pass");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    assert!(silent(&s, leaves + 8, s.rendered()));
    assert_eq!(s.stalls(), 0);
}

/// Picture and sound fade together now: the picture's opacity (its red over `full`, the red
/// unfaded) and the sound's gain (the second output over `unity`, its value unfaded) are
/// within 0.06 of each other and of `want`.
fn fading_in_step(s: &mut OfflineShow, full: u8, unity: f32, want: f64, what: &str) {
    let opacity = f64::from(red_at(s)) / f64::from(full);
    let (_, heard) = outputs_at(s, s.rendered() - 1);
    let gain = f64::from(heard / unity);
    assert!(
        (opacity - want).abs() < 0.06 && (gain - want).abs() < 0.06,
        "{what}: the picture at {opacity} and the sound at {gain} of full, not {want}"
    );
}

/// A stop with a fade longer than what is left of the pass, while a devamp that stops the cue
/// is pending: picture, sound and the cue's state all end at the end of the pass, not after
/// the fade; until then the picture fades with the sound. A Panic fading past it does the
/// same.
#[test]
fn picture_sound_and_the_cues_state_end_on_the_same_sample_when_a_stop_fades_past_a_pending_devamp_stop()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let stop = TransportAction::Stop {
        cue: id(1),
        fade_out: Some(openlab_core::FadeSpec {
            duration: 1.0,
            curve: openlab_core::FadeCurve::Linear,
        }),
    };
    for (stop, what) in [(stop, "a stop"), (TransportAction::PANIC, "a panic")] {
        let looping = timed_sounding_cue(1, &movie, |t| {
            t.end_time = Some(0.8);
            t.last_slice_play_count = 0.into();
        });
        let devamp = cue(
            2,
            CueKind::Devamp {
                target: Some(id(1)),
                start_next_cue: false,
                stop_target_when_slice_ends: true,
                devamp_mode: openlab_core::DevampMode::CurrentSlice,
            },
        );
        let mut ws: Workspace = workspace(vec![looping, devamp]);
        ws.settings.panic_duration = 1.0;
        let mut s = video_show_of(ws);
        let at = start(&mut s, 1);
        run_to(&mut s, at + samples(1.0));
        start(&mut s, 2); // the pass under way ends at 1.6 s
        run_to(&mut s, at + samples(1.1));
        let full = red_at(&mut s);
        s.transport(stop);
        let stopped = s.now();
        // 0.4 s into the 1 s fade, the file 0.7 s in (its first second: 1/2048 unfaded).
        run_to(&mut s, stopped + samples(0.4));
        fading_in_step(&mut s, full, 1.0 / 2048.0, 0.6, what);
        let leaves = at + samples(1.6);
        run_to(&mut s, leaves - 2 * BLOCK);
        let red = red_at(&mut s);
        assert!(
            red > full / 4,
            "{what}: still up before the end of the pass: {red}"
        );
        assert!(
            !silent(&s, at + samples(1.4), s.rendered()),
            "{what}: the sound fades"
        );
        expect_state(&s, 1, CueState::Stopping, &format!("{what} fading"));
        run_to(&mut s, leaves + 2 * BLOCK);
        expect_state(
            &s,
            1,
            CueState::Idle,
            &format!("{what}: ended with the pass"),
        );
        assert_eq!(shown(&mut s), None, "{what}: gone at the end of the pass");
        assert_eq!(s.control().pictures_live(), 0);
        assert!(
            silent(&s, leaves + 8, s.rendered()),
            "{what}: the sound ended there"
        );
        run_to(&mut s, stopped + samples(1.0) + 2 * BLOCK);
        expect_state(
            &s,
            1,
            CueState::Idle,
            &format!("{what}: after the fade's own end"),
        );
        assert_eq!(s.control().pictures_live(), 0);
    }
}

/// A stop with a fade longer than what is left of a movie that does not loop: the picture
/// fades with the sound, and picture, sound and the cue's state end with the movie's range,
/// as an Audio cue's file ending inside its stop fade ends that cue.
#[test]
fn a_stop_fading_past_the_end_of_the_range_ends_picture_sound_and_cue_with_the_range() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
        t.end_time = Some(1.2);
    })]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.9));
    let full = red_at(&mut s);
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: Some(openlab_core::FadeSpec {
            duration: 1.0,
            curve: openlab_core::FadeCurve::Linear,
        }),
    });
    let stopped = s.now();
    // 0.2 s into the 1 s fade, the file 1.1 s in (its second second: 2/2048 unfaded).
    run_to(&mut s, stopped + samples(0.2));
    fading_in_step(&mut s, full, 2.0 / 2048.0, 0.8, "fading");
    let ends = at + samples(1.2);
    run_to(&mut s, ends - 2 * BLOCK);
    let red = red_at(&mut s);
    assert!(
        red > full / 4,
        "still up before the end of the range: {red}"
    );
    expect_state(&s, 1, CueState::Stopping, "fading");
    run_to(&mut s, ends + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended with the range");
    assert_eq!(shown(&mut s), None, "gone at the end of the range");
    assert_eq!(s.control().pictures_live(), 0);
    assert!(silent(&s, ends + 8, s.rendered()), "the sound ended there");
}

/// A movie with sound and a skipped slice: sound and picture go over it on the same sample,
/// nothing of it heard or shown; a devamp of the loop before it goes on to the slice after it
/// for both; and a load to a time counts only what plays, for both (a load's time is a point
/// of the action, which has no time inside the skipped slice).
#[test]
fn a_skipped_slice_keeps_picture_and_sound_together_played_devamped_and_loaded() {
    use openlab_core::{PlayCount, SliceMarker};
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    // 0–0.4 s as `first` says, 0.4–1.2 s skipped, 1.2–2 s once.
    let sliced = |n: u128, first: PlayCount| {
        timed_sounding_cue(n, &movie, move |t| {
            t.slices = vec![
                SliceMarker {
                    time: 0.4,
                    play_count: first,
                },
                SliceMarker {
                    time: 1.2,
                    play_count: PlayCount::Skip,
                },
            ];
        })
    };
    let mut s = video_show(vec![sliced(1, PlayCount::ONCE)]);
    assert_eq!(told_lengths(&s, 1), (Some(1.2), Some(1.2)));
    let at = go(&mut s);
    let seam = at + samples(0.4);
    run_to(&mut s, seam - samples(0.1));
    in_step(&mut s, RATE, 25.0, "before the skipped slice");
    run_to(&mut s, seam + samples(0.1));
    let sound = in_step(&mut s, RATE, 25.0, "after the skipped slice");
    assert!((sound - 1.3).abs() < 0.01, "{sound}");
    sound_is(&s, seam - 16, 0.398, "the end of the first slice");
    sound_is(&s, seam + 16, 1.202, "the start of the last slice");
    let end = at + samples(1.2);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "what plays is played");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    assert!(silent(&s, end + 8, s.rendered()));

    // A load to 0.6 s of the action is 0.2 s into the last slice.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.6,
    });
    s.run(BLOCK);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.1));
    sound_is(
        &s,
        at + 40,
        1.4 + 40.0 / f64::from(RATE),
        "loaded to a time",
    );
    in_step(&mut s, RATE, 25.0, "after a load to time");
    run_to(&mut s, at + samples(0.6) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");

    // The first slice loops until devamped: the devamp goes over the skipped slice.
    let mut s = video_show(vec![sliced(1, PlayCount::Endless), devamp_cue(2)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.9));
    in_step(&mut s, RATE, 25.0, "in the third pass");
    start(&mut s, 2);
    let leaves = at + samples(1.2);
    run_to(&mut s, leaves + samples(0.2));
    sound_is(&s, leaves - 16, 0.398, "the end of the last pass");
    sound_is(
        &s,
        leaves + 16,
        1.202,
        "into the slice after the skipped one",
    );
    let sound = in_step(&mut s, RATE, 25.0, "after the devamp");
    assert!((sound - 1.4).abs() < 0.01, "{sound}");
    let end = at + samples(2.0);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended after the last slice");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.stalls(), 0);
}

/// A Video cue's integrated fades shape its sound as an Audio cue's: half way into a linear
/// fade in and half way through the fade out the sound is at half its level, full between
/// them, while the picture's opacity follows the same fades.
#[test]
fn integrated_fades_shape_the_sound_with_the_picture() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let linear = |duration| openlab_core::FadeSpec {
        duration,
        curve: openlab_core::FadeCurve::Linear,
    };
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
        t.fade_in = linear(0.5);
        t.fade_out = linear(0.5);
    })]);
    let at = go(&mut s);
    // The level of the sound `t` seconds after GO: output 1 holds the second's number, one
    // over 2048 a step, at unity.
    let level = |s: &OfflineShow, t: f64| {
        let (_, second) = outputs_at(s, at + samples(t));
        f64::from(second) * 2048.0 / (t.floor() + 1.0)
    };
    run_to(&mut s, at + samples(1.0));
    let full = red_at(&mut s);
    run_to(&mut s, at + samples(1.75) + BLOCK);
    let half_out = red_at(&mut s);
    assert!(
        (f64::from(half_out) / f64::from(full) - 0.5).abs() <= 0.08,
        "the picture half way through the fade out: {half_out} of {full}"
    );
    run_to(&mut s, at + samples(2.0) + 2 * BLOCK);
    for (t, want) in [(0.25, 0.5), (0.75, 1.0), (1.25, 1.0), (1.75, 0.5)] {
        let got = level(&s, t);
        assert!(
            (got - want).abs() < 0.01,
            "{t} s after GO the sound is at {got} of its level, not {want}"
        );
    }
    expect_state(&s, 1, CueState::Idle, "");
}

/// A slice edit during a Video cue's fade in hands its sound the edited plan: its fades follow
/// the file position (QLab 5, qlab-behaviour Q1210), so the sound goes on rising from where
/// the fade in is (never back to silence, never straight to full), the picture's opacity with
/// it, the second pass of the first second rises again, and the new plan's end fades out. A
/// linear 1 s fade in; at 0.3 s the first second is set to play twice: the hand-over swaps a
/// lead later, inside the fade in.
#[test]
fn a_slice_edit_during_the_fade_in_hands_the_sound_on_with_its_fades() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let full = unfaded_red(&movie);
    let linear = |duration| openlab_core::FadeSpec {
        duration,
        curve: openlab_core::FadeCurve::Linear,
    };
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
        t.fade_in = linear(1.0);
        t.fade_out = linear(0.5);
    })]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    set_slices(&mut s, 1, &[(1.0, PlayCount::from(2))], PlayCount::ONCE);
    // Where in the file the new plan is `t` seconds after GO: the first second twice, then on.
    let plan = |t: f64| if t < 1.0 { t } else { t - 1.0 };
    for (t, want) in [(0.75, 0.75), (1.5, 0.5), (2.25, 1.0)] {
        falling_together(&mut s, (at, t), full, plan(t).floor(), want);
    }
    let end = at + samples(3.0);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended with the new plan");
    // The level heard `t` seconds after GO: output 1 holds the file's second, one over 2048 a
    // step, at unity.
    let level = |t: f64| {
        let (_, second) = outputs_at(&s, at + samples(t));
        f64::from(second) * 2048.0 / (plan(t).floor() + 1.0)
    };
    for (t, want) in [
        (0.25, 0.25),
        (0.6, 0.6),
        (0.9, 0.9),
        (1.25, 0.25),
        (1.75, 0.75),
        (2.25, 1.0),
        (2.75, 0.5),
    ] {
        let got = level(t);
        assert!(
            (got - want).abs() < 0.01,
            "{t} s after GO the sound is at {got} of its level, not {want}"
        );
    }
    // Where the sound is at full level (its position is read from the level): past the second
    // pass, whose fade in rises again, and before the fade out.
    heard_as(&s, at, (2.0, 2.5), plan, "the edited plan");
    assert_eq!(s.stalls(), 0);
}

/// A Video cue on `movie` (two seconds, its sound at the offline rate) with a 2 s linear
/// fade-out, falling over the whole file, and slices `marks`, its last played once, and a
/// Devamp cue for it.
fn faded_video_show(movie: &Path, marks: &[(f64, openlab_core::PlayCount)]) -> OfflineShow {
    video_show(vec![
        timed_sounding_cue(1, movie, |t| {
            t.fade_out = openlab_core::FadeSpec {
                duration: 2.0,
                curve: openlab_core::FadeCurve::Linear,
            };
            t.slices = markers(marks);
            t.last_slice_play_count = openlab_core::PlayCount::ONCE;
        }),
        devamp_cue(2),
    ])
}

/// Output 1 of `s` (the track's second plus one, over 2048, times the gain) from the sound's
/// first frame: GO's sample `at`, or later by the time its start was held. Returns it and
/// that frame.
fn heard_from(s: &OfflineShow, at: u64) -> (Vec<f32>, usize) {
    let mut one: Vec<f32> = s.audio().iter().skip(1).step_by(2).copied().collect();
    let from = usize::try_from(at).unwrap();
    let heard = from
        + one
            .iter()
            .skip(from)
            .position(|&v| v != 0.0)
            .expect("heard");
    (one.split_off(heard), heard)
}

/// What output 1 of [`faded_video_show`]'s cue is on a frame playing file frame `f`: the
/// track's second plus one, over 2048, under the 2 s fade-out by file position (QLab 5,
/// qlab-behaviour Q980): file frame `f` at step `f + 1` of it.
fn by_file(f: usize) -> f64 {
    let len = usize::try_from(samples(2.0)).unwrap();
    let track = (f / RATE as usize + 1) as f64 / 2048.0;
    track * (1.0 - (f + 1).min(len) as f64 / len as f64)
}

/// Checks output 1 `out` (from the sound's first frame) against [`by_file`] of the file frame
/// `file(k)` each frame `k` plays, sample by sample, to 4e-6 of the track's level (a voice
/// taking over plays the same file frames at the same level, so a hand-over is no step), then
/// silence from `end`.
fn assert_by_file(out: &[f32], end: usize, file: impl Fn(usize) -> usize) {
    for k in 0..end {
        let (got, want) = (
            f64::from(*out.get(k).expect("rendered that far")),
            by_file(file(k)),
        );
        assert!(
            (got - want).abs() <= 4e-6 * 2.0 / 2048.0,
            "frame {k} (file frame {}): {got}, want {want}",
            file(k)
        );
    }
    assert!(out.iter().skip(end).all(|&v| v == 0.0), "silent after");
}

/// #922 flow 1 (Video cue with sound): the built-in fade-out falling from the first frame, the
/// only slice set to play twice 0.6 s in → the sound is handed the new plan with no step; the
/// second pass replays the fall from the file's first frame, sample by sample, and ends on the
/// new plan's last frame, 4 s in.
#[test]
fn a_video_cues_sound_replays_the_fall_when_the_last_slice_is_played_twice() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), &format!("pcm:2:{RATE}"));
    let mut s = faded_video_show(&movie, &[]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.6));
    set_slices(&mut s, 1, &[], PlayCount::from(2));
    run_to(&mut s, at + samples(5.0));
    expect_state(&s, 1, CueState::Idle, "ended");
    assert_eq!(s.stalls(), 0);
    let (out, _) = heard_from(&s, at);
    let len = usize::try_from(samples(2.0)).unwrap();
    assert_by_file(&out, 2 * len, |k| k % len);
}

/// #922 (Video cue with sound): the first second looping until devamped, the second once; a
/// devamp 1.5 s in, inside the fade-out, leaves the loop 2 s in → every pass of the loop falls
/// along its stretch of the fade, and after the jump the second second falls on from the level
/// its file frames have, sample by sample; a marker added in the tail 2.2 s in hands the sound
/// a plan playing the same frames, with no step.
#[test]
fn a_video_cues_sound_falls_by_file_position_across_a_devamp_and_a_hand_over() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), &format!("pcm:2:{RATE}"));
    let mut s = faded_video_show(&movie, &[(1.0, PlayCount::Endless)]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.5));
    start(&mut s, 2);
    run_to(&mut s, at + samples(2.2));
    let marks = [(1.0, PlayCount::Endless), (1.5, PlayCount::ONCE)];
    set_slices(&mut s, 1, &marks, PlayCount::ONCE);
    run_to(&mut s, at + samples(5.0));
    expect_state(&s, 1, CueState::Idle, "ended");
    assert_eq!(s.stalls(), 0);
    let (out, _) = heard_from(&s, at);
    let (jump, sec) = (usize::try_from(samples(2.0)).unwrap(), RATE as usize);
    assert_by_file(&out, jump + sec, |k| match k < jump {
        true => k % sec,
        false => sec + k - jump,
    });
}

/// The red of `movie`'s test card at full opacity: played alone, with no fades.
fn unfaded_red(movie: &Path) -> f64 {
    let mut s = video_show(vec![timed_sounding_cue(1, movie, |_| {})]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    f64::from(red_at(&mut s))
}

/// The picture's opacity now (its red over `full`) and the sound's level on the frame just
/// rendered (output 1 over the track's level there, `second` the file's second heard).
fn picture_and_sound(s: &mut OfflineShow, full: f64, second: f64) -> (f64, f64) {
    let opacity = f64::from(red_at(s)) / full;
    let (_, heard) = outputs_at(s, s.rendered() - 1);
    (opacity, f64::from(heard) * 2048.0 / (second + 1.0))
}

/// Picture and sound of a Video cue at `t` seconds after GO (`at`) are at the same level: the
/// picture's opacity within a red step and a block of the sound's level, which is `want`
/// (within the block); the file's `second` is heard then.
fn falling_together(s: &mut OfflineShow, (at, t): (u64, f64), full: f64, second: f64, want: f64) {
    run_to(s, at + samples(t));
    let (picture, sound) = picture_and_sound(s, full, second);
    assert!(
        (sound - want).abs() < 0.01,
        "{t} s: the sound at {sound}, not {want}"
    );
    assert!(
        (picture - sound).abs() < 0.02,
        "{t} s: the picture at {picture}, the sound at {sound}"
    );
}

/// #922 flow 4 (QLab 5, qlab-behaviour Q980): a Video cue under a 2 s linear fade-out, falling
/// from its first frame; 0.6 s in its only slice is set to play twice → the picture's opacity
/// falls with the sound through the first pass, and the second pass replays the fall from
/// full, both by the file position shown.
#[test]
fn a_video_cues_picture_replays_the_fall_with_its_sound_when_the_last_slice_is_played_twice() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), &format!("pcm:2:{RATE}"));
    let full = unfaded_red(&movie);
    let mut s = faded_video_show(&movie, &[]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.6));
    set_slices(&mut s, 1, &[], PlayCount::from(2));
    for t in [0.75, 1.25, 1.75, 2.25, 2.75, 3.25, 3.75] {
        let p = t % 2.0;
        falling_together(&mut s, (at, t), full, p.floor(), 1.0 - p / 2.0);
    }
    run_to(&mut s, at + samples(4.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended with the new plan");
    assert_eq!(s.stalls(), 0);
}

/// #922 flows 2 and 4: a Video cue under a 2 s linear fade-out, falling from its first frame,
/// sliced at 1 s; 0.6 s in its first slice is set to loop until devamped → picture and sound
/// fall together over every pass of the loop, back up at each seam; a devamp 3.6 s in leaves
/// the loop 4 s in, and over the second slice both fall on by its file position to 0.
#[test]
fn a_video_cues_picture_falls_with_its_sound_on_every_pass_of_a_loop_set_during_the_fade_out() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), &format!("pcm:2:{RATE}"));
    let full = unfaded_red(&movie);
    let mut s = faded_video_show(&movie, &[(1.0, PlayCount::ONCE)]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.6));
    set_slices(&mut s, 1, &[(1.0, PlayCount::Endless)], PlayCount::ONCE);
    for t in [1.25, 1.75, 2.25, 2.9, 3.5] {
        let p = t % 1.0;
        falling_together(&mut s, (at, t), full, 0.0, 1.0 - p / 2.0);
    }
    start(&mut s, 2);
    for t in [3.75, 4.25, 4.5, 4.75] {
        let p = if t < 4.0 { t % 1.0 } else { t - 3.0 };
        falling_together(&mut s, (at, t), full, p.floor(), 1.0 - p / 2.0);
    }
    run_to(&mut s, at + samples(5.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended after the second slice");
    assert_eq!(s.stalls(), 0);
}

/// #922: a Video cue paused inside its fade-out (2.2 s in, 0.2 s into the second slice after a
/// devamp left the first slice's loop), its last slice set to play twice while paused, then
/// resumed → picture and sound go on together from the file position they paused at, by file
/// position: falling on to the end of the pass, then the second pass replays the fall.
#[test]
fn a_video_cues_picture_resumes_with_its_sound_by_file_position_after_a_slice_edit_while_paused() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), &format!("pcm:2:{RATE}"));
    let full = unfaded_red(&movie);
    let mut s = faded_video_show(&movie, &[(1.0, PlayCount::Endless)]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.5));
    start(&mut s, 2);
    run_to(&mut s, at + samples(2.2));
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.25));
    set_slices(&mut s, 1, &[(1.0, PlayCount::Endless)], PlayCount::from(2));
    s.run(samples(0.25));
    let resumed = s.now();
    s.transport(TransportAction::Resume { cue: id(1) });
    // Paused 1.2 s into the file: 0.8 s of this pass and the whole of the next are left.
    for t in [0.25, 0.6, 1.05, 1.5] {
        let p = if t < 0.8 { 1.2 + t } else { 1.0 + t - 0.8 };
        falling_together(&mut s, (resumed, t), full, 1.0, 1.0 - p / 2.0);
    }
    run_to(&mut s, resumed + samples(1.8) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended");
    assert_eq!(s.stalls(), 0);
}

/// #922 (qlab-behaviour Q1211): an end time moved later while the fade-out falls → picture and
/// sound follow the fade-out by the new end at the file position they show (a step up, the
/// sound's over the de-zipper length), to 0 on the new end. A Video cue trimmed to end 1.5 s in
/// under a 2 s linear fade-out; 0.6 s in its end moves to 2 s.
#[test]
fn a_video_cues_picture_follows_its_sound_to_the_fade_by_a_moved_end() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), &format!("pcm:2:{RATE}"));
    let full = unfaded_red(&movie);
    let mut s = video_show(vec![timed_sounding_cue(1, &movie, |t| {
        t.end_time = Some(1.5);
        t.fade_out = openlab_core::FadeSpec {
            duration: 2.0,
            curve: openlab_core::FadeCurve::Linear,
        };
    })]);
    let at = go(&mut s);
    falling_together(&mut s, (at, 0.5), full, 0.0, 0.5);
    run_to(&mut s, at + samples(0.6));
    set_geometry(&mut s, 1, serde_json::json!({ "end_time": 2.0 }));
    for (t, second) in [(0.9, 0.0), (1.25, 1.0), (1.5, 1.0), (1.75, 1.0)] {
        falling_together(&mut s, (at, t), full, second, (2.0 - t) / 2.0);
    }
    run_to(&mut s, at + samples(2.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended on the new end");
    assert_eq!(s.stalls(), 0);
}

/// Flow 8 (e): GO while the file's probe is still pending → picture and sound start late,
/// together, from the top.
#[test]
fn go_while_the_probe_is_pending_starts_picture_and_sound_late_together() {
    let dir = tempfile::tempdir().unwrap();
    let silent_movie = movie!(dir.path(), "a.mov", (50, 25));
    let movie = sound_movie!(dir.path(), "b.mov", (75, 25), "pcm:2:48000");
    let mut s = gated_video_show(vec![sounding_cue(1, &silent_movie)]);
    GATED.lock().unwrap().push(movie.clone());
    set_media(&mut s, 1, &movie);
    let at = go(&mut s);
    s.run(samples(0.5));
    expect_state(&s, 1, CueState::Running, "waits for its probe");
    assert!(
        silent(&s, at, s.rendered()),
        "no sound before the file is read"
    );
    release_probe(&movie);
    s.settle_media();
    let released = s.now();
    run_to(&mut s, released + samples(1.0));
    let sound = in_step(&mut s, RATE, 25.0, "started late");
    assert!(
        (sound - 1.0).abs() < 0.03,
        "{sound} s, a second after the late start"
    );
    run_to(&mut s, released + samples(3.0) + samples(0.1));
    expect_state(
        &s,
        1,
        CueState::Idle,
        "its whole length from the late start",
    );
}

/// Flow 9: Panic fades the sound and the picture over the panic time and both are gone at the
/// same moment; a second Panic cuts both at once; a hard stop cuts the sound on the sample the
/// picture leaves; another playing Video cue is untouched by a cue's own panic; GO during the
/// panic fade starts picture and sound again from the top.
#[test]
fn stop_and_panic_fade_the_sound_with_the_picture() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let mut ws: Workspace = workspace(vec![sounding_cue(1, &movie), sounding_cue(2, &movie)]);
    ws.settings.panic_duration = 0.5;
    let mut s = video_show_of(ws);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.0));
    s.transport(TransportAction::PANIC);
    let panicked = s.now();
    // Half way: both still there, the sound quieter.
    run_to(&mut s, panicked + samples(0.25));
    let red = red_at(&mut s);
    assert!((60..200).contains(&red), "the picture is fading: {red}");
    let level = s.audio()[usize::try_from(s.rendered() - 1).unwrap() * 2 + 1];
    assert!(
        level > 0.0 && level < 2.0 / 2048.0,
        "the sound is fading: {level}"
    );
    run_to(&mut s, panicked + samples(0.5) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    assert!(silent(&s, panicked + samples(0.5), s.rendered()));
    assert_eq!(s.control().live_voices(), 0);

    // GO during a panic fade: both start again from the top.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    s.transport(TransportAction::PANIC);
    s.run(samples(0.1));
    let again = start(&mut s, 1);
    run_to(&mut s, again + samples(0.3));
    expect_state(&s, 1, CueState::Running, "started again");
    run_to(&mut s, again + samples(1.0));
    let sound = in_step(&mut s, RATE, 25.0, "restarted in the panic fade");
    assert!((sound - 1.0).abs() < 0.01, "{sound}");

    // A cue's own panic leaves another Video cue's picture and sound alone; Panic twice cuts.
    let other = start(&mut s, 2);
    run_to(&mut s, other + samples(0.3));
    s.transport(TransportAction::PanicCue { cue: id(1) });
    run_to(&mut s, other + samples(1.0));
    expect_state(&s, 1, CueState::Idle, "");
    expect_state(&s, 2, CueState::Running, "untouched");
    sound_is(
        &s,
        s.rendered() - 1,
        (s.rendered() - 1 - other) as f64 / f64::from(RATE),
        "cue 2",
    );
    s.transport(TransportAction::PANIC);
    s.transport(TransportAction::PANIC);
    let cut = s.now();
    s.run(samples(0.1));
    expect_state(&s, 2, CueState::Idle, "cut at once");
    assert_eq!(shown(&mut s), None);
    assert!(silent(&s, cut + BLOCK, s.rendered()));

    // A hard stop: the sound is cut on the sample the picture leaves.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    let stopped = s.now();
    s.run(samples(0.1));
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
    assert!(sound_at(&s, stopped - 1).is_some(), "heard up to the stop");
    assert!(silent(&s, stopped, s.rendered()));
    assert_eq!(s.control().live_voices(), 0);
}

/// Sets fields of cue `n`'s kind as the app does (`kind_fields`); whether it was accepted.
fn set_fields(s: &mut OfflineShow, n: u128, fields: serde_json::Value) -> bool {
    set_geometry(s, n, fields).iter().any(|m| {
        matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )
    })
}

/// The two outputs' values on the last rendered sample.
fn heard(s: &OfflineShow) -> (f32, f32) {
    outputs_at(s, s.rendered() - 1)
}

/// Flow 5: a level typed and an output muted while the cue plays (and while it is paused) are
/// heard at once (on resume), and the picture plays on without a jump; undo puts them back.
#[test]
fn levels_and_mutes_change_the_sound_live_while_the_picture_plays_on() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let mut ws: Workspace = workspace(vec![sounding_cue(1, &movie)]);
    ws.settings.output_max_db = 6.0;
    let mut s = video_show_of(ws);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    let levels = |master: f64, mute: bool| {
        serde_json::json!({"levels": {
            "master_db": master,
            "outputs": [{"db": 0.0, "mute": mute}, {"db": 0.0, "mute": false}],
            "crosspoints": [
                {"input": 0, "output": 0, "db": 0.0, "mute": false},
                {"input": 1, "output": 1, "db": 0.0, "mute": false}],
            "gangs": []}})
    };
    // The main level down 6 dB: the second's number on output 1 is heard at half its value.
    assert!(set_fields(&mut s, 1, levels(-6.0206, false)));
    s.run(samples(0.2));
    let (_, second) = heard(&s);
    assert!((second * 2048.0 - 0.5).abs() < 0.01, "{second}");
    let frame = on_stage(&mut s, "playing on");
    assert_eq!(frame, frame_at((s.now() - at) as f64 / f64::from(RATE)));
    expect_state(&s, 1, CueState::Running, "");
    // Output 0 muted: nothing there, output 1 as before.
    assert!(set_fields(&mut s, 1, levels(-6.0206, true)));
    s.run(samples(0.2));
    let (rise, second) = heard(&s);
    assert!(rise == 0.0 && second > 0.0, "{rise} {second}");
    // A level above the workspace's limit is brought to it, as an Audio cue's.
    assert!(set_fields(&mut s, 1, levels(10.0, true)));
    let stored = s
        .control()
        .workspace()
        .find_cue(id(1))
        .unwrap()
        .kind
        .levels()
        .unwrap()
        .master_db;
    assert_eq!(stored, 6.0);
    // While paused an edit is heard on the resume.
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.1));
    assert!(set_fields(&mut s, 1, levels(0.0, false)));
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(samples(0.2));
    let position = sound_at(&s, s.rendered() - 1);
    assert!(position.is_some(), "unity again: the position reads true");
    in_step(&mut s, RATE, 25.0, "after edits and a pause");
    // Undo: the levels before the last edit.
    let request = s.request_id();
    s.send(ClientMessage::Undo { id: request });
    let stored = s
        .control()
        .workspace()
        .find_cue(id(1))
        .unwrap()
        .kind
        .levels()
        .unwrap()
        .master_db;
    assert_eq!(stored, 6.0);
}

/// Flow 6: a Fade cue targeting a Video cue with sound fades its sound along the Fade's time
/// while the picture plays on; with "stop target when done" picture and sound end with it.
#[test]
fn a_fade_cue_fades_a_video_cues_sound() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let fade = |n: u128, db: f64, stop: bool| {
        cue(
            n,
            CueKind::Fade {
                effects: Default::default(),
                picture_effects: Default::default(),
                target: Some(id(1)),
                duration: 0.5,
                curve: openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear),
                levels: openlab_core::FadeLevels {
                    gangs: Box::default(),
                    input_db: Box::default(),
                    master_db: Some(db),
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
            },
        )
    };
    let mut s = video_show(vec![
        sounding_cue(1, &movie),
        fade(2, -60.0, false),
        fade(3, 0.0, false),
        fade(4, -60.0, true),
    ]);
    assert_eq!(problems(&s, 2), vec![], "a Video cue is a Fade's target");
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    let faded = start(&mut s, 2);
    run_to(&mut s, faded + samples(0.25));
    let (_, mid) = heard(&s);
    assert!(mid > 0.0 && mid < 1.0 / 2048.0, "part way down: {mid}");
    run_to(&mut s, faded + samples(0.6));
    let (_, low) = heard(&s);
    assert!(
        low * 2048.0 < 0.01,
        "at the global minimum the sound is gone: {low}"
    );
    // The picture played on at its own time, and the cue runs.
    expect_state(&s, 1, CueState::Running, "");
    let frame = on_stage(&mut s, "the picture plays on");
    assert_eq!(frame, frame_at((s.now() - at) as f64 / f64::from(RATE)));
    // A second Fade back up.
    let up = start(&mut s, 3);
    run_to(&mut s, up + samples(0.6));
    in_step(&mut s, RATE, 25.0, "faded back up");
    // Stop target when done: picture and sound end when the Fade does.
    let last = start(&mut s, 4);
    run_to(&mut s, last + samples(0.5) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped by the Fade");
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().live_voices(), 0);
}

/// Flow 2 and 3 (engine): a movie without sound and a still have no voice and are never broken
/// by patches; a movie with sound and no patch (or a patch with no device) is broken, GO starts
/// nothing, and choosing a patch that plays clears it.
#[test]
fn sound_but_nowhere_to_play_it_marks_the_cue_broken() {
    let dir = tempfile::tempdir().unwrap();
    let quiet = movie!(dir.path(), "quiet.mov", (50, 25));
    let loud = sound_movie!(dir.path(), "loud.mov", (50, 25), "pcm:2:48000");
    let png = make(dir.path(), "card.png", "png", None);
    let nowhere = PatchId(Uuid::from_u128(77));
    let mut ws: Workspace = workspace(vec![
        video_cue(1, Some(&quiet)),
        still_cue(2, &png, None),
        video_cue(3, Some(&loud)),
    ]);
    // A second patch, mapped to a device this machine does not have.
    let mut unmapped = ws.patches[0].clone();
    unmapped.id = nowhere;
    ws.patches.push(unmapped);
    let workspace_id = ws.id;
    let mut s = video_show_config(
        ws,
        &[],
        |_| {},
        |c| {
            let gone = openlab_core::PatchMapping {
                device: "Gone".into(),
                channels: vec![0, 1],
                system: false,
            };
            c.machine
                .set_patch_mapping(workspace_id, nowhere, gone)
                .unwrap();
        },
    );
    assert_eq!(problems(&s, 1), vec![], "a silent movie needs no patch");
    assert_eq!(problems(&s, 2), vec![], "nor a still");
    assert_eq!(problems(&s, 3), vec![CueProblem::NoPatch]);
    let told = s.control().snapshot().media_durations;
    let of = |n: u128| told.iter().find(|m| m.cue == id(n)).unwrap().clone();
    assert!(of(1).audio_tracks.is_empty() && of(1).channels.is_none());
    assert_eq!(of(3).audio_tracks.len(), 1);
    assert_eq!((of(3).channels, of(3).audio_track), (Some(2), Some(0)));
    assert_eq!(of(3).audio_tracks[0].codec, "lpcm");
    // GO on the broken cue starts nothing: no picture, no sound.
    start(&mut s, 3);
    s.run(samples(0.3));
    assert_eq!(shown(&mut s), None);
    assert_eq!(s.control().live_voices(), 0);
    assert_ne!(state(&s, 3), CueState::Running);
    // A silent movie plays its picture with no voice.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    assert!(shown(&mut s).is_some());
    assert_eq!(s.control().live_voices(), 0);
    assert!(silent(&s, 0, s.rendered()));
    run_to(&mut s, at + samples(2.1));
    // A patch with no device: the device problem an Audio cue on it shows.
    assert!(set_fields(&mut s, 3, serde_json::json!({"patch": nowhere})));
    assert!(
        matches!(problems(&s, 3)[..], [CueProblem::DeviceUnavailable { patch, .. }] if patch == nowhere),
        "{:?}",
        problems(&s, 3)
    );
    // A patch that is not in the workspace at all.
    assert!(set_fields(
        &mut s,
        3,
        serde_json::json!({"patch": Uuid::from_u128(99)})
    ));
    assert!(matches!(
        problems(&s, 3)[..],
        [CueProblem::PatchMissing { .. }]
    ));
    // The workspace's patch: the mark clears and the cue plays with sound.
    assert!(set_fields(
        &mut s,
        3,
        serde_json::json!({"patch": patch_id(), "levels": straight_levels()})
    ));
    assert_eq!(problems(&s, 3), vec![]);
    let at = start(&mut s, 3);
    run_to(&mut s, at + samples(0.5));
    in_step(&mut s, RATE, 25.0, "with a patch");
    // Replacing the file by a silent one: no patch problem whatever the patch, and back.
    assert!(set_fields(&mut s, 3, serde_json::json!({"patch": null})));
    s.transport(TransportAction::Stop {
        cue: id(3),
        fade_out: None,
    });
    set_media(&mut s, 3, &quiet);
    s.settle_media();
    s.run(BLOCK);
    assert_eq!(problems(&s, 3), vec![]);
    set_media(&mut s, 3, &loud);
    s.settle_media();
    s.run(BLOCK);
    assert_eq!(problems(&s, 3), vec![CueProblem::NoPatch]);
}

/// A show of `ws` whose disk stalls on `movie`'s opens until the test releases it. The gate is
/// set before the show is built: the playhead primes the cue's sound as the show starts, on an
/// opener thread, so a gate set after could come too late and the sound be heard at GO.
fn starved_show(ws: Workspace, movie: &Path) -> OfflineShow {
    gate(movie);
    video_show_config(ws, &[], |_| {}, |c| c.streamer.before_open = gated_open)
}

/// The sound is the clock: a voice the disk starved (its file's open stalled) plays late by
/// what it missed, its picture is put back by as much, and the cue ends when the sound does.
#[test]
fn a_starved_sound_puts_its_picture_back_so_they_stay_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = starved_show(ws, &movie);
    let at = go(&mut s);
    s.run_unsettled(samples(0.4));
    assert!(
        silent(&s, at, s.rendered()),
        "nothing heard while the disk stalls"
    );
    release(&movie);
    s.run(samples(0.6));
    let sound = in_step(&mut s, RATE, 25.0, "after the disk caught up");
    let late = (s.now() - at) as f64 / f64::from(RATE) - sound;
    assert!(late > 0.3, "the sound started {late} s late");
    // Its whole length from where the sound really began.
    let end = at + samples(4.0 + late);
    run_to(&mut s, end - samples(0.1));
    expect_state(
        &s,
        1,
        CueState::Running,
        "the cue lasts as long as its sound",
    );
    in_step(&mut s, RATE, 25.0, "near the end");
    run_to(&mut s, end + samples(0.1));
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
}

/// The sound comes back from a starved disk and the cue is paused before the engine has heard
/// of it: the paused picture is put back to where its sound is, the resume plays both on in
/// step, and the cue lasts until the sound has played to its end.
#[test]
fn a_pause_as_the_starved_sound_comes_back_still_puts_the_picture_back() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = starved_show(ws, &movie);
    let at = go(&mut s);
    s.run_unsettled(samples(0.4));
    release(&movie);
    // The block the sound comes back in is rendered, and the pause is asked before the engine
    // reads that block's report.
    s.render_only(BLOCK);
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.3));
    expect_state(&s, 1, CueState::Paused, "");
    let late = (paused - at) as f64 / f64::from(RATE);
    assert!(late > 0.35, "the sound came back {late} s after GO");
    // Held on the frame its sound had reached: the start of the movie, not 0.4 s in.
    assert!(on_stage(&mut s, "paused") <= 1, "{:?}", shown(&mut s));
    s.transport(TransportAction::Resume { cue: id(1) });
    let waited = s.now() - paused;
    for _ in 0..5 {
        s.run(samples(0.1));
        in_step(&mut s, RATE, 25.0, "after the resume");
    }
    // The whole four seconds of sound are heard: the cue ends when they have played.
    let end = paused + waited + samples(4.0);
    run_to(&mut s, end - samples(0.1));
    expect_state(&s, 1, CueState::Running, "the sound has not ended yet");
    in_step(&mut s, RATE, 25.0, "near the end");
    run_to(&mut s, end + samples(0.1));
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    let last = last_nonzero(&s.channel(1)).unwrap() as u64;
    // 200 samples before the last one heard the sound is that far from the movie's end
    // (looked at clear of the resampler's tail at the very end).
    let heard = sound_at(&s, last - 200).expect("sound near the end");
    assert!(
        (heard - 3.975).abs() < 0.003,
        "the sound ends at the movie's end: {heard} s, 200 samples before its last"
    );
}

/// `bytes` with the first `find` replaced by `with` (the same length).
fn patched(bytes: &[u8], find: &[u8], at: usize, with: &[u8]) -> Vec<u8> {
    let found = bytes
        .windows(find.len())
        .position(|w| w == find)
        .expect("the bytes to patch");
    let mut out = bytes.to_vec();
    out.get_mut(found + at..found + at + with.len())
        .expect("room for the patch")
        .copy_from_slice(with);
    out
}

/// Flow 11 (a), (c): a movie whose audio track is in a codec the engine cannot decode, or has
/// more channels than a cue can route, breaks its cue at the probe with a reason naming the
/// track; GO does not start it (no silent picture) and other cues play.
#[test]
fn a_damaged_or_unplayable_audio_track_breaks_only_that_cue() {
    let dir = tempfile::tempdir().unwrap();
    let good = sound_movie!(dir.path(), "good.mov", (50, 25), "pcm:2:48000");
    let bytes = std::fs::read(&good).unwrap();
    // The sample description's format code, and its channel count (a 32-bit number 44 bytes
    // after the code in a QuickTime sound description of version 2).
    let codec = dir.path().join("codec.mov");
    std::fs::write(&codec, patched(&bytes, b"lpcm", 0, b"zzzz")).unwrap();
    let wide = dir.path().join("wide.mov");
    std::fs::write(&wide, patched(&bytes, b"lpcm", 44, &65u32.to_be_bytes())).unwrap();
    let mut s = video_show(vec![
        sounding_cue(1, &codec),
        sounding_cue(2, &wide),
        sounding_cue(3, &good),
    ]);
    for n in [1, 2] {
        let found = problems(&s, n);
        assert!(
            matches!(&found[..], [CueProblem::MediaUnsupported { reason, .. }]
                if reason.contains("audio track 1")),
            "cue {n}: {found:?}"
        );
        start(&mut s, n);
        s.run(samples(0.2));
        assert_ne!(state(&s, n), CueState::Running, "cue {n} does not start");
        assert_eq!(shown(&mut s), None, "no silent picture");
    }
    assert_eq!(problems(&s, 3), vec![]);
    let at = start(&mut s, 3);
    run_to(&mut s, at + samples(0.5));
    in_step(&mut s, RATE, 25.0, "the good cue plays");
}

/// Flow 11 (b): a movie that is damaged part-way while it plays (its file cut short under the
/// engine) plays to the damage; then that cue alone breaks and its picture leaves the stage,
/// while another Video cue's picture and sound go on and the stage host keeps running.
#[test]
fn damage_met_mid_play_breaks_that_cue_and_the_others_play_on() {
    let dir = tempfile::tempdir().unwrap();
    let cut = sound_movie!(dir.path(), "cut.mov", (250, 25), "pcm:2:48000");
    let whole = sound_movie!(dir.path(), "whole.mov", (250, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &cut), sounding_cue(2, &whole)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    in_step(&mut s, RATE, 25.0, "before the damage");
    let length = std::fs::metadata(&cut).unwrap().len();
    // The first frame shown, or sound played, whose data is not all left in the file: where
    // the damage is met. The sound's reader reads the picture's data too, in time order, so the
    // cue breaks there from either side.
    let missing = |track: Result<openlab_video::mov::Track, String>| {
        (track.unwrap().samples.iter())
            .filter(|f| f.offset + u64::from(f.len) > length / 2)
            .map(|f| f.time)
            .fold(f64::INFINITY, f64::min)
    };
    let picture = missing(openlab_video::mov::read(
        &mut std::fs::File::open(&cut).unwrap(),
        |_| true,
    ));
    let sound = missing(openlab_video::mov::read_sound(
        &mut std::fs::File::open(&cut).unwrap(),
        |_| true,
    ));
    let damage = picture.min(sound);
    assert!(damage > 2.0, "the damage is well ahead: at {damage} s");
    let file = std::fs::OpenOptions::new().write(true).open(&cut).unwrap();
    file.set_len(length / 2).unwrap();
    drop(file);
    let other = start(&mut s, 2);
    // It plays on to the damage (the movie is ten seconds long), then breaks, however far
    // its picture's decoder or its sound's stream read ahead: no earlier than the frame read
    // ahead of the one shown, or the sound short of the damage by its resampler's last chunk.
    while state(&s, 1) != CueState::Broken && s.now() < at + samples(10.0) {
        s.run(samples(0.1));
    }
    expect_state(&s, 1, CueState::Broken, "the cut movie's cue breaks");
    let broke = (s.now() - at) as f64 / f64::from(RATE);
    // Which side broke it: the sound's stream (`StreamFailed`) or the picture (`DecodeFailed`).
    let reason = s.control().engine().broken_reason(id(1));
    assert!(
        broke > damage - 0.2 && broke < damage + 1.0,
        "it played to the damage at {damage} s (picture {picture} s, sound {sound} s) first, \
         and broke then: broke at {broke} s, {reason:?}\n{}",
        seen(&s)
    );
    s.run(samples(0.2));
    expect_state(&s, 2, CueState::Running, "the other cue plays on");
    // Broken by its picture, its sound's stream having met the damage too: the break told why,
    // so its sound's end adds no notice of damage ahead.
    let texts = notice_texts(&mut s);
    assert!(
        texts.iter().all(|(code, _)| code != "stream_failed_ahead"),
        "{texts:?}"
    );
    assert_eq!(
        s.control().pictures_live(),
        1,
        "only the other picture is up"
    );
    let sound = in_step(&mut s, RATE, 25.0, "the other cue, in step");
    let played = (s.now() - other) as f64 / f64::from(RATE);
    assert!((sound - played).abs() < 0.01, "{sound} s after {played} s");
}

/// A movie in [`play_codec`] ending as `tail` says (`~still:<n>`, `~sound:<n>`, then any sound
/// tracks: the test-support `--make-test-media` options), or `None` when no codec decodes
/// reliably here.
fn tailed_movie(dir: &Path, name: &str, frames_fps: (u16, u16), tail: &str) -> Option<PathBuf> {
    let kind = format!("{}{tail}", play_codec()?);
    Some(make(dir, name, &kind, Some(frames_fps)))
}

/// `tailed_movie!(dir, name, (frames, fps), tail)`: [`tailed_movie`], or the test ends skipped.
macro_rules! tailed_movie {
    ($dir:expr, $name:expr, $frames_fps:expr, $tail:expr) => {
        match tailed_movie($dir, $name, $frames_fps, $tail) {
            Some(movie) => movie,
            None => return skipped("no codec decodes reliably on this machine"),
        }
    };
}

/// The show log's warnings and errors about pictures and their files since it began.
fn picture_warnings(s: &OfflineShow) -> Vec<String> {
    (s.control().show_log().tail(2000).into_iter())
        .filter(|e| {
            matches!(
                e.level,
                openlab_core::protocol::LogLevel::Warn | openlab_core::protocol::LogLevel::Error
            )
        })
        .map(|e| e.message.clone())
        .filter(|m| {
            ["picture", "movie", "reading", ".mov"]
                .iter()
                .any(|w| m.contains(w))
        })
        .collect()
}

/// #770 flows 1 and 2: GO on a movie whose picture ends before its length (its last frame
/// shown for seconds, or a sound track longer than its picture) plays every frame, holds the
/// last one to the cue's end, and ends normally: no warning, nothing broken, no frame left up.
fn a_movie_whose_picture_ends_early_holds_its_last_frame(movie: &Path) {
    let mut s = video_show(vec![sounding_cue(1, movie)]);
    assert_eq!(problems(&s, 1), vec![]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.01));
    assert_eq!(shown(&mut s), Some(25));
    for played in [2.5, 4.0, 5.8] {
        run_to(&mut s, at + samples(played));
        assert_eq!(
            on_stage(&mut s, "the tail"),
            49,
            "{played} s: the last frame held"
        );
        expect_state(&s, 1, CueState::Running, "plays on through the tail");
    }
    run_to(&mut s, at + samples(6.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "ends normally at the movie's length");
    assert_eq!(s.control().engine().broken_reason(id(1)), None);
    assert_eq!(shown(&mut s), None, "nothing of it left on the stage");
    assert_eq!(notice_texts(&mut s), vec![], "no warning");
    assert_eq!(
        picture_warnings(&s),
        Vec::<String>::new(),
        "no warning logged"
    );
}

/// #770 flow: a movie whose last frame is shown for seconds (variable frame rate, a still
/// tail: a screen recording whose screen stood still) → GO → it plays to its end with its last
/// frame held until the cue's end; no warning; the cue ends normally and is not broken.
#[test]
fn a_movie_whose_last_frame_is_shown_for_seconds_plays_to_its_end_holding_it_with_no_warning() {
    let dir = tempfile::tempdir().unwrap();
    let movie = tailed_movie!(dir.path(), "still.mov", (50, 25), "~still:100");
    a_movie_whose_picture_ends_early_holds_its_last_frame(&movie);
}

/// #770 flow: a movie whose sound track is longer than its picture track → the same: its last
/// frame held to the end, no warning.
#[test]
fn a_movie_whose_sound_track_is_longer_than_its_picture_holds_its_last_frame_to_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let movie = tailed_movie!(dir.path(), "long.mov", (50, 25), "~sound:100+pcm:2:48000");
    a_movie_whose_picture_ends_early_holds_its_last_frame(&movie);
}

/// #770 flow: a movie really cut short in its picture data (its file cut under the playing
/// cue) still breaks only its cue, with one warning: one notice saying why (the app shows it on
/// the broken cue's own entry), not two.
#[test]
fn a_movie_really_cut_short_in_its_picture_data_breaks_only_its_cue_with_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    // ProRes: a file far larger than what its reader reads ahead; no sound track, so the
    // picture is what meets the damage.
    let cut = movie!(dir.path(), "cut.mov", (250, 25), "prores");
    let mut s = video_show(vec![video_cue(1, Some(&cut))]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    on_stage(&mut s, "before the damage");
    let length = std::fs::metadata(&cut).unwrap().len();
    let file = std::fs::OpenOptions::new().write(true).open(&cut).unwrap();
    file.set_len(length / 2).unwrap();
    drop(file);
    let mut played = 0;
    while state(&s, 1) != CueState::Broken && played < 80 {
        s.run(samples(0.1));
        // Frames are asked for as a display's frame loop asks: the probe draws the stage.
        shown(&mut s);
        played += 1;
    }
    expect_state(&s, 1, CueState::Broken, "the cut movie's cue breaks");
    assert_eq!(
        s.control().engine().broken_reason(id(1)),
        Some(openlab_core::BrokenReason::DecodeFailed)
    );
    let texts = notice_texts(&mut s);
    let why: Vec<_> = (texts.iter())
        .filter(|(code, _)| code == "video_decode_failed")
        .collect();
    assert_eq!(why.len(), 1, "one notice says why: {texts:?}");
    assert_eq!(s.control().pictures_live(), 0);
    assert_eq!(shown(&mut s), None, "its picture left the stage");
}

/// #770 flow: a Video cue whose picture fails while playing → the picture leaves the stage at
/// once: on a stage keeping black the display is black, on one that does not its window goes
/// (the stage host says hidden). No frozen frame stays on either display.
#[test]
fn a_video_cue_whose_picture_fails_while_playing_leaves_the_stage_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let doomed = faulty(dir.path(), &good, "openlab-test-fail-decode-again");
    let other = dir
        .path()
        .join("other")
        .join("openlab-test-fail-decode-again.mov");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(&good, &other).unwrap();
    let mut on_two = video_cue(2, Some(&other));
    if let CueKind::Video { stage, .. } = &mut on_two.kind {
        *stage = Some(stage_two());
    }
    let ws = workspace(vec![video_cue(1, Some(&doomed)), on_two]);
    let mut s = two_stage_show(ws, [true, false]);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.2));
    assert_eq!(stage_state(&mut s, stage_two()), shown_on("V2"));
    // Each fails a second in, and again once opened again.
    let mut played = 0;
    while [1, 2].iter().any(|n| state(&s, *n) != CueState::Broken) && played < 40 {
        s.run(samples(0.1));
        // Frames are asked for as a display's frame loop asks: the probe draws the stages.
        stage_shows(&mut s, stage_id(), &[RED_AT]);
        stage_shows(&mut s, stage_two(), &[RED_AT]);
        played += 1;
    }
    for n in [1, 2] {
        expect_state(&s, n, CueState::Broken, "its picture failed");
    }
    assert_eq!(s.control().pictures_live(), 0);
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT, EDGE_AT]),
        (None, vec![BLACK; 2]),
        "black on the stage keeping black"
    );
    assert_eq!(stage_state(&mut s, stage_id()), shown_on("V1"));
    assert_eq!(
        stage_state(&mut s, stage_two()),
        Some(RouteState::Hidden),
        "the other stage's window goes"
    );
}

/// #770 flow: after a Video cue ends normally, nothing of it stays on the display: black on a
/// stage keeping black, the window gone on one that does not.
#[test]
fn after_a_video_cue_ends_normally_nothing_of_it_stays_on_the_display() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (25, 25));
    let mut on_two = video_cue(2, Some(&movie));
    if let CueKind::Video { stage, .. } = &mut on_two.kind {
        *stage = Some(stage_two());
    }
    let ws = workspace(vec![video_cue(1, Some(&movie)), on_two]);
    let mut s = two_stage_show(ws, [true, false]);
    let at = start(&mut s, 1);
    start(&mut s, 2);
    run_to(&mut s, at + samples(0.5));
    assert!(display_shows(&mut s, "V1", &[RED_AT]).0.is_some());
    assert_eq!(stage_state(&mut s, stage_two()), shown_on("V2"));
    run_to(&mut s, at + samples(1.0) + 2 * BLOCK);
    for n in [1, 2] {
        expect_state(&s, n, CueState::Idle, "ended");
    }
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT, EDGE_AT]),
        (None, vec![BLACK; 2])
    );
    assert_eq!(stage_state(&mut s, stage_two()), Some(RouteState::Hidden));
}

/// Flow 11 (d): seeded-mutated movies with sound (a walk over the whole file, and one over its
/// index at the start) each give the audio probe an answer, tracks or a reason: never a panic
/// or a hang.
#[test]
fn mutated_movies_with_sound_give_the_audio_probe_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let kind = "h264+aac:2:44100+pcm:2:48000";
    let good = std::fs::read(made!(dir.path(), "good.mov", kind, Some((25, 25)))).unwrap();
    let mut seed: u64 = 0x50d5;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut answers = (0, 0);
    for round in 0..64u64 {
        let mut bytes = good.clone();
        // Every other round stays in the first 4 KiB, where the tracks are described.
        let span = if round % 2 == 0 { bytes.len() } else { 4096 } as u64;
        for _ in 0..(1 + round % 8) {
            let at = (next() % span) as usize;
            if let Some(b) = bytes.get_mut(at) {
                *b = next() as u8;
            }
        }
        let file = dir.path().join(format!("m{round}.mov"));
        std::fs::write(&file, &bytes).unwrap();
        match openlab_audio::probe_movie(&file) {
            Ok(tracks) => {
                answers.0 += 1;
                // A track that probed plays to its end without a panic too.
                for (n, t) in tracks.iter().enumerate() {
                    if t.probed.is_ok() {
                        let media = openlab_audio::Media::Track(openlab_audio::MovieTrack {
                            path: file.clone(),
                            track: n as u32,
                            fit: None,
                            kept: openlab_audio::KeptFile::default(),
                        });
                        let _ = openlab_audio::preload(media);
                    }
                }
            }
            Err(_) => answers.1 += 1,
        }
    }
    assert_eq!(answers.0 + answers.1, 64);
}

/// Flow 4 (engine): a movie with two audio tracks plays the one its cue chose, clients are told
/// the tracks and the one played, and a choice the file does not have plays the first track
/// with a warning.
#[test]
fn a_movie_with_several_audio_tracks_plays_the_one_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "two.mov", (75, 25), "pcm:2:48000+pcm:6:44100");
    let mut second = sounding_cue(1, &movie);
    if let CueKind::Video { sound, .. } = &mut second.kind {
        sound.audio_track = 1;
    }
    let mut s = video_show(vec![second]);
    assert_eq!(problems(&s, 1), vec![]);
    let told = |s: &OfflineShow| {
        let all = s.control().snapshot().media_durations;
        let m = all.iter().find(|m| m.cue == id(1)).unwrap().clone();
        let formats: Vec<(u16, u32)> = (m.audio_tracks.iter())
            .map(|t| (t.channels, t.sample_rate))
            .collect();
        (formats, m.audio_track, m.channels)
    };
    let both = vec![(2, 48_000), (6, 44_100)];
    assert_eq!(told(&s), (both.clone(), Some(1), Some(6)));
    let missing = |s: &OfflineShow| {
        (s.control().snapshot().warnings.iter()).any(|w| {
            matches!(w, openlab_core::protocol::WireWarning::Notice { code, cue, .. }
                if code == "audio_track_missing" && *cue == Some(id(1)))
        })
    };
    assert!(!missing(&s));
    // The second track's second-number channel is negative (the test movie's mark).
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    assert!(
        heard(&s).1 < 0.0,
        "the second track is heard: {:?}",
        heard(&s)
    );
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    // A track the file does not have: the first plays, with a warning.
    assert!(set_fields(&mut s, 1, serde_json::json!({"audio_track": 5})));
    s.run(samples(0.1));
    assert_eq!(told(&s), (both.clone(), Some(0), Some(2)));
    assert!(missing(&s), "the workspace warns");
    assert_eq!(problems(&s, 1), vec![]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    in_step(&mut s, RATE, 25.0, "the first track");
    // Undo returns the second.
    let request = s.request_id();
    s.send(ClientMessage::Undo { id: request });
    s.run(samples(0.1));
    assert_eq!(told(&s), (both, Some(1), Some(6)));
    assert!(!missing(&s));
}

/// Flow 7's measure, over a movie for each case `(frames a second, the track's rate, the
/// device's rate, its block, the movie's length in seconds)` whose frames carry their number and
/// whose track says where it is: the frame on the stage and the sound in the rendered output
/// are less than one frame period apart at every look (the start, every minute, or every sixth
/// of a shorter movie, and the last second); the cue ends once, the last frame and the sound's
/// last sample together, and its length told is the movie's.
///
/// The cases run side by side, each in its own show and in a thread named after the test: each
/// renders minutes of movie, and one after another they kept the shared Intel runner busy over
/// five minutes after every other test was done, running its whole test step out of time.
fn in_step_throughout(cases: &[(u16, u32, u32, u64, u16)]) {
    let dir = tempfile::tempdir().unwrap();
    let test = std::thread::current()
        .name()
        .unwrap_or("in_step_throughout")
        .to_owned();
    std::thread::scope(|scope| {
        for (n, &case) in cases.iter().enumerate() {
            let dir = dir.path();
            std::thread::Builder::new()
                .name(test.clone())
                .spawn_scoped(scope, move || in_step_case(dir, n, case))
                .unwrap();
        }
    });
}

/// One case of [`in_step_throughout`], its movie the `n`th in `dir`.
fn in_step_case(dir: &Path, n: usize, case: (u16, u32, u32, u64, u16)) {
    let (fps, track, rate, block, length) = case;
    let what = format!("{fps} fps, {track} Hz on {rate} Hz, {length} s");
    let sound = format!("pcm:2:{track}");
    let movie = sound_movie!(dir, &format!("long{n}.mov"), (fps * length, fps), &sound);
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = video_show_rate(ws, rate, block, &[], |_| {}, |_| {});
    let seconds = f64::from(length);
    assert_eq!(
        told_lengths(&s, 1),
        (Some(seconds), Some(seconds)),
        "{what}"
    );
    let at = go(&mut s);
    let sample = |seconds: f64| at + (seconds * f64::from(rate)).round() as u64;
    let every = usize::from((length / 6).clamp(1, 60));
    let mut looks = vec![0.5];
    looks.extend(
        (u16::try_from(every).unwrap()..length)
            .step_by(every)
            .map(|t| f64::from(t) + 0.5),
    );
    looks.push(seconds - 0.5);
    for t in looks {
        s.run_until(sample(t));
        let heard = in_step(&mut s, rate, f64::from(fps), &format!("{what}, {t} s"));
        let played = (s.now() - at) as f64 / f64::from(rate);
        assert!(
            (heard - played).abs() < 0.002,
            "{what}: {heard} s after {played} s"
        );
    }
    expect_state(&s, 1, CueState::Running, &what);
    s.run_until(sample(seconds) + 2 * block);
    expect_state(&s, 1, CueState::Idle, &what);
    assert_eq!(shown(&mut s), None, "{what}");
    s.run(block * 8);
    let end = usize::try_from(sample(seconds)).unwrap();
    let last = last_nonzero(&s.channel(1)).unwrap();
    let frame = usize::try_from(u64::from(rate) / u64::from(fps)).unwrap();
    assert!(
        last < end + 8 && last + frame > end,
        "{what}: the last sample heard is {last}, the movie's end {end}"
    );
    assert_eq!(s.stalls(), 0, "{what}");
    std::fs::remove_file(&movie).unwrap();
}

/// Flow 7 as written: ten minutes of movie at 24, 25, 30 and 60 frames a second, looked at
/// each minute and in its last second, and with a track at another rate than the device's.
/// That one is ten minutes of a track at 160/147 of its device's rate, the ratio of 48 kHz to
/// 44.1 kHz at a fifth of the samples: the conversion (the resampler's chunks are sized by the
/// ratio alone, and the plan is rescaled by it) is the same, and a debug build converts 48 kHz
/// at about six times real time, too slow for ten minutes here. The 48 kHz track on a 44.1 kHz
/// device itself plays thirty seconds.
#[test]
fn picture_and_sound_stay_within_one_frame_of_each_other() {
    in_step_throughout(&[
        (24, 8_000, RATE, BLOCK, 600),
        (25, 8_000, RATE, BLOCK, 600),
        (30, 8_000, RATE, BLOCK, 600),
        (60, 8_000, RATE, BLOCK, 600),
        (25, 9_600, 8_820, 512, 600),
        (25, 48_000, 44_100, 512, 30),
    ]);
}

/// `c`, a Video cue, set to follow `clock`.
fn on_clock(mut c: Cue, clock: VideoClock) -> Cue {
    if let CueKind::Video { sound, .. } = &mut c.kind {
        sound.clock = clock;
    }
    c
}

/// Clock flow 4 (QLab 5 manual p. 211): a Video cue with sound on the audio clock, started by
/// one GO with an Audio cue on the same patch (the Video cue auto-continues into it), offline:
/// the frame on the stage is the one the Audio cue's sound has reached, within one frame, from
/// the first second to the last, and the movie's sound is heard beside it. The movie's position
/// ramp plays on output 0; the Audio cue's file is a ramp of its own sample numbers on output 1.
#[test]
fn a_video_cue_with_sound_on_the_audio_clock_stays_within_one_frame_of_an_audio_cue_on_its_patch() {
    let dir = tempfile::tempdir().unwrap();
    let (fps, length) = (25u16, 20u16);
    let movie = sound_movie!(dir.path(), "clocked.mov", (fps * length, fps), "pcm:2:8000");
    let mut v = on_clock(sounding_cue(1, &movie), VideoClock::Audio);
    if let CueKind::Video { sound, .. } = &mut v.kind {
        sound.levels.crosspoints.retain(|c| c.output == 0);
    }
    v.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let seconds = f64::from(length);
    let track = wav(&ramp(usize::try_from(samples(seconds)).unwrap()));
    let mut s = video_show(vec![v, audio(2, &track, 1)]);
    let at = go(&mut s);
    let fps_f = f64::from(fps);
    for t in (0..length).map(|t| f64::from(t) + 0.5) {
        run_to(&mut s, at + samples(t));
        let what = format!("{t} s");
        let heard = s.rendered() - 1;
        let (movie_sound, audio_cue) = outputs_at(&s, heard);
        assert!(movie_sound > 0.0, "{what}: the movie's sound is heard");
        // Where the Audio cue's file is on the sample the stage shows now.
        let ahead = (s.now() - heard) as f64 / f64::from(RATE);
        let audio_at = (f64::from(audio_cue) * 1_048_576.0 - 1.0) / f64::from(RATE) + ahead;
        let frame = f64::from(on_stage(&mut s, &what));
        let apart = audio_at - frame / fps_f;
        assert!(
            (-0.001..1.0 / fps_f + 0.001).contains(&apart),
            "{what}: frame {frame} with the Audio cue at {audio_at} s ({apart} s apart)"
        );
    }
    run_to(&mut s, at + samples(seconds) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "the movie's end");
    expect_state(&s, 2, CueState::Idle, "the Audio cue's end");
    assert_eq!(s.stalls(), 0);
}

/// Clock flow 6: a Video cue on the video clock whose stage has no display plays against the
/// engine's clock as one on the audio clock does (each frame when the clock reaches it, ending
/// at its last frame) with no problem on the cue and no workspace notice.
#[test]
fn a_video_cue_on_the_video_clock_whose_stage_has_no_display_plays_on_the_engine_clock_with_no_warning()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut s = video_show(vec![on_clock(
        video_cue(1, Some(&movie)),
        VideoClock::Video,
    )]);
    assert_eq!(stage_state(&mut s, stage_id()), Some(RouteState::NoDisplay));
    let at = go(&mut s);
    for want in [0u16, 12, 30, 49] {
        run_to(&mut s, at + samples(f64::from(want) / 25.0) + samples(0.01));
        let expected = frame_at((s.now() - at) as f64 / f64::from(RATE));
        assert_eq!(shown(&mut s), Some(expected), "\n{}", seen(&s));
    }
    run_to(&mut s, at + samples(2.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "ends at its last frame");
    assert_eq!(problems(&s, 1), vec![]);
    let doc = s.control().doc_ids()[0];
    let warnings = s.control().doc(doc).unwrap().warnings().to_vec();
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// The display the paced tests show stage 1 on refreshes this often, and so many frames a
/// second have their movies: one frame a refresh.
const PACED_FPS: u16 = 50;

/// The size of a paced test's stage, its route and display V1: the test card's own size, a
/// little over. A clock test reads only the frame number, and a refresh by hand draws the stage
/// each time: a full-size stage would cost a slow machine's GPU thousands of 1920 x 1080 draws.
const PACED_SIZE: (u32, u32) = (320, 180);

/// Stage 1 of `ws` all one region on Output 1, both [`PACED_SIZE`].
fn paced_stage(ws: &mut Workspace) {
    let (w, h) = PACED_SIZE;
    ws.routes = vec![output_route(1, w, h)];
    let mut stage = regioned_stage(w, &[(0, w, Some(1))]);
    stage.height = h;
    for r in &mut stage.regions {
        r.height = h;
    }
    ws.stages = vec![stage];
}

/// Display V1 at [`PACED_SIZE`], refreshing `fps` times a second.
fn paced_display(fps: u16) -> String {
    let (w, h) = PACED_SIZE;
    format!("V1:{w}x{h}@{fps}")
}

/// A running show of `cues` with stage 1 shown on V1 (refreshing [`PACED_FPS`] times a second,
/// `fps` set to override it), whose clock only the test moves ([`DisplayClock`]).
fn paced_show(cues: Vec<Cue>, fps: u16) -> OfflineShow {
    let mut ws = workspace(cues);
    paced_stage(&mut ws);
    let display = paced_display(fps);
    routed_show_args(
        ws,
        &display,
        &[(1, "V1")],
        &["--display-clock-by-hand"],
        |_| {},
    )
}

/// V1's clock, running `ppm` parts per million fast (negative: slow) against the offline audio
/// device: the test moves both on together, refresh by refresh.
struct DisplayClock {
    ppm: f64,
    /// The engine's sample at its refresh 0: half a frame after the test starts it, so each
    /// refresh lands mid-frame and a sample's rounding never puts a picture on a frame's edge.
    from: u64,
    refreshes: u64,
}

impl DisplayClock {
    fn starting_now(s: &OfflineShow, ppm: f64) -> Self {
        DisplayClock {
            ppm,
            from: s.now() + samples(0.5 / f64::from(PACED_FPS)),
            refreshes: 0,
        }
    }

    /// The engine's sample of refresh `n`.
    fn sample_of(&self, n: u64) -> u64 {
        let seconds = n as f64 / f64::from(PACED_FPS) / (1.0 + self.ppm * 1e-6);
        self.from + samples(seconds)
    }

    /// Runs the show to the next `n` refreshes and refreshes the display that many times; the
    /// stage host's reports are in before the frame the stage shows is returned.
    fn refresh(&mut self, s: &mut OfflineShow, n: u32) -> Option<u16> {
        self.refreshes += u64::from(n);
        run_to(s, self.sample_of(self.refreshes));
        s.control_mut().advance_display_clock(n);
        shown(s)
    }

    /// Cue 1's elapsed time as its next progress says, with the sample it was counted at: the
    /// show run block by block (a few, well inside a refresh's slack) until one comes.
    fn cue_elapsed(&self, s: &mut OfflineShow) -> (u64, f64) {
        s.take_outbound();
        for _ in 0..8 {
            s.step();
            if let Some((elapsed, ..)) = progress_of(s, 1) {
                return (s.rendered(), elapsed);
            }
        }
        panic!("no progress\n{}", seen(s));
    }

    /// Where the picture is on engine sample `at` (seconds into the movie, started on `go`):
    /// as far as the display's clock ran since.
    fn picture_at(&self, go: u64, at: u64) -> f64 {
        (at as f64 - go as f64) / f64::from(RATE) * (1.0 + self.ppm * 1e-6)
    }
}

/// How far the sound of a paced movie may be from its picture: the half millisecond the engine
/// lets a picture's distance from the engine's clock move before it is told and the sound
/// slipped, again as much while the told distance is smoothed, and a block of the offline device
/// at which the clock is told.
fn paced_bound() -> f64 {
    0.001 + BLOCK as f64 / f64::from(RATE)
}

/// The sound of the rendered stretch `from..to` never jumps: each sample's file position is
/// one sample on from the last, give or take how finely the test track's 16-bit ramp gives it
/// (half a sample) and the varispeed of a slip, skipping eight samples either side of each of
/// the track's seconds (where the ramp starts again, which a slip's interpolation blurs). A
/// slip that jumped by even two samples would show.
fn sound_never_steps(s: &OfflineShow, from: u64, to: u64, what: &str) {
    let heard: Vec<Option<f64>> = (from..to).map(|at| sound_at(s, at)).collect();
    let second = |p: Option<f64>| p.map(|p| p.floor() as i64);
    let pairs: Vec<(usize, Option<f64>, Option<f64>)> = (heard.windows(2).enumerate())
        .map(|(i, w)| {
            (
                i + 1,
                w.first().copied().flatten(),
                w.get(1).copied().flatten(),
            )
        })
        .collect();
    let seams: Vec<usize> = (pairs.iter())
        .filter(|(_, was, p)| second(*was) != second(*p))
        .map(|(i, ..)| *i)
        .collect();
    let mut seam = seams.iter().peekable();
    for &(i, was, p) in &pairs {
        while seam.peek().is_some_and(|&&k| k + 8 < i) {
            seam.next();
        }
        if seam.peek().is_some_and(|&&k| k <= i + 8) {
            continue;
        }
        let (Some(was), Some(p)) = (was, p) else {
            continue;
        };
        let step = (p - was) * f64::from(RATE);
        assert!(
            (step - 1.0).abs() <= 0.75,
            "{what}: the sound stepped {step} samples at sample {} ({was} s to {p} s)",
            from + i as u64
        );
    }
}

/// Clock flow 5 (QLab 5 manual p. 211): a Video cue with sound on the video clock, playing on a
/// display whose clock runs 500 ppm fast, then one 500 ppm slow (offline, the display's clock
/// moved by hand against the offline device, `--display-clock-by-hand`). The picture moves on
/// one frame at each refresh, never repeating or skipping one; the cue's elapsed time follows
/// the picture, not the audio clock, and it ends, its auto-follow firing, where the picture
/// ends (a minute in, 30 ms from where the audio clock would end it); its sound follows the
/// picture within the bound, never stepping.
#[test]
fn a_video_cue_with_sound_on_the_video_clock_moves_a_frame_a_refresh_and_its_time_and_end_follow_the_picture()
 {
    let dir = tempfile::tempdir().unwrap();
    let length = 60u16;
    let movie = sound_movie!(
        dir.path(),
        "paced.mov",
        (PACED_FPS * length, PACED_FPS),
        "pcm:2:8000"
    );
    let seconds = f64::from(length);
    let track = wav(&ramp(usize::try_from(samples(1.0)).unwrap()));
    for ppm in [500.0, -500.0] {
        let mut v = on_clock(sounding_cue(1, &movie), VideoClock::Video);
        v.continue_mode = openlab_core::ContinueMode::AutoFollow;
        let mut s = paced_show(vec![v, audio(2, &track, 1)], PACED_FPS);
        let at = go(&mut s);
        let mut display = DisplayClock::starting_now(&s, ppm);
        let first = u64::from(display.refresh(&mut s, 1).expect("the picture is up"));
        let what = |n: u64| format!("{ppm} ppm, refresh {n}");
        // A frame a refresh: one by one for the first two seconds and the last three, every
        // fourth refresh between (the display's clock is never still for a tenth of a second).
        let end_frames = u64::from(PACED_FPS) * u64::from(length);
        while display.refreshes + u64::from(PACED_FPS) < end_frames {
            let n = display.refreshes;
            let step = if n < 100 || n + 150 > end_frames {
                1
            } else {
                4
            };
            let shown = display.refresh(&mut s, step).map(u64::from);
            let n = display.refreshes;
            assert_eq!(shown, Some(first + n - 1), "{}\n{}", what(n), seen(&s));
            if n.is_multiple_of(100) {
                // The sound is where the picture is, on the sample the stage shows now.
                let sound = sound_now(&s, RATE).expect("its sound plays");
                let picture = display.picture_at(at, s.now());
                assert!(
                    (sound - picture).abs() <= paced_bound(),
                    "{}: the sound at {sound} s, the picture at {picture} s",
                    what(n)
                );
            }
            if n.is_multiple_of(1000) {
                // The cue's elapsed time is where its picture is.
                let (rendered, elapsed) = display.cue_elapsed(&mut s);
                let picture = display.picture_at(at, rendered);
                assert!(
                    (elapsed - picture).abs() <= paced_bound(),
                    "{}: {elapsed} s elapsed, the picture at {picture} s",
                    what(n)
                );
            }
        }
        // By now the picture is ppm * 57 s (28.5 ms) from the audio clock, and the cue's time
        // and sound with it.
        let (rendered, elapsed) = display.cue_elapsed(&mut s);
        let engine = (rendered - at) as f64 / f64::from(RATE);
        assert!(
            (elapsed - engine) * ppm.signum() >= 0.02,
            "{ppm} ppm: {elapsed} s elapsed on the audio clock's {engine} s"
        );
        let sound = sound_now(&s, RATE).expect("its sound plays");
        let engine = (s.now() - at) as f64 / f64::from(RATE);
        assert!(
            (sound - engine) * ppm.signum() >= 0.02,
            "{ppm} ppm: the sound at {sound} s on the audio clock's {engine} s"
        );
        sound_never_steps(&s, at + samples(0.1), s.rendered(), &format!("{ppm} ppm"));
        // To the end: the cue ends where its picture does, its auto-follow firing then, two
        // blocks either side of it (the audio clock's end is 30 ms away).
        let ends = at + samples(seconds / (1.0 + ppm * 1e-6));
        while display.sample_of(display.refreshes + 1) < ends - 2 * BLOCK {
            display.refresh(&mut s, 1);
        }
        run_to(&mut s, ends - 2 * BLOCK);
        expect_state(&s, 1, CueState::Running, "just before its picture's end");
        expect_state(&s, 2, CueState::Idle, "its auto-follow not yet");
        run_to(&mut s, ends + 2 * BLOCK);
        expect_state(&s, 1, CueState::Idle, "just after its picture's end");
        expect_state(&s, 2, CueState::Running, "its auto-follow fired");
        assert_eq!(problems(&s, 1), vec![]);
        assert!(!notices(&mut s).contains(&"video_clock_lost".to_owned()));
        assert_eq!(s.stalls(), 0);
    }
}

/// A Video cue on the video clock whose display is unplugged mid-cue, or gives no refresh clock
/// at all (`@0`), goes on by the audio clock from where its picture is: a warning on the cue
/// (`video_clock_lost`, and a log line), the cue playing on with its picture and sound in step,
/// ending at its length counted from where the display's clock left it.
#[test]
fn a_video_cue_whose_display_clock_is_lost_follows_the_audio_clock_with_a_warning_and_plays_on() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "lost.mov",
        (PACED_FPS * 4, PACED_FPS),
        "pcm:2:8000"
    );
    for how in ["unplugged", "no refresh clock"] {
        let fps = if how == "unplugged" { PACED_FPS } else { 0 };
        let cue = on_clock(sounding_cue(1, &movie), VideoClock::Video);
        let mut s = paced_show(vec![cue], fps);
        s.take_outbound();
        let from = log_len(&s);
        let at = go(&mut s);
        let mut display = DisplayClock::starting_now(&s, 900.0);
        for _ in 0..50 {
            display.refresh(&mut s, 1);
        }
        if how == "unplugged" {
            let v2 = openlab_core::stage_link::Display {
                id: "V2".into(),
                name: "Virtual V2".into(),
                width: 1280,
                height: 720,
                fps: 60,
                main: false,
            };
            s.control_mut().set_virtual_displays(vec![v2]);
            let missing = RouteState::DisplayMissing {
                display: "V1".into(),
            };
            assert!(s.wait_for(|c| c.route_state(route_n(1)) == Some(&missing)));
        }
        run_to(&mut s, at + samples(1.5));
        let texts = notice_texts(&mut s);
        assert!(
            texts
                .iter()
                .any(|(c, t)| c == "video_clock_lost" && t.contains("audio clock")),
            "{how}: {texts:?}"
        );
        assert!(
            s.control().show_log().tail(10_000)[from..]
                .iter()
                .any(|e| e.message.contains("follows the audio clock")),
            "{how}: a log line"
        );
        expect_state(&s, 1, CueState::Running, how);
        assert!(problems(&s, 1).is_empty(), "{how}: not broken");
        // Picture and sound in step on the audio clock from where the display's left them.
        let sound = in_step(&mut s, RATE, f64::from(PACED_FPS), how);
        if how == "no refresh clock" {
            // Never paced: on the audio clock from the start.
            assert!(
                (sound - (s.now() - at) as f64 / f64::from(RATE)).abs() < 0.001,
                "{sound}"
            );
        }
        run_to(&mut s, at + samples(3.0));
        in_step(&mut s, RATE, f64::from(PACED_FPS), how);
        run_to(&mut s, at + samples(4.2));
        expect_state(&s, 1, CueState::Idle, "it ends");
        assert_eq!(s.stalls(), 0);
    }
}

/// Clock flow 7: in Show Mode a cue on the video clock plays as in Edit Mode: the same frame at
/// each refresh of a display running 500 ppm fast, and in each mode its sound with its own
/// picture (within the bound) and never stepping. The two modes' sounds are not compared with
/// each other: when the engine hears each of the stage host's reports (between its ticks)
/// depends on how busy the machine is, so where each slip lands differs within the bound.
#[test]
fn in_show_mode_a_video_cue_on_the_video_clock_plays_as_in_edit_mode() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "show.mov",
        (PACED_FPS * 6, PACED_FPS),
        "pcm:2:8000"
    );
    let played = |show_mode: bool| {
        let what = if show_mode { "Show Mode" } else { "Edit Mode" };
        let cue = on_clock(sounding_cue(1, &movie), VideoClock::Video);
        let mut s = paced_show(vec![cue], PACED_FPS);
        let id = s.request_id();
        let replies = s.send(ClientMessage::Request {
            id,
            request: Request::SetShowMode { on: show_mode },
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
        let at = go(&mut s);
        let mut display = DisplayClock::starting_now(&s, 500.0);
        let mut frames = Vec::new();
        for n in 0..250 {
            frames.push(display.refresh(&mut s, 1));
            if n % 25 == 24 {
                // The sound is where the picture is, on the sample the stage shows now.
                let sound = sound_now(&s, RATE).expect("its sound plays");
                let picture = display.picture_at(at, s.now());
                assert!(
                    (sound - picture).abs() <= paced_bound(),
                    "{what}, refresh {n}: the sound at {sound} s, the picture at {picture} s"
                );
            }
        }
        sound_with_picture(&mut s, &display, what);
        sound_never_steps(&s, at + samples(0.1), s.rendered(), what);
        assert!(!notices(&mut s).contains(&"video_clock_lost".to_owned()));
        assert_eq!(s.stalls(), 0);
        frames
    };
    let edit = played(false);
    let show = played(true);
    assert!(edit.iter().all(Option::is_some), "a frame at every refresh");
    assert_eq!(
        show, edit,
        "Show Mode shows the same frame at every refresh"
    );
}

/// Cue 1's sound is where its picture is (its elapsed time, which follows the picture), within
/// the bound, on the sample its next progress is counted at.
fn sound_with_picture(s: &mut OfflineShow, display: &DisplayClock, what: &str) -> f64 {
    let (rendered, elapsed) = display.cue_elapsed(s);
    let sound = sound_at(s, rendered - 1).expect("its sound plays") + 1.0 / f64::from(RATE);
    assert!(
        (sound - elapsed).abs() <= paced_bound(),
        "{what}: the sound at {sound} s, the picture at {elapsed} s"
    );
    elapsed
}

/// How far cue 1's picture (its elapsed time) is from the audio clock's count since `at`, and
/// whether cue 1 was told to have lost its display's clock since the last look.
fn paced_off(s: &mut OfflineShow, display: &DisplayClock, at: u64) -> f64 {
    let (rendered, elapsed) = display.cue_elapsed(s);
    elapsed - (rendered - at) as f64 / f64::from(RATE)
}

/// A display whose clock runs 5000 ppm from the audio clock, further than varispeed can take
/// the sound (1000 ppm): the picture goes back to the audio clock, with a warning, once its
/// sound would be 40 ms behind it, never more; from there both play on by the audio clock.
#[test]
fn a_display_clock_further_from_the_audio_clock_than_its_sound_can_follow_goes_back_to_the_audio_clock()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "far.mov",
        (PACED_FPS * 30, PACED_FPS),
        "pcm:2:8000"
    );
    let cue = on_clock(sounding_cue(1, &movie), VideoClock::Video);
    let mut s = paced_show(vec![cue], PACED_FPS);
    s.take_outbound();
    let at = go(&mut s);
    let mut display = DisplayClock::starting_now(&s, 5000.0);
    let mut lost = None;
    while lost.is_none() && display.refreshes < 25 * u64::from(PACED_FPS) {
        display.refresh(&mut s, 2);
        let texts = notice_texts(&mut s);
        if let Some((_, text)) = texts.iter().find(|(c, _)| c == "video_clock_lost") {
            assert!(text.contains("than its sound can follow"), "{text}");
            lost = Some(s.now());
        }
    }
    let lost = lost.expect("the picture went back to the audio clock");
    // 40 ms at 4000 ppm more than the sound follows: about ten seconds in.
    let after = (lost - at) as f64 / f64::from(RATE);
    assert!((8.0..14.0).contains(&after), "lost {after} s in");
    expect_state(&s, 1, CueState::Running, "on the audio clock");
    assert!(problems(&s, 1).is_empty());
    let sound = sound_now(&s, RATE).expect("its sound plays");
    let (_, picture) = display.cue_elapsed(&mut s);
    assert!(
        (sound - picture).abs() <= 0.04 + paced_bound(),
        "the sound at {sound} s, the picture at {picture} s"
    );
    // From there the picture is on the audio clock however its display runs.
    let was = paced_off(&mut s, &display, at);
    for _ in 0..100 {
        display.refresh(&mut s, 1);
    }
    let now = paced_off(&mut s, &display, at);
    assert!((now - was).abs() < 0.002, "{was} then {now}");
    assert_eq!(s.stalls(), 0);
}

/// A report no display's clock could give (a broken or hostile stage host puts the picture an
/// hour on) is not taken: the cue goes back to the audio clock from where the engine has it,
/// with a warning, picture and sound together, and ends at its length; a stale loss (of a play
/// since replaced) is dropped, the picture staying paced.
#[test]
fn a_pace_report_no_display_could_give_is_refused_and_a_stale_loss_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "bad.mov",
        (PACED_FPS * 12, PACED_FPS),
        "pcm:2:8000"
    );
    for how in ["far off", "stale loss"] {
        let cue = on_clock(sounding_cue(1, &movie), VideoClock::Video);
        let mut s = paced_show(vec![cue], PACED_FPS);
        s.take_outbound();
        let at = go(&mut s);
        let mut display = DisplayClock::starting_now(&s, 2000.0);
        for _ in 0..50 {
            display.refresh(&mut s, 2);
        }
        if how == "far off" {
            s.control_mut()
                .fake_pace_report(id(1), 3600.0, false, false);
        } else {
            s.control_mut().fake_pace_report(id(1), 0.0, true, true);
        }
        for _ in 0..50 {
            display.refresh(&mut s, 2);
        }
        let texts = notice_texts(&mut s);
        let lost = texts
            .iter()
            .any(|(c, t)| c == "video_clock_lost" && t.contains("no display"));
        assert_eq!(lost, how == "far off", "{how}: {texts:?}");
        expect_state(&s, 1, CueState::Running, how);
        let off = paced_off(&mut s, &display, at);
        if how == "far off" {
            // Where the engine had it: a second of 2000 ppm, not an hour.
            assert!(off.abs() < 0.01, "{how}: {off}");
            in_step(&mut s, RATE, f64::from(PACED_FPS), how);
        } else {
            // Still paced: on by the display's clock.
            for _ in 0..100 {
                display.refresh(&mut s, 2);
            }
            let off = paced_off(&mut s, &display, at);
            assert!(off > 0.004, "{how}: {off}");
            sound_with_picture(&mut s, &display, how);
        }
        run_to(&mut s, at + samples(12.2));
        expect_state(&s, 1, CueState::Idle, "it ends");
        assert_eq!(s.stalls(), 0);
    }
}

/// A paced movie (its display 500 ppm fast) whose slices are edited 100 s in, when the picture
/// is 50 ms ahead of the audio clock (more than a sound is let fall behind its picture before
/// the picture goes back to the audio clock), then paused a second and resumed: the new plan's
/// sound starts with the picture where it is, so it is never slipped by the lead again, nor
/// counted as owing it; the sound stays with its picture throughout and the picture stays paced
/// (on by the display's clock), keeping its lead.
#[test]
fn a_paced_movies_sound_stays_with_its_picture_over_a_slice_edit_and_a_pause() {
    use openlab_core::PlayCount;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "edited.mov",
        (PACED_FPS * 120, PACED_FPS),
        "pcm:2:8000"
    );
    let cue = on_clock(sounding_cue(1, &movie), VideoClock::Video);
    let mut s = paced_show(vec![cue], PACED_FPS);
    s.take_outbound();
    let at = go(&mut s);
    let mut display = DisplayClock::starting_now(&s, 500.0);
    // Four refreshes at a time (80 ms): the display's clock is never still for a tenth of a
    // second, and the stage is read a quarter as often as at each refresh.
    let until = |s: &mut OfflineShow, d: &mut DisplayClock, t: f64| {
        while d.sample_of(d.refreshes + 4) < at + samples(t) {
            d.refresh(s, 4);
        }
    };
    until(&mut s, &mut display, 100.0);
    sound_with_picture(&mut s, &display, "before the edit");
    let lead = paced_off(&mut s, &display, at);
    assert!(lead > 0.045, "the picture is {lead} s ahead");
    // A marker at 105 s, the slice after it played twice: a new plan from here on, handed over
    // to (the file position and the action's time agree up to 120 s).
    set_slices(&mut s, 1, &[(105.0, PlayCount::ONCE)], PlayCount::from(2));
    until(&mut s, &mut display, 101.0);
    // Looked at before the progress is read, which takes the notices with it.
    let lost = notices(&mut s).contains(&"video_clock_lost".to_owned());
    assert!(
        !lost,
        "the picture went back to the audio clock on the edit"
    );
    sound_with_picture(&mut s, &display, "just after the edit");
    let kept = paced_off(&mut s, &display, at);
    assert!(
        (kept - lead).abs() < paced_bound(),
        "{lead} s ahead, then {kept} s"
    );
    until(&mut s, &mut display, 106.0);
    sound_with_picture(&mut s, &display, "past the new marker");
    until(&mut s, &mut display, 110.0);
    sound_with_picture(&mut s, &display, "ten seconds after the edit");
    s.transport(TransportAction::Pause { cue: id(1) });
    until(&mut s, &mut display, 111.0);
    expect_state(&s, 1, CueState::Paused, "paused");
    s.transport(TransportAction::Resume { cue: id(1) });
    until(&mut s, &mut display, 112.0);
    sound_with_picture(&mut s, &display, "just after the resume");
    until(&mut s, &mut display, 117.0);
    let lost = notices(&mut s).contains(&"video_clock_lost".to_owned());
    assert!(!lost, "the picture went back to the audio clock");
    let elapsed = sound_with_picture(&mut s, &display, "later");
    // Paced still: ahead of the audio clock's count (less the second paused) by the drift.
    let engine = (s.rendered() - at) as f64 / f64::from(RATE) - 1.0;
    assert!(elapsed - engine > 0.045, "{elapsed} on {engine}");
    assert_eq!(s.stalls(), 0);
}

/// A show of `ws` on stand-in audio devices (the first is the primary) with the real stage
/// host on a virtual display, each device `(id, name, rate)`; `mappings` name each patch's
/// device.
fn device_video_show(
    ws: Workspace,
    devices: &[(&str, &str, u32)],
    mappings: &[(PatchId, &str)],
) -> show::device::DeviceShow {
    device_video_show_with(ws, devices, mappings, |_| {})
}

/// [`device_video_show`] with the config changed by `tweak` first.
fn device_video_show_with(
    mut ws: Workspace,
    devices: &[(&str, &str, u32)],
    mappings: &[(PatchId, &str)],
    tweak: impl FnOnce(&mut ControlConfig),
) -> show::device::DeviceShow {
    let mut stage = Stage::new(stage_id(), "Stage 1", 1920, 1080);
    stage.keep_black = true;
    set_stages(&mut ws, vec![stage]);
    device_show_of(ws, devices, mappings, tweak)
}

/// As [`device_video_show_with`], with `ws`'s own stages.
fn device_show_of(
    ws: Workspace,
    devices: &[(&str, &str, u32)],
    mappings: &[(PatchId, &str)],
    tweak: impl FnOnce(&mut ControlConfig),
) -> show::device::DeviceShow {
    let mut c = ControlConfig::new(RATE, BLOCK);
    c.seed = 7;
    c.watch.mode = openlab_engine::control::watch::WatchMode::Manual;
    for (patch, device) in mappings {
        let mapping = openlab_core::PatchMapping {
            device: (*device).to_owned(),
            channels: vec![0, 1],
            system: false,
        };
        c.machine.set_patch_mapping(ws.id, *patch, mapping).unwrap();
    }
    // A patch moved to another device needs a slot there while its old one plays out.
    c.mixer_patches = 4;
    slow_media_ok(&mut c);
    c.stage_host = Some(test_stage_host(&[]));
    tweak(&mut c);
    let listed = devices
        .iter()
        .map(|(id, name, rate)| show::device::listed_at(id, name, 2, *rate))
        .collect();
    let mut s = show::device::DeviceShow::new(ws, listed, c);
    // The stage host up and told the stage before anything is probed (a cold binary on a
    // loaded machine starts it slowly).
    s.wait_until(|c| c.stage_host_pid().is_some() && c.stages_settled());
    s
}

/// Flow 10: with Video cue A (sound on device 1), B (sound on device 2) and a silent C all
/// playing, losing device 2 stops B as an Audio cue on it stops (shown paused, owning nothing,
/// its picture off the stage) while A and C play on; when the device is back nothing of B
/// resumes, its problem is gone, and a start plays it from the top. With one device, losing it
/// stops every Video cue.
#[test]
fn the_audio_device_is_lost_mid_cue() {
    let dir = tempfile::tempdir().unwrap();
    let loud = sound_movie!(dir.path(), "loud.mov", (250, 25), "pcm:2:48000");
    let quiet = movie!(dir.path(), "quiet.mov", (250, 25));
    let patch_b = PatchId(Uuid::from_u128(902));
    let mut b = sounding_cue(2, &loud);
    if let CueKind::Video { sound, .. } = &mut b.kind {
        sound.patch = Some(patch_b);
    }
    let cues = vec![sounding_cue(1, &loud), b, video_cue(3, Some(&quiet))];
    let mut ws: Workspace = workspace(cues.clone());
    let mut second = ws.patches[0].clone();
    second.id = patch_b;
    ws.patches.push(second);
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE)];
    let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 1"), (patch_b, "Fake 2")]);
    s.wait_output("Fake 2");
    let state = |s: &show::device::DeviceShow, n: u128| s.control().engine().state(id(n));
    let sounding = |s: &show::device::DeviceShow, device: &str| {
        let heard = s.device_channel(device, 1);
        heard.iter().rev().take(64).any(|x| *x != 0.0)
    };
    for n in 1..=3 {
        assert!(s.control().engine().problems(id(n)).is_empty(), "cue {n}");
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
    }
    s.run(samples(0.5));
    assert_eq!(s.control().pictures_live(), 3);
    assert!(sounding(&s, "fake:1") && sounding(&s, "fake:2"));

    s.fake.unplug("fake:2", true);
    s.settle_devices();
    s.run(samples(0.3));
    assert_eq!(
        state(&s, 2),
        CueState::Paused,
        "B stops as an Audio cue does"
    );
    assert!(s.control().engine().is_lost(id(2)));
    assert_eq!(s.control().pictures_live(), 2, "B's picture left the stage");
    // B's time stands still where it stopped, as a paused cue's; A's runs on.
    let elapsed = |s: &mut show::device::DeviceShow, n: u128| -> Vec<f64> {
        let sent = s.take_outbound().into_iter().filter_map(|m| match m {
            ServerMessage::Progress { items, .. } => Some(items),
            _ => None,
        });
        let of_cue = sent.flatten().filter(|i| i.cue == id(n));
        of_cue.map(|i| i.elapsed).collect()
    };
    s.take_outbound();
    s.run(samples(0.2));
    let then = elapsed(&mut s, 2);
    s.run(samples(0.3));
    let later = elapsed(&mut s, 2);
    let stood = then.last().copied().expect("B's time is told");
    assert!(stood > 0.3 && stood < 0.8, "B stopped {stood} s in");
    assert!(!later.is_empty(), "B's time is still told");
    assert!(
        later.iter().all(|e| *e == stood),
        "B's time moved on from {stood}: {later:?}"
    );
    s.run(samples(0.1));
    let a = elapsed(&mut s, 1);
    assert!(a.last().is_some_and(|e| *e > 1.0), "A's time: {a:?}");
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(state(&s, 3), CueState::Running);
    assert!(sounding(&s, "fake:1"), "A's sound plays on");

    // The device is back: nothing of B resumes; a start plays it from the top.
    s.fake.plug(show::device::listed("fake:2", "Fake 2", 2));
    s.wait_wall(Duration::from_secs(1), 2);
    s.wait_output("Fake 2");
    s.run(samples(0.3));
    assert_eq!(s.control().pictures_live(), 2, "nothing resumes by itself");
    assert_ne!(state(&s, 2), CueState::Running);
    assert!(s.control().engine().problems(id(2)).is_empty());
    let before = s.device_channel("fake:2", 1).len();
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    s.run(samples(0.5));
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(s.control().pictures_live(), 3);
    // From the top: the track's first second (its number, one over 2048) is heard.
    let heard = s.device_channel("fake:2", 1);
    let second = heard[before..].iter().rev().find(|x| **x != 0.0).unwrap();
    assert!((second * 2048.0 - 1.0).abs() < 0.01, "{second}");

    // One device only: losing it stops every Video cue, silent ones too.
    let one = [("fake:1", "Fake 1", RATE)];
    let mut s = device_video_show(workspace(cues), &one, &[(patch_id(), "Fake 1")]);
    for n in [1, 3] {
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
    }
    s.run(samples(0.5));
    assert_eq!(s.control().pictures_live(), 2);
    s.fake.unplug("fake:1", true);
    s.settle_devices();
    for _ in 0..8 {
        s.tick();
    }
    assert_ne!(state(&s, 1), CueState::Running);
    assert_ne!(state(&s, 3), CueState::Running);
    // The clock stands still while no device plays; once one does, the stopped pictures are
    // gone and nothing has started again.
    s.fake.plug(show::device::listed("fake:1", "Fake 1", 2));
    s.wait_wall(Duration::from_secs(1), 2);
    s.run(samples(0.3));
    assert_eq!(
        s.control().pictures_live(),
        0,
        "every picture left the stage"
    );
    assert_ne!(state(&s, 1), CueState::Running);
    assert_ne!(state(&s, 3), CueState::Running);
}

/// A Video cue's sound follows its patch to another device, as an Audio cue's voice does: the
/// patch is put on a device at another rate while the cue plays, and from the swap on the
/// sound is heard there at the point the master clock (and so the picture's plan) has reached,
/// at that device's rate; the picture stays up, and both end once at the movie's end. Started
/// again with its patch on that device, it plays there in step from the top.
#[test]
fn a_video_cues_sound_follows_its_patch_to_another_device() {
    const RATE2: u32 = 44_100;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let patch_b = PatchId(Uuid::from_u128(902));
    let mut ws: Workspace = workspace(vec![sounding_cue(1, &movie)]);
    let mut second = ws.patches[0].clone();
    second.id = patch_b;
    ws.patches.push(second);
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE2)];
    let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 1"), (patch_b, "Fake 2")]);
    s.wait_output("Fake 2");
    assert!(s.control().engine().problems(id(1)).is_empty());
    let state = |s: &show::device::DeviceShow| s.control().engine().state(id(1));
    // The master sample device 2's frame `j` is played on, from both counters at one moment.
    let clocks = |s: &show::device::DeviceShow| {
        let local = s.control().output_mixer("Fake 2").unwrap();
        let shift = s.control().rendered() as f64
            - local.samples_rendered() as f64 * f64::from(RATE) / f64::from(RATE2);
        move |j: usize| shift + j as f64 * f64::from(RATE) / f64::from(RATE2)
    };
    // Where in its file the track heard on device 2's frame `j` is (as `sound_at`).
    let position = |s: &show::device::DeviceShow, j: usize| {
        let rise = s.device_channel("fake:2", 0)[j];
        let second = s.device_channel("fake:2", 1)[j];
        (f64::from(second) * 2048.0).round() - 1.0 + f64::from(rise) * 2.0
    };
    // Device 2's frames `from..to` play the file where the master clock is since `at`. Looked
    // at away from the whole seconds, where the resampled ramp and number step.
    let in_step = |s: &show::device::DeviceShow, at: u64, from: usize, to: usize, what: &str| {
        let master_of = clocks(s);
        let mut looked = 0;
        for j in (from..to).step_by(441) {
            let played = (master_of(j) - at as f64) / f64::from(RATE);
            if !(0.1..0.9).contains(&played.fract()) {
                continue;
            }
            let heard = position(s, j);
            assert!(
                (heard - played).abs() < 0.001,
                "{what}: device frame {j} plays {heard} s, {played} s after the start"
            );
            looked += 1;
        }
        assert!(looked > 30, "{what}: only {looked} looks");
    };

    let at = s.now();
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(samples(1.0));
    assert!(first_nonzero(&s.device_channel("fake:2", 1)).is_none());
    s.move_patch(patch_id(), "Fake 2");
    let swapped = s.device_channel("fake:1", 1).len();
    s.run(samples(1.0));
    assert_eq!(state(&s), CueState::Running);
    assert_eq!(s.control().pictures_live(), 1, "the picture stays up");
    let heard = s.device_channel("fake:2", 1);
    let first = first_nonzero(&heard).expect("heard on the second device");
    // Past the move's lead and crossfade: the first device is silent, the second in step.
    let one = s.device_channel("fake:1", 1);
    let last_one = last_nonzero(&one).unwrap();
    assert!(
        last_one < swapped + samples(0.2) as usize,
        "the first device plays on to {last_one}, the move was at {swapped}"
    );
    in_step(&s, at, first + 441, heard.len(), "after the move");
    // The moved run is still its picture's: a pause holds both, a resume plays both on.
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.5));
    assert_eq!(state(&s), CueState::Paused);
    assert_eq!(s.control().pictures_live(), 1);
    let quiet_from = s.device_channel("fake:2", 1).len() - 4_410;
    let heard = s.device_channel("fake:2", 1);
    assert!(
        heard[quiet_from..].iter().all(|x| *x == 0.0),
        "silent while paused"
    );
    s.transport(TransportAction::Resume { cue: id(1) });
    let waited = s.now() - paused;
    let resumed = s.device_channel("fake:2", 1).len();
    s.run(samples(0.6));
    assert_eq!(state(&s), CueState::Running);
    let heard = s.device_channel("fake:2", 1);
    in_step(
        &s,
        at + waited,
        resumed + 4_410,
        heard.len(),
        "after the resume",
    );
    // Both end once, at the movie's end on the master clock.
    s.run(samples(0.7));
    assert_eq!(state(&s), CueState::Idle);
    assert_eq!(s.control().pictures_live(), 0);
    assert_eq!(s.control().live_voices(), 0);
    let last = last_nonzero(&s.device_channel("fake:2", 1)).unwrap();
    let end = clocks(&s)(last + 1) - (at + waited) as f64;
    assert!(
        (end - samples(3.0) as f64).abs() <= 2.0,
        "the sound ends {end} frames after the start"
    );

    // From the top on the second device: in step throughout, and one end.
    let before = s.device_channel("fake:2", 1).len();
    let at = s.now();
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(samples(2.5));
    assert_eq!(state(&s), CueState::Running);
    assert_eq!(s.control().pictures_live(), 1);
    let heard = s.device_channel("fake:2", 1);
    in_step(&s, at, before + 4_410, heard.len(), "started there");
    s.run(samples(0.8));
    assert_eq!(state(&s), CueState::Idle);
    assert_eq!(s.control().pictures_live(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

/// The frame stage 1 shows in a show on stand-in devices (its barcode), or `None`.
fn device_shown(s: &mut show::device::DeviceShow) -> Option<u16> {
    let id = s.request_id();
    let request = Request::StageProbe {
        stage: stage_id(),
        points: vec![[0.5, 0.5]],
    };
    let replies = s.send_until(ClientMessage::Request { id, request }, |c| {
        c.stages_settled()
    });
    let outcome = replies.into_iter().find_map(|m| match m {
        ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
        _ => None,
    });
    match outcome {
        Some(Outcome::Ok(body)) => match body.data {
            Some(ResultData::StageProbe { frame, .. }) => frame,
            other => panic!("{other:?}"),
        },
        other => panic!("no answer to the probe: {other:?}"),
    }
}

/// Picture and sound are within one frame of each other now, the sound heard on the stand-in
/// device `id` (output `name`): the frame on the stage is the one whose time that sound has
/// reached on the sample the stage shows (a block ahead of the last one heard), as [`in_step`]
/// reads it for the offline driver.
fn device_in_step(s: &mut show::device::DeviceShow, name: &str, id: &str, fps: f64, what: &str) {
    let ahead = (s.now() - s.control().rendered()) as f64 / f64::from(RATE);
    let sound = device_sound(s, name, id, what) + ahead;
    let frame = device_shown(s).unwrap_or_else(|| panic!("{what}: no picture"));
    let apart = sound - f64::from(frame) / fps;
    assert!(
        (-0.001..1.0 / fps + 0.001).contains(&apart),
        "{what}: frame {frame} with the sound at {sound} s ({apart} s apart)"
    );
}

/// Where the test track heard on the stand-in device `id` (output `name`) is on the sample
/// after its last one heard, in seconds.
fn device_sound(s: &show::device::DeviceShow, name: &str, id: &str, what: &str) -> f64 {
    let rendered = s.control().output_mixer(name).unwrap().samples_rendered();
    let heard = rendered
        .checked_sub(1)
        .unwrap_or_else(|| panic!("{what}: output device {name} has rendered no block"));
    let j = usize::try_from(heard).unwrap();
    let at = |channel| *s.device_channel(id, channel).get(j).unwrap();
    let (rise, second) = (at(0), at(1));
    let second = (f64::from(second) * 2048.0).round() - 1.0;
    assert!(second >= 0.0, "{what}: no sound");
    second + f64::from(rise) * 2.0 + 1.0 / f64::from(RATE)
}

/// A paced movie (its display 500 ppm fast) whose sound moves to another device while it plays
/// (its patch put there): the moved sound goes on where the slips had taken it, and stays with
/// its picture (the cue's elapsed time) within the bound, on both devices; the picture stays
/// paced.
#[test]
fn a_paced_movies_sound_moved_to_another_device_stays_with_its_picture() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(
        dir.path(),
        "moved.mov",
        (PACED_FPS * 20, PACED_FPS),
        "pcm:2:8000"
    );
    let mut ws = workspace(vec![on_clock(sounding_cue(1, &movie), VideoClock::Video)]);
    ws.patches[0].name = "Main".into();
    paced_stage(&mut ws);
    let ws_id = ws.id;
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE)];
    let mut s = device_show_of(ws, &two, &[(patch_id(), "Fake 2")], |c| {
        let choice = DisplayChoice {
            display: "V1".into(),
            name: "Virtual V1".into(),
            width: PACED_SIZE.0,
            height: PACED_SIZE.1,
            partial: None,
        };
        c.machine
            .set_route_display(ws_id, route_n(1), Some(choice))
            .unwrap();
        let display = paced_display(PACED_FPS);
        c.stage_host = Some(test_stage_host_on(&display, &["--display-clock-by-hand"]));
    });
    s.wait_output("Fake 2");
    s.take_outbound();
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let at = s.control().rendered();
    let from = s.now() + samples(0.5 / f64::from(PACED_FPS));
    let ppm = 500.0;
    let mut refreshes = 0u64;
    let mut until = |s: &mut show::device::DeviceShow, t: f64| {
        loop {
            let next =
                from + samples((refreshes + 1) as f64 / f64::from(PACED_FPS) / (1.0 + ppm * 1e-6));
            if next > at + samples(t) {
                break;
            }
            while s.now() < next {
                s.step();
            }
            refreshes += 1;
            s.control_mut().advance_display_clock(1);
        }
    };
    // The sound on `name` against the cue's elapsed time on the sample its progress is next
    // counted at; returns the picture's distance from the audio clock. The stage host is
    // caught up first (a probe is answered after every line before it): the stand-in devices
    // run the show faster than real time without waiting for it, and on a loaded machine it
    // fell seconds of show behind, its reports then telling where the picture was seconds ago.
    let with_picture = |s: &mut show::device::DeviceShow, name: &str, dev: &str, what: &str| {
        device_shown(s);
        s.take_outbound();
        for _ in 0..8 {
            s.step();
            let mut progress: Vec<_> = s
                .take_outbound()
                .into_iter()
                .filter_map(|m| match m {
                    ServerMessage::Progress { items, .. } => {
                        items.into_iter().find(|i| i.cue == id(1))
                    }
                    _ => None,
                })
                .collect();
            if let Some(p) = progress.pop() {
                let sound = device_sound(s, name, dev, what);
                assert!(
                    (sound - p.elapsed).abs() <= paced_bound(),
                    "{what}: the sound at {sound} s, the picture at {} s",
                    p.elapsed
                );
                return p.elapsed - (s.control().rendered() - at) as f64 / f64::from(RATE);
            }
        }
        panic!("{what}: no progress");
    };
    until(&mut s, 5.0);
    let was = with_picture(&mut s, "Fake 2", "fake:2", "5 s, on the second device");
    s.move_patch(patch_id(), "Fake 1");
    for t in [6.5, 10.0, 15.0] {
        until(&mut s, t);
        let off = with_picture(
            &mut s,
            "Fake 1",
            "fake:1",
            &format!("{t} s, on the primary"),
        );
        if t == 15.0 {
            // Still paced: on by the display's clock, 5 ms in the ten seconds.
            assert!(off - was > 0.003, "still paced: {was} then {off}");
        }
    }
    let texts = s.take_outbound();
    assert!(!format!("{texts:?}").contains("video_clock_lost"));
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
}

/// Flow 7 for a cue whose patch is on a second device that is not the clock device, that
/// device's clock running 100 ppm fast against the master's (#729): ten minutes of movie, and
/// at the start, each minute and the last second the frame on the stage is the one whose time
/// the sound heard on that device has reached (less than a frame period apart). By the end the
/// device has played 60 ms more than the master clock has counted, more than a frame at 25 fps:
/// the picture follows its sound, not the master clock. The cue ends once, picture and sound.
#[test]
fn picture_and_sound_stay_within_one_frame_on_a_second_device_100_ppm_off() {
    const LENGTH: u16 = 600;
    const FPS: u16 = 25;
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "long.mov", (FPS * LENGTH, FPS), "pcm:2:8000");
    let patch_b = PatchId(Uuid::from_u128(902));
    let mut cue = sounding_cue(1, &movie);
    if let CueKind::Video { sound, .. } = &mut cue.kind {
        sound.patch = Some(patch_b);
    }
    let mut ws: Workspace = workspace(vec![cue]);
    let mut second = ws.patches[0].clone();
    second.id = patch_b;
    ws.patches.push(second);
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE)];
    let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 1"), (patch_b, "Fake 2")]);
    s.wait_output("Fake 2");
    s.fake.set_drift("fake:2", 100);
    assert!(s.control().engine().problems(id(1)).is_empty());
    let local = |s: &show::device::DeviceShow| {
        let mixer = s.control().output_mixer("Fake 2").unwrap();
        mixer.samples_rendered()
    };
    let (master0, local0) = (s.control().rendered(), local(&s));
    let at = s.now();
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let sample = |seconds: f64| at + (seconds * f64::from(RATE)).round() as u64;
    let seconds = f64::from(LENGTH);
    let mut looks = vec![0.5];
    looks.extend((60..LENGTH).step_by(60).map(|t| f64::from(t) + 0.5));
    looks.push(seconds - 0.5);
    for t in looks {
        while s.control().rendered() < sample(t) {
            s.step();
        }
        device_in_step(
            &mut s,
            "Fake 2",
            "fake:2",
            f64::from(FPS),
            &format!("{t} s"),
        );
    }
    // The disk kept up with the fast device: the sound never fell behind it.
    for name in ["Fake 1", "Fake 2"] {
        let missed = s.control().output_mixer(name).unwrap().underrun_frames();
        assert_eq!(missed, 0, "{name} underran");
    }
    // The device did run fast: 100 ppm of ten minutes is 60 ms.
    let ran = (local(&s) - local0) as f64 - (s.control().rendered() - master0) as f64;
    let ran = ran / f64::from(RATE);
    assert!((0.055..0.065).contains(&ran), "{ran} s ahead");
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    while s.control().rendered() < sample(seconds) + 4 * BLOCK {
        s.step();
    }
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().pictures_live(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

/// The stand-in host clock of [`the_picture_on_a_device_with_output_latency_shows_the_frame_heard`]:
/// moved by the test with each callback.
static HOST_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn host_ns() -> Option<u64> {
    Some(HOST_NS.load(std::sync::atomic::Ordering::Relaxed))
}

/// Flow (#933) on a device: its callbacks say their first frame reaches the output 100 ms
/// after the callback → GO on a movie: the stage shows the frame for the sample the listener
/// hears then (the last callback's first frame, 100 ms back), not the one the engine schedules
/// a block ahead. A device reporting a latency past a second has its picture put back by a
/// second only.
#[test]
fn the_picture_on_a_device_with_output_latency_shows_the_frame_heard() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let ws = workspace(vec![video_cue(1, Some(&movie))]);
    let one = [("fake:1", "Fake 1", RATE)];
    let mut s = device_video_show_with(ws, &one, &[(patch_id(), "Fake 1")], |c| {
        c.host_clock = host_ns;
    });
    let block_ns = BLOCK * 1_000_000_000 / u64::from(RATE);
    HOST_NS.store(5_000_000_000, std::sync::atomic::Ordering::Relaxed);
    s.fake.set_output_time(host_ns, 100_000_000);
    let step = |s: &mut show::device::DeviceShow| {
        HOST_NS.fetch_add(block_ns, std::sync::atomic::Ordering::Relaxed);
        s.step();
    };
    step(&mut s);
    let at = s.now();
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    for t in [0.5, 1.0, 1.5] {
        while s.control().rendered() < at + samples(t) {
            step(&mut s);
        }
        // The callback's first frame, heard 100 ms after it (the host clock stands at it).
        let heard = s.control().rendered() - BLOCK - samples(0.1);
        let played = (heard - at) as f64 / f64::from(RATE);
        let frame = device_shown(&mut s).unwrap_or_else(|| panic!("{t} s: no picture"));
        assert_eq!(frame, frame_at(played), "heard {played} s in");
    }
    // A device reporting ten seconds (a wrong figure): the picture is put back one second at
    // most, so it still shows.
    s.fake.set_output_time(host_ns, 10_000_000_000);
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    for _ in 0..(samples(0.2) / BLOCK) {
        step(&mut s);
    }
    let at = s.now();
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    while s.control().rendered() < at + samples(1.5) {
        step(&mut s);
    }
    let played = (s.now() - samples(1.0) - at) as f64 / f64::from(RATE);
    let frame = device_shown(&mut s).unwrap_or_else(|| panic!("no picture with 10 s"));
    assert_eq!(frame, frame_at(played), "{played} s in");
}

/// A second device that was away (its counter stood while the master clock ran on) is no
/// drift: a Video cue started on it once it is back is in step from its first second, its
/// picture never moved by the time the device was away.
#[test]
fn a_video_cue_on_a_second_device_back_from_a_loss_starts_in_step() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:8000");
    let patch_b = PatchId(Uuid::from_u128(902));
    let mut cue = sounding_cue(1, &movie);
    if let CueKind::Video { sound, .. } = &mut cue.kind {
        sound.patch = Some(patch_b);
    }
    let mut ws: Workspace = workspace(vec![cue]);
    let mut second = ws.patches[0].clone();
    second.id = patch_b;
    ws.patches.push(second);
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE)];
    let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 1"), (patch_b, "Fake 2")]);
    s.wait_output("Fake 2");
    s.run(samples(1.0));
    s.fake.unplug("fake:2", true);
    s.settle_devices();
    s.run(samples(1.0));
    s.fake.plug(show::device::listed("fake:2", "Fake 2", 2));
    s.wait_wall(Duration::from_secs(1), 2);
    s.wait_output("Fake 2");
    s.run(samples(0.5));
    assert!(s.control().engine().problems(id(1)).is_empty());
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let at = s.control().rendered();
    for t in [0.5, 1.5, 2.5, 3.5] {
        while s.control().rendered() < at + samples(t) {
            s.step();
        }
        device_in_step(&mut s, "Fake 2", "fake:2", 25.0, &format!("{t} s"));
    }
}

/// A Video cue whose picture has followed its fast second device's clock (30 ms ahead of the
/// master after thirty seconds at 1000 ppm) and whose patch is then moved to the primary keeps
/// that lead: its sound goes on there from where the fast device had taken it, and the picture
/// stays in step with it from the move on.
#[test]
fn a_picture_that_followed_a_fast_device_stays_with_its_sound_moved_to_the_primary() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (25 * 40, 25), "pcm:2:8000");
    let mut ws: Workspace = workspace(vec![sounding_cue(1, &movie)]);
    ws.patches[0].name = "Main".into();
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE)];
    let mut s = device_video_show(ws, &two, &[(patch_id(), "Fake 2")]);
    s.wait_output("Fake 2");
    s.fake.set_drift("fake:2", 1_000);
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let at = s.control().rendered();
    let until = |s: &mut show::device::DeviceShow, t: f64| {
        while s.control().rendered() < at + samples(t) {
            s.step();
        }
    };
    until(&mut s, 30.5);
    device_in_step(
        &mut s,
        "Fake 2",
        "fake:2",
        25.0,
        "30.5 s, on the fast device",
    );
    s.move_patch(patch_id(), "Fake 1");
    for t in [31.5, 33.5, 36.5] {
        until(&mut s, t);
        device_in_step(
            &mut s,
            "Fake 1",
            "fake:1",
            25.0,
            &format!("{t} s, on the primary"),
        );
    }
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
}

/// A Video cue's sound underran at its start (its stream's open held 0.5 s on a slow disk), so
/// its picture was put back with it; its patch is then moved to another device: the moved
/// sound goes on from where the sound was, and picture and sound stay within a frame of each
/// other there to the end.
#[test]
fn a_video_cues_sound_moved_after_an_underrun_stays_with_its_picture() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (25 * 12, 25), "pcm:2:8000");
    let mut ws: Workspace = workspace(vec![sounding_cue(1, &movie)]);
    ws.patches[0].name = "Main".into();
    let two = [("fake:1", "Fake 1", RATE), ("fake:2", "Fake 2", RATE)];
    let mut s = device_video_show_with(ws, &two, &[(patch_id(), "Fake 2")], |c| {
        c.prime_cues = 0;
        c.streamer.before_open = gated_open;
    });
    s.wait_output("Fake 2");
    gate(&movie);
    s.starved = true;
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let at = s.control().rendered();
    let until = |s: &mut show::device::DeviceShow, t: f64| {
        while s.control().rendered() < at + samples(t) {
            s.step();
        }
    };
    until(&mut s, 0.5);
    release(&movie);
    s.starved = false;
    until(&mut s, 3.5);
    let missed = s
        .control()
        .output_mixer("Fake 2")
        .unwrap()
        .underrun_frames();
    assert!(missed > samples(0.2), "the sound underran {missed} frames");
    device_in_step(&mut s, "Fake 2", "fake:2", 25.0, "3.5 s, before the move");
    s.move_patch(patch_id(), "Fake 1");
    for t in [4.5, 6.5, 9.5] {
        until(&mut s, t);
        device_in_step(&mut s, "Fake 1", "fake:1", 25.0, &format!("{t} s, moved"));
    }
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
}

/// The waveform of a Video cue with sound is that of the audio track it plays, over the
/// movie's length (the Time & Loops timeline draws it); a silent movie has none.
#[test]
fn a_video_cues_sound_has_a_waveform_and_a_silent_movie_has_none() {
    let dir = tempfile::tempdir().unwrap();
    let loud = sound_movie!(dir.path(), "loud.mov", (75, 25), "pcm:2:48000");
    let quiet = movie!(dir.path(), "quiet.mov", (50, 25));
    let mut s = video_show(vec![sounding_cue(1, &loud), video_cue(2, Some(&quiet))]);
    let ask = |s: &mut OfflineShow, n: u128| {
        let (reply, rx) = openlab_engine::control::reply_channel();
        let message = ClientMessage::Request {
            id: s.request_id(),
            request: Request::Waveform {
                cue: id(n),
                start: 0.0,
                end: 3.0,
                buckets: 3,
            },
        };
        s.deliver(openlab_engine::control::Inbox::Client { message, reply });
        rx
    };
    let mut rx = ask(&mut s, 1);
    s.settle_media();
    // The read may send growing `waveform_partial`s before its result.
    let Some(ServerMessage::Result {
        outcome: Outcome::Ok(ok),
        ..
    }) = std::iter::from_fn(|| rx.try_recv().ok())
        .find(|m| !matches!(m, ServerMessage::WaveformPartial { .. }))
    else {
        panic!("no waveform");
    };
    let Some(ResultData::Waveform(w)) = ok.data else {
        panic!("not a waveform");
    };
    assert_eq!((w.duration, w.channels.len()), (3.0, 2));
    // Channel 0 rises to a half over each second; channel 1 holds each second's number.
    assert!(
        w.channels[0]
            .max
            .iter()
            .all(|m| (16_000..16_500).contains(m))
    );
    // (a bucket's edges round outwards, so it may take in a sample of its neighbour)
    assert_eq!((w.channels[1].min[0], w.channels[1].max[2]), (16, 48));
    let mut rx = ask(&mut s, 2);
    assert!(matches!(
        rx.try_recv().ok(),
        Some(ServerMessage::Result {
            outcome: Outcome::Error(_),
            ..
        })
    ));
}

/// Flow 9 (others): a cue that ducks others turns a playing Video cue's sound down while its
/// picture plays on, and a cue that fades and stops others ends its picture and sound together.
#[test]
fn duck_others_and_fade_and_stop_others_act_on_a_video_cues_sound() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let mut ducker = cue(2, CueKind::Wait { duration: 0.5 });
    ducker.duck_others = openlab_core::DuckOthers {
        enabled: true,
        db: -6.0206,
        duration: 0.1,
    };
    let mut stopper = cue(3, CueKind::Memo);
    stopper.fade_and_stop_others = openlab_core::FadeAndStopOthers {
        enabled: true,
        scope: openlab_core::OthersScope::Peers,
        duration: 0.2,
    };
    let mut s = video_show(vec![sounding_cue(1, &movie), ducker, stopper]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    let ducked = start(&mut s, 2);
    run_to(&mut s, ducked + samples(0.3));
    let (_, second) = heard(&s);
    assert!(
        (second * 2048.0 - 0.5).abs() < 0.01,
        "ducked by half: {second}"
    );
    assert_eq!(
        on_stage(&mut s, "ducked"),
        frame_at((s.now() - at) as f64 / f64::from(RATE))
    );
    // The duck ends with the cue that asked for it.
    run_to(&mut s, ducked + samples(1.0));
    in_step(&mut s, RATE, 25.0, "after the duck");
    let stopped = start(&mut s, 3);
    run_to(&mut s, stopped + samples(0.2) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "faded and stopped");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    assert!(silent(&s, stopped + samples(0.2) + BLOCK, s.rendered()));
    assert_eq!(s.control().live_voices(), 0);
}
/// A devamp that stops its target, asked while the sound is starved: when the disk catches up
/// the picture is put back with its sound, and both play the pass under way to its end before
/// the cue stops.
#[test]
fn a_devamp_stop_asked_while_the_sound_is_starved_ends_both_after_the_whole_pass() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let looping = timed_sounding_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
    });
    let stop = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let ws = workspace(vec![looping, stop]);
    let mut s = starved_show(ws, &movie);
    let at = start(&mut s, 1);
    s.run_unsettled(samples(0.2));
    start(&mut s, 2);
    s.run_unsettled(samples(0.1));
    release(&movie);
    s.run(samples(0.25));
    let sound = in_step(&mut s, RATE, 25.0, "after the disk caught up");
    let late = (s.now() - at) as f64 / f64::from(RATE) - (sound - 0.4);
    assert!(late > 0.25, "the sound started {late} s late");
    // The pass under way ends 0.4 s after the sound really began; the cue stops there.
    let end = at + samples(0.4 + late);
    run_to(&mut s, end - samples(0.05));
    expect_state(&s, 1, CueState::Running, "the pass is not over yet");
    in_step(&mut s, RATE, 25.0, "near the end of the pass");
    run_to(&mut s, end + samples(0.1));
    expect_state(&s, 1, CueState::Idle, "stopped at the end of the pass");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.1));
    let last = last_nonzero(&s.channel(1)).unwrap() as u64;
    sound_is(
        &s,
        last - 16,
        0.798,
        "the last sound heard is the pass's end",
    );
}

/// The pre-show check's patches with no device, as (cues listed on each, patches counted as
/// problems, system problems counted).
fn preshow_patches(s: &mut OfflineShow) -> (Vec<Vec<openlab_core::CueId>>, u64, u64) {
    let request = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id: request,
        request: Request::PreshowCheck,
    });
    let report = replies
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Result {
                outcome: Outcome::Ok(body),
                ..
            } => match body.data {
                Some(ResultData::PreshowCheck(report)) => Some(report),
                _ => None,
            },
            _ => None,
        })
        .expect("a pre-show report");
    let cues = report.patches.iter().map(|p| p.cues.clone()).collect();
    (cues, report.summary.patches, report.summary.system)
}

/// A patch's device is cleared while a silent movie, a still and a movie with sound play, all
/// naming that patch: only the cue that sounds on it pauses (with its picture held); the
/// pictures with nothing to hear play on. The pre-show check lists the patch with the
/// sounding cue alone, and a patch only silent pictures name is no problem of the show.
#[test]
fn clearing_a_patchs_device_leaves_stills_and_silent_movies_playing() {
    let dir = tempfile::tempdir().unwrap();
    let quiet = movie!(dir.path(), "quiet.mov", (250, 25));
    let loud = sound_movie!(dir.path(), "loud.mov", (250, 25), "pcm:2:48000");
    let png = make(dir.path(), "card.png", "png", None);
    let mut still = still_cue(2, &png, None);
    if let CueKind::Video { sound, .. } = &mut still.kind {
        sound.patch = Some(patch_id());
    }
    let clear = |s: &mut OfflineShow| {
        let request = s.request_id();
        s.send(ClientMessage::Request {
            id: request,
            request: Request::SetPatchMapping {
                patch: patch_id(),
                mapping: None,
            },
        });
    };
    let cues = vec![sounding_cue(1, &quiet), still, sounding_cue(3, &loud)];
    let mut s = video_show(cues.clone());
    for n in 1..=3 {
        start(&mut s, n);
    }
    s.run(samples(0.5));
    clear(&mut s);
    s.run(samples(0.3));
    expect_state(&s, 1, CueState::Running, "a silent movie");
    expect_state(&s, 2, CueState::Running, "a still");
    expect_state(&s, 3, CueState::Paused, "a movie that sounds on the patch");
    assert_eq!(s.control().pictures_live(), 3);
    assert_eq!(problems(&s, 1), vec![]);
    assert_eq!(problems(&s, 2), vec![]);
    // The patch, and its notice that it has no device, are problems of this show.
    assert_eq!(preshow_patches(&mut s), (vec![vec![id(3)]], 1, 1));

    // With silent pictures alone the patch is listed, with no cue on it, and not counted; its
    // lack of a device is no system problem either.
    let mut s = video_show(cues.into_iter().take(2).collect());
    clear(&mut s);
    s.run(BLOCK);
    assert_eq!(preshow_patches(&mut s), (vec![vec![]], 0, 0));
}

/// A Video cue with sound and hold at end stays up when the report of its voice's end was
/// lost (the control thread held off while other cues' events fill the mixer's queue): the
/// voice's end is made up for, but the cue's end is its picture's to tell.
#[test]
fn a_held_video_cue_stays_up_when_its_voices_end_report_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let looping = wav(&dc(800, 0.25));
    let mut cues: Vec<Cue> = (11..=20)
        .map(|n| with_slices(audio(n, &looping, 0), &[(secs(400), 0)], 1))
        .collect();
    cues.push(timed_sounding_cue(2, &movie, |t| {
        t.end_time = Some(9.0);
        t.hold_at_end = true;
    }));
    let mut s = video_show(cues);
    for n in 11..=20 {
        start(&mut s, n);
    }
    let at = start(&mut s, 2);
    s.run(BLOCK * 12);
    let until = at + samples(9.3);
    let now = s.rendered();
    s.render_only(until - now);
    assert!(s.control().mixer().dropped_events() > 0);
    s.run(samples(1.0));
    expect_state(&s, 2, CueState::Running, "held at its end");
    assert_eq!(shown(&mut s), Some(224));
    assert_eq!(s.control().live_voices(), 10, "its own voice is gone");
}

/// An old QuickTime movie (no file-type box) with sound has no problem, and plays picture
/// and sound in step from a load to time (a seek in the track) to its end.
#[test]
fn an_old_quicktime_movie_without_a_file_type_box_plays_its_sound() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (75, 25), "pcm:2:48000");
    let old = without_file_type(&movie, &dir.path().join("old.mov"));
    let mut s = video_show(vec![sounding_cue(1, &old)]);
    assert_eq!(problems(&s, 1), vec![]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    let sound = in_step(&mut s, RATE, 25.0, "from the top");
    assert!((sound - 0.5).abs() < 0.02, "{sound}");
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK * 2);
    s.transport(TransportAction::Load {
        cue: id(1),
        at: 2.0,
    });
    s.run(BLOCK);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    let sound = in_step(&mut s, RATE, 25.0, "from a load to time");
    assert!((sound - 2.5).abs() < 0.02, "{sound}");
    run_to(&mut s, at + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
}

// ---------------------------------------------------------------------------------------------
// Fade cues on a Video cue's picture (VID-05; QLab 5 manual pp. 241-247). The stage reads back
// the test card's red quadrant: its red channel is the picture's opacity over the black stage.

/// A Fade of cue `target` over `seconds` with `curve` in `mode`, its picture values as `set`
/// ticks them; no levels.
fn picture_fade(
    n: u128,
    target: u128,
    seconds: f64,
    curve: openlab_core::FadeCurve,
    mode: openlab_core::FadeMode,
    set: impl FnOnce(&mut openlab_core::FadeGeometry),
) -> Cue {
    let mut geometry = openlab_core::FadeGeometry::default();
    set(&mut geometry);
    cue(
        n,
        CueKind::Fade {
            effects: Default::default(),
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: seconds,
            curve: openlab_core::FadeCueCurve::like(curve),
            levels: openlab_core::FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: None,
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: false,
            mode,
            geometry: Box::new(geometry),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
        },
    )
}

/// A linear absolute Fade of cue 1's opacity to `to` over `seconds`.
fn opacity_fade(n: u128, seconds: f64, to: f64) -> Cue {
    picture_fade(
        n,
        1,
        seconds,
        openlab_core::FadeCurve::Linear,
        openlab_core::FadeMode::Absolute,
        |g| {
            g.fade_opacity = true;
            g.opacity = to;
        },
    )
}

/// Where the test card is red, and yellow.
const CARD_RED: [f32; 2] = [0.25, 0.3];
const CARD_YELLOW: [f32; 2] = [0.75, 0.8];

/// The picture's opacity as the stage shows it: the card's red quadrant's red over black.
fn opacity_on_stage(s: &mut OfflineShow) -> f64 {
    f64::from(colour(s, CARD_RED)[0]) / 255.0
}

/// The colour the stage shows at `point`.
fn colour(s: &mut OfflineShow, point: [f32; 2]) -> [u8; 4] {
    colours(s, &[point]).first().copied().unwrap()
}

/// Checks the stage shows the picture at `want` opacity (within `within`), saying `what`.
fn opacity_is(s: &mut OfflineShow, want: f64, within: f64, what: &str) {
    opacity_of(s, 1.0, want, within, what);
}

/// As [`opacity_is`] for a picture whose red is `full` at full opacity (a movie's red after
/// encoding is not quite the card's).
fn opacity_of(s: &mut OfflineShow, full: f64, want: f64, within: f64, what: &str) {
    let got = opacity_on_stage(s) / full;
    assert!(
        (got - want).abs() <= within,
        "{what}: opacity {got:.3} on stage, not {want:.3}\n{}",
        seen(s)
    );
}

/// The opacity an S-curve fade from 1 to 0 has `t` of the way through: the rising curve
/// traced backwards (the cue engine's `ramp_value`).
fn s_curve_down(t: f64) -> f64 {
    openlab_core::ramp_value(
        1.0,
        0.0,
        (t * 1e6) as u64,
        1_000_000,
        openlab_core::FadeCurve::SCurve,
    )
}

/// Flow: a Fade with opacity 0 ticked, 3 s, S-curve → GO while the video plays → the picture
/// fades to nothing over 3 s along the curve; the unticked position and scale do not move it
/// (the yellow quadrant stays where it was, as dim as the red); the movie plays on.
#[test]
fn fade_with_opacity_0_ticked_go_while_the_video_plays_fades_the_picture_to_nothing_along_its_curve()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (200, 25));
    let fade = picture_fade(
        2,
        1,
        3.0,
        openlab_core::FadeCurve::SCurve,
        openlab_core::FadeMode::Absolute,
        |g| {
            g.fade_opacity = true;
            g.opacity = 0.0;
            g.translation = openlab_core::Pair { x: 900.0, y: 0.0 };
            g.scale = openlab_core::Pair { x: 0.25, y: 0.25 };
        },
    );
    let mut s = video_show(vec![video_cue(1, Some(&movie)), fade]);
    assert_eq!(problems(&s, 2), vec![]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    // A movie's colours are near the card's after encoding: measured before the fade.
    let full = opacity_on_stage(&mut s);
    let yellow = colour(&mut s, CARD_YELLOW);
    assert!(
        full > 0.8 && yellow[0] > 200 && yellow[1] > 200,
        "{full} {yellow:?}"
    );
    let faded = start(&mut s, 2);
    for t in [0.25, 0.5, 0.75] {
        run_to(&mut s, faded + samples(3.0 * t));
        let want = s_curve_down(t);
        opacity_of(&mut s, full, want, 0.03, &format!("{t} of the way"));
        let y = colour(&mut s, CARD_YELLOW);
        let near = |now: u8, was: u8| (f64::from(now) - f64::from(was) * want).abs() <= 8.0;
        assert!(
            near(y[0], yellow[0]) && near(y[1], yellow[1]),
            "the yellow quadrant is where it was, as faded: {y:?} from {yellow:?}"
        );
        expect_state(&s, 1, CueState::Fading, "the movie plays on as it fades");
    }
    run_to(&mut s, faded + samples(3.0) + BLOCK);
    assert_eq!(
        colours(&mut s, &[CARD_RED, CARD_YELLOW]),
        vec![BLACK, BLACK]
    );
    expect_state(&s, 1, CueState::Running, "faded out, still running");
    expect_state(&s, 2, CueState::Idle, "");
}

/// Flow: "Stop target when done" → the video cue stops at the end of the fade and its
/// picture leaves the stage.
#[test]
fn stop_target_when_done_stops_the_video_at_the_end_of_the_fade_and_its_picture_leaves_the_stage() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut fade = opacity_fade(2, 1.0, 0.5);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = true;
    }
    let mut s = video_show(vec![still_cue(1, &png, None), fade]);
    start(&mut s, 1);
    s.run(samples(0.2));
    let faded = start(&mut s, 2);
    run_to(&mut s, faded + samples(0.5));
    opacity_is(&mut s, 0.75, 0.02, "half way down to 50 %");
    expect_state(&s, 1, CueState::Fading, "");
    run_to(&mut s, faded + samples(1.0) + BLOCK);
    expect_state(&s, 1, CueState::Idle, "stopped by the Fade");
    expect_state(&s, 2, CueState::Idle, "");
    assert_eq!(
        colours(&mut s, &[CARD_RED]),
        vec![BLACK],
        "gone from the stage"
    );
}

/// Flow: absolute and relative mode apply to geometry as to levels. An absolute Fade ends the
/// picture where it says; a relative one adds its position to where the picture is now (and
/// multiplies its opacity), so running it twice moves it twice.
#[test]
fn absolute_and_relative_fades_end_at_or_move_by_their_values_from_where_the_picture_is() {
    let dir = tempfile::tempdir().unwrap();
    // 400 x 100, bands of 100 px (red, green, blue, yellow), drawn at its own size in the
    // middle: x 760 to 1160, y 490 to 590.
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let custom = VideoGeometry {
        fill_stage: false,
        opacity: 0.8,
        ..VideoGeometry::default()
    };
    let relative = picture_fade(
        2,
        1,
        0.5,
        openlab_core::FadeCurve::Linear,
        openlab_core::FadeMode::Relative,
        |g| {
            g.fade_translation = true;
            g.translation = openlab_core::Pair { x: 300.0, y: 0.0 };
            g.fade_opacity = true;
            g.opacity = 0.5;
        },
    );
    let absolute = picture_fade(
        3,
        1,
        0.5,
        openlab_core::FadeCurve::Linear,
        openlab_core::FadeMode::Absolute,
        |g| {
            g.fade_translation = true;
            g.translation = openlab_core::Pair { x: -500.0, y: 0.0 };
            g.fade_opacity = true;
            g.opacity = 1.0;
        },
    );
    let mut s = video_show(vec![placed_still(1, &wide, custom), relative, absolute]);
    start(&mut s, 1);
    s.run(samples(0.2));
    let x = |px: f32| px / 1920.0;
    let mid = 540.0 / 1080.0;
    let red_at = |s: &mut OfflineShow, px: f32| colour(s, [x(px), mid])[0];
    // 80 %: red 204 at its first band.
    assert!(red_at(&mut s, 810.0).abs_diff(204) <= 2);
    // Relative: 300 px right and times 0.5 (40 %), from where it is.
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(0.5) + BLOCK);
    assert_eq!(red_at(&mut s, 810.0), 0, "moved off its first place");
    assert!(
        red_at(&mut s, 1110.0).abs_diff(102) <= 2,
        "at 40 % 300 px on"
    );
    // Again: another 300 px and 20 %.
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(0.5) + BLOCK);
    assert!(
        red_at(&mut s, 1410.0).abs_diff(51) <= 2,
        "at 20 % 600 px on"
    );
    // Absolute: to 500 px left of the middle at full opacity, wherever it was.
    let at = start(&mut s, 3);
    run_to(&mut s, at + samples(0.25));
    // Half way: x from 600 to -500 is 50 px right of the middle; opacity 0.6.
    assert!(red_at(&mut s, 810.0 + 50.0).abs_diff(153) <= 3, "half way");
    run_to(&mut s, at + samples(0.5) + BLOCK);
    assert_eq!(red_at(&mut s, 310.0), 255);
    expect_state(&s, 1, CueState::Running, "");
}

/// Flow: two Fades on the same value of one cue → the later one takes it over from where the
/// first had it (no jump); the first moves it no more, and ending it changes nothing.
#[test]
fn two_fades_on_one_value_the_later_takes_it_over_from_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![
        still_cue(1, &png, None),
        opacity_fade(2, 4.0, 0.0),
        opacity_fade(3, 1.0, 1.0),
    ]);
    start(&mut s, 1);
    s.run(samples(0.2));
    let first = start(&mut s, 2);
    run_to(&mut s, first + samples(1.0));
    opacity_is(&mut s, 0.75, 0.02, "the first fade a quarter way down");
    let second = start(&mut s, 3);
    opacity_is(
        &mut s,
        0.75,
        0.02,
        "the second starts where the first had it",
    );
    run_to(&mut s, second + samples(0.5));
    opacity_is(&mut s, 0.875, 0.02, "half way back up");
    run_to(&mut s, second + samples(1.0) + BLOCK);
    opacity_is(&mut s, 1.0, 0.0, "up");
    // The first runs on to its end and moves nothing.
    run_to(&mut s, first + samples(4.0) + BLOCK);
    expect_state(&s, 2, CueState::Idle, "");
    opacity_is(&mut s, 1.0, 0.0, "the first no longer moves it");
}

/// Flow: a Fade started while its target is not running does nothing and raises no warning
/// the operator sees: it runs its time; the picture started after it is untouched.
#[test]
fn a_fade_started_while_its_target_is_not_running_does_nothing_and_raises_no_warning() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![still_cue(1, &png, None), opacity_fade(2, 0.5, 0.0)]);
    notices(&mut s);
    let logged = s.control().show_log().tail(usize::MAX).len();
    let at = start(&mut s, 2);
    expect_state(&s, 2, CueState::Running, "it runs its time");
    assert_eq!(colours(&mut s, &[CARD_RED]), vec![BLACK]);
    run_to(&mut s, at + samples(0.5) + BLOCK);
    expect_state(&s, 2, CueState::Idle, "");
    start(&mut s, 1);
    s.run(samples(0.2));
    opacity_is(&mut s, 1.0, 0.0, "the picture is untouched");
    assert_eq!(notices(&mut s), Vec::<String>::new());
    assert!(
        s.control()
            .show_log()
            .tail(usize::MAX)
            .iter()
            .skip(logged)
            .all(|e| !matches!(
                e.level,
                openlab_core::protocol::LogLevel::Warn | openlab_core::protocol::LogLevel::Error
            )),
        "nothing warned: {}",
        seen(&s)
    );
}

/// Flow: pause and resume mid-fade → the fade holds and continues; panic mid-fade → picture
/// and sound fade out from where they are. A movie with sound, its opacity and main level faded
/// by one Fade.
#[test]
fn pause_and_resume_mid_fade_hold_and_continue_and_panic_fades_picture_and_sound_out_from_where_they_are()
 {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (250, 25), "pcm:2:48000");
    let mut fade = opacity_fade(2, 2.0, 0.0);
    if let CueKind::Fade { levels, .. } = &mut fade.kind {
        levels.master_db = Some(-120.0);
    }
    let mut ws: Workspace = workspace(vec![sounding_cue(1, &movie), fade]);
    ws.settings.panic_duration = 1.0;
    let mut s = video_show_of(ws);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    let full = opacity_on_stage(&mut s);
    let faded = start(&mut s, 2);
    run_to(&mut s, faded + samples(0.5));
    opacity_of(&mut s, full, 0.75, 0.03, "a quarter way down");
    s.transport(TransportAction::PauseAll);
    s.run(samples(1.0));
    opacity_of(&mut s, full, 0.75, 0.03, "held while paused");
    expect_state(&s, 2, CueState::Paused, "");
    s.transport(TransportAction::ResumeAll);
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.5));
    opacity_of(&mut s, full, 0.5, 0.03, "carries on from where it held");
    let (_, before) = heard(&s);
    assert!(before > 0.0, "the sound plays on, faded part way");
    // Panic: both fade out from where they are over the panic time, and are gone after it.
    s.transport(TransportAction::PANIC);
    let panic = s.now();
    run_to(&mut s, panic + samples(0.5));
    let half = opacity_on_stage(&mut s) / full;
    assert!(
        half > 0.15 && half < 0.35,
        "half way out from 0.5: {half}\n{}",
        seen(&s)
    );
    let (_, mid) = heard(&s);
    assert!(
        mid.abs() < before.abs() && mid != 0.0,
        "the sound on its way out: {mid}"
    );
    run_to(&mut s, panic + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "");
    assert_eq!(colours(&mut s, &[CARD_RED]), vec![BLACK]);
    assert!(silent(&s, s.rendered() - BLOCK, s.rendered()));
}

/// A stage host relaunched while a Fade moves the picture draws it where the Fade has it and
/// carries on to the Fade's end.
#[test]
fn a_stage_host_relaunched_mid_fade_draws_the_picture_where_the_fade_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = video_show(vec![still_cue(1, &png, None), opacity_fade(2, 4.0, 0.0)]);
    start(&mut s, 1);
    s.run(samples(0.2));
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(1.0));
    kill_stage_host(&mut s);
    run_to(&mut s, at + samples(2.0));
    opacity_is(&mut s, 0.5, 0.02, "half way, after the relaunch");
    run_to(&mut s, at + samples(4.0) + BLOCK);
    assert_eq!(colours(&mut s, &[CARD_RED]), vec![BLACK]);
}

/// An edit of the Video cue's opacity while a Fade moves it takes the value over at once (the
/// operator wins, as with a level) and the Fade, set to stop its target, does not stop it.
#[test]
fn an_edit_of_the_value_a_fade_moves_takes_it_over_and_the_target_plays_on() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut fade = opacity_fade(2, 2.0, 0.0);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = true;
    }
    let mut s = video_show(vec![still_cue(1, &png, None), fade]);
    start(&mut s, 1);
    s.run(samples(0.2));
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(0.5));
    assert!(set_fields(&mut s, 1, serde_json::json!({"opacity": 0.4})));
    s.run(samples(0.1));
    opacity_is(&mut s, 0.4, 0.02, "the edited value");
    run_to(&mut s, at + samples(2.0) + BLOCK);
    opacity_is(&mut s, 0.4, 0.02, "the Fade moves it no more");
    expect_state(&s, 1, CueState::Running, "not stopped");
    // Every later edit of it is drawn too.
    assert!(set_fields(&mut s, 1, serde_json::json!({"opacity": 0.9})));
    s.run(samples(0.1));
    opacity_is(&mut s, 0.9, 0.02, "a second edit");
}

/// A Fade of a Video cue whose start waits for its file's probe reaches the picture when it
/// plays: it is drawn where the Fade has it by then.
#[test]
fn a_fade_of_a_video_waiting_for_its_probe_reaches_the_picture_when_it_plays() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = gated_video_show(vec![still_cue(1, &png, None), opacity_fade(2, 0.5, 0.25)]);
    let other = make(dir.path(), "other.png", "png", None);
    GATED.lock().unwrap().push(other.clone());
    set_media(&mut s, 1, &other);
    s.run(BLOCK);
    start(&mut s, 1);
    s.run(BLOCK);
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(0.5) + BLOCK);
    release_probe(&other);
    assert!(s.wait_for(|c| c.pictures_opened() == 1));
    s.run(samples(0.2));
    opacity_is(&mut s, 0.25, 0.02, "drawn where the Fade left it");
}

/// A seek of an idle Video cue (a click in its timeline) loads it at that point of its file and
/// tells clients where it stands; GO then starts the picture on that frame.
#[test]
fn a_seek_loads_an_idle_video_cue_at_the_point_and_go_starts_there() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 2.0,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Loaded, "");
    assert_eq!(shown(&mut s), None, "a loaded picture is not shown");
    // The loaded cue's place in its file is told, once its progress is.
    s.run(samples(0.3));
    let told = progress_of(&mut s, 1).expect("a loaded cue's position is told");
    assert!(told.2.is_some_and(|p| near(p, 2.0)), "{told:?}");
    // Nothing more is sent for a cue that stands loaded, until a client asks for the snapshot
    // (a client that joins late knows the place only from the next pass).
    s.run(samples(0.3));
    assert!(progress_of(&mut s, 1).is_none(), "told once");
    let id = s.request_id();
    s.send(ClientMessage::Request {
        id,
        request: Request::Snapshot,
    });
    s.run(samples(0.3));
    let again = progress_of(&mut s, 1).expect("told again after a snapshot");
    assert!(again.2.is_some_and(|p| near(p, 2.0)), "{again:?}");
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(50));
}

/// A seek of a playing movie jumps there without stopping the cue and plays on in step; its
/// progress goes on from the point and its end moves with it.
#[test]
fn a_seek_moves_a_playing_movie_and_a_paused_one_stays_paused_until_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let mut s = video_show(vec![video_cue(1, Some(&movie))]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 2.0,
    });
    let moved = s.now();
    expect_state(&s, 1, CueState::Running, "no stop");
    run_to(&mut s, moved + samples(0.5));
    let frame = on_stage(&mut s, "a frame after the seek");
    assert!(
        frame.abs_diff(frame_at(2.5)) <= 2,
        "{frame} half a second after 2 s"
    );
    let (elapsed, remaining, position) =
        progress_at(&mut s, 1, moved + samples(1.0)).expect("progress after the seek");
    assert!(near(elapsed, 3.0), "{elapsed}");
    assert!(near(remaining.unwrap(), 1.0), "{remaining:?}");
    assert!(near(position.unwrap(), 3.0), "{position:?}");
    // Paused, then moved: held on the frame there, and the resume plays on from it.
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Paused, "");
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 1.0,
    });
    s.run(samples(0.5));
    expect_state(&s, 1, CueState::Paused, "still paused");
    assert_eq!(shown(&mut s), Some(25), "held on the frame at 1 s");
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.5));
    let now = on_stage(&mut s, "playing again");
    assert!(
        now.abs_diff(frame_at(1.5)) <= 2,
        "{now} half a second on from 1 s"
    );
    // 3 s of movie were left at 1 s: it ends there, not where the first run would have.
    run_to(&mut s, resumed + samples(2.9));
    expect_state(&s, 1, CueState::Running, "still playing");
    run_to(&mut s, resumed + samples(3.1));
    expect_state(&s, 1, CueState::Idle, "ended after the rest of the movie");
}

/// A seek counts the file's time through the cue's plan: with a start trim the picture plays on
/// from the point (the trim is not played again), and a point before the trim goes to the trim.
#[test]
fn a_seek_in_a_trimmed_movie_goes_to_that_frame_and_a_point_before_the_trim_to_the_trim() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (100, 25));
    let mut trimmed = video_cue(1, Some(&movie));
    if let CueKind::Video { timing, .. } = &mut trimmed.kind {
        timing.start_time = 1.0;
        timing.end_time = Some(3.0);
    }
    let mut s = video_show(vec![trimmed]);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 2.0,
    });
    s.run(BLOCK);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(shown(&mut s), Some(50), "the frame at 2 s of the file");
    // Left running; 1 s of the trimmed range is left when it started there.
    run_to(&mut s, at + samples(0.9));
    expect_state(&s, 1, CueState::Running, "");
    run_to(&mut s, at + samples(1.1));
    expect_state(&s, 1, CueState::Idle, "ended at the end trim");
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: 0.2,
    });
    s.run(BLOCK);
    expect_state(&s, 1, CueState::Loaded, "loaded at the trim");
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.02));
    assert_eq!(
        shown(&mut s),
        Some(25),
        "a point before the trim loads at the trim"
    );
}

/// A seek of cue `n` to `position` seconds of its file (a click in its timeline).
fn seek(s: &mut OfflineShow, n: u128, position: f64) {
    s.transport(TransportAction::Seek {
        cue: id(n),
        position,
    });
}

/// A seek of a playing movie with sound moves picture and sound to the point together, and
/// they play on in step; paused, both stay held and the resume plays both on from the point;
/// both end together with nothing heard after.
#[test]
fn a_seek_moves_picture_and_sound_together_playing_and_paused() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let mut s = video_show(vec![sounding_cue(1, &movie)]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    seek(&mut s, 1, 2.0);
    let moved = s.now();
    run_to(&mut s, moved + samples(0.5));
    let sound = in_step(&mut s, RATE, 25.0, "after the seek");
    assert!((sound - 2.5).abs() < 0.03, "the sound at {sound} s");
    s.transport(TransportAction::Pause { cue: id(1) });
    let paused = s.now();
    s.run(samples(0.2));
    seek(&mut s, 1, 1.0);
    s.run(samples(0.3));
    expect_state(&s, 1, CueState::Paused, "still paused");
    assert_eq!(shown(&mut s), Some(25), "held on the frame at 1 s");
    assert!(
        silent(&s, paused + samples(0.01), s.rendered()),
        "both held"
    );
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.5));
    let sound = in_step(&mut s, RATE, 25.0, "after the resume");
    assert!((sound - 1.5).abs() < 0.03, "the sound at {sound} s");
    let end = resumed + samples(3.0);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "the rest of the movie played");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.2));
    assert!(
        silent(&s, end + samples(0.02), s.rendered()),
        "nothing after the end"
    );
    assert_eq!(s.stalls(), 0);
}

/// A slice that loops until devamped between two that play once: a seek of the playing cue to a
/// point past the loop goes to the end of the loop's first pass, and picture and sound loop on
/// together until a devamp, then play the last slice together and end together.
#[test]
fn a_seek_past_a_loop_until_devamped_loops_picture_and_sound_together() {
    use openlab_core::{PlayCount, SliceMarker};
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    // 0–0.4 s once, 0.4–1.2 s until devamped, 1.2–4 s once.
    let looped = timed_sounding_cue(1, &movie, |t| {
        t.slices = vec![
            SliceMarker {
                time: 0.4,
                play_count: PlayCount::ONCE,
            },
            SliceMarker {
                time: 1.2,
                play_count: PlayCount::Endless,
            },
        ];
    });
    let mut s = video_show(vec![looped, devamp_cue(2)]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.2));
    seek(&mut s, 1, 3.0);
    let moved = s.now();
    run_to(&mut s, moved + samples(0.3));
    let sound = in_step(&mut s, RATE, 25.0, "after the seek");
    assert!(
        (sound - 0.7).abs() < 0.03,
        "in the loop: the sound at {sound} s"
    );
    // Over two seams of the loop, both still in it.
    for pass in 1..=2 {
        run_to(&mut s, moved + samples(0.3 + 0.8 * f64::from(pass)));
        let sound = in_step(&mut s, RATE, 25.0, "looping on");
        assert!(
            (sound - 0.7).abs() < 0.03,
            "pass {pass}: the sound at {sound} s"
        );
    }
    expect_state(&s, 1, CueState::Running, "looping");
    // The devamp leaves the loop at the end of the pass under way (the third: moved + 2.4 s).
    start(&mut s, 2);
    let leaves = moved + samples(2.4);
    run_to(&mut s, leaves + samples(0.3));
    let sound = in_step(&mut s, RATE, 25.0, "after the devamp");
    assert!((sound - 1.5).abs() < 0.03, "the sound at {sound} s");
    let end = leaves + samples(2.8);
    run_to(&mut s, end - samples(0.1));
    in_step(&mut s, RATE, 25.0, "near the end");
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended after the last slice");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.2));
    assert!(
        silent(&s, end + samples(0.02), s.rendered()),
        "nothing after the end"
    );
}

/// The last slice plays twice; a seek past the end trim goes to the end of its first play, as an
/// Audio cue's does: picture and sound play the pass left together and end together, with
/// nothing heard after.
#[test]
fn a_seek_past_the_end_trim_plays_the_passes_left_and_ends_picture_sound_and_cue_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let twice = timed_sounding_cue(1, &movie, |t| {
        t.end_time = Some(2.0);
        t.last_slice_play_count = 2.into();
    });
    let mut s = video_show(vec![twice]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    seek(&mut s, 1, 3.0);
    let moved = s.now();
    run_to(&mut s, moved + samples(0.3));
    let sound = in_step(&mut s, RATE, 25.0, "in the pass left");
    assert!((sound - 0.3).abs() < 0.03, "the sound at {sound} s");
    run_to(&mut s, moved + samples(1.9));
    expect_state(&s, 1, CueState::Running, "the pass left still playing");
    let end = moved + samples(2.0);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended after the pass left");
    assert_eq!(shown(&mut s), None);
    s.run(samples(2.5));
    assert!(
        silent(&s, end + samples(0.02), s.rendered()),
        "nothing heard after the cue ended"
    );
    assert_eq!(s.control().live_voices(), 0);
}

/// A movie with sound holding its last frame (its sound has ended): a seek plays picture and
/// sound from the point together, and they hold at the end again.
#[test]
fn a_seek_of_a_movie_held_at_its_end_plays_picture_and_sound_from_the_point() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let held = timed_sounding_cue(1, &movie, |t| {
        t.end_time = Some(1.2);
        t.hold_at_end = true;
    });
    let mut s = video_show(vec![held]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(2.0));
    expect_state(&s, 1, CueState::Running, "held at its end");
    assert_eq!(s.control().live_voices(), 0, "its sound has ended");
    seek(&mut s, 1, 0.5);
    let moved = s.now();
    run_to(&mut s, moved + samples(0.3));
    let sound = in_step(&mut s, RATE, 25.0, "after the seek");
    assert!((sound - 0.8).abs() < 0.03, "the sound at {sound} s");
    run_to(&mut s, moved + samples(1.2));
    expect_state(&s, 1, CueState::Running, "held at its end again");
    assert_eq!(shown(&mut s), Some(29));
    assert!(
        silent(&s, moved + samples(0.72), s.rendered()),
        "no sound after the end"
    );
    // Paused there, then moved: both held at the point until the resume plays both on.
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(BLOCK);
    seek(&mut s, 1, 0.4);
    let paused = s.now();
    s.run(samples(0.3));
    expect_state(&s, 1, CueState::Paused, "still paused");
    assert_eq!(shown(&mut s), Some(10), "held on the frame at 0.4 s");
    assert!(
        silent(&s, paused, s.rendered()),
        "nothing heard while paused"
    );
    s.transport(TransportAction::Resume { cue: id(1) });
    let resumed = s.now();
    run_to(&mut s, resumed + samples(0.3));
    let sound = in_step(&mut s, RATE, 25.0, "after the resume");
    assert!((sound - 0.7).abs() < 0.03, "the sound at {sound} s");
}

/// A start held by its file's probe plays late; a seek then goes to the point clicked, not
/// that much before it, and picture and sound play on from it in step and end with the rest.
#[test]
fn a_seek_after_a_late_start_goes_to_the_point_clicked() {
    let dir = tempfile::tempdir().unwrap();
    let silent_movie = movie!(dir.path(), "a.mov", (50, 25));
    let movie = sound_movie!(dir.path(), "b.mov", (100, 25), "pcm:2:48000");
    let mut s = gated_video_show(vec![sounding_cue(1, &silent_movie)]);
    GATED.lock().unwrap().push(movie.clone());
    set_media(&mut s, 1, &movie);
    let at = go(&mut s);
    s.run(samples(0.5));
    release_probe(&movie);
    s.settle_media();
    let released = s.now();
    assert!(released >= at + samples(0.5));
    run_to(&mut s, released + samples(0.3));
    seek(&mut s, 1, 2.0);
    let moved = s.now();
    run_to(&mut s, moved + samples(0.4));
    let sound = in_step(&mut s, RATE, 25.0, "after the seek");
    assert!(
        (sound - 2.4).abs() < 0.03,
        "the sound at {sound} s, not before the point"
    );
    // 2 s were left at the point.
    run_to(&mut s, moved + samples(1.9));
    expect_state(&s, 1, CueState::Running, "the rest still playing");
    run_to(&mut s, moved + samples(2.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended after the rest");
    assert_eq!(shown(&mut s), None);
}

/// A loop until devamped over 0.4–0.8 s, then 0.8–1.2 s once; a devamp is pending when a seek
/// moves the cue back into the loop's first pass: picture and sound leave the loop together at
/// the end of that pass, play the slice after it and end together.
#[test]
fn a_seek_with_a_devamp_pending_leaves_the_loop_with_picture_and_sound_together() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let looping = timed_sounding_cue(1, &movie, |t| {
        t.start_time = 0.4;
        t.end_time = Some(1.2);
        t.slices = vec![openlab_core::SliceMarker {
            time: 0.8,
            play_count: 0.into(),
        }];
    });
    let mut s = video_show(vec![looping, devamp_cue(2)]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(1.0));
    start(&mut s, 2); // pending until 1.2 s
    run_to(&mut s, at + samples(1.05));
    seek(&mut s, 1, 0.5);
    let moved = s.now();
    let leaves = moved + samples(0.3);
    run_to(&mut s, leaves - samples(0.1));
    let sound = in_step(&mut s, RATE, 25.0, "in the pass after the seek");
    assert!((sound - 0.7).abs() < 0.03, "the sound at {sound} s");
    run_to(&mut s, leaves + samples(0.2));
    let sound = in_step(&mut s, RATE, 25.0, "after the loop");
    assert!((sound - 1.0).abs() < 0.03, "the sound at {sound} s");
    let end = leaves + samples(0.4);
    run_to(&mut s, end + 2 * BLOCK);
    expect_state(
        &s,
        1,
        CueState::Idle,
        "ended after the slice after the loop",
    );
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.2));
    assert!(
        silent(&s, end + samples(0.02), s.rendered()),
        "nothing after the end"
    );
}

/// A seek whose new point's stream is slow to open (held for 0.15 s, inside the wait for it):
/// the old sound plays on meanwhile, and once the moved sound swaps in the picture is put back
/// to meet it, so the two play on together from the point.
#[test]
fn a_seek_whose_sound_is_slow_to_open_keeps_picture_and_sound_together_after_the_swap() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (100, 25), "pcm:2:48000");
    let ws = workspace(vec![sounding_cue(1, &movie)]);
    let mut s = video_show_config(
        ws,
        &[],
        |_| {},
        |c| {
            c.prime_cues = 0;
            c.streamer.before_open = gated_open;
        },
    );
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    gate(&movie);
    seek(&mut s, 1, 2.0);
    let moved = s.now();
    s.run_unsettled(samples(0.15));
    release(&movie);
    run_to(&mut s, moved + samples(0.6));
    let sound = in_step(&mut s, RATE, 25.0, "after the swap");
    assert!((sound - 2.45).abs() < 0.05, "the sound at {sound} s");
    // The end moved with them: the rest (2 s) from the swap.
    run_to(&mut s, moved + samples(2.05));
    expect_state(&s, 1, CueState::Running, "still playing");
    run_to(&mut s, moved + samples(2.4));
    expect_state(&s, 1, CueState::Idle, "ended with its sound");
    assert_eq!(shown(&mut s), None);
}

/// A seek while a stop fades past the end of the range is ignored: picture, sound and cue still
/// end together with the range, nothing heard after. A seek in a pre-wait starts picture and
/// sound at the point together at once.
#[test]
fn a_seek_while_stopping_is_ignored_and_one_in_a_pre_wait_starts_picture_and_sound_there() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "clip.mov", (50, 25), "pcm:2:48000");
    let mut waits = timed_sounding_cue(2, &movie, |_| {});
    waits.pre_wait = 5.0;
    let mut s = video_show(vec![
        timed_sounding_cue(1, &movie, |t| t.end_time = Some(1.2)),
        waits,
    ]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.9));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: Some(openlab_core::FadeSpec {
            duration: 1.0,
            curve: openlab_core::FadeCurve::Linear,
        }),
    });
    s.run(BLOCK);
    s.take_outbound();
    seek(&mut s, 1, 0.2);
    s.run(BLOCK);
    assert_eq!(
        warnings(&s.take_outbound()),
        vec![],
        "a stopping cue says nothing"
    );
    let ends = at + samples(1.2);
    run_to(&mut s, ends + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended with the range");
    assert_eq!(shown(&mut s), None);
    s.run(samples(0.3));
    assert!(
        silent(&s, ends + 8, s.rendered()),
        "nothing after the range"
    );

    start(&mut s, 2);
    s.run(samples(0.5));
    expect_state(&s, 2, CueState::PreWaiting, "");
    seek(&mut s, 2, 1.0);
    let moved = s.now();
    run_to(&mut s, moved + samples(0.4));
    expect_state(&s, 2, CueState::Running, "started at the point");
    let sound = in_step(&mut s, RATE, 25.0, "started from the point");
    assert!((sound - 1.4).abs() < 0.03, "the sound at {sound} s");
    run_to(&mut s, moved + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 2, CueState::Idle, "the rest played");
    s.run(samples(0.2));
    assert!(silent(&s, moved + samples(1.02), s.rendered()));
}

// ---------------------------------------------------------------------------------------------
// Output routes and regions (#813; QLab 5 manual pp. 207, 225-234): a stage's regions are each
// sent to a route, a route is shown on a display, turned by its rotation and put on the display
// by its scaling. The test card's still (frame 0) or movie is stretched over its stage so each
// region shows a known part of it.

fn route_n(n: u128) -> RouteId {
    RouteId(Uuid::from_u128(0x6_0000 + n))
}

fn region_n(n: u128) -> RegionId {
    RegionId(Uuid::from_u128(0x7_0000 + n))
}

fn output_route(n: u128, width: u32, height: u32) -> OutputRoute {
    let mut route = OutputRoute::new(route_n(n), format!("Output {n}"), width, height);
    // As a route added in the show is given its colour (a route in a workspace never has none).
    route.guide_colour = openlab_core::GUIDE_COLOURS
        .get((n as usize).saturating_sub(1) % 8)
        .copied();
    route
}

/// Stage 1 (keeping black) of `width` x 1080 whose regions are `(x, width, route)`, the full
/// height each, numbered from 1.
fn regioned_stage(width: u32, regions: &[(u32, u32, Option<u128>)]) -> Stage {
    let mut stage = Stage::new(stage_id(), "Stage 1", width, 1080);
    stage.regions = regions
        .iter()
        .zip(1u128..)
        .map(|(&(x, w, route), n)| Region {
            id: region_n(n),
            route: route.map(route_n),
            x,
            y: 0,
            width: w,
            height: 1080,
            blend: Default::default(),
            warp: None,
        })
        .collect();
    stage
}

/// The G4 workspace: Stage 1 at 3840 x 1080; region A its left half on Output 1, region B its
/// right half on Output 2 (both 1920 x 1080).
fn split_workspace(cues: Vec<Cue>) -> Workspace {
    let mut ws = workspace(cues);
    ws.routes = vec![output_route(1, 1920, 1080), output_route(2, 1920, 1080)];
    ws.stages = vec![regioned_stage(
        3840,
        &[(0, 1920, Some(1)), (1920, 1920, Some(2))],
    )];
    ws
}

/// A running show (its stages' black up once a picture plays) of `ws` on the virtual displays
/// `displays`, each route `(n, display)` of `on` shown on that display on this machine.
fn routed_show(ws: Workspace, displays: &str, on: &[(u128, &str)]) -> OfflineShow {
    routed_show_with(ws, displays, on, |_| {})
}

/// As [`routed_show`], the engine's configuration changed by `tweak`.
fn routed_show_with(
    ws: Workspace,
    displays: &str,
    on: &[(u128, &str)],
    tweak: impl FnOnce(&mut ControlConfig),
) -> OfflineShow {
    routed_show_args(ws, displays, on, &[], tweak)
}

/// As [`routed_show_with`], the stage host given `extra` arguments too.
fn routed_show_args(
    ws: Workspace,
    displays: &str,
    on: &[(u128, &str)],
    extra: &[&str],
    tweak: impl FnOnce(&mut ControlConfig),
) -> OfflineShow {
    let mut c: ControlConfig = config_at(&ws, RATE, BLOCK);
    slow_media_ok(&mut c);
    tweak(&mut c);
    for &(n, display) in on {
        let choice = DisplayChoice {
            display: display.into(),
            name: format!("Virtual {display}"),
            width: 1920,
            height: 1080,
            partial: None,
        };
        c.machine
            .set_route_display(ws.id, route_n(n), Some(choice))
            .unwrap();
    }
    c.stage_host = Some(test_stage_host_on(displays, extra));
    let mut s = OfflineShow::new(ws, mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_stages();
    s.settle_media();
    s
}

/// `cue` with its picture stretched over its stage.
fn over_stage(mut cue: Cue) -> Cue {
    if let CueKind::Video { geometry, .. } = &mut cue.kind {
        geometry.fill_style = openlab_core::FillStyle::Stretch;
    }
    cue
}

/// Applies an edit, which must be taken, and lets the stage host have the outputs it changed
/// (they go at the engine's next tick) before anything is read back.
fn edited(s: &mut OfflineShow, command: openlab_core::Command) {
    let outcome = edit(s, command);
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    s.run(BLOCK);
    s.settle_stages();
}

/// The same as [`step`] (an undo with `undo`), its outputs given to the stage host likewise.
fn stepped(s: &mut OfflineShow, undo: bool) {
    let outcome = step(s, undo);
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    s.run(BLOCK);
    s.settle_stages();
}

/// Whether each colour is within a lossy movie's error of the one wanted.
fn near_colours(got: &[[u8; 4]], want: &[[u8; 4]]) -> bool {
    got.len() == want.len()
        && got
            .iter()
            .zip(want)
            .all(|(g, w)| g.iter().zip(w).all(|(a, b)| a.abs_diff(*b) <= 48))
}

/// Where the stage host says route `n` is, after it has drawn (a stage probe).
fn route_state(s: &mut OfflineShow, n: u128) -> Option<RouteState> {
    stage_shows(s, stage_id(), &[[0.5, 0.5]]);
    s.settle_stages();
    s.control().route_state(route_n(n)).cloned()
}

/// The test card's frame the G4 displays show together: barcode cells 0 to 8 read on V1 (the
/// stage's left half), 9 to 17 on V2, at one clock.
fn split_frame(s: &mut OfflineShow) -> Option<u16> {
    let cells = openlab_video::card::barcode_points();
    let on = |half: usize| -> Vec<[f32; 2]> {
        cells
            .iter()
            .skip(half * 9)
            .take(9)
            .map(|[x, y]| [x * 2.0 - half as f32, *y])
            .collect()
    };
    let (_, left) = display_shows(s, "V1", &on(0));
    let (_, right) = display_shows(s, "V2", &on(1));
    let all: Vec<[u8; 4]> = left.into_iter().chain(right).collect();
    openlab_video::card::read_frame(&all)
}

/// The show log's lines since entry `from` that say where a route is.
fn route_lines(s: &OfflineShow, from: usize) -> Vec<String> {
    s.control()
        .show_log()
        .tail(10_000)
        .into_iter()
        .skip(from)
        .map(|e| e.message)
        .filter(|m| m.starts_with("output route"))
        .collect()
}

fn log_len(s: &OfflineShow) -> usize {
    s.control().show_log().tail(10_000).len()
}

/// #813 N1, #887: a new workspace on a Mac with a main display and another → a route for each
/// ("Output 1" sized as the main display and shown on it, "Output 2" the other's size on the
/// other), filling their displays, not turned; one stage, "Stage 1", the main display's size,
/// with one region covering it sent to Output 1. A Video cue on Stage 1 shows on the main
/// display only.
#[test]
fn a_new_workspace_has_a_route_for_each_display_and_stage_1_filling_the_main_one() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut c: ControlConfig = config_at(&workspace(vec![]), RATE, BLOCK);
    slow_media_ok(&mut c);
    // B has the menu bar: the main display, though listed second.
    c.stage_host = Some(test_stage_host_on("A:1280x1024,B:1920x1080*", &[]));
    let mut s = OfflineShow::empty(mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    assert!(s.wait_for(|c| c.displays().len() == 2));
    assert!(s.control().displays().iter().any(|d| d.id == "B" && d.main));
    s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    s.settle_stages();
    let ws = s.control().workspace().clone();
    let [route, other] = ws.routes.as_slice() else {
        panic!("a route for each of the two displays: {:?}", ws.routes)
    };
    assert_eq!(
        (
            route.name.as_str(),
            route.width,
            route.height,
            route.rotation,
            route.scaling
        ),
        ("Output 1", 1920, 1080, 0, openlab_core::RouteScaling::Fill)
    );
    assert_eq!(
        (other.name.as_str(), other.width, other.height),
        ("Output 2", 1280, 1024),
        "the other display's route is sized as it"
    );
    assert_ne!(
        route.guide_colour, other.guide_colour,
        "each route has its own guide colour"
    );
    // #821: Output 1 gets its own guide colour when the workspace is made, so a route added next
    // gets another, not the same default.
    let first = route
        .guide_colour
        .expect("a new workspace's route has a guide colour");
    edited(
        &mut s,
        openlab_core::Command::AddRoute {
            index: 2,
            route: OutputRoute::new(
                RouteId(uuid::Uuid::from_u128(0x9821)),
                "Output 3",
                1280,
                720,
            ),
            regions: Vec::new(),
        },
    );
    let routes = s.control().workspace().routes.clone();
    assert_eq!(routes.len(), 3);
    assert_eq!(routes[0].guide_colour, Some(first));
    let third = routes[2]
        .guide_colour
        .expect("an added route has a guide colour");
    assert!(
        third != first && Some(third) != routes[1].guide_colour,
        "each route its own colour"
    );
    assert!(matches!(
        edit(
            &mut s,
            openlab_core::Command::RemoveRoute { id: routes[2].id }
        ),
        Outcome::Ok(_)
    ));
    let [stage] = ws.stages.as_slice() else {
        panic!("one stage: {:?}", ws.stages)
    };
    assert_eq!(
        (stage.name.as_str(), stage.width, stage.height),
        ("Stage 1", 1920, 1080)
    );
    let [region] = stage.regions.as_slice() else {
        panic!("one region: {:?}", stage.regions)
    };
    assert_eq!(
        (
            region.route,
            region.x,
            region.y,
            region.width,
            region.height
        ),
        (Some(route.id), 0, 0, 1920, 1080)
    );
    // Each route's display, as clients are told: Output 1 on the main display, Output 2 on the
    // other.
    let entry = match ask(&mut s, Request::ListRouteDisplays) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::RouteDisplays { routes, .. }) => routes,
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("{e:?}"),
    };
    let shown_on = |id| {
        entry
            .iter()
            .find(|e| e.route == id)
            .and_then(|e| e.mapping.as_ref())
            .map(|m| m.display.clone())
    };
    assert_eq!(shown_on(route.id).as_deref(), Some("B"));
    assert_eq!(shown_on(other.id).as_deref(), Some("A"));
    // A Video cue on Stage 1 shows on B only.
    let mut cue = still_cue(1, &png, None);
    if let CueKind::Video { stage: on, .. } = &mut cue.kind {
        *on = Some(stage.id);
    }
    let list = ws.cue_lists[0].id;
    let added = edit(
        &mut s,
        openlab_core::Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: None,
                index: 0,
            },
            cue,
            auto_number: false,
        },
    );
    assert!(matches!(added, Outcome::Ok(_)), "{added:?}");
    s.settle_media();
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    assert_eq!(display_shows(&mut s, "B", &[RED_AT]), (Some(0), vec![RED]));
    assert_eq!(display_shows(&mut s, "A", &[RED_AT]), (None, vec![BLACK]));
    expect_state(&s, 1, CueState::Running, "plays on");
}

/// #813 N2: openLab with no display listed → a new workspace still has "Output 1" (1920 x 1080)
/// on no display and Stage 1 with its region; a Video cue on Stage 1 runs (its time counts),
/// unseen and not broken.
#[test]
fn a_new_workspace_with_no_display_routes_to_none_and_its_video_cue_plays_unseen() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut c: ControlConfig = config_at(&workspace(vec![]), RATE, BLOCK);
    slow_media_ok(&mut c);
    c.stage_host = Some(test_stage_host_on("A:1280x1024", &[]));
    let mut s = OfflineShow::empty(mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    assert!(s.wait_for(|c| c.displays().len() == 1));
    s.control_mut().set_virtual_displays(Vec::new());
    assert!(s.wait_for(|c| c.displays().is_empty()));
    s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    s.settle_stages();
    let ws = s.control().workspace().clone();
    let route = &ws.routes[0];
    assert_eq!(
        (route.name.as_str(), route.width, route.height),
        ("Output 1", 1920, 1080)
    );
    assert_eq!(ws.stages[0].regions[0].route, Some(route.id));
    assert_eq!(
        s.control().route_state(route.id),
        Some(&RouteState::NoDisplay)
    );
    let mut cue = still_cue(1, &png, Some(0.5));
    if let CueKind::Video { stage: on, .. } = &mut cue.kind {
        *on = ws.stages.first().map(|st| st.id);
    }
    let added = edit(
        &mut s,
        openlab_core::Command::AddCue {
            at: openlab_core::Position {
                list: ws.cue_lists[0].id,
                parent: None,
                index: 0,
            },
            cue,
            auto_number: false,
        },
    );
    assert!(matches!(added, Outcome::Ok(_)), "{added:?}");
    s.settle_media();
    assert!(problems(&s, 1).is_empty(), "{:?}", problems(&s, 1));
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.25));
    expect_state(&s, 1, CueState::Running, "its time counts");
    run_to(&mut s, at + samples(0.5) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "and it ends");
    assert!(problems(&s, 1).is_empty(), "not broken");
}

/// What a client is told route `route` is shown on: its display's id, if any.
fn route_display_told(s: &mut OfflineShow, route: RouteId) -> Option<String> {
    match ask(s, Request::ListRouteDisplays) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::RouteDisplays { routes, .. }) => routes
                .into_iter()
                .find(|e| e.route == route)
                .and_then(|e| e.mapping)
                .map(|m| m.display),
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("{e:?}"),
    }
}

/// An offline show with no workspace whose stage host on `displays` has not been sent `hello`
/// (its link's writer held by `gate`), so it has listed no display yet: the first seconds after
/// launch on a slow machine.
fn show_before_displays(displays: &str, gate: &WriterGate) -> OfflineShow {
    let mut c: ControlConfig = config_at(&workspace(vec![]), RATE, BLOCK);
    slow_media_ok(&mut c);
    gate.pause();
    let mut host = test_stage_host_on(displays, &[]);
    host.writer_gate = Some(gate.clone());
    c.stage_host = Some(host);
    let mut s = OfflineShow::empty(mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s
}

/// A Video cue of `file` on the first stage of the open workspace, added as cue 1.
fn add_cue_on_first_stage(s: &mut OfflineShow, file: &Path) {
    let ws = s.control().workspace().clone();
    let mut cue = still_cue(1, file, None);
    if let CueKind::Video { stage: on, .. } = &mut cue.kind {
        *on = ws.stages.first().map(|st| st.id);
    }
    let added = edit(
        s,
        openlab_core::Command::AddCue {
            at: openlab_core::Position {
                list: ws.cue_lists.first().expect("a cue list").id,
                parent: None,
                index: 0,
            },
            cue,
            auto_number: false,
        },
    );
    assert!(matches!(added, Outcome::Ok(_)), "{added:?}");
}

/// A new workspace made before the stage host has listed its displays (seconds after launch on
/// a slow machine) → once the list comes, Output 1 is on the main display, as a workspace made
/// then would have it, with no undo step and the workspace unchanged; a Video cue on Stage 1
/// shows there.
#[test]
fn a_new_workspace_made_before_the_displays_are_listed_shows_output_1_on_the_main_display() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let gate = WriterGate::default();
    // V1 has the menu bar: the main display, though listed second.
    let mut s = show_before_displays("V2:1280x720,V1:1920x1080*", &gate);
    s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    assert!(s.control().displays().is_empty(), "made before the list");
    let made = s.control().workspace().clone();
    let [route] = made.routes.as_slice() else {
        panic!("one route with no display listed: {:?}", made.routes)
    };
    assert_eq!(
        s.control()
            .machine_settings()
            .route_display(made.id, route.id),
        None
    );
    gate.resume();
    assert!(s.wait_for(|c| c.displays().len() == 2));
    s.settle_stages();
    assert_eq!(route_display_told(&mut s, route.id).as_deref(), Some("V1"));
    let kept = s
        .control()
        .machine_settings()
        .route_display(made.id, route.id)
        .cloned()
        .expect("kept in this machine's settings");
    assert_eq!((kept.width, kept.height), (1920, 1080));
    assert_eq!(s.control().workspace(), &made, "the workspace is as made");
    let document = s.control().snapshot().document;
    assert!(!document.dirty && !document.can_undo, "{document:?}");
    add_cue_on_first_stage(&mut s, &png);
    s.settle_media();
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]), (Some(0), vec![RED]));
    assert_eq!(
        s.control().route_state(route.id),
        Some(&RouteState::Shown {
            display: "V1".into()
        })
    );
    expect_state(&s, 1, CueState::Running, "plays on");
}

/// As above, the operator choosing no display for Output 1 before the list comes → it stays on
/// no display. A second new workspace closed before the list is left alone too.
#[test]
fn a_route_set_to_no_display_before_the_displays_are_listed_stays_on_none() {
    let gate = WriterGate::default();
    let mut s = show_before_displays("V1:1920x1080", &gate);
    s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    let made = s.control().workspace().clone();
    let route = made.routes[0].id;
    let id = s.request_id();
    let answer = s.send(ClientMessage::Request {
        id,
        request: Request::SetRouteDisplay {
            route,
            display: None,
            partial: None,
        },
    });
    assert!(
        answer.iter().any(|m| matches!(
            m,
            ServerMessage::Result { id: got, outcome: Outcome::Ok(_) } if *got == id
        )),
        "{answer:?}"
    );
    let closed = s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    let (closed_ws, closed_route) = {
        let ws = s.control().doc(closed).unwrap().workspace();
        (ws.id, ws.routes[0].id)
    };
    s.close_doc(closed, true).unwrap();
    gate.resume();
    assert!(s.wait_for(|c| c.displays().len() == 1));
    s.settle_stages();
    assert_eq!(route_display_told(&mut s, route), None);
    assert_eq!(s.control().route_state(route), Some(&RouteState::NoDisplay));
    assert_eq!(
        s.control()
            .machine_settings()
            .route_display(closed_ws, closed_route),
        None,
        "the closed workspace's route"
    );
}

/// A machine with no display (Q818) → a new workspace's Output 1 is on no display → a
/// projector is plugged in mid-tech → Output 1 stays on no display: the stage host's first
/// list, empty, was the one a new workspace waits for, so nothing jumps onto the projector.
#[test]
fn a_new_workspace_on_a_machine_with_no_display_stays_on_none_when_one_is_plugged_in() {
    let mut c: ControlConfig = config_at(&workspace(vec![]), RATE, BLOCK);
    slow_media_ok(&mut c);
    c.stage_host = Some(test_stage_host_on("none", &[]));
    let mut s = OfflineShow::empty(mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    assert!(
        s.wait_for(|c| c.stage_host_pid().is_some()),
        "the stage host is up"
    );
    s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    s.settle_stages();
    let made = s.control().workspace().clone();
    let [route] = made.routes.as_slice() else {
        panic!("one route with no display: {:?}", made.routes)
    };
    assert_eq!(
        s.control().route_state(route.id),
        Some(&RouteState::NoDisplay)
    );
    let v1 = openlab_core::stage_link::Display {
        id: "V1".into(),
        name: "Virtual V1".into(),
        width: 1920,
        height: 1080,
        fps: 60,
        main: false,
    };
    s.control_mut().set_virtual_displays(vec![v1]);
    assert!(
        s.wait_for(|c| c.displays().len() == 1),
        "the projector is listed"
    );
    s.settle_stages();
    assert_eq!(route_display_told(&mut s, route.id), None);
    assert_eq!(
        s.control()
            .machine_settings()
            .route_display(made.id, route.id),
        None
    );
    assert_eq!(
        s.control().route_state(route.id),
        Some(&RouteState::NoDisplay)
    );
}

/// A workspace whose Output 1 is on V1 → GO on a Video cue before the stage host has answered
/// `hello` (the cue runs, video output not up yet) → once it is up the cue's picture is on V1,
/// where its time has got to.
#[test]
fn a_video_cue_started_before_the_stage_host_is_up_shows_once_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![still_cue(1, &png, None)]);
    let mut stage = Stage::new(stage_id(), "Stage 1", 1920, 1080);
    stage.keep_black = true;
    set_stages(&mut ws, vec![stage]);
    let mut c: ControlConfig = config_at(&ws, RATE, BLOCK);
    slow_media_ok(&mut c);
    let choice = DisplayChoice {
        display: "V1".into(),
        name: "Virtual V1".into(),
        width: 1920,
        height: 1080,
        partial: None,
    };
    c.machine
        .set_route_display(ws.id, route_of(stage_id()), Some(choice))
        .unwrap();
    let gate = WriterGate::default();
    gate.pause();
    let mut host = test_stage_host(&[]);
    host.writer_gate = Some(gate.clone());
    c.stage_host = Some(host);
    let mut s = OfflineShow::new(ws, mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_media();
    assert!(problems(&s, 1).is_empty(), "{:?}", problems(&s, 1));
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    expect_state(&s, 1, CueState::Running, "runs before video output is up");
    assert!(s.control().stage_host_pid().is_none(), "not up yet");
    gate.resume();
    s.settle_stages();
    run_to(&mut s, at + samples(0.6));
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]), (Some(0), vec![RED]));
    expect_state(&s, 1, CueState::Running, "plays on");
}

/// #813 R5: Output 1 at 1920 x 1080 on a 1280 x 1024 display, the card playing → each scaling in
/// turn. Centre: one route pixel per display pixel, cut off at every edge. Fit: as wide as the
/// display, black above and below. Stretch: the whole card squeezed to the display. Fill: the
/// display covered, the card's sides cut off. Each shows at once; the cue keeps running.
#[test]
fn each_route_scaling_shows_the_picture_on_its_display_as_it_says() {
    use openlab_core::RouteScaling::{Centre, Fill, Fit, Stretch};
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "V1:1280x1024", &[(1, "V1")]);
    go(&mut s);
    s.run(samples(0.2));
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    // Points (fractions of the display) and what each mode shows there. The card is frame 0:
    // its barcode band is black but for the white guard cells at its two ends.
    let points = [
        [0.01, 0.03],
        [0.99, 0.03],
        [0.45, 0.094],
        [0.02, 0.5],
        [0.98, 0.5],
        [0.5, 0.05],
        [0.75, 0.95],
        [0.25, 0.99],
    ];
    let cases = [
        // Centre: the card's top edge and left guard cell are off the display (cell 3 at the
        // left edge); below the band sooner than fill; no bars.
        (Centre, [BLACK, BLACK, RED, RED, GREEN, BLACK, YELLOW, BLUE]),
        // Fit: full width, black bars above and below.
        (Fit, [BLACK, BLACK, BLACK, RED, GREEN, BLACK, BLACK, BLACK]),
        // Stretch: the whole card, its guard cells at the display's top corners.
        (
            Stretch,
            [WHITE, WHITE, BLACK, RED, GREEN, BLACK, YELLOW, BLUE],
        ),
        // Fill: full height, the sides cut off (cell 2 at the left edge, still in the band at
        // 9.4 % down).
        (Fill, [BLACK, BLACK, BLACK, RED, GREEN, BLACK, YELLOW, BLUE]),
    ];
    for (scaling, want) in cases {
        edited(
            &mut s,
            openlab_core::Command::SetRouteProperty {
                id: route_n(1),
                property: openlab_core::RouteProperty::Scaling { value: scaling },
            },
        );
        let (_, colours) = display_shows(&mut s, "V1", &points);
        assert_eq!(colours, want, "{scaling:?}");
        expect_state(&s, 1, CueState::Running, "the cue keeps running");
    }
}

/// Shows route 1 on `display` of the running show `s` as the app's route layout pop-up does: the
/// part `(columns, rows, index)` of it, or the whole display.
fn show_route_on_part(s: &mut OfflineShow, display: &str, part: Option<(u8, u8, u8)>) -> Outcome {
    let outcome = ask(
        s,
        Request::SetRouteDisplay {
            route: route_n(1),
            display: Some(display.into()),
            partial: part.map(|(columns, rows, index)| openlab_core::Partial {
                columns,
                rows,
                index,
            }),
        },
    );
    s.settle_stages();
    outcome
}

/// #842 V3: Output 1 at 1920 x 1080 on a 3840 x 1080 display cut two wide → shown on the right
/// part, the whole card fills that part and the left part stays black; the left part, the same
/// the other way round; the whole display, the card spread over all of it. The choice is this
/// Mac's (a stage host that is told it never sees the show file), the cue running on throughout.
#[test]
fn a_route_shown_on_a_part_of_a_display_fills_only_that_part() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "W:3840x1080", &[(1, "W")]);
    go(&mut s);
    s.run(samples(0.2));
    // The card's quadrants: red top left, green top right, blue bottom left, yellow bottom right.
    let in_part = |part: f32, x: f32, y: f32| [part * 0.5 + x * 0.5, y];
    let outcome = show_route_on_part(&mut s, "W", Some((2, 1, 1)));
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    let right = [
        in_part(1.0, 0.02, 0.5),
        in_part(1.0, 0.98, 0.5),
        in_part(1.0, 0.75, 0.95),
        in_part(1.0, 0.25, 0.99),
        [0.1, 0.5],
        [0.49, 0.5],
    ];
    let (_, colours) = display_shows(&mut s, "W", &right);
    assert_eq!(
        colours,
        [RED, GREEN, YELLOW, BLUE, BLACK, BLACK],
        "the card on the right part, black on the left"
    );
    assert_eq!(route_state(&mut s, 1), shown_on("W"));
    let outcome = show_route_on_part(&mut s, "W", Some((2, 1, 0)));
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    let left = [
        in_part(0.0, 0.02, 0.5),
        in_part(0.0, 0.98, 0.5),
        in_part(0.0, 0.75, 0.95),
        in_part(0.0, 0.25, 0.99),
        [0.51, 0.5],
        [0.9, 0.5],
    ];
    let (_, colours) = display_shows(&mut s, "W", &left);
    assert_eq!(
        colours,
        [RED, GREEN, YELLOW, BLUE, BLACK, BLACK],
        "the card on the left part, black on the right"
    );
    // Back to the whole display: the card is spread over all of it.
    let outcome = show_route_on_part(&mut s, "W", None);
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    let (_, spread) = display_shows(&mut s, "W", &[[0.02, 0.5], [0.98, 0.5]]);
    assert_eq!(spread, [RED, GREEN], "the whole display");
    expect_state(&s, 1, CueState::Running, "the cue runs on throughout");
}

/// A route that overhangs its part of the display (centred, bigger than the part) is cut at the
/// part's edges: it never draws on the part beside it.
#[test]
fn a_route_bigger_than_its_part_of_the_display_is_cut_at_the_parts_edges() {
    use openlab_core::RouteScaling::Centre;
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "W:1920x1080", &[(1, "W")]);
    go(&mut s);
    s.run(samples(0.2));
    edited(
        &mut s,
        openlab_core::Command::SetRouteProperty {
            id: route_n(1),
            property: openlab_core::RouteProperty::Scaling { value: Centre },
        },
    );
    let outcome = show_route_on_part(&mut s, "W", Some((2, 1, 1)));
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    // The part is 960 wide, so the 1920 wide route is centred on it and cut off at both of its
    // edges: the card's middle, red above green, shows in the part; the left part, where the
    // route's left side would reach, is black.
    let (_, colours) = display_shows(
        &mut s,
        "W",
        &[[0.4, 0.5], [0.76, 0.3], [0.99, 0.3], [0.6, 0.3]],
    );
    assert_eq!(colours[0], BLACK, "nothing on the left part");
    assert_ne!(colours[1], BLACK, "the route in its part");
}

/// A part of a display that is not one is refused, changing nothing.
#[test]
fn a_part_of_a_display_that_is_not_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "W:3840x1080", &[(1, "W")]);
    for bad in [(1, 1, 0), (5, 1, 0), (2, 0, 0), (2, 2, 4), (3, 1, 3)] {
        let outcome = show_route_on_part(&mut s, "W", Some(bad));
        assert!(
            matches!(outcome, Outcome::Error(ref e) if e.code == openlab_core::protocol::ErrorCode::BadRequest),
            "{bad:?}: {outcome:?}"
        );
    }
    let routes = match ask(&mut s, Request::ListRouteDisplays) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::RouteDisplays { routes, .. }) => routes,
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("{e:?}"),
    };
    let chosen = routes.first().and_then(|e| e.mapping.as_ref());
    assert_eq!(chosen.map(|m| m.display.as_str()), Some("W"));
    assert_eq!(chosen.and_then(|m| m.partial), None, "nothing changed");
}

/// #813 R6: Output 1 at 1920 x 1080 on a portrait 1080 x 1920 display → rotation 90: the card
/// fills the display turned a quarter clockwise (its top edge down the display's right side);
/// 180: upside down; 0: unturned.
#[test]
fn a_quarter_turn_shows_the_picture_turned_clockwise_on_a_portrait_display() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "P:1080x1920", &[(1, "P")]);
    go(&mut s);
    s.run(samples(0.2));
    let turn = |s: &mut OfflineShow, value| {
        edited(
            s,
            openlab_core::Command::SetRouteProperty {
                id: route_n(1),
                property: openlab_core::RouteProperty::Rotation { value },
            },
        );
    };
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    turn(&mut s, 90);
    let (_, colours) = display_shows(
        &mut s,
        "P",
        &[
            [0.7, 0.25],
            [0.7, 0.75],
            [0.2, 0.25],
            [0.2, 0.75],
            [0.95, 0.02],
            [0.95, 0.98],
            [0.95, 0.5],
        ],
    );
    assert_eq!(
        colours,
        [RED, GREEN, BLUE, YELLOW, WHITE, WHITE, BLACK],
        "a quarter turn clockwise, the band down the right side"
    );
    // Not turned, the 1920 x 1080 route fills the portrait display: its middle shows.
    let quads = [[0.4, 0.3], [0.6, 0.3], [0.4, 0.7], [0.6, 0.7]];
    turn(&mut s, 180);
    assert_eq!(
        display_shows(&mut s, "P", &quads).1,
        [YELLOW, BLUE, GREEN, RED],
        "upside down"
    );
    turn(&mut s, 0);
    assert_eq!(
        display_shows(&mut s, "P", &quads).1,
        [RED, GREEN, BLUE, YELLOW],
        "unturned"
    );
    expect_state(&s, 1, CueState::Running, "the cue keeps running");
}

/// #813 R7: a Video cue playing on Stage 1, Output 1 on V1 → choose V2 for Output 1: the
/// picture leaves V1 and shows on V2 at the movie's current point, the cue running on. The
/// choice is this Mac's, not an undo step.
#[test]
fn choosing_another_display_for_a_route_moves_the_playing_picture_there_at_its_point() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (50, 25));
    let mut ws = workspace(vec![over_stage(video_cue(1, Some(&movie)))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "V1:1920x1080,V2:1280x720", &[(1, "V1")]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.42));
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT]).0,
        Some(frame_at(0.42))
    );
    let outcome = ask(
        &mut s,
        Request::SetRouteDisplay {
            route: route_n(1),
            display: Some("V2".into()),
            partial: None,
        },
    );
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    s.settle_stages();
    let now = (s.now() - at) as f64 / f64::from(RATE);
    assert_eq!(
        display_shows(&mut s, "V2", &[RED_AT]).0,
        Some(frame_at(now))
    );
    assert_eq!(
        display_shows(&mut s, "V1", &[RED_AT]).0,
        None,
        "gone from V1"
    );
    assert_eq!(route_state(&mut s, 1), shown_on("V2"));
    expect_state(&s, 1, CueState::Running, "the cue runs on");
    // Not an undo step: an undo now (nothing to undo) leaves it on V2.
    step(&mut s, true);
    s.settle_stages();
    assert_eq!(route_state(&mut s, 1), shown_on("V2"), "not an undo step");
}

/// #813 R8: Output 1 on V2, a Video cue playing → V2 unplugged: the route says its display is
/// missing, with a warning; the cue plays on unseen, not broken. V2 back: the picture returns
/// at the movie's current point by itself.
#[test]
fn a_routes_display_unplugged_mid_cue_plays_on_unseen_and_comes_back_at_its_point() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (75, 25));
    let mut ws = workspace(vec![over_stage(video_cue(1, Some(&movie)))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "V1:1920x1080,V2:1280x720", &[(1, "V2")]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    assert!(display_shows(&mut s, "V2", &[RED_AT]).0.is_some());
    let v1 = s.control().displays()[0].clone();
    let v2 = s.control().displays()[1].clone();
    let from = log_len(&s);
    s.control_mut().set_virtual_displays(vec![v1.clone()]);
    let missing = RouteState::DisplayMissing {
        display: "V2".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_n(1)) == Some(&missing)));
    assert!(
        route_lines(&s, from)
            .iter()
            .any(|m| m.contains("is not connected")),
        "a warning: {:?}",
        route_lines(&s, from)
    );
    run_to(&mut s, at + samples(1.0));
    expect_state(&s, 1, CueState::Running, "plays on unseen");
    assert!(problems(&s, 1).is_empty(), "not broken");
    s.control_mut().set_virtual_displays(vec![v1, v2]);
    let shown = RouteState::Shown {
        display: "V2".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_n(1)) == Some(&shown)));
    let now = (s.now() - at) as f64 / f64::from(RATE);
    assert_eq!(
        display_shows(&mut s, "V2", &[RED_AT]).0,
        Some(frame_at(now))
    );
}

/// #813 G4: Stage 1 across two routes (left half on V1, right half on V2) → GO on a card movie
/// stretched over it: each display shows its half at the same frame all the way through;
/// pause holds both, resume runs both on; stop leaves both black (keep-black), Esc takes the
/// black off both.
#[test]
fn a_stage_across_two_routes_shows_each_half_on_its_display_at_one_frame() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (75, 25));
    let ws = split_workspace(vec![over_stage(video_cue(1, Some(&movie)))]);
    let mut s = routed_show(ws, "V1:1920x1080,V2:1920x1080", &[(1, "V1"), (2, "V2")]);
    let at = go(&mut s);
    for t in [0.1, 0.5, 1.02, 1.5] {
        run_to(&mut s, at + samples(t));
        let now = (s.now() - at) as f64 / f64::from(RATE);
        assert_eq!(split_frame(&mut s), Some(frame_at(now)), "at {now} s");
    }
    // Each display its half: the card's left quadrants on V1, its right ones on V2.
    let quads = [[0.5, 0.3], [0.5, 0.8]];
    let (_, left) = display_shows(&mut s, "V1", &quads);
    assert!(near_colours(&left, &[RED, BLUE]), "{left:?}");
    let (_, right) = display_shows(&mut s, "V2", &quads);
    assert!(near_colours(&right, &[GREEN, YELLOW]), "{right:?}");
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(BLOCK);
    let held = split_frame(&mut s);
    s.run(samples(0.5));
    assert_eq!(split_frame(&mut s), held, "pause holds both");
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(samples(0.4));
    assert_ne!(split_frame(&mut s), held, "resume runs both on");
    assert!(split_frame(&mut s).is_some());
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(samples(0.2));
    expect_state(&s, 1, CueState::Idle, "stopped");
    for (n, display) in [(1, "V1"), (2, "V2")] {
        assert_eq!(route_state(&mut s, n), shown_on(display));
        assert_eq!(
            display_shows(&mut s, display, &[RED_AT, EDGE_AT]),
            (None, vec![BLACK; 2]),
            "black stays on {display}"
        );
    }
    s.panic_all();
    s.run(BLOCK);
    for n in [1, 2] {
        assert_eq!(route_state(&mut s, n), Some(RouteState::Hidden), "Esc");
    }
    assert!(panicked(&mut s, stage_id()));
}

/// #813 G5, R9, G7: G4 running → region B set to no route: V2 goes back to the desktop, V1 plays
/// on, undo puts B back on V2 at the current frame. Output 2 removed: the same, region B left
/// with none, and undo brings the route back on V2 with B on it. Region B removed: the same.
#[test]
fn taking_a_region_off_its_route_frees_that_display_and_undo_puts_the_picture_back() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (150, 25));
    let ws = split_workspace(vec![over_stage(video_cue(1, Some(&movie)))]);
    let mut s = routed_show(ws, "V1:1920x1080,V2:1920x1080", &[(1, "V1"), (2, "V2")]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    assert!(split_frame(&mut s).is_some());
    let off_route = openlab_core::Command::SetRegionProperty {
        stage: stage_id(),
        id: region_n(2),
        property: openlab_core::RegionProperty::Route { value: None },
    };
    let remove_route = openlab_core::Command::RemoveRoute { id: route_n(2) };
    let remove_region = openlab_core::Command::RemoveRegion {
        stage: stage_id(),
        id: region_n(2),
    };
    for (what, command) in [
        ("no route", off_route),
        ("route removed", remove_route),
        ("region removed", remove_region),
    ] {
        edited(&mut s, command);
        assert_ne!(route_state(&mut s, 2), shown_on("V2"), "{what}: V2 freed");
        assert_eq!(
            display_shows(&mut s, "V2", &[RED_AT]),
            (None, vec![BLACK]),
            "{what}: nothing on V2"
        );
        let (_, left) = display_shows(&mut s, "V1", &[[0.5, 0.3]]);
        assert!(near_colours(&left, &[RED]), "{what}: V1 plays on: {left:?}");
        expect_state(&s, 1, CueState::Running, what);
        let ws = s.control().workspace();
        if what == "route removed" {
            assert_eq!(ws.stages[0].regions[1].route, None, "B has none");
            assert_eq!(ws.routes.len(), 1);
        }
        stepped(&mut s, true);
        assert_eq!(route_state(&mut s, 2), shown_on("V2"), "{what}: back");
        let now = (s.now() - at) as f64 / f64::from(RATE);
        assert_eq!(
            split_frame(&mut s),
            Some(frame_at(now)),
            "{what}: both halves at the current frame"
        );
        s.run(samples(0.2));
    }
    expect_state(&s, 1, CueState::Running, "never interrupted");
    assert!(problems(&s, 1).is_empty());
}

/// #813 G6: Stage 1 at 3840 x 1080 with region A on its left half → stage resized to 1920 x
/// 1080: region A is its left half still (960 x 1080), so V1 shows the card's left half; one
/// undo restores both the size and the region.
#[test]
fn resizing_a_stage_scales_its_regions_and_one_undo_restores_both() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(3840, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "V1:1920x1080", &[(1, "V1")]);
    go(&mut s);
    s.run(samples(0.2));
    let halves = [[0.25, 0.3], [0.75, 0.3]];
    assert_eq!(display_shows(&mut s, "V1", &halves).1, [RED, RED]);
    let before = s.control().workspace().stages[0].clone();
    edited(
        &mut s,
        openlab_core::Command::SetStageProperty {
            id: stage_id(),
            property: openlab_core::StageProperty::Size {
                width: 1920,
                height: 1080,
                regions: None,
            },
        },
    );
    let region = s.control().workspace().stages[0].regions[0].clone();
    assert_eq!((region.x, region.width, region.height), (0, 960, 1080));
    assert_eq!(
        display_shows(&mut s, "V1", &halves).1,
        [RED, RED],
        "still the left half"
    );
    stepped(&mut s, true);
    assert_eq!(
        s.control().workspace().stages[0],
        before,
        "one undo, both back"
    );
    assert_eq!(display_shows(&mut s, "V1", &halves).1, [RED, RED]);
    expect_state(&s, 1, CueState::Running, "plays on");
}

/// #813 G8: a region fills its route: the right half of a 1920 x 1080 stage (960 x 1080) on a
/// 1920 x 1080 route covers its display with the card's right half.
#[test]
fn a_region_fills_its_route_on_the_display() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(960, 960, Some(1))])];
    let mut s = routed_show(ws, "V1:1920x1080", &[(1, "V1")]);
    go(&mut s);
    s.run(samples(0.2));
    assert_eq!(
        display_shows(
            &mut s,
            "V1",
            &[[0.02, 0.3], [0.98, 0.3], [0.02, 0.9], [0.98, 0.9]]
        )
        .1,
        [GREEN, GREEN, YELLOW, YELLOW]
    );
}

/// #813 V1a, V1b, V1c: Stage 1 keeping black over two routes, a picture played and ended, both
/// displays black → untick keep-black: each route goes straight to showing nothing, once,
/// with no other state between; tick it again: straight back to black, once. Unticked and a
/// panic before the tick: the tick leaves both down until the next picture.
#[test]
fn unticking_and_ticking_keep_black_changes_each_display_once_with_no_flash() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let ws = split_workspace(vec![over_stage(still_cue(1, &png, Some(0.3)))]);
    let mut s = routed_show(ws, "V1:1920x1080,V2:1920x1080", &[(1, "V1"), (2, "V2")]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "ended");
    for n in [1, 2] {
        assert_eq!(
            route_state(&mut s, n),
            shown_on(if n == 1 { "V1" } else { "V2" })
        );
    }
    let keep = |s: &mut OfflineShow, value| {
        edited(
            s,
            openlab_core::Command::SetStageProperty {
                id: stage_id(),
                property: openlab_core::StageProperty::KeepBlack { value },
            },
        );
        s.run(samples(0.3));
        s.settle_stages();
    };
    let from = log_len(&s);
    keep(&mut s, false);
    let lines = route_lines(&s, from);
    assert_eq!(lines.len(), 2, "each route once: {lines:?}");
    assert!(
        lines.iter().all(|l| l.contains("shows nothing")),
        "{lines:?}"
    );
    assert!(
        !panicked(&mut s, stage_id()),
        "its black was not taken down by a panic"
    );
    let from = log_len(&s);
    keep(&mut s, true);
    let lines = route_lines(&s, from);
    assert_eq!(lines.len(), 2, "each route once: {lines:?}");
    assert!(lines.iter().all(|l| l.contains("is shown on")), "{lines:?}");
    for (n, display) in [(1, "V1"), (2, "V2")] {
        assert_eq!(route_state(&mut s, n), shown_on(display));
        assert_eq!(
            display_shows(&mut s, display, &[RED_AT]),
            (None, vec![BLACK])
        );
    }
    // Unticked, then a panic, then ticked: the black stays down until the next picture, and
    // clients are told so (the app's own black stays down too).
    keep(&mut s, false);
    s.panic_all();
    s.run(samples(0.2));
    assert!(panicked(&mut s, stage_id()), "a panic took the black down");
    let from = log_len(&s);
    keep(&mut s, true);
    assert!(
        route_lines(&s, from)
            .iter()
            .all(|l| !l.contains("is shown on")),
        "{:?}",
        route_lines(&s, from)
    );
    for n in [1, 2] {
        assert_eq!(route_state(&mut s, n), Some(RouteState::Hidden));
    }
    assert!(panicked(&mut s, stage_id()));
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3) + 2 * BLOCK);
    for (n, display) in [(1, "V1"), (2, "V2")] {
        assert_eq!(
            route_state(&mut s, n),
            shown_on(display),
            "the next picture brings it"
        );
    }
}

/// #813 F1: the G4 workspace saved, closed and opened again on the same Mac: routes (names,
/// sizes, rotation, scaling, order), stages and regions come back unchanged, each route on its
/// display, and the cue plays across both displays again.
#[test]
fn a_saved_workspace_reopens_with_its_routes_regions_and_each_routes_display() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (75, 25));
    let mut ws = split_workspace(vec![over_stage(video_cue(1, Some(&movie)))]);
    ws.routes[1].rotation = 180;
    ws.routes[1].scaling = openlab_core::RouteScaling::Fit;
    ws.routes.reverse();
    let support = dir.path().join("support");
    let mut s = routed_show_with(
        ws,
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
        |c| c.app_dirs = Some(openlab_engine::persist::AppDirs::new(&support)),
    );
    let path = dir.path().join("Split.openlab");
    let id = s.request_id();
    let saved = s.send(ClientMessage::Request {
        id,
        request: Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    });
    assert!(
        saved.iter().any(|m| matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )),
        "{saved:?}"
    );
    let before = s.control().workspace().clone();
    let doc = s.control().doc_ids()[0];
    s.close_doc(doc, false).unwrap();
    s.settle_stages();
    s.open_doc(openlab_engine::control::DocSource::Open {
        path: path.clone(),
        recovery: None,
        standby: None,
    })
    .unwrap();
    s.settle_stages();
    s.settle_media();
    let after = s.control().workspace().clone();
    assert_eq!(after.routes, before.routes, "routes, in order");
    assert_eq!(after.stages, before.stages, "stages and regions");
    // Back on their displays: route 2 (first, turned and fitted) on V2, route 1 on V1.
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    assert_eq!(route_state(&mut s, 1), shown_on("V1"));
    assert_eq!(route_state(&mut s, 2), shown_on("V2"));
    let (_, left) = display_shows(&mut s, "V1", &[[0.5, 0.3]]);
    assert!(near_colours(&left, &[RED]), "{left:?}");
    // Route 2 is upside down (and fitted, which on a display of its shape is the same).
    let (_, right) = display_shows(&mut s, "V2", &[[0.5, 0.7]]);
    assert!(near_colours(&right, &[GREEN]), "{right:?}");
}

/// #813 F2: a workspace whose Output 1 was on a display this Mac does not have → it lists Output
/// 1 with that display missing and warns; stages and regions are unchanged; its Video cue is not
/// broken and plays unseen. V1 chosen for it here: the picture shows on V1. The show file keeps
/// no display (each Mac keeps its own choice).
#[test]
fn a_route_whose_display_this_mac_lacks_plays_unseen_until_one_is_chosen_here() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let stages = ws.stages.clone();
    let mut s = routed_show(ws, "V1:1920x1080", &[(1, "X")]);
    assert_eq!(
        route_state(&mut s, 1),
        Some(RouteState::DisplayMissing {
            display: "X".into()
        })
    );
    assert!(
        s.control()
            .show_log()
            .tail(200)
            .iter()
            .any(|e| e.message.contains("Virtual X is not connected")),
        "the warning names the display it was on"
    );
    assert_eq!(s.control().workspace().stages, stages);
    assert!(problems(&s, 1).is_empty(), "not broken");
    go(&mut s);
    s.run(samples(0.2));
    expect_state(&s, 1, CueState::Running, "plays unseen");
    let outcome = ask(
        &mut s,
        Request::SetRouteDisplay {
            route: route_n(1),
            display: Some("V1".into()),
            partial: None,
        },
    );
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    s.settle_stages();
    assert_eq!(display_shows(&mut s, "V1", &[RED_AT]), (Some(0), vec![RED]));
    let text = openlab_core::save_show(s.control().workspace()).unwrap();
    assert!(
        !text.contains("\"V1\"") && !text.contains("\"X\""),
        "no display in the file"
    );
}

/// #813 F3: a show file with a region outside its stage, one naming a route not in the file, a
/// route of size 0 and more routes and regions than the limits opens with one warning each,
/// repaired, and plays: no crash, no hang, the stage host given only what it can draw.
#[test]
fn a_damaged_routes_and_regions_show_file_opens_repaired_and_plays() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.routes[0].width = 0;
    ws.routes
        .extend((0..openlab_core::MAX_ROUTES as u128).map(|n| output_route(100 + n, 8, 8)));
    let mut stage = regioned_stage(1920, &[(1000, 1920, Some(1)), (0, 960, Some(99))]);
    stage.regions.extend(
        (0..openlab_core::MAX_REGIONS as u128)
            .map(|n| Region::whole(region_n(100 + n), None, 1, 1)),
    );
    ws.stages = vec![stage];
    let path = dir.path().join("Damaged.openlab");
    std::fs::write(&path, openlab_core::save_show(&ws).unwrap()).unwrap();
    let mut c: ControlConfig = config_at(&workspace(vec![]), RATE, BLOCK);
    slow_media_ok(&mut c);
    c.stage_host = Some(test_stage_host_on("V1:1920x1080", &[]));
    let mut s = OfflineShow::empty(mixer_config_at(RATE, BLOCK), c).unwrap();
    s.set_settle_timeout(SETTLE);
    assert!(s.wait_for(|c| !c.displays().is_empty()));
    s.open_doc(openlab_engine::control::DocSource::Open {
        path,
        recovery: None,
        standby: None,
    })
    .unwrap();
    s.settle_stages();
    s.settle_media();
    let ws = s.control().workspace().clone();
    assert_eq!(ws.routes.len(), openlab_core::MAX_ROUTES);
    assert_eq!(ws.routes[0].width, 1);
    let regions = &ws.stages[0].regions;
    assert_eq!(regions.len(), openlab_core::MAX_REGIONS);
    assert_eq!((regions[0].x, regions[0].width), (0, 1920), "moved inside");
    assert_eq!(regions[1].route, None, "the unknown route is none");
    let warned = s
        .control()
        .show_log()
        .tail(400)
        .iter()
        .filter(|e| {
            ["output route", "region", "regions"]
                .iter()
                .any(|w| e.message.contains(w))
        })
        .count();
    assert!(warned >= 5, "one warning each: {warned}");
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.2));
    expect_state(&s, 1, CueState::Running, "plays");
    assert!(
        s.control().stage_host_pid().is_some(),
        "the stage host lives"
    );
}

/// Shows (`show`) or hides the guides of routes `n`, as the app's boxes do.
fn set_guides(s: &mut OfflineShow, routes: &[u128], show: bool) -> Outcome {
    let routes = routes.iter().map(|&n| route_n(n)).collect();
    let outcome = ask(s, Request::SetRouteGuides { routes, show });
    s.run(BLOCK);
    s.settle_stages();
    outcome
}

/// #821 GD1, GD2, GD7, GD10: on the real engine and stage host, guides shown on Output 1 are
/// drawn on its display over the stage's black in the route's default colour (the outline at its
/// edge, the centre lines), V2 untouched; a colour picked redraws them at once; Output 2's in its
/// own default colour beside them; hidden again, only that display clears. A route removed takes
/// its guides with it and its undo brings it back without them. A route the workspace lacks, or
/// more routes than a workspace has, is refused with nothing changed.
#[test]
fn route_guides_are_drawn_over_their_display_follow_the_route_and_go_with_it() {
    let mut s = routed_show(
        split_workspace(vec![]),
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
    );
    let points = [[0.5, 0.001], [0.5, 0.5], [0.25, 0.75]];
    let rgba = |c: openlab_core::GuideColour| [c.0[0], c.0[1], c.0[2], 255];
    let (first, second) = (
        rgba(openlab_core::GUIDE_COLOURS[0]),
        rgba(openlab_core::GUIDE_COLOURS[1]),
    );
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    assert_eq!(display_shows(&mut s, "V1", &points).1, [BLACK; 3]);
    assert!(matches!(set_guides(&mut s, &[1], true), Outcome::Ok(_)));
    assert_eq!(
        display_shows(&mut s, "V1", &points).1,
        [first, first, BLACK],
        "outline, centre, and the black between"
    );
    // The route's name, in the top left quarter (a probe reads at most 64 points).
    let grid: Vec<[f32; 2]> = (0..40)
        .flat_map(|i| (0..8).map(move |j| (i, j)))
        .map(|(i, j)| [0.15 + 0.2 * i as f32 / 39.0, 0.22 + 0.06 * j as f32 / 7.0])
        .collect();
    let name: Vec<[u8; 4]> = grid
        .chunks(64)
        .flat_map(|points| display_shows(&mut s, "V1", points).1)
        .collect();
    assert!(name.contains(&first), "the name is drawn");
    assert_eq!(display_shows(&mut s, "V2", &points).1, [BLACK; 3]);
    // A colour picked: redrawn in it at once.
    let orange = openlab_core::GuideColour([0xff, 0x82, 0x00]);
    edited(
        &mut s,
        openlab_core::Command::SetRouteProperty {
            id: route_n(1),
            property: openlab_core::RouteProperty::GuideColour {
                value: Some(orange),
            },
        },
    );
    assert_eq!(display_shows(&mut s, "V1", &points).1[0], rgba(orange));
    // Output 2 too, in its own default colour; then Output 1 off: only V1 clears.
    set_guides(&mut s, &[2], true);
    assert_eq!(display_shows(&mut s, "V2", &points).1[0], second);
    set_guides(&mut s, &[1], false);
    assert_eq!(display_shows(&mut s, "V1", &points).1, [BLACK; 3]);
    assert_eq!(display_shows(&mut s, "V2", &points).1[0], second);
    // Output 2 removed: its guides go with it; the undo brings it back without them.
    edited(
        &mut s,
        openlab_core::Command::RemoveRoute { id: route_n(2) },
    );
    stepped(&mut s, true);
    assert_eq!(s.control().workspace().routes.len(), 2);
    assert_eq!(display_shows(&mut s, "V2", &points).1, [BLACK; 3]);
    // Refusals change nothing.
    let code = |o: Outcome| match o {
        Outcome::Error(e) => e.code,
        Outcome::Ok(_) => panic!("not refused"),
    };
    assert_eq!(
        code(set_guides(&mut s, &[1, 77], true)),
        openlab_core::protocol::ErrorCode::NotFound
    );
    assert_eq!(
        display_shows(&mut s, "V1", &points).1,
        [BLACK; 3],
        "none shown"
    );
    let many: Vec<u128> = (0..=openlab_core::MAX_ROUTES as u128).collect();
    // The engine's own check, not the link's: nothing goes to the stage host.
    assert_eq!(
        code(set_guides(&mut s, &many, true)),
        openlab_core::protocol::ErrorCode::BadRequest
    );
}

/// #887: guides name the display they are on, as the display calls itself (never the route's
/// name); a route moved to another display names that one.
#[test]
fn guides_name_their_display_and_not_their_route() {
    let mut s = routed_show(
        split_workspace(vec![]),
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
    );
    assert_eq!(s.control().sent_guide_name(route_n(1)), None, "hidden");
    assert!(matches!(set_guides(&mut s, &[1], true), Outcome::Ok(_)));
    let name_of = |s: &OfflineShow, id: &str| {
        s.control()
            .displays()
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .expect("the display is listed")
    };
    let v1 = name_of(&s, "V1");
    assert_eq!(s.control().sent_guide_name(route_n(1)), Some(v1.as_str()));
    assert_ne!(Some(v1.as_str()), Some("Output 1"));
    let outcome = ask(
        &mut s,
        Request::SetRouteDisplay {
            route: route_n(1),
            display: Some("V2".into()),
            partial: None,
        },
    );
    assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    s.run(BLOCK);
    s.settle_stages();
    let v2 = name_of(&s, "V2");
    assert_eq!(s.control().sent_guide_name(route_n(1)), Some(v2.as_str()));
}

/// #887: a route with rear projection ticked shows its picture mirrored left to right on its
/// display, the cue running on; unticked, as it was; turned half a turn as well it is mirrored
/// up and down. The tick is saved with the route, one undo step.
#[test]
fn rear_projection_shows_the_picture_mirrored_left_to_right_on_its_display() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut ws = workspace(vec![over_stage(still_cue(1, &png, None))]);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    let mut s = routed_show(ws, "D:1920x1080", &[(1, "D")]);
    go(&mut s);
    s.run(samples(0.2));
    let set = |s: &mut OfflineShow, property| {
        edited(
            s,
            openlab_core::Command::SetRouteProperty {
                id: route_n(1),
                property,
            },
        );
    };
    let quads = [[0.4, 0.3], [0.6, 0.3], [0.4, 0.7], [0.6, 0.7]];
    assert_eq!(
        display_shows(&mut s, "D", &quads).1,
        [RED, GREEN, BLUE, YELLOW]
    );
    set(
        &mut s,
        openlab_core::RouteProperty::RearProjection { value: true },
    );
    assert_eq!(
        display_shows(&mut s, "D", &quads).1,
        [GREEN, RED, YELLOW, BLUE],
        "mirrored left to right"
    );
    set(&mut s, openlab_core::RouteProperty::Rotation { value: 180 });
    assert_eq!(
        display_shows(&mut s, "D", &quads).1,
        [BLUE, YELLOW, RED, GREEN],
        "turned half a turn too: up and down"
    );
    set(&mut s, openlab_core::RouteProperty::Rotation { value: 0 });
    for _ in 0..3 {
        stepped(&mut s, true);
    }
    s.run(BLOCK);
    assert_eq!(
        display_shows(&mut s, "D", &quads).1,
        [RED, GREEN, BLUE, YELLOW],
        "all three undone"
    );
    assert!(!s.control().workspace().routes[0].rear_projection);
    expect_state(&s, 1, CueState::Running, "the cue keeps running");
}

/// #821 GD13: guides on Output 2 while its display V2 is unplugged: the route says its display
/// is missing, nothing is drawn and nothing fails (the guides stay on); V2 plugged back in draws
/// them at once, with nothing asked. Shown while V2 is absent, they come the same way.
#[test]
fn guides_on_an_unplugged_display_stay_on_and_draw_when_it_is_back() {
    let mut s = routed_show(
        split_workspace(vec![]),
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
    );
    let colour = openlab_core::GUIDE_COLOURS[1].0;
    let second = [colour[0], colour[1], colour[2], 255];
    set_guides(&mut s, &[2], true);
    assert_eq!(display_shows(&mut s, "V2", &[[0.5, 0.001]]).1, [second]);
    let v1 = s.control().displays()[0].clone();
    let v2 = s.control().displays()[1].clone();
    s.control_mut().set_virtual_displays(vec![v1.clone()]);
    let missing = RouteState::DisplayMissing {
        display: "V2".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_n(2)) == Some(&missing)));
    assert!(problems_none_failed(&s));
    s.control_mut()
        .set_virtual_displays(vec![v1.clone(), v2.clone()]);
    assert!(s.wait_for(|c| c.route_state(route_n(2)) == Some(&shown_on("V2").unwrap())));
    assert_eq!(display_shows(&mut s, "V2", &[[0.5, 0.001]]).1, [second]);
    // Ticked while V2 is absent: accepted, drawn when it is back.
    set_guides(&mut s, &[2], false);
    s.control_mut().set_virtual_displays(vec![v1.clone()]);
    assert!(s.wait_for(|c| c.route_state(route_n(2)) == Some(&missing)));
    assert!(matches!(set_guides(&mut s, &[2], true), Outcome::Ok(_)));
    s.control_mut().set_virtual_displays(vec![v1, v2]);
    assert!(s.wait_for(|c| c.route_state(route_n(2)) == Some(&shown_on("V2").unwrap())));
    assert_eq!(display_shows(&mut s, "V2", &[[0.5, 0.001]]).1, [second]);
}

/// No route is failed and no error is in the show log.
fn problems_none_failed(s: &OfflineShow) -> bool {
    let failed = (1..=2).any(|n| {
        matches!(
            s.control().route_state(route_n(n)),
            Some(RouteState::Failed { .. })
        )
    });
    let errors = (s.control().show_log().tail(400).iter())
        .any(|e| e.level == openlab_core::protocol::LogLevel::Error);
    !failed && !errors
}

// ---------------------------------------------------------------------------------------------
// Turns in 3D and paths (#870; QLab 5 manual pp. 213, 242-245). The 400 x 100 `wide-png` (red,
// green, blue, yellow bands left to right) on the 1920 x 1080 stage, scaled 2: 800 x 200 in the
// middle, x 560 to 1360, y 440 to 640.

fn doubled() -> VideoGeometry {
    VideoGeometry {
        fill_stage: false,
        scale: openlab_core::Pair { x: 2.0, y: 2.0 },
        ..VideoGeometry::default()
    }
}

fn px(x: f32, y: f32) -> [f32; 2] {
    [x / 1920.0, y / 1080.0]
}

/// #870 "Video rotation about X and Y": turned 60 degrees about Y the picture is seen in
/// perspective on the stage (its left, nearer end taller and further out, its right end
/// shorter and nearer the middle: by the eye two stage heights away); turned 180 it is
/// mirrored. Typed as an orientation, as the app sends it.
#[test]
fn video_rotation_about_y_is_drawn_in_perspective_on_the_stage() {
    let dir = tempfile::tempdir().unwrap();
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let mut s = video_show(vec![placed_still(1, &wide, doubled())]);
    go(&mut s);
    s.run(samples(0.3));
    // Flat: blue at x 1110, nothing above y 440.
    assert_eq!(
        colours(&mut s, &[px(760.0, 432.0), px(1110.0, 500.0)]),
        vec![BLACK, BLUE]
    );
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"orientation": turned(openlab_core::Axis::Y, 60.0)}),
    );
    // Left end x 722, y 421 to 659; the yellow band x 1053 to 1132, y about 452 to 628.
    assert_eq!(
        colours(
            &mut s,
            &[
                px(760.0, 432.0),
                px(1110.0, 445.0),
                px(1110.0, 500.0),
                px(1250.0, 540.0)
            ]
        ),
        vec![RED, BLACK, YELLOW, BLACK],
        "{}",
        seen(&s)
    );
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"orientation": turned(openlab_core::Axis::Y, 180.0)}),
    );
    assert_eq!(
        colours(&mut s, &[px(600.0, 540.0), px(1320.0, 540.0)]),
        vec![YELLOW, RED]
    );
}

/// #870 "Fade rotation, single axis": a Fade turning Z by 90 over 1 s, aimed at the playing
/// picture: it ends standing up on the stage (anticlockwise: its right, yellow, end at the top),
/// and the target keeps playing.
#[test]
fn fade_rotation_single_axis_turns_the_picture_on_the_stage() {
    let dir = tempfile::tempdir().unwrap();
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let fade = picture_fade(
        2,
        1,
        1.0,
        openlab_core::FadeCurve::Linear,
        openlab_core::FadeMode::Absolute,
        |g| {
            g.fade_rotation = true;
            g.rotation_type = openlab_core::RotationType::Z;
            g.rotation = 90.0;
        },
    );
    let mut s = video_show(vec![placed_still(1, &wide, doubled()), fade]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    let faded = start(&mut s, 2);
    run_to(&mut s, faded + samples(1.3));
    assert_eq!(
        colours(
            &mut s,
            &[px(960.0, 200.0), px(960.0, 880.0), px(600.0, 540.0)]
        ),
        vec![YELLOW, RED, BLACK],
        "{}",
        seen(&s)
    );
    expect_state(&s, 1, CueState::Running, "the target plays on");
}

/// #870 "Run along the path": a 2 s Fade in Path mode along a straight line 600 px to the right
/// moves the playing picture along it at an even speed: halfway at half way, at the end at the
/// end.
#[test]
fn run_along_the_path_moves_the_picture_on_the_stage() {
    let dir = tempfile::tempdir().unwrap();
    let wide = make(dir.path(), "wide.png", "wide-png", None);
    let mut fade = picture_fade(
        2,
        1,
        2.0,
        openlab_core::FadeCurve::SCurve,
        openlab_core::FadeMode::Absolute,
        |_| {},
    );
    if let CueKind::Fade { path, .. } = &mut fade.kind {
        path.on = true;
        path.points = vec![
            openlab_core::Pair { x: 0.0, y: 0.0 },
            openlab_core::Pair { x: 600.0, y: 0.0 },
        ];
    }
    let mut s = video_show(vec![placed_still(1, &wide, doubled()), fade]);
    assert_eq!(problems(&s, 2), vec![]);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.3));
    let faded = start(&mut s, 2);
    // Halfway: 300 right, the red band x 860 to 1060.
    run_to(&mut s, faded + samples(1.0));
    assert_eq!(
        colours(&mut s, &[px(700.0, 540.0), px(900.0, 540.0)]),
        vec![BLACK, RED],
        "{}",
        seen(&s)
    );
    run_to(&mut s, faded + samples(2.5));
    assert_eq!(
        colours(&mut s, &[px(1100.0, 540.0), px(1200.0, 540.0)]),
        vec![BLACK, RED]
    );
    expect_state(&s, 1, CueState::Running, "the target plays on at the end");
}

// ---------------------------------------------------------------------------------------------
// Text cues (CT-05; QLab 5 manual pp. 222-224): the stage host draws the text into a picture
// that sits on the stage as a Video cue's does.

/// A Text cue on stage 1 whose picture is drawn at its own size in the middle of the stage,
/// in green on blue.
fn text_cue(n: u128, text: &str) -> Cue {
    cue(
        n,
        CueKind::Text {
            picture: Default::default(),
            stage: Some(stage_id()),
            geometry: VideoGeometry {
                fill_stage: false,
                ..VideoGeometry::default()
            },
            style: Box::new(openlab_core::TextStyle {
                text: text.into(),
                font: "Helvetica-Bold".into(),
                font_size: 200.0,
                text_colour: "#00ff00".into(),
                background: Some("#0000ff".into()),
                width: Some(800.0),
                align: openlab_core::TextAlign::Right,
                ..openlab_core::TextStyle::default()
            }),
        },
    )
}

/// The colours of `count` points along `x` from `from` to `to` at height `y`.
fn along_x(s: &mut OfflineShow, from: f32, to: f32, y: f32, count: usize) -> Vec<[u8; 4]> {
    let points: Vec<[f32; 2]> = (0..count)
        .map(|i| [from + (to - from) * i as f32 / (count - 1) as f32, y])
        .collect();
    colours(s, &points)
}

/// The colours of `count` points along `y` from `from` to `to` at `x`.
fn along_y(s: &mut OfflineShow, from: f32, to: f32, x: f32, count: usize) -> Vec<[u8; 4]> {
    let points: Vec<[f32; 2]> = (0..count)
        .map(|i| [x, from + (to - from) * i as f32 / (count - 1) as f32])
        .collect();
    colours(s, &points)
}

/// How many separate runs of `colour` a row of samples has.
fn runs_of(samples: &[[u8; 4]], colour: [u8; 4]) -> usize {
    let near = |p: &[u8; 4]| p.iter().zip(colour).all(|(a, b)| a.abs_diff(b) < 40);
    let mut runs = 0;
    let mut inside = false;
    for p in samples {
        let now = near(p);
        runs += usize::from(now && !inside);
        inside = now;
    }
    runs
}

/// Flow "Edit the text, style and see it on the stage": two lines in a font and size, a text
/// colour, a background colour and right alignment, then GO → the stage shows exactly that: the
/// background is behind the text's picture only (the stage's black beside it), the lines are
/// right-aligned inside the width, and the picture stays until the cue is stopped; a second
/// start after the alignment is edited draws it left-aligned.
#[test]
fn a_text_cue_draws_its_two_lines_in_its_colours_and_alignment_until_it_is_stopped() {
    let mut s = video_show(vec![text_cue(1, "H\nH")]);
    assert_eq!(problems(&s, 1), vec![]);
    assert_eq!(shown(&mut s), None, "nothing before GO");
    for align in ["right", "left"] {
        set_geometry(&mut s, 1, serde_json::json!({ "align": align }));
        start(&mut s, 1);
        s.run(samples(0.5));
        assert_eq!(state(&s, 1), CueState::Running, "{align}");
        // Inside the 800 px picture (x 560 to 1360 of 1920) and beside it.
        let beside = colours(&mut s, &[[0.1, 0.5], [0.9, 0.5]]);
        assert_eq!(
            beside,
            vec![BLACK, BLACK],
            "the stage's black beside the picture"
        );
        // Two lines of an `H` 200 px tall: two runs of green down a stem, with blue between.
        let stem = if align == "right" { 0.65 } else { 0.3073 };
        let column = along_y(&mut s, 0.22, 0.78, stem, 60);
        assert_eq!(runs_of(&column, GREEN), 2, "{align}: two lines\n{column:?}");
        assert!(
            runs_of(&column, BLUE) >= 2,
            "the background is behind the text"
        );
        // The other side of the picture holds no text: only the background.
        let empty = if align == "right" { 0.33 } else { 0.67 };
        let side = along_y(&mut s, 0.22, 0.78, empty, 60);
        assert_eq!(runs_of(&side, GREEN), 0, "{align}: empty on the far side");
        assert!(runs_of(&side, BLUE) >= 1);
        // It stays up until stopped, much later too.
        s.run(samples(4.0));
        assert_eq!(state(&s, 1), CueState::Running);
        assert_eq!(colours(&mut s, &[[0.5, 0.05]]), vec![BLACK]);
        s.transport(TransportAction::Stop {
            cue: id(1),
            fade_out: None,
        });
        s.run(BLOCK);
        assert_eq!(state(&s, 1), CueState::Idle);
        assert_eq!(
            colours(&mut s, &[[0.5, 0.5]]),
            vec![BLACK],
            "gone once stopped"
        );
    }
}

/// With no background colour the stage's own black shows through; a text with no lines makes a
/// picture that still plays.
#[test]
fn a_text_cue_with_no_background_leaves_the_stages_black_around_the_letters() {
    let mut cue = text_cue(1, "H");
    if let CueKind::Text { style, .. } = &mut cue.kind {
        style.background = None;
    }
    let mut s = video_show(vec![cue]);
    start(&mut s, 1);
    s.run(samples(0.5));
    let row = along_x(&mut s, 0.3, 0.7, 0.5, 60);
    assert!(runs_of(&row, GREEN) >= 1, "the letter\n{row:?}");
    assert_eq!(runs_of(&row, BLUE), 0, "no background drawn");
    assert!(row.contains(&BLACK), "black through the picture");
}

/// Flow "Width, line spacing and the size readout" (the stage half): a width makes the picture
/// that wide and the lines wrap inside it, so a narrow width stacks the same words into more
/// lines than a wide one; line spacing moves the lines apart.
#[test]
fn a_text_cues_width_wraps_its_lines_and_line_spacing_moves_them_apart() {
    let words = "AA BB CC";
    let mut narrow = text_cue(1, words);
    if let CueKind::Text { style, .. } = &mut narrow.kind {
        style.font_size = 100.0;
        style.align = openlab_core::TextAlign::Left;
        style.width = Some(200.0);
    }
    let mut wide = narrow.clone();
    wide.id = id(2);
    if let CueKind::Text { style, .. } = &mut wide.kind {
        style.width = Some(1000.0);
    }
    let mut s = video_show(vec![narrow, wide]);
    // Narrow: three lines of 100 px in a 200 px picture (x 860 to 1060): the left stem of the
    // first letters runs down three times.
    start(&mut s, 1);
    s.run(samples(0.5));
    let lines = |s: &mut OfflineShow| runs_of(&along_y(s, 0.2, 0.8, 0.4531, 60), GREEN);
    assert_eq!(lines(&mut s), 3, "three lines in 200 px");
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    // Wide: the same words on one line.
    start(&mut s, 2);
    s.run(samples(0.5));
    let wide_x = 0.5 - 500.0 / 1920.0 + 0.012;
    let one = runs_of(&along_y(&mut s, 0.2, 0.8, wide_x, 60), GREEN);
    assert_eq!(one, 1, "one line in 1000 px");
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.run(BLOCK);
    // Looser line spacing: the three lines' picture is taller, so its top moves up and its
    // bottom down (the picture is centred).
    let extent = |s: &mut OfflineShow| -> f32 {
        let column = along_y(s, 0.0, 1.0, 0.4531, 60);
        let blue: Vec<usize> = column
            .iter()
            .enumerate()
            .filter(|(_, p)| p.iter().zip(BLUE).all(|(a, b)| a.abs_diff(b) < 40))
            .map(|(i, _)| i)
            .collect();
        (blue.last().unwrap_or(&0) - blue.first().unwrap_or(&0)) as f32
    };
    start(&mut s, 1);
    s.run(samples(0.5));
    let tight = extent(&mut s);
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK);
    set_geometry(&mut s, 1, serde_json::json!({ "line_spacing": 2.0 }));
    start(&mut s, 1);
    s.run(samples(0.5));
    let loose = extent(&mut s);
    assert!(loose > tight * 1.5, "{loose} against {tight}");
}

/// Flow "Fade cues drive a Text cue": a Fade of opacity to 0 over 2 s fades the text out as it
/// does a Video cue's picture, a second Fade moves it, and "stop target when done" stops it.
#[test]
fn fade_cues_fade_and_move_a_text_cue_and_stop_it_when_done() {
    let mut fade = opacity_fade(2, 2.0, 0.0);
    if let CueKind::Fade {
        stop_target_when_done,
        ..
    } = &mut fade.kind
    {
        *stop_target_when_done = true;
    }
    let slide = picture_fade(
        3,
        1,
        1.0,
        openlab_core::FadeCurve::Linear,
        openlab_core::FadeMode::Absolute,
        |g| {
            g.fade_translation = true;
            g.translation = openlab_core::Pair { x: 600.0, y: 0.0 };
        },
    );
    let mut s = video_show(vec![text_cue(1, "H\nH"), fade, slide]);
    assert_eq!(problems(&s, 2), vec![]);
    assert_eq!(problems(&s, 3), vec![]);
    start(&mut s, 1);
    s.run(samples(0.5));
    // A point inside the picture's blue (left of the stem): full blue.
    let inside = [0.31, 0.3];
    assert_eq!(colours(&mut s, &[inside]), vec![BLUE]);
    // The slide moves the picture right by 600 px (0.3125 of the stage): its left part is
    // black where the picture was.
    let slid = start(&mut s, 3);
    run_to(&mut s, slid + samples(1.0) + BLOCK);
    assert_eq!(colours(&mut s, &[inside]), vec![BLACK], "moved away");
    assert_eq!(colours(&mut s, &[[0.62, 0.3]]), vec![BLUE], "moved there");
    // The fade takes it to nothing in 2 s and stops it.
    let faded = start(&mut s, 2);
    run_to(&mut s, faded + samples(1.0));
    let half = colours(&mut s, &[[0.62, 0.3]]);
    assert!(
        half[0][2] > 60 && half[0][2] < 200,
        "half way down: {half:?}"
    );
    run_to(&mut s, faded + samples(2.0) + 2 * BLOCK);
    assert_eq!(state(&s, 1), CueState::Idle, "stopped when done");
    assert_eq!(colours(&mut s, &[[0.62, 0.3]]), vec![BLACK]);
}

/// Flow "Broken states": a Text cue whose font is not on this Mac is broken with a missing-font
/// reason once the stage host has said so, GO draws nothing and the show goes on to the next
/// cue, the stored font name stays, and choosing a font that is there clears it and draws.
#[test]
fn a_text_cue_in_a_font_this_mac_lacks_is_broken_until_another_is_chosen() {
    let mut text = text_cue(1, "H");
    if let CueKind::Text { style, .. } = &mut text.kind {
        style.font = "No-Such-Font-For-Tests".into();
    }
    let mut after = text_cue(2, "H");
    after.armed = true;
    let mut s = video_show(vec![text, after]);
    assert!(
        s.wait_for(|c| !c.engine().problems(id(1)).is_empty()),
        "the stage host's answer\n{}",
        seen(&s)
    );
    assert_eq!(
        problems(&s, 1),
        vec![CueProblem::MissingFont {
            font: "No-Such-Font-For-Tests".into()
        }]
    );
    assert_eq!(problems(&s, 2), vec![], "a cue in a font that is there");
    assert_eq!(state(&s, 1), CueState::Broken);
    // GO on the broken cue draws nothing and the playhead goes on.
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), None);
    assert_eq!(colours(&mut s, &[[0.5, 0.5]]), vec![BLACK]);
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(state(&s, 2), CueState::Running, "the show goes on");
    assert_ne!(colours(&mut s, &[[0.4, 0.5]]), vec![BLACK]);
    // Saving keeps the name: it is still the cue's own font.
    match &s.control().workspace().find_cue(id(1)).unwrap().kind {
        CueKind::Text { style, .. } => assert_eq!(style.font, "No-Such-Font-For-Tests"),
        other => panic!("{other:?}"),
    }
    // Choosing a font that is there clears the problem.
    set_geometry(&mut s, 1, serde_json::json!({ "font": "Helvetica-Bold" }));
    assert!(
        s.wait_for(|c| c.engine().problems(id(1)).is_empty()),
        "{}",
        seen(&s)
    );
}

/// "A styled Text cue" end to end: a part of the text given its own background reaches the
/// stage host and is drawn there behind its characters; a part in a font this Mac lacks breaks
/// the cue with that font named, and dropping the part clears it.
#[test]
fn a_text_cues_styled_part_is_drawn_on_the_stage_and_its_font_is_checked() {
    let mut styled = text_cue(1, "HH");
    if let CueKind::Text { style, .. } = &mut styled.kind {
        style.runs = vec![openlab_core::TextRun {
            start: 1,
            length: 1,
            background: Some("#ff0000".into()),
            ..openlab_core::TextRun::default()
        }];
    }
    let mut s = video_show(vec![styled]);
    start(&mut s, 1);
    s.run(samples(0.5));
    // Above the crossbar of the H: between its strokes, the background shows.
    let row = along_x(&mut s, 0.2, 0.8, 0.43, 61);
    assert!(row.contains(&RED), "the part's background: {row:?}");
    assert!(row.contains(&BLUE), "the rest's: {row:?}");
    set_geometry(
        &mut s,
        1,
        serde_json::json!({ "runs": [{"start": 0, "length": 1, "font": "No-Such-Run-Font"}] }),
    );
    assert!(
        s.wait_for(|c| !c.engine().problems(id(1)).is_empty()),
        "the stage host's answer\n{}",
        seen(&s)
    );
    assert_eq!(
        problems(&s, 1),
        vec![CueProblem::MissingFont {
            font: "No-Such-Run-Font".into()
        }]
    );
    set_geometry(&mut s, 1, serde_json::json!({ "runs": [] }));
    assert!(
        s.wait_for(|c| c.engine().problems(id(1)).is_empty()),
        "{}",
        seen(&s)
    );
}

/// Flow "Broken states": an absurd width marks the cue broken with an invalid-size reason, which
/// clears when the value is fixed; GO on it draws nothing.
#[test]
fn a_text_cue_with_an_absurd_width_is_broken_as_an_invalid_size_until_fixed() {
    let mut s = video_show(vec![text_cue(1, "H")]);
    set_geometry(&mut s, 1, serde_json::json!({ "width": 1_000_000.0 }));
    assert_eq!(problems(&s, 1), vec![CueProblem::InvalidSize]);
    go(&mut s);
    s.run(samples(0.3));
    assert_eq!(colours(&mut s, &[[0.5, 0.5]]), vec![BLACK]);
    set_geometry(&mut s, 1, serde_json::json!({ "width": 600.0 }));
    assert_eq!(problems(&s, 1), vec![]);
    start(&mut s, 1);
    s.run(samples(0.3));
    assert_ne!(colours(&mut s, &[[0.5, 0.45]]), vec![BLACK]);
}

/// Flow "Geometry works as for Video cues": custom mode moves and scales the text's
/// picture, and fill-stage mode makes it fill the stage in a style; opacity too (rotation and
/// layer are in the test after).
#[test]
fn a_text_cues_geometry_moves_scales_fills_and_layers_its_picture() {
    let mut s = video_show(vec![text_cue(1, "H")]);
    start(&mut s, 1);
    s.run(samples(0.5));
    // Custom, unmoved: the 800 px picture is in the middle.
    assert_eq!(
        colours(&mut s, &[[0.5, 0.05], [0.31, 0.5]]),
        vec![BLACK, BLUE]
    );
    // Moved up (y is up) by 300 px and scaled to half: 400 px wide around x 0.5, 0.2778 up.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({ "translation": {"x": 0.0, "y": 300.0}, "scale": {"x": 0.5, "y": 0.5} }),
    );
    assert_eq!(
        colours(&mut s, &[[0.31, 0.5], [0.45, 0.22]]),
        vec![BLACK, BLUE],
        "moved up and halved"
    );
    // Fill stage, stretched: the picture is the whole stage, blue at the corners.
    set_geometry(
        &mut s,
        1,
        serde_json::json!({ "fill_stage": true, "fill_style": "stretch" }),
    );
    assert_eq!(
        colours(&mut s, &[[0.02, 0.02], [0.98, 0.98]]),
        vec![BLUE, BLUE]
    );
    // Opacity: half blue over the black.
    set_geometry(&mut s, 1, serde_json::json!({ "opacity": 0.5 }));
    let half = colours(&mut s, &[[0.02, 0.02]])[0];
    assert!((100..160).contains(&half[2]), "{half:?}");
}

/// The same flow's rotation and layer parts: a quarter turn stands the picture up, and of two
/// Text cues on one stage the higher layer is on top whatever the start order.
#[test]
fn a_text_cue_turns_and_stacks_by_layer() {
    let mut s = video_show(vec![text_cue(1, "H")]);
    start(&mut s, 1);
    s.run(samples(0.5));
    // Upright: the wide picture covers the middle row and not the top.
    assert_eq!(
        colours(&mut s, &[[0.31, 0.5], [0.5, 0.2]]),
        vec![BLUE, BLACK]
    );
    set_geometry(
        &mut s,
        1,
        serde_json::json!({"orientation": turned(openlab_core::Axis::Z, 90.0)}),
    );
    let turned_up = colours(&mut s, &[[0.31, 0.5], [0.5, 0.2]]);
    assert_eq!(turned_up[0], BLACK, "no longer wide");
    assert_ne!(turned_up[1], BLACK, "a quarter turn: tall instead of wide");
    // Layers: a red background for cue 2, started later; layer 10 for cue 1 keeps blue on top.
    let mut s = video_show(vec![text_cue(1, "H"), text_cue(2, "H")]);
    set_geometry(&mut s, 2, serde_json::json!({"background": "#ff0000"}));
    let point = [[0.31, 0.5]];
    set_geometry(&mut s, 1, serde_json::json!({"layer": 10}));
    set_geometry(&mut s, 2, serde_json::json!({"layer": 5}));
    start(&mut s, 1);
    s.run(samples(0.2));
    start(&mut s, 2);
    s.run(samples(0.3));
    assert_eq!(colours(&mut s, &point), vec![BLUE], "layer 10 over layer 5");
    set_geometry(&mut s, 2, serde_json::json!({"layer": 10}));
    assert_eq!(
        colours(&mut s, &point),
        vec![RED],
        "same layer: later-started"
    );
    set_geometry(&mut s, 1, serde_json::json!({"layer": 11}));
    assert_eq!(colours(&mut s, &point), vec![BLUE], "raised while playing");
}

// ---------------------------------------------------------------------------------------------
// A GO that stops one picture and starts another (#933).

/// Two timeline groups: 10 holds Video cue 1, 20 holds Video cue 3 and Stop cue 4 (no fade)
/// aimed at cue 1, each Video cue showing `first` and `second`. With `sound`, group 10 also
/// plays it (Audio cue 2, on output 0) and group 20 stops it (Stop cue 5, no fade).
fn scene_change(first: &Path, second: &Path, sound: Option<&Path>) -> Workspace {
    let group = |n: u128, children: Vec<Cue>| {
        cue(
            n,
            CueKind::Group {
                mode: openlab_core::GroupMode::Timeline,
                crossfade: Default::default(),
                children,
            },
        )
    };
    let stop = |n: u128, target: u128| {
        cue(
            n,
            CueKind::Stop {
                target: Some(id(target)),
            },
        )
    };
    let mut one = vec![still_cue(1, first, None)];
    let mut two = vec![still_cue(3, second, None), stop(4, 1)];
    if let Some(sound) = sound {
        one.push(audio(2, sound, 0));
        two.push(stop(5, 2));
    }
    workspace(vec![group(10, one), group(20, two)])
}

/// The picture id and sample of each line of `lines` of type `kind` (`play`, `stop`).
fn link_dates(lines: &[String], kind: &str) -> Vec<(usize, u64, u64)> {
    (lines.iter().enumerate())
        .filter_map(|(i, line)| {
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            let field = |name: &str| v.get(name).cloned().unwrap_or_default();
            if field("type") != kind {
                return None;
            }
            Some((i, field("picture").as_u64()?, field("at").as_u64()?))
        })
        .collect()
}

/// Flow (#933): two groups each showing the same still, the second's Stop cue aimed at the
/// first's Video cue, the second's picture opened ahead → GO → the stage never draws a frame
/// with neither picture. The stage host draws after every line it reads, so the second
/// picture's play must reach it before the first's stop: a stop read first is a frame of the
/// stage's black (#933 measured one in most GOs on a real display). Both are dated alike, and
/// the stage shows the still on every block after the GO.
#[test]
fn two_groups_showing_the_same_still_go_never_draws_a_frame_with_neither_picture() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let gate = WriterGate::default();
    let mut s = video_show_host(scene_change(&png, &png, None), &[], |h| {
        h.writer_gate = Some(gate.clone());
    });
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(on_stage(&mut s, "the first group's still"), 0);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "{}",
        seen(&s)
    );
    let first = link_dates(&gate.written(), "play");
    let [(_, old, _)] = first[..] else {
        panic!("one play for the first GO: {first:?}");
    };
    let from = gate.written().len();
    let at = go(&mut s);
    for _ in 0..(samples(0.2) / BLOCK) {
        s.run(BLOCK);
        assert_eq!(on_stage(&mut s, "after the second GO"), 0);
    }
    expect_state(&s, 1, CueState::Idle, "stopped by cue 4");
    expect_state(&s, 3, CueState::Running, "");
    let lines = gate.written().split_off(from);
    let plays = link_dates(&lines, "play");
    let stops = link_dates(&lines, "stop");
    let ([(play, new, play_at)], [(stop, stopped, stop_at)]) = (&plays[..], &stops[..]) else {
        panic!("one play and one stop for the second GO: {lines:#?}");
    };
    assert_eq!(*stopped, old, "the first picture is stopped");
    assert_ne!(*new, old);
    assert_eq!((*play_at, *stop_at), (at, at), "on the GO's sample");
    assert!(play < stop, "the play is read before the stop: {lines:#?}");
}

/// Flow (#933): as above, the first group also playing a sound the second group's Stop cue
/// stops, and the second group's picture still opening at the GO (its file on a slow disk, not
/// opened ahead) → the first picture stays on the stage and its sound is heard until the
/// second starts, then the second shows and the sound is silent; the stage is never black in
/// between.
#[test]
fn a_still_opening_at_the_go_leaves_the_stopped_picture_and_sound_until_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let slow = dir.path().join("openlab-test-slow-open.png");
    std::fs::copy(&png, &slow).unwrap();
    let tone = wav(&dc(usize::try_from(samples(10.0)).unwrap(), 0.5));
    let ws = scene_change(&png, &slow, Some(&tone));
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(on_stage(&mut s, "the first group's still"), 0);
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    expect_state(&s, 1, CueState::Idle, "stopped by cue 4");
    expect_state(&s, 2, CueState::Idle, "stopped by cue 5");
    assert_eq!(s.control().pictures_waiting(), 1, "{}", seen(&s));
    assert_eq!(
        on_stage(&mut s, "while the second opens"),
        0,
        "the first picture is still up"
    );
    let heard = s.channel(0);
    assert!(
        heard[usize::try_from(at).unwrap()..]
            .iter()
            .all(|x| *x > 0.4),
        "the sound plays on while the second opens"
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    s.wait_for_pictures(true);
    let started = s.rendered();
    for _ in 0..(samples(0.1) / BLOCK) {
        s.run(BLOCK);
        assert_eq!(on_stage(&mut s, "once the second starts"), 0);
    }
    let ended = started + samples(0.05);
    assert!(
        silent(&s, ended, s.rendered()),
        "the sound stops with the second's start"
    );
    assert!(
        s.wait_for(|c| c.pictures_live() == 1),
        "only the second picture is left: {}",
        seen(&s)
    );
}

/// Flow (#933): as above, and the operator panics while the second picture still opens → the
/// first group's sound, kept playing for the open, fades out over the panic time as every
/// other sound would, never cut at once.
#[test]
fn a_panic_while_a_go_waits_for_its_picture_fades_the_sound_it_kept_playing() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let slow = dir.path().join("openlab-test-slow-open.png");
    std::fs::copy(&png, &slow).unwrap();
    let tone = wav(&dc(usize::try_from(samples(10.0)).unwrap(), 0.5));
    let mut ws = scene_change(&png, &slow, Some(&tone));
    ws.settings.panic_duration = 1.0;
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    go(&mut s);
    s.run(samples(0.5));
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.2));
    assert_eq!(s.control().pictures_waiting(), 1, "{}", seen(&s));
    s.transport(TransportAction::PANIC);
    let panicked = s.rendered();
    run_to(&mut s, panicked + samples(0.6));
    let heard = s.channel(0);
    let level = |t: f64| heard[usize::try_from(panicked + samples(t)).unwrap()];
    assert!(level(0.25) > 0.1, "still fading 0.25 s in: {}", level(0.25));
    assert!(level(0.5) > 0.0, "still fading 0.5 s in: {}", level(0.5));
    assert!(
        level(0.5) < level(0.1),
        "falling: {} then {}",
        level(0.1),
        level(0.5)
    );
}

/// Flow (#933): as above, the second group's Stop cue waiting 0.2 s before it stops the first
/// picture, the second still opening then → the first picture stays on the stage until the
/// second starts; the stage is never empty in between.
#[test]
fn a_stop_cue_after_a_wait_leaves_the_stopped_picture_until_the_one_still_opening_starts() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let slow = dir.path().join("openlab-test-slow-open.png");
    std::fs::copy(&png, &slow).unwrap();
    let mut ws = scene_change(&png, &slow, None);
    ws.find_cue_mut(id(4)).unwrap().pre_wait = 0.2;
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    go(&mut s);
    s.run(samples(0.5));
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    expect_state(&s, 1, CueState::Idle, "stopped by cue 4");
    assert_eq!(s.control().pictures_waiting(), 1, "{}", seen(&s));
    assert_eq!(
        on_stage(&mut s, "while the second opens"),
        0,
        "the first picture is still up"
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    s.wait_for_pictures(true);
    for _ in 0..(samples(0.1) / BLOCK) {
        s.run(BLOCK);
        assert_eq!(on_stage(&mut s, "once the second starts"), 0);
    }
    assert!(
        s.wait_for(|c| c.pictures_live() == 1),
        "only the second picture is left: {}",
        seen(&s)
    );
}

/// #933 review: as above, the second group's Stop cues (one for the first picture, one for its
/// sound) both waiting 0.2 s, the second picture's open hung → the sound plays on with the
/// picture while the second opens, and goes 2 s after the Stop cues fired, never cut to
/// silence at their wait.
#[test]
fn a_stop_cue_after_a_wait_keeps_the_stopped_sound_with_its_picture_no_longer_than_two_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let slow = dir.path().join("openlab-test-slow-open.png");
    std::fs::copy(&png, &slow).unwrap();
    let tone = wav(&dc(usize::try_from(samples(10.0)).unwrap(), 0.5));
    let mut ws = scene_change(&png, &slow, Some(&tone));
    for n in [4, 5] {
        ws.find_cue_mut(id(n)).unwrap().pre_wait = 0.2;
    }
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    go(&mut s);
    s.run(samples(0.5));
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(2.6));
    expect_state(&s, 2, CueState::Idle, "stopped by cue 5");
    assert_eq!(s.control().pictures_waiting(), 1, "{}", seen(&s));
    let heard = s.channel(0);
    let from = usize::try_from(at).unwrap();
    let to = usize::try_from(at + samples(2.1)).unwrap();
    assert!(
        heard[from..to].iter().all(|x| *x > 0.4),
        "the sound plays on with the picture while the second opens"
    );
    assert!(
        silent(&s, at + samples(2.35), s.rendered()),
        "the sound went 2 s after the Stop cues"
    );
}

/// Flow (#933): as above, the second picture's open hung (a stalled disk) → the first picture
/// and its sound, stopped by the GO, go 2 s after it, the second still waiting; once the second
/// opens it shows.
#[test]
fn a_hung_open_keeps_the_stopped_picture_and_sound_no_longer_than_two_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let slow = dir.path().join("openlab-test-slow-open.png");
    std::fs::copy(&png, &slow).unwrap();
    let tone = wav(&dc(usize::try_from(samples(10.0)).unwrap(), 0.5));
    let ws = scene_change(&png, &slow, Some(&tone));
    let mut s = video_show_config(ws, &HAND_LIMITS, |_| {}, |c| c.prime_cues = 0);
    go(&mut s);
    s.run(samples(0.5));
    s.wait_for_pictures(false);
    let at = go(&mut s);
    run_to(&mut s, at + samples(1.5));
    assert_eq!(
        on_stage(&mut s, "1.5 s in"),
        0,
        "the first picture is still up"
    );
    run_to(&mut s, at + samples(2.5));
    assert_eq!(s.control().pictures_waiting(), 1, "{}", seen(&s));
    assert_eq!(shown(&mut s), None, "the first picture went: {}", seen(&s));
    let heard = s.channel(0);
    assert!(
        heard[usize::try_from(at + samples(1.5)).unwrap()] > 0.4,
        "heard 1.5 s in"
    );
    assert!(
        silent(&s, at + samples(2.1), s.rendered()),
        "the sound went 2 s in"
    );
    s.control().advance_stage_media_clock(SLOW_OPEN_MS);
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    s.wait_for_pictures(true);
    s.run(BLOCK);
    assert_eq!(on_stage(&mut s, "once the second starts"), 0);
}

/// Flow (#933): as above, the second group's Video cue just given a new file whose probe has
/// not answered at the GO → the first picture stays on the stage and its sound plays on until
/// the second picture is read and starts; the stage is never empty in between.
#[test]
fn a_go_waiting_for_its_new_files_probe_leaves_the_stopped_picture_and_sound_until_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let a = make(dir.path(), "a.png", "png", None);
    let b = make(dir.path(), "b.png", "png", None);
    let tone = wav(&dc(usize::try_from(samples(10.0)).unwrap(), 0.5));
    let mut s = gated_video_show_of(scene_change(&a, &a, Some(&tone)));
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), Some(0), "the first group's still");
    GATED.lock().unwrap().push(b.clone());
    set_media(&mut s, 3, &b);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.5));
    expect_state(&s, 1, CueState::Idle, "stopped by cue 4");
    assert_eq!(shown(&mut s), Some(0), "the first picture is still up");
    let heard = s.channel(0);
    assert!(
        heard[usize::try_from(at).unwrap()..]
            .iter()
            .all(|x| *x > 0.4),
        "the sound plays on while the second's file is read"
    );
    release_probe(&b);
    s.settle_media();
    assert!(s.wait_for(|c| c.pictures_waiting() == 0), "{}", seen(&s));
    let started = s.rendered();
    for _ in 0..(samples(0.1) / BLOCK) {
        s.run(BLOCK);
        assert_eq!(shown(&mut s), Some(0), "once the second starts");
    }
    assert!(
        silent(&s, started + samples(0.05), s.rendered()),
        "the sound stops with the second's start"
    );
    assert!(
        s.wait_for(|c| c.pictures_live() == 1),
        "only the second picture is left: {}",
        seen(&s)
    );
}

/// The lines `gate` recorded once the stage host's writer has written every line the engine
/// sent it so far. The writer is a thread of its own, behind the supervisor's queue: an offline
/// run renders seconds of show in milliseconds and can end before a loaded machine has written
/// its last lines. So a marker (the unload of a picture the engine never made, which the stage
/// host ignores) is sent behind them on the same queue and waited for; the lines are those
/// before it.
fn link_lines_sent(s: &mut OfflineShow, gate: &WriterGate) -> Vec<String> {
    const MARKER_PICTURE: u64 = 1 << 52;
    s.control().send_stage_picture(ToStage::Unload {
        picture: MARKER_PICTURE,
    });
    let marker = |line: &String| {
        serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| {
            v.get("type").is_some_and(|t| t == "unload")
                && v.get("picture").and_then(serde_json::Value::as_u64) == Some(MARKER_PICTURE)
        })
    };
    assert!(
        s.wait_for(|_| gate.written().iter().any(marker)),
        "the stage host's writer never wrote the marker: {}",
        seen(s)
    );
    let mut lines = gate.written();
    let at = lines.iter().position(marker).unwrap();
    lines.truncate(at);
    lines
}

/// The latest clock told the stage host in `lines`.
fn last_link_clock(lines: &[String]) -> Option<u64> {
    (lines.iter())
        .filter_map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            (v.get("type")? == "clock").then(|| v.get("sample")?.as_u64())?
        })
        .max()
}

/// The first group's still up and the second's cue given a new file whose probe is held, GO,
/// then `meanwhile` (a Panic, the hold limit, the probe failing) lets the first picture's held
/// stop go, with no new picture up to keep clocks going: the stage host, which draws by the clock it is told, is told a clock at or past
/// the stop's end (its `at` and fade), so the stopped picture leaves the stage.
fn a_held_stop_is_followed_by_a_clock_past_its_end(
    meanwhile: impl FnOnce(&mut OfflineShow, &Path),
) {
    let dir = tempfile::tempdir().unwrap();
    let a = make(dir.path(), "a.png", "png", None);
    let b = make(dir.path(), "b.png", "png", None);
    let gate = WriterGate::default();
    let mut s = gated_video_show_host(scene_change(&a, &a, None), |h| {
        h.writer_gate = Some(gate.clone());
    });
    go(&mut s);
    s.run(samples(0.5));
    assert_eq!(shown(&mut s), Some(0), "the first group's still");
    let from = gate.written().len();
    GATED.lock().unwrap().push(b.clone());
    set_media(&mut s, 3, &b);
    go(&mut s);
    meanwhile(&mut s, &b);
    s.run(samples(5.0));
    release_probe(&b);
    let lines = link_lines_sent(&mut s, &gate).split_off(from);
    let stops = link_dates(&lines, "stop");
    let [(i, _, at)] = stops[..] else {
        panic!("one stop: {lines:#?}");
    };
    let v: serde_json::Value = serde_json::from_str(lines.get(i).unwrap()).unwrap();
    let end = at
        + v.get("fade")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
    let clock = last_link_clock(&lines).unwrap_or(0);
    assert!(
        clock >= end,
        "the last clock told ({clock}) passes the stop's end ({end}): {lines:#?}"
    );
}

/// #933 review: the operator panics while a GO waits for its picture's file to be read → the
/// stopped picture fades out over the panic time and leaves the stage.
#[test]
fn a_panic_while_a_go_waits_for_its_probe_takes_the_stopped_picture_off_the_stage() {
    a_held_stop_is_followed_by_a_clock_past_its_end(|s, _| {
        s.run(samples(0.5));
        s.transport(TransportAction::PANIC);
        s.run(samples(3.0));
    });
}

/// #933 review: a GO's picture's file is read for longer than the hold limit → the stopped
/// picture's stop goes then and it leaves the stage.
#[test]
fn a_probe_slower_than_the_hold_limit_takes_the_stopped_picture_off_the_stage() {
    a_held_stop_is_followed_by_a_clock_past_its_end(|s, _| s.run(samples(3.0)));
}

/// #933 review: a GO's picture's file turns out unreadable → the stopped picture's stop goes
/// and it leaves the stage.
#[test]
fn a_probe_that_fails_takes_the_stopped_picture_off_the_stage() {
    a_held_stop_is_followed_by_a_clock_past_its_end(|s, b| {
        s.run(samples(0.5));
        std::fs::write(b, b"not a picture").unwrap();
        release_probe(b);
        s.settle_media();
    });
}

/// Flow "GO a Text cue standing by": a Text cue at the playhead is drawn on the stage host ahead,
/// as a Video cue's file is opened ahead, so its GO starts it on time with no wait for the
/// stage host and no late-start notice; text edited after it was drawn ahead is drawn again,
/// and the GO shows the edited text.
#[test]
fn a_text_cue_standing_by_starts_at_its_go_with_no_wait_and_shows_its_text_as_last_edited() {
    let mut s = video_show(vec![text_cue(1, "H")]);
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "drawn ahead: {:?}",
        s.control().pictures_primed()
    );
    set_geometry(&mut s, 1, serde_json::json!({ "text": "H\nH" }));
    assert!(
        s.wait_for(|c| c.pictures_primed() == (1, 1)),
        "the edited text drawn ahead: {:?}",
        s.control().pictures_primed()
    );
    s.wait_for_pictures(false);
    notices(&mut s);
    go(&mut s);
    s.run(BLOCK);
    assert_eq!(s.control().pictures_waiting(), 0, "started at its GO");
    s.run(samples(0.2));
    assert_eq!(notices(&mut s), Vec::<String>::new(), "no late start");
    // Two lines of an `H` right-aligned in its 800 px picture: two runs of green down a stem.
    let column = along_y(&mut s, 0.22, 0.78, 0.65, 60);
    assert_eq!(runs_of(&column, GREEN), 2, "the edited text\n{column:?}");
}

// ---------------------------------------------------------------------------------------------
// Region grids (#889 part 1; QLab 5 manual p. 228): a region's Grid box draws a test grid over
// its place on its route's display, a view aid that is never saved and never an undo step.

/// Shows or hides the test grid of regions `n` of Stage 1, as the editor's Grid boxes do.
fn set_grids(s: &mut OfflineShow, regions: &[u128], show: bool) -> Outcome {
    let regions = regions.iter().map(|&n| region_n(n)).collect();
    let outcome = ask(
        s,
        Request::SetRegionGrids {
            stage: stage_id(),
            regions,
            show,
        },
    );
    s.run(BLOCK);
    s.settle_stages();
    outcome
}

fn set_shade(s: &mut OfflineShow, shade: openlab_core::stage_link::GridShade) -> Outcome {
    let outcome = ask(
        s,
        Request::SetGridShade {
            stage: stage_id(),
            shade,
        },
    );
    s.run(BLOCK);
    s.settle_stages();
    outcome
}

/// Region A (the left half of Stage 1, 1920 x 1080 of 3840 x 1080) as its route's display shows
/// it: the outline at its left edge, the stage's centre line across it, a line 128 pixels from the
/// stage's centre line (down its right side), and a cell between lines.
const GRID_EDGE: [f32; 2] = [0.0005, 0.3];
const GRID_ACROSS: [f32; 2] = [0.25, 0.5];
const GRID_DOWN: [f32; 2] = [0.9333, 0.25];
const GRID_CELL: [f32; 2] = [0.25, 0.3];
const GRID_POINTS: [[f32; 2]; 4] = [GRID_EDGE, GRID_ACROSS, GRID_DOWN, GRID_CELL];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// #889 Grid box: Stage 1 across two routes with nothing playing, A's box ticked → V1 shows the
/// grid (outline, lines, black between) and V2, B's place, stays black; unticked → V1 as before.
/// A view aid: the workspace is not changed and there is no undo step for it.
#[test]
fn a_regions_grid_box_draws_its_grid_over_its_place_and_nothing_else() {
    let mut s = routed_show(
        split_workspace(vec![]),
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
    );
    let before = s.control().workspace().clone();
    assert_eq!(display_shows(&mut s, "V1", &GRID_POINTS).1, [BLACK; 4]);
    assert!(matches!(set_grids(&mut s, &[1], true), Outcome::Ok(_)));
    assert_eq!(
        display_shows(&mut s, "V1", &GRID_POINTS).1,
        [WHITE, WHITE, WHITE, BLACK],
        "the grid over A's place"
    );
    assert_eq!(
        display_shows(&mut s, "V2", &GRID_POINTS).1,
        [BLACK; 4],
        "B's place has none"
    );
    assert_eq!(*s.control().workspace(), before, "not saved, not edited");
    assert!(
        matches!(set_grids(&mut s, &[1], false), Outcome::Ok(_)),
        "unticked"
    );
    assert_eq!(display_shows(&mut s, "V1", &GRID_POINTS).1, [BLACK; 4]);
    // No undo step was made by either click: an undo has nothing of theirs to undo.
    step(&mut s, true);
    assert_eq!(*s.control().workspace(), before);
}

/// #889 Grid on an unplugged display: A's grid is on while V1 goes away: its route says the
/// display is missing, nothing fails, B's place on V2 is untouched; V1 plugged back draws the
/// grid again at once, with nothing asked (the grid stays on, as route guides do).
#[test]
fn a_region_grid_on_an_unplugged_display_comes_back_with_the_display() {
    let mut s = routed_show(
        split_workspace(vec![]),
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
    );
    assert!(matches!(set_grids(&mut s, &[1], true), Outcome::Ok(_)));
    assert_eq!(
        display_shows(&mut s, "V1", &GRID_POINTS).1,
        [WHITE, WHITE, WHITE, BLACK]
    );
    let v1 = s.control().displays()[0].clone();
    let v2 = s.control().displays()[1].clone();
    s.control_mut().set_virtual_displays(vec![v2.clone()]);
    let missing = RouteState::DisplayMissing {
        display: "V1".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_n(1)) == Some(&missing)));
    assert!(problems_none_failed(&s));
    assert_eq!(
        display_shows(&mut s, "V2", &GRID_POINTS).1,
        [BLACK; 4],
        "the other display is unaffected"
    );
    s.control_mut().set_virtual_displays(vec![v1, v2]);
    assert!(s.wait_for(|c| c.route_state(route_n(1)) == Some(&shown_on("V1").unwrap())));
    assert_eq!(
        display_shows(&mut s, "V1", &GRID_POINTS).1,
        [WHITE, WHITE, WHITE, BLACK],
        "the grid is back with the display"
    );
    assert_eq!(display_shows(&mut s, "V2", &GRID_POINTS).1, [BLACK; 4]);
}

/// #889 Grid over a playing cue, shade: the grid is drawn over the picture, which keeps playing;
/// the light shade draws black lines; unticked, the picture alone, no black frame. A region on no
/// route has a box too (its grid shows on the canvas only: nothing on any display).
#[test]
fn a_regions_grid_draws_over_a_playing_picture_and_leaves_it_running() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (75, 25));
    let mut ws = split_workspace(vec![over_stage(video_cue(1, Some(&movie)))]);
    ws.stages = vec![regioned_stage(
        3840,
        &[(0, 1920, Some(1)), (1920, 1920, Some(2)), (0, 960, None)],
    )];
    let mut s = routed_show(ws, "V1:1920x1080,V2:1920x1080", &[(1, "V1"), (2, "V2")]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    let picture = display_shows(&mut s, "V1", &GRID_POINTS).1;
    assert!(near_colours(&picture, &[RED; 4]), "{picture:?}");
    assert!(matches!(set_grids(&mut s, &[1], true), Outcome::Ok(_)));
    run_to(&mut s, at + samples(0.6));
    let shown = display_shows(&mut s, "V1", &GRID_POINTS).1;
    assert_eq!(&shown[..3], [WHITE; 3], "the grid over the picture");
    assert!(near_colours(&shown[3..], &[RED]), "the picture between");
    assert!(split_frame(&mut s).is_some(), "the picture still runs");
    set_shade(&mut s, openlab_core::stage_link::GridShade::Light);
    assert_eq!(
        display_shows(&mut s, "V1", &[GRID_ACROSS]).1,
        [BLACK],
        "light: black lines"
    );
    assert!(matches!(set_grids(&mut s, &[1], false), Outcome::Ok(_)));
    let after = display_shows(&mut s, "V1", &GRID_POINTS).1;
    assert!(near_colours(&after, &[RED; 4]), "{after:?}");
    expect_state(&s, 1, CueState::Running, "still playing");
    // A region on no route: accepted, nothing drawn anywhere.
    assert!(matches!(set_grids(&mut s, &[3], true), Outcome::Ok(_)));
    let still = display_shows(&mut s, "V1", &GRID_POINTS).1;
    assert!(near_colours(&still, &[RED; 4]), "{still:?}");
}

/// #889 Grid box, every path: an unknown stage or region, or more regions than a stage has, is
/// refused and changes nothing; a region removed takes its grid with it and its undo brings it
/// back without one.
#[test]
fn region_grid_requests_are_checked_and_a_removed_region_takes_its_grid_with_it() {
    let mut s = routed_show(
        split_workspace(vec![]),
        "V1:1920x1080,V2:1920x1080",
        &[(1, "V1"), (2, "V2")],
    );
    let code = |o: Outcome| match o {
        Outcome::Error(e) => e.code,
        Outcome::Ok(_) => panic!("not refused"),
    };
    assert_eq!(
        code(set_grids(&mut s, &[1, 77], true)),
        openlab_core::protocol::ErrorCode::NotFound
    );
    assert_eq!(display_shows(&mut s, "V1", &GRID_POINTS).1, [BLACK; 4]);
    let many: Vec<u128> = (0..=openlab_core::MAX_REGIONS as u128).collect();
    assert_eq!(
        code(set_grids(&mut s, &many, true)),
        openlab_core::protocol::ErrorCode::BadRequest
    );
    let unknown = ask(
        &mut s,
        Request::SetGridShade {
            stage: StageId(Uuid::from_u128(0xdead)),
            shade: openlab_core::stage_link::GridShade::Light,
        },
    );
    assert_eq!(code(unknown), openlab_core::protocol::ErrorCode::NotFound);
    assert!(matches!(set_grids(&mut s, &[1], true), Outcome::Ok(_)));
    edited(
        &mut s,
        openlab_core::Command::RemoveRegion {
            stage: stage_id(),
            id: region_n(1),
        },
    );
    stepped(&mut s, true);
    assert_eq!(s.control().workspace().stages[0].regions.len(), 2);
    assert_eq!(
        display_shows(&mut s, "V1", &GRID_POINTS).1,
        [BLACK; 4],
        "the undo brings the region back without its grid"
    );
}

// ---------------------------------------------------------------------------------------------
// Warping (VID-08, #889 part 2; QLab 5 manual pp. 230-232): a region's warp moves its picture's
// corners and inner points on its route; the stage host draws it so on the display.

/// Stage 1 (1920 x 1080) with one region, A, filling Output 1 on the virtual display V1.
fn warp_show(cues: Vec<Cue>) -> OfflineShow {
    let mut ws = workspace(cues);
    ws.routes = vec![output_route(1, 1920, 1080)];
    ws.stages = vec![regioned_stage(1920, &[(0, 1920, Some(1))])];
    routed_show(ws, "V1:1920x1080", &[(1, "V1")])
}

/// A's warp with its top-right corner pulled in to 60 % across, 30 % down.
fn pinned_warp() -> openlab_core::Warp {
    pulled(0, [600_000, 300_000])
}

/// A 1 x 1 warp of A with the point `at` (row by row, 0 to 15) moved to `to`.
fn pulled(at: usize, to: [u32; 2]) -> openlab_core::Warp {
    let mut w = openlab_core::Warp::identity(1, 1);
    let at = if at == 0 { 3 } else { at };
    if let Some(p) = w.points.get_mut(at) {
        *p = to;
    }
    w
}

/// A's warp as the workspace holds it.
fn a_warp(s: &OfflineShow) -> Option<openlab_core::Warp> {
    let ws = s.control().workspace();
    let stage = ws.stages.first()?;
    stage.regions.first()?.warp.clone()
}

fn set_warp(warp: Option<openlab_core::Warp>) -> openlab_core::Command {
    openlab_core::Command::SetRegionProperty {
        stage: stage_id(),
        id: region_n(1),
        property: openlab_core::RegionProperty::Warp { value: warp },
    }
}

fn set_kind(kind: openlab_core::WarpKind) -> openlab_core::Command {
    openlab_core::Command::SetRouteProperty {
        id: route_n(1),
        property: openlab_core::RouteProperty::WarpKind { value: kind },
    }
}

/// The middle of each of the test card's four quadrants, as fractions of the picture.
const QUADRANTS: [[f64; 2]; 4] = [[0.25, 0.33], [0.75, 0.33], [0.25, 0.78], [0.75, 0.78]];
const QUADRANT_COLOURS: [[u8; 4]; 4] = [RED, GREEN, BLUE, YELLOW];

/// Where a warp of `kind` draws each quadrant's middle on the display (the route fills V1).
fn warped_quadrants(warp: &openlab_core::Warp, kind: openlab_core::WarpKind) -> Vec<[f32; 2]> {
    QUADRANTS
        .iter()
        .map(|&[u, v]| {
            let [x, y] = warp.map(kind, u, v);
            [x as f32, y as f32]
        })
        .collect()
}

/// Near each corner of the display: top left, top right, bottom left, bottom right.
const CORNERS: [[f32; 2]; 4] = [[0.03, 0.2], [0.97, 0.2], [0.03, 0.97], [0.97, 0.97]];

/// #889 Corner pin: region A fills its route with the test card up → A's top-right corner pulled
/// in → the picture on the display is pinched to match: each quadrant is drawn where the warp
/// puts it, the display's top-right corner is black, the other three corners keep the picture;
/// one undo restores the unwarped picture exactly and redo the warp.
#[test]
fn corner_pin() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = warp_show(vec![still_cue(1, &png, None)]);
    go(&mut s);
    s.run(samples(0.2));
    let unwarped = display_shows(&mut s, "V1", &CORNERS).1;
    assert_eq!(unwarped, [RED, GREEN, BLUE, YELLOW], "the card fills V1");
    edited(&mut s, set_warp(Some(pinned_warp())));
    let warp = pinned_warp();
    let points = warped_quadrants(&warp, openlab_core::WarpKind::Perspective);
    assert_eq!(
        display_shows(&mut s, "V1", &points).1,
        QUADRANT_COLOURS,
        "each quadrant where the perspective warp puts it"
    );
    assert_eq!(
        display_shows(&mut s, "V1", &CORNERS).1,
        [RED, BLACK, BLUE, YELLOW],
        "pinched at the top right only"
    );
    assert_eq!(
        stage_shows(&mut s, stage_id(), &[[0.97, 0.2]]).1,
        [GREEN],
        "the stage itself (its monitor) is unwarped"
    );
    stepped(&mut s, true);
    assert_eq!(
        display_shows(&mut s, "V1", &CORNERS).1,
        unwarped,
        "undone exactly"
    );
    stepped(&mut s, false);
    assert_eq!(
        display_shows(&mut s, "V1", &CORNERS).1,
        [RED, BLACK, BLUE, YELLOW]
    );
}

/// #889 Mesh splits and Warp type: stepping A's mesh up (2, 4, ... 32) leaves the display as it
/// was; Linear redraws A with straight interpolation (the quadrants where a bilinear warp puts
/// them) and Bézier with curves; back to Perspective the first picture returns exactly.
#[test]
fn mesh_splits_and_warp_type() {
    let dir = tempfile::tempdir().unwrap();
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = warp_show(vec![still_cue(1, &png, None)]);
    go(&mut s);
    s.run(samples(0.2));
    edited(&mut s, set_warp(Some(pinned_warp())));
    let perspective = warped_quadrants(&pinned_warp(), openlab_core::WarpKind::Perspective);
    let probe: Vec<[f32; 2]> = perspective.iter().chain(&CORNERS).copied().collect();
    let first = display_shows(&mut s, "V1", &probe).1;
    for n in [2u8, 4, 8, 16, 32] {
        edited(
            &mut s,
            openlab_core::Command::SetRegionProperty {
                stage: stage_id(),
                id: region_n(1),
                property: openlab_core::RegionProperty::MeshSplits {
                    columns: n,
                    rows: n,
                },
            },
        );
        assert_eq!(display_shows(&mut s, "V1", &probe).1, first, "{n} x {n}");
    }
    let warp = a_warp(&s).unwrap();
    assert_eq!((warp.columns, warp.rows), (32, 32));
    edited(&mut s, set_kind(openlab_core::WarpKind::Linear));
    let linear = warped_quadrants(&warp, openlab_core::WarpKind::Linear);
    assert_eq!(display_shows(&mut s, "V1", &linear).1, QUADRANT_COLOURS);
    // A Bézier handle pulled out bends the picture along a curve.
    edited(&mut s, set_kind(openlab_core::WarpKind::Bezier));
    let mut curved = pulled(1, [333_333, 200_000]);
    if let Some(p) = curved.points.get_mut(2) {
        *p = [666_667, 200_000];
    }
    edited(&mut s, set_warp(Some(curved.clone())));
    let bent = warped_quadrants(&curved, openlab_core::WarpKind::Bezier);
    assert_eq!(display_shows(&mut s, "V1", &bent).1, QUADRANT_COLOURS);
    assert_eq!(
        display_shows(&mut s, "V1", &[[0.5, 0.05]]).1,
        [BLACK],
        "the top edge bent down off the top of V1"
    );
    // Undo the curve and the kinds: Perspective's first picture exactly.
    stepped(&mut s, true);
    stepped(&mut s, true);
    stepped(&mut s, true);
    assert_eq!(
        s.control().workspace().routes.first().map(|r| r.warp),
        Some(openlab_core::WarpKind::Perspective)
    );
    assert_eq!(display_shows(&mut s, "V1", &probe).1, first);
}

/// #889 Warp while playing: a Video cue playing on the stage → A warped by a drag (steps with one
/// key) → the display shows the picture warped at once and the picture keeps running (its frame
/// moves on, the cue plays); a second cue's GO draws warped too; one undo puts back the
/// unwarped picture.
#[test]
fn warp_while_playing() {
    let dir = tempfile::tempdir().unwrap();
    let movie = movie!(dir.path(), "clip.mov", (75, 25));
    let png = make(dir.path(), "card.png", "png", None);
    let mut s = warp_show(vec![
        over_stage(video_cue(1, Some(&movie))),
        still_cue(2, &png, None),
    ]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(0.3));
    let before = stage_shows(&mut s, stage_id(), &[[0.5, 0.5]]).0;
    for step in 1..=5u32 {
        let w = pulled(3, [1_000_000 - step * 80_000, step * 60_000]);
        let id = s.request_id();
        s.send(ClientMessage::Command {
            id,
            command: Box::new(set_warp(Some(w))),
            coalesce: Some("warp-drag".into()),
        });
        s.run(BLOCK);
    }
    s.settle_stages();
    run_to(&mut s, at + samples(0.9));
    let warp = a_warp(&s).unwrap();
    let points = warped_quadrants(&warp, openlab_core::WarpKind::Perspective);
    let shown = display_shows(&mut s, "V1", &points).1;
    assert!(near_colours(&shown, &QUADRANT_COLOURS), "{shown:?}");
    assert!(
        near_colours(&display_shows(&mut s, "V1", &[[0.97, 0.2]]).1, &[BLACK]),
        "pinched"
    );
    let after = stage_shows(&mut s, stage_id(), &[[0.5, 0.5]]).0;
    assert!(
        matches!((before, after), (Some(a), Some(b)) if b > a),
        "the picture runs on: {before:?} then {after:?}"
    );
    expect_state(&s, 1, CueState::Running, "still playing");
    // The second cue's still, on top, is drawn warped too.
    go(&mut s);
    s.run(samples(0.3));
    assert_eq!(display_shows(&mut s, "V1", &points).1, QUADRANT_COLOURS);
    // One undo for the whole drag: unwarped.
    stepped(&mut s, true);
    assert_eq!(a_warp(&s), None, "the drag was one step");
    assert_eq!(
        display_shows(&mut s, "V1", &CORNERS).1,
        [RED, GREEN, BLUE, YELLOW]
    );
}

// Effects and blend modes (VID-10).

use openlab_video::effects::{BlendMode, Chain};
use serde_json::json;

/// Effect `n` of `kind` as a file has it, switched on.
fn effect(n: u128, kind: &str, params: serde_json::Value) -> serde_json::Value {
    json!({ "id": Uuid::from_u128(n), "kind": kind, "on": true, "params": params })
}

/// Still `file` over the whole stage on `layer`, with this blend mode and these effects.
fn looking(n: u128, file: &Path, layer: u16, look: serde_json::Value) -> Cue {
    let mut cue = placed_still(n, file, stretched(layer));
    if let CueKind::Video { picture, .. } = &mut cue.kind {
        *picture = serde_json::from_value(look).unwrap();
    }
    cue
}

/// What the maths makes of `cue`'s picture (spread over the whole stage, opaque `px` at
/// `points`), blended with `below`.
fn worked(
    cue: &Cue,
    px: &[[u8; 4]],
    points: &[[f32; 2]],
    below: Option<&[[u8; 4]]>,
) -> Vec<[u8; 4]> {
    let look = cue.kind.picture_look().unwrap();
    let chain = Chain::from(look);
    let unit = |c: [u8; 4]| c.map(|v| f32::from(v) / 255.0);
    let mut out = Vec::new();
    for (i, (px, at)) in px.iter().zip(points).enumerate() {
        let below = unit(below.map_or(BLACK, |b| *b.get(i).unwrap()));
        let [r, g, b, _] = below;
        let mode = BlendMode::from(look.blend_mode);
        let [r, g, b] = mode.composite([r, g, b], chain.apply(unit(*px), *at), 1.0);
        out.push([r, g, b, 1.0].map(|v| (v * 255.0).round() as u8));
    }
    out
}

/// Looks at the stage until it shows `want` at `points`, but for rounding. The shader is built
/// on a thread nothing here waits for: each look is a trip to the stage host and back.
fn becomes(s: &mut OfflineShow, points: &[[f32; 2]], want: &[[u8; 4]], what: &str) {
    let near = |got: &[[u8; 4]]| {
        (got.iter().flatten().zip(want.iter().flatten())).all(|(a, b)| a.abs_diff(*b) <= 2)
    };
    let mut got = Vec::new();
    for _ in 0..3_000 {
        got = colours(s, points);
        if near(&got) {
            return;
        }
        s.wait_step();
    }
    panic!("{what}: {got:?}, not {want:?}\n{}", seen(s));
}

fn stop_at_once(s: &mut OfflineShow, n: u128) {
    s.transport(TransportAction::HardStop { cue: id(n) });
    s.run(BLOCK);
}

/// The middle of each of the test card's quadrants.
fn quadrants() -> [[f32; 2]; 4] {
    QUADRANTS.map(|at| at.map(|v| v as f32))
}

/// Two stills over the whole stage: bands left to right with their colours inverted, and above
/// them bands top to bottom that take the difference.
fn blended_stills(dir: &Path) -> Vec<Cue> {
    let wide = make(dir, "wide.png", "wide-png", None);
    let tall = make(dir, "tall.png", "tall-png", None);
    let inverted = json!({ "picture_effects": [effect(1, "invert", json!({}))] });
    vec![
        looking(1, &wide, 500, inverted),
        looking(2, &tall, 501, json!({ "blend_mode": "difference" })),
    ]
}

/// Blue bands over red ones, and red over yellow.
const BLENDED_AT: [[f32; 2]; 2] = [[0.1, 0.6], [0.9, 0.1]];
const PLAIN: [[u8; 4]; 2] = [BLUE, RED];
/// Blue from the inverse of red, and red from the inverse of yellow.
const BLENDED: [[u8; 4]; 2] = [GREEN, [255, 0, 255, 255]];

/// GO on two cues: the stage shows the first with its effect and the second blended with it,
/// also when they were up before what draws them was built. A stage host started again after it
/// was killed shows the same.
#[test]
fn a_video_cues_effects_and_blend_mode_are_drawn_on_its_stage() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = video_show(blended_stills(dir.path()));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.3));
    becomes(&mut s, &BLENDED_AT, &BLENDED, "after GO");
    assert_eq!(notices(&mut s), Vec::<String>::new());
    kill_stage_host(&mut s);
    becomes(&mut s, &BLENDED_AT, &BLENDED, "started again");
}

/// What draws effects not built yet, or impossible to build: the stage host starts and opens and
/// shows pictures as ever, plain, and a cue that asks for effects has a notice only once it is
/// known that they are not drawn.
#[test]
fn pictures_are_shown_plain_while_effects_are_not_built_or_cannot_be() {
    let dir = tempfile::tempdir().unwrap();
    for what in ["held", "broken"] {
        let mut cues = blended_stills(dir.path());
        cues.push(audio(3, &wav(&dc(20_000, 0.25)), 0));
        let mut s = video_show_args(workspace(cues), &["--effects", what]);
        if what == "broken" {
            let logged = s.wait_for(|c| {
                (c.show_log().tail(30).iter()).any(|e| e.message.contains("effects cannot be"))
            });
            assert!(logged, "{}", seen(&s));
        }
        s.take_outbound();
        start(&mut s, 1);
        start(&mut s, 2);
        s.run(samples(0.3));
        assert_eq!(colours(&mut s, &BLENDED_AT), PLAIN, "{what}\n{}", seen(&s));
        expect_state(&s, 2, CueState::Running, what);
        let told = notices(&mut s);
        let unavailable = told.iter().any(|c| c == "video_effects_unavailable");
        assert_eq!(unavailable, what != "held", "{what}: {told:?}");
        // Sound is none of it.
        let at = start(&mut s, 3) as usize;
        s.run(samples(0.2));
        let heard = s.channel(0).get(at + 5..at + 1_000).unwrap().to_vec();
        assert!(heard.iter().all(|v| (v - 0.25).abs() < 0.001), "{what}");
    }
}

/// GO on a cue with each of the eight effects, then with each blend mode over another cue: the
/// stage shows what the maths makes of the picture, and never the picture as it is without.
#[test]
fn every_effect_and_blend_mode_of_a_cue_is_seen_at_its_go() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let tall = make(dir.path(), "tall.png", "tall-png", None);
    // Half bright, so that the effects that leave black and white alone are seen.
    let half = || effect(1, "exposure", json!({ "stops": -1.0 }));
    let plain = looking(99, &card, 500, json!({ "picture_effects": [half()] }));
    let kinds = [
        ("colour", json!({ "saturation": 0.0 })),
        ("exposure", json!({ "stops": -1.0 })),
        ("gamma", json!({ "power": 2.0 })),
        (
            "tint",
            json!({ "mode": 1, "red": 1.0, "green": 0.2, "blue": 0.0, "amount": 1.0 }),
        ),
        ("invert", json!({})),
        ("temperature", json!({ "kelvin": 4000.0 })),
        ("key", json!({ "screen": 1, "threshold": 0.1 })),
        ("shutter", json!({ "shape": 1, "left": 0.4, "top": 0.4 })),
    ];
    let mut cues: Vec<Cue> = (kinds.iter().zip(1..))
        .map(|((kind, params), n)| {
            let list = [half(), effect(2, kind, params.clone())];
            looking(n, &card, 500, json!({ "picture_effects": list }))
        })
        .collect();
    cues.push(plain.clone());
    let quarter = [effect(1, "exposure", json!({ "stops": -0.4 }))];
    let modes = openlab_core::BlendMode::ALL;
    for (mode, n) in modes.into_iter().zip(100..) {
        let look = json!({ "blend_mode": mode, "picture_effects": quarter });
        cues.push(looking(n, &tall, 600, look));
    }
    let at = quadrants();
    let mut s = video_show(cues.clone());
    let half_card = worked(&plain, &QUADRANT_COLOURS, &at, None);
    for ((kind, _), cue) in kinds.iter().zip(&cues) {
        let want = worked(cue, &QUADRANT_COLOURS, &at, None);
        assert_ne!(want, half_card, "{kind}");
        let n = cue.id.0.as_u128();
        start(&mut s, n);
        s.run(samples(0.1));
        becomes(&mut s, &at, &want, kind);
        stop_at_once(&mut s, n);
    }
    start(&mut s, 99);
    // The top's bands at those heights: the second, and the last.
    let bands = [GREEN, GREEN, YELLOW, YELLOW];
    let mut normal = Vec::new();
    for cue in cues.iter().skip(kinds.len() + 1) {
        let mode = cue.kind.picture_look().unwrap().blend_mode;
        let want = worked(cue, &bands, &at, Some(&half_card));
        if mode.is_normal() {
            normal = want.clone();
        } else {
            assert_ne!(want, normal, "{mode:?}");
        }
        let n = cue.id.0.as_u128();
        start(&mut s, n);
        s.run(samples(0.1));
        becomes(&mut s, &at, &want, &format!("{mode:?}"));
        stop_at_once(&mut s, n);
    }
    assert_eq!(notices(&mut s), Vec::<String>::new());
}

/// A Fade cue moves one number of a playing cue's effect over its time, on the stage. A pause
/// of the Fade holds it there. An edit of the effect while the cue plays is seen at once.
#[test]
fn a_fade_moves_an_effect_over_time_and_an_edit_is_seen_while_it_plays() {
    use openlab_core::{Command, EffectId, ParamValue};
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let look = json!({ "picture_effects": [effect(1, "exposure", json!({ "stops": 0.0 }))] });
    let linear = openlab_core::FadeCurve::Linear;
    let mut fade = picture_fade(2, 1, 1.0, linear, openlab_core::FadeMode::Absolute, |_| {});
    if let CueKind::Fade {
        picture_effects, ..
    } = &mut fade.kind
    {
        let mut to = effect(1, "exposure", json!({ "stops": -2.0 }));
        to["fade"] = json!(["stops"]);
        **picture_effects = serde_json::from_value(json!([to])).unwrap();
    }
    let mut s = video_show(vec![looking(1, &card, 500, look), fade]);
    start(&mut s, 1);
    s.run(samples(0.1));
    let red = [CARD_RED];
    let stopped_down = |stops: f64| [[(255.0 * (-stops).exp2()).round() as u8, 0, 0, 255]];
    becomes(&mut s, &red, &stopped_down(0.0), "as the cue has it");
    let at = start(&mut s, 2);
    for part in [0.25, 0.5] {
        run_to(&mut s, at + samples(part));
        // Built by now or not: the first look waits for it.
        becomes(&mut s, &red, &stopped_down(2.0 * part), "as it fades");
    }
    s.transport(TransportAction::Pause { cue: id(2) });
    s.run(samples(0.5));
    becomes(&mut s, &red, &stopped_down(1.0), "the Fade paused");
    s.transport(TransportAction::Resume { cue: id(2) });
    s.run(samples(1.0));
    becomes(&mut s, &red, &stopped_down(2.0), "faded");

    let list = openlab_core::Medium::Picture;
    let change = |s: &mut OfflineShow, edit| {
        let property = openlab_core::CueProperty::EditEffects { list, edit };
        edited(
            s,
            Command::SetCueProperty {
                id: id(1),
                property,
            },
        );
        // An edited number gets there over 10 ms.
        s.run(samples(0.05));
    };
    let effect = EffectId(Uuid::from_u128(1));
    let brighter = openlab_core::EffectEdit::SetParam {
        id: effect,
        param: "stops".into(),
        value: ParamValue::Number(-1.0),
    };
    change(&mut s, brighter);
    becomes(&mut s, &red, &stopped_down(1.0), "edited");
    let (id_, value) = (effect, false);
    change(&mut s, openlab_core::EffectEdit::SetOn { id: id_, value });
    becomes(&mut s, &red, &[RED], "switched off");
    expect_state(&s, 1, CueState::Running, "through it all");
}

/// A Fade of `seconds` that takes number `key` of effect 1 (`kind`) of cue `target` to `to`.
fn effect_fade(n: u128, target: u128, seconds: f64, kind: &str, key: &str, to: f64) -> Cue {
    let linear = openlab_core::FadeCurve::Linear;
    let mode = openlab_core::FadeMode::Absolute;
    let mut fade = picture_fade(n, target, seconds, linear, mode, |_| {});
    let id = Uuid::from_u128(1);
    let params = json!({ (key): to });
    let entry = json!({ "id": id, "kind": kind, "on": true, "params": params, "fade": [key] });
    if let CueKind::Fade {
        picture_effects, ..
    } = &mut fade.kind
    {
        **picture_effects = serde_json::from_value(json!([entry])).unwrap();
    }
    fade
}

/// The edit `edit` of the effects of cue `n`'s picture.
fn effect_edit(n: u128, edit: serde_json::Value) -> openlab_core::Command {
    let list = openlab_core::Medium::Picture;
    let edit = serde_json::from_value(edit).unwrap();
    let property = openlab_core::CueProperty::EditEffects { list, edit };
    let id = id(n);
    openlab_core::Command::SetCueProperty { id, property }
}

/// Number `param` of effect 1 of cue `n` dragged to `value`, a step of one drag, and the 10 ms it
/// gets there in.
fn drag_effect(s: &mut OfflineShow, n: u128, param: &str, value: f64) {
    let effect = Uuid::from_u128(1);
    let edit = json!({ "type": "set_param", "id": effect, "param": param, "value": value });
    let id = s.request_id();
    s.send(ClientMessage::Command {
        id,
        command: Box::new(effect_edit(n, edit)),
        coalesce: Some(format!("{n} {param}")),
    });
    s.run(samples(0.05));
    s.settle_stages();
}

/// Waits until what draws effects is there: cue 90, an inverted card, is seen as one.
fn effects_are_drawn(s: &mut OfflineShow, inverted: &Cue) {
    start(s, 90);
    s.run(samples(0.1));
    let want = worked(inverted, &QUADRANT_COLOURS, &quadrants(), None);
    becomes(s, &quadrants(), &want, "inverted");
    stop_at_once(s, 90);
}

/// Cue 90 for [`effects_are_drawn`].
fn inverted_card(card: &Path) -> Cue {
    let look = json!({ "picture_effects": [effect(1, "invert", json!({}))] });
    looking(90, card, 900, look)
}

/// Checklist 19 (blur) of the video effects: a cue plays with a blur at 0 and is exactly as sharp
/// as without it; the radius is raised and it softens more with each step, the same on two
/// displays and on the monitor; a Fade back to 0 ends exactly sharp.
#[test]
fn checklist_19_blur_raised_from_0_softens_alike_on_every_output_and_a_fade_to_0_ends_sharp() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let own = json!({ "picture_effects": [effect(1, "blur", json!({ "radius": 0.0 }))] });
    let mut ws = split_workspace(vec![
        looking(1, &card, 500, own),
        looking(2, &card, 500, json!({})),
        effect_fade(3, 1, 1.0, "blur", "radius", 0.0),
        inverted_card(&card),
    ]);
    let inverted = ws.cue_lists[0].cues[3].clone();
    // Both displays show the whole stage.
    let both = [(0, 1920, Some(1)), (0, 1920, Some(2))];
    ws.stages = vec![regioned_stage(1920, &both)];
    let mut s = routed_show(ws, "V1:1920x1080,V2:1280x720", &[(1, "V1"), (2, "V2")]);
    set_monitor(&mut s, stage_id(), true);
    effects_are_drawn(&mut s, &inverted);
    // Red beside green, nearer and nearer to the edge between them, then the middles.
    let mut points: Vec<[f32; 2]> = (1..=8).map(|i| [0.5 - i as f32 * 0.008, 0.33]).collect();
    points.extend(quadrants());
    start(&mut s, 2);
    s.run(samples(0.1));
    let sharp = colours(&mut s, &points);
    stop_at_once(&mut s, 2);
    start(&mut s, 1);
    s.run(samples(0.1));
    assert_eq!(colours(&mut s, &points), sharp, "at radius 0");
    let mut before = sharp.clone();
    for radius in [2.0, 4.0, 7.0, 11.0, 16.0] {
        drag_effect(&mut s, 1, "radius", radius);
        let now = colours(&mut s, &points);
        // Green comes into the red, evenly from the edge out.
        let green: Vec<u8> = now.iter().take(8).map(|[_, g, ..]| *g).collect();
        assert!(green.is_sorted_by(|a, b| a >= b), "{radius}: {green:?}");
        let more = (now.iter().zip(&before).take(8)).all(|(n, b)| n[1] >= b[1]);
        assert!(
            more && now[0][1] > before[0][1].min(100),
            "{radius}: {now:?}"
        );
        for (what, shown) in [
            ("V1", display_shows(&mut s, "V1", &points).1),
            ("V2", display_shows(&mut s, "V2", &points).1),
            ("the monitor", monitor_shows(&mut s, stage_id(), &points).1),
        ] {
            let alike =
                |(a, b): (&[u8; 4], &[u8; 4])| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 12);
            assert!(
                shown.iter().zip(&now).all(alike),
                "{what}: {shown:?}, not {now:?}"
            );
        }
        before = now;
    }
    let at = start(&mut s, 3);
    run_to(&mut s, at + samples(0.5));
    let half = colours(&mut s, &points);
    assert!(half[3][1] < before[3][1] && half[0][1] > 20, "{half:?}");
    run_to(&mut s, at + samples(1.1));
    assert_eq!(colours(&mut s, &points), sharp, "the Fade is over");
    expect_state(&s, 1, CueState::Running, "through it all");
    assert_eq!(notices(&mut s), Vec::<String>::new());
}

/// Sharpen: added to a playing cue, the picture is darker on the dark side of an edge, its flat
/// parts as they were; a Fade of the amount to 0 ends as without it.
#[test]
fn sharpen_on_a_playing_cue_lifts_its_edges_alone_and_a_fade_to_0_ends_as_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let sharpen = json!({ "amount": 0.0, "radius": 4.0 });
    let look = json!({ "picture_effects": [effect(1, "sharpen", sharpen)] });
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        looking(1, &card, 500, look),
        effect_fade(2, 1, 0.5, "sharpen", "amount", 0.0),
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    let mut points = vec![[0.495, 0.33]];
    points.extend(quadrants());
    start(&mut s, 1);
    s.run(samples(0.1));
    let own = colours(&mut s, &points);
    drag_effect(&mut s, 1, "amount", 1.0);
    let sharp = colours(&mut s, &points);
    // Red is darker than green: beside it, darker still.
    assert!(sharp[0][0] < own[0][0] - 20, "{sharp:?} {own:?}");
    becomes(&mut s, &quadrants(), &QUADRANT_COLOURS, "its flat parts");
    start(&mut s, 2);
    s.run(samples(0.7));
    assert_eq!(colours(&mut s, &points), own, "faded to 0");
}

/// Bloom: a playing cue's bright parts glow into what is beside them and past the picture's
/// edge; more with the strength; a Fade of the strength to 0 ends as without it.
#[test]
fn bloom_on_a_playing_cue_glows_past_its_edges_and_a_fade_to_0_ends_as_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let bloom = json!({ "intensity": 0.0, "radius": 10.0 });
    let look = json!({ "picture_effects": [effect(1, "bloom", bloom)] });
    let mut glowing = looking(1, &card, 500, look);
    if let CueKind::Video { geometry, .. } = &mut glowing.kind {
        // Its own pixels in the middle of the stage.
        geometry.fill_stage = false;
    }
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        glowing,
        effect_fade(2, 1, 0.5, "bloom", "intensity", 0.0),
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    let (w, h) = (
        openlab_video::card::WIDTH as f32,
        openlab_video::card::HEIGHT as f32,
    );
    // Five of its pixels past the middle of its green quadrant's right edge.
    let past = [0.5 + (w / 2.0 + 5.0) / 1920.0, 0.5 - 0.17 * h / 1080.0];
    let far = [0.5 + (w / 2.0 + 200.0) / 1920.0, 0.5];
    start(&mut s, 1);
    s.run(samples(0.1));
    assert_eq!(colours(&mut s, &[past, far]), [BLACK, BLACK]);
    drag_effect(&mut s, 1, "intensity", 0.5);
    let half = colour(&mut s, past);
    assert!(half[1] > 20 && half[0] < 10, "green light: {half:?}");
    drag_effect(&mut s, 1, "intensity", 1.0);
    let whole = colour(&mut s, past);
    assert!(whole[1] > half[1] + 15, "{whole:?} {half:?}");
    assert_eq!(colour(&mut s, far), BLACK);
    start(&mut s, 2);
    s.run(samples(0.7));
    assert_eq!(colours(&mut s, &[past, far]), [BLACK, BLACK], "faded to 0");
}

/// Drop shadow: a playing cue's shadow falls to the lower right on the cue below; the angle
/// dragged half round, it falls to the upper left; the picture itself is as it was.
#[test]
fn a_drop_shadow_falls_on_the_cue_below_and_moves_as_its_angle_is_dragged() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let shadow = json!({ "distance": 60.0, "angle": -45.0, "blur": 0.0, "opacity": 0.5 });
    let look = json!({ "picture_effects": [effect(1, "shadow", shadow)] });
    let mut upper = looking(1, &card, 500, look);
    if let CueKind::Video { geometry, .. } = &mut upper.kind {
        geometry.fill_stage = false;
    }
    let inverted = inverted_card(&card);
    let below = looking(2, &card, 400, json!({}));
    let mut s = video_show(vec![upper, below, inverted.clone()]);
    effects_are_drawn(&mut s, &inverted);
    let (w, h) = (
        openlab_video::card::WIDTH as f32,
        openlab_video::card::HEIGHT as f32,
    );
    // 20 pixels past its right edge below the middle, and past its left edge above it.
    let right = [0.5 + (w / 2.0 + 20.0) / 1920.0, 0.5 + 0.3 * h / 1080.0];
    let left = [0.5 - (w / 2.0 + 20.0) / 1920.0, 0.5 - 0.3 * h / 1080.0];
    start(&mut s, 2);
    s.run(samples(0.1));
    let lit = colours(&mut s, &[right, left]);
    start(&mut s, 1);
    s.run(samples(0.1));
    let half = |c: [u8; 4]| [c[0].div_ceil(2), c[1].div_ceil(2), c[2].div_ceil(2), 255];
    let inside = [0.5 - 0.25 * w / 1920.0, 0.5 + 0.28 * h / 1080.0];
    becomes(
        &mut s,
        &[right, left, inside],
        &[half(lit[0]), lit[1], BLUE],
        "lower right",
    );
    drag_effect(&mut s, 1, "angle", 135.0);
    becomes(
        &mut s,
        &[right, left, inside],
        &[lit[0], half(lit[1]), BLUE],
        "upper left",
    );
    assert_eq!(notices(&mut s), Vec::<String>::new());
}

/// Checklist 2, 3 and 14 (an effect openLab lacks) of the video effects: a playing cue's
/// saturation is dragged to 0, greyer at each step, and one undo brings the colour back; of two
/// effects one is unticked, then the other dragged above it, and the picture is the one before
/// or the new one at every look, never black. The effect openLab lacks changes nothing.
#[test]
fn checklist_2_and_3_a_playing_picture_follows_a_drag_a_tick_and_a_new_order_with_no_gap() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let saturation = |v: f64| effect(1, "colour", json!({ "saturation": v }));
    let params = json!({ "mode": 1, "red": 1.0, "green": 0.5, "blue": 0.1, "amount": 1.0 });
    let tint = effect(2, "tint", params);
    let invert = effect(3, "invert", json!({}));
    let unknown = effect(4, "org.example.sparkle", json!({ "a.b": 1.0 }));
    let own = json!({ "picture_effects": [saturation(1.0), unknown] });
    let two = json!({ "picture_effects": [tint, invert] });
    let clip = make(dir.path(), "clip.mov", "hap", Some((100, 25)));
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        looking(1, &card, 500, own.clone()),
        looking(2, &card, 500, two),
        looking(3, &clip, 500, own),
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    let at = quadrants();
    start(&mut s, 1);
    s.run(samples(0.1));
    becomes(&mut s, &at, &QUADRANT_COLOURS, "as it is");
    let spread = |c: &[u8; 4]| c[..3].iter().max().unwrap() - c[..3].iter().min().unwrap();
    let mut before = 255;
    for v in [0.8, 0.5, 0.2, 0.0] {
        drag_effect(&mut s, 1, "saturation", v);
        let now = colours(&mut s, &at);
        let widest = now.iter().map(spread).max().unwrap();
        assert!(widest < before, "{v}: {now:?}");
        assert!(
            now.iter().all(|c| c[..3].iter().any(|v| *v > 10)),
            "{now:?}"
        );
        before = widest;
    }
    assert!(before <= 1, "grey: {before}");
    stepped(&mut s, true);
    s.run(samples(0.05));
    becomes(&mut s, &at, &QUADRANT_COLOURS, "one undo");
    expect_state(&s, 1, CueState::Running, "through it");
    stop_at_once(&mut s, 1);

    // A movie runs on under the drag, each frame on time: its barcode, black and white, is as
    // easily read in grey.
    let at_go = start(&mut s, 3);
    for (i, v) in [0.9, 0.6, 0.3, 0.0].into_iter().enumerate() {
        run_to(&mut s, at_go + samples(0.2 * (i + 1) as f64));
        drag_effect(&mut s, 3, "saturation", v);
        let played = (s.now() - at_go) as f64 / f64::from(RATE);
        assert_eq!(on_stage(&mut s, "a frame"), frame_at(played), "{v}");
    }
    let grey = colours(&mut s, &at);
    assert!(grey.iter().all(|c| spread(c) <= 1), "{grey:?}");
    stop_at_once(&mut s, 3);

    start(&mut s, 2);
    s.run(samples(0.1));
    // Worked by hand. The tint gives a colour's brightness (0.2126 of red, 0.7152 of green and
    // 0.0722 of blue) of its own colour, 1 to 0.5 to 0.1: red is 54, 27, 5, and 201, 228, 250
    // inverted after it. Inverted first, red is cyan: 0.7874, so 201, 100, 20.
    let tint_first = [
        [201, 228, 250, 255],
        [73, 164, 237, 255],
        [237, 246, 253, 255],
        [18, 137, 231, 255],
    ];
    let inverted_alone = [
        [0, 255, 255, 255],
        [255, 0, 255, 255],
        [255, 255, 0, 255],
        [0, 0, 255, 255],
    ];
    let invert_first = [
        [201, 100, 20, 255],
        [73, 36, 7, 255],
        [237, 118, 24, 255],
        [18, 9, 2, 255],
    ];
    let mut shown = tint_first;
    becomes(&mut s, &at, &shown, "tint, then invert");
    let moved = json!({ "type": "move", "id": Uuid::from_u128(3), "index": 0 });
    let tick = |v: bool| json!({ "type": "set_on", "id": Uuid::from_u128(2), "value": v });
    for (what, edit, want) in [
        ("tint off", tick(false), inverted_alone),
        ("on again", tick(true), tint_first),
        ("invert first", moved, invert_first),
    ] {
        edited(&mut s, effect_edit(2, edit));
        let near = |got: &[[u8; 4]], want: &[[u8; 4]]| {
            (got.iter().flatten().zip(want.iter().flatten())).all(|(a, b)| a.abs_diff(*b) <= 2)
        };
        for _ in 0..6 {
            let now = colours(&mut s, &at);
            assert!(near(&now, &shown) || near(&now, &want), "{what}: {now:?}");
            s.run(BLOCK);
        }
        assert!(near(&colours(&mut s, &at), &want), "{what}");
        shown = want;
    }
    expect_state(&s, 2, CueState::Running, "through it all");
    assert_eq!(notices(&mut s), Vec::<String>::new());
}

/// Checklist 5 and 6 of the video effects: the upper of two playing cues is set to multiply and
/// combines at once; where it is white the lower is seen unchanged, and off the lower's edge it
/// combines with black. In difference its opacity fades to 0: the lower returns evenly, with no
/// jump at the end. With the lower stopped, it combines with black.
#[test]
fn checklist_5_and_6_a_blend_mode_set_while_two_cues_play_and_a_fade_of_its_opacity() {
    use openlab_core::{BlendMode, Command, CueProperty};
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    // All white while its effect is on.
    let white = effect(1, "colour", json!({ "brightness": 1.0 }));
    let mut fade = opacity_fade(3, 1.0, 0.0);
    if let CueKind::Fade { target, .. } = &mut fade.kind {
        *target = Some(id(2));
    }
    let mut lower = looking(1, &card, 500, json!({}));
    if let CueKind::Video { geometry, .. } = &mut lower.kind {
        // The left half of the stage only.
        geometry.fill_stage = false;
        geometry.scale = openlab_core::Pair {
            x: 960.0 / (openlab_video::card::WIDTH as f64),
            y: 1080.0 / (openlab_video::card::HEIGHT as f64),
        };
        geometry.translation.x = -480.0;
    }
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        lower,
        looking(2, &card, 600, json!({ "picture_effects": [white] })),
        fade,
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    // The lower's quadrants, then the stage's right half, where the lower is not.
    let on = quadrants().map(|[x, y]| [x / 2.0, y]);
    let mut points = on.to_vec();
    points.extend([[0.75, 0.33], [0.75, 0.78]]);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.1));
    becomes(&mut s, &points, &[[255; 4]; 6], "white over all, as Normal");
    let set = |value| {
        let property = CueProperty::BlendMode { value };
        let id = id(2);
        Command::SetCueProperty { id, property }
    };
    edited(&mut s, set(BlendMode::Multiply));
    let mut lone = QUADRANT_COLOURS.to_vec();
    lone.extend([BLACK; 2]);
    becomes(&mut s, &points, &lone, "white in multiply");
    // The card itself: the upper's red (left) and blue half over the lower's quadrants.
    let off = json!({ "type": "set_on", "id": Uuid::from_u128(1), "value": false });
    edited(&mut s, effect_edit(2, off));
    let over = [RED, RED, BLUE, BLUE];
    let both = |f: fn(u8, u8) -> u8| -> Vec<[u8; 4]> {
        let on = QUADRANT_COLOURS.iter().zip(over);
        on.map(|(a, b)| [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2]), 255])
            .collect()
    };
    let mut want = both(u8::min);
    want.extend([BLACK; 2]);
    becomes(&mut s, &points, &want, "the card in multiply");
    for n in [1, 2] {
        expect_state(&s, n, CueState::Running, "both play on");
    }

    edited(&mut s, set(BlendMode::Difference));
    let mut want = both(u8::abs_diff);
    want.extend([GREEN, YELLOW]);
    becomes(&mut s, &points, &want, "difference");
    let at = start(&mut s, 3);
    let mut before = colours(&mut s, &points);
    // A tenth of a second of the Fade moves a number a tenth of the way.
    for step in 1..=9 {
        run_to(&mut s, at + samples(0.1 * f64::from(step)));
        let now = colours(&mut s, &points);
        let jump = (now.iter().flatten().zip(before.iter().flatten()))
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(jump.unwrap() <= 34, "step {step}: {before:?} to {now:?}");
        before = now;
    }
    // Its last tenth block by block: some 2 of 255 a block, to the very end.
    while s.now() < at + samples(1.0) + 2 * BLOCK {
        s.run(BLOCK);
        let now = colours(&mut s, &points);
        let near =
            (now.iter().flatten().zip(before.iter().flatten())).all(|(a, b)| a.abs_diff(*b) <= 4);
        assert!(near, "at {}: {before:?} to {now:?}", s.now() - at);
        before = now;
    }
    assert_eq!(before, lone, "the lower alone");
    stop_at_once(&mut s, 2);
    start(&mut s, 2);
    s.run(samples(0.1));
    becomes(&mut s, &points, &want, "again");
    stop_at_once(&mut s, 1);
    let alone = [over.to_vec(), vec![GREEN, YELLOW]].concat();
    becomes(&mut s, &points, &alone, "difference with black");
    edited(&mut s, set(BlendMode::Multiply));
    becomes(&mut s, &points, &[BLACK; 6], "multiply with black");
}

/// Checklist 7 and 8 of the video effects: a movie with a green part plays over a still; the key
/// is added and the still is seen through the green alone, which has no dark line where it
/// meets the rest. A cue scaled and turned gets the shutter: its left side brought in, soft,
/// takes the side of the picture that is its left, wherever that is on the stage.
#[test]
fn checklist_7_and_8_a_key_shows_the_cue_below_and_a_shutter_turns_with_its_picture() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let movie = make(dir.path(), "screen.mov", "hap", Some((100, 25)));
    let mut keyed = timed_cue(1, &movie, |_| {});
    let mut turned = looking(3, &card, 500, json!({}));
    if let CueKind::Video { geometry, .. } = &mut keyed.kind {
        *geometry = stretched(600);
    }
    if let CueKind::Video { geometry, .. } = &mut turned.kind {
        // Half the stage high, a quarter turn anticlockwise.
        geometry.fill_stage = false;
        let scale = 960.0 / (openlab_video::card::WIDTH as f64);
        geometry.scale = openlab_core::Pair { x: scale, y: scale };
        geometry.orientation = openlab_core::Orientation::about_axis(openlab_core::Axis::Z, 90.0);
    }
    let white = json!({ "picture_effects": [effect(9, "colour", json!({ "brightness": 1.0 }))] });
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        keyed,
        looking(2, &card, 500, white),
        turned,
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    let at = quadrants();
    start(&mut s, 2);
    start(&mut s, 1);
    s.run(samples(0.2));
    let own = colours(&mut s, &at);
    assert!(near_colours(&own, &QUADRANT_COLOURS), "{own:?}");
    let add = |kind: &str, params: serde_json::Value| json!({ "type": "add", "index": 0, "effect": effect(1, kind, params) });
    edited(&mut s, effect_edit(1, add("key", json!({ "spill": 0.0 }))));
    let through = colours(&mut s, &at);
    let mut want = own.clone();
    want[1] = [255; 4];
    let near =
        (through.iter().flatten().zip(want.iter().flatten())).all(|(a, b)| a.abs_diff(*b) <= 3);
    assert!(near, "{through:?}, not {want:?}");
    // Across the edge between red and green, a fifth of a picture pixel at a time: over white,
    // no part of it is darker than the movie's own pixel there.
    let edge: Vec<[f32; 2]> = (-25..=25)
        .map(|i| [0.5 + i as f32 * 0.0004, 0.33])
        .collect();
    let across = colours(&mut s, &edge);
    let key = json!({ "type": "set_on", "id": Uuid::from_u128(1), "value": false });
    edited(&mut s, effect_edit(1, key));
    let unkeyed = colours(&mut s, &edge);
    let darker =
        |(a, b): (&[u8; 4], &[u8; 4])| a.iter().zip(b).any(|(a, b)| a.saturating_add(3) < *b);
    assert!(
        !across.iter().zip(&unkeyed).any(darker),
        "{across:?}, {unkeyed:?}"
    );
    // On the rim itself, partly see-through: the movie has no blue there, so the blue is the
    // white's share, and the rest is the movie's own colour, full strength, for its share.
    let rim = across.iter().zip(&unkeyed);
    let rim: Vec<_> = rim.filter(|(c, _)| (25..230).contains(&c[2])).collect();
    assert!(!rim.is_empty(), "{across:?}");
    for (c, own) in rim {
        assert!(own[2] <= 2, "{own:?}");
        let white = f32::from(c[2]);
        let share = 1.0 - white / 255.0;
        for i in [0, 1] {
            let want = f32::from(own[i]) * share + white;
            assert!((f32::from(c[i]) - want).abs() <= 4.0, "{c:?} of {own:?}");
        }
    }
    assert!(across[0][1] < 60 && across[50][1] > 250, "{across:?}");
    assert!(unkeyed[50][0] < 60, "{unkeyed:?}");
    expect_state(&s, 1, CueState::Running, "through it");
    stop_at_once(&mut s, 1);
    stop_at_once(&mut s, 2);

    start(&mut s, 3);
    s.run(samples(0.1));
    // Down the middle of the picture's red and blue halves, along what is its left to right.
    let h = 960.0 * (openlab_video::card::HEIGHT as f64) / (openlab_video::card::WIDTH as f64);
    let along = |i: u32| -> [f32; 2] {
        let from_left = f64::from(i) / 20.0;
        [
            (0.5 - 0.17 * h / 1920.0) as f32,
            (0.5 + (0.5 - from_left) * 960.0 / 1080.0) as f32,
        ]
    };
    let points: Vec<[f32; 2]> = (1..20).map(along).collect();
    let whole = colours(&mut s, &points);
    assert_eq!((whole[4], whole[14]), (RED, GREEN), "{whole:?}");
    edited(
        &mut s,
        effect_edit(3, add("shutter", json!({ "softness": 0.0 }))),
    );
    for (param, v) in [("left", 0.3), ("softness", 0.2)] {
        drag_effect(&mut s, 3, param, v);
        let now = colours(&mut s, &points);
        let red: Vec<u8> = now.iter().take(9).map(|c| c[0]).collect();
        assert!(red[0] == 0 && red[8] > 180, "{param}: {red:?}");
        assert!(red.is_sorted(), "{param}: {red:?}");
        let between = red.iter().filter(|v| (20..235).contains(*v)).count();
        assert_eq!(between > 1, param == "softness", "{param}: {red:?}");
        // Softness takes the other sides in too, by as much.
        assert_eq!(now[10..14], whole[10..14], "{param}: the rest");
    }
}

/// Checklist 2 and 5 of the video effects, the cue standing still: a movie paused, then one that
/// holds its last frame, follows an edit of its effects and its blend mode at once and stays on
/// its frame; resumed it plays on with them. Its preview has them too.
#[test]
fn a_paused_or_held_movie_follows_edits_of_its_look_and_a_preview_has_it() {
    use openlab_core::{BlendMode, Command, CueProperty};
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let movie = make(dir.path(), "clip.mov", "hap", Some((25, 25)));
    let own = json!({ "picture_effects": [effect(1, "colour", json!({}))] });
    let mut upper = looking(1, &movie, 600, own);
    if let CueKind::Video { timing, .. } = &mut upper.kind {
        timing.hold_at_end = true;
    }
    let inverted = inverted_card(&card);
    let below = looking(2, &card, 100, json!({}));
    let mut s = video_show(vec![upper, below, inverted.clone()]);
    effects_are_drawn(&mut s, &inverted);
    let mode = |value| Command::SetCueProperty {
        id: id(1),
        property: CueProperty::BlendMode { value },
    };
    let grey = |s: &mut OfflineShow, what: &str| {
        let now = colours(s, &quadrants());
        let apart = |c: &[u8; 4]| c[0].abs_diff(c[1]).max(c[1].abs_diff(c[2]));
        assert!(now.iter().all(|c| apart(c) <= 1), "{what}: {now:?}");
    };
    start(&mut s, 2);
    let at = start(&mut s, 1);
    run_to(&mut s, at + samples(0.5));
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(samples(0.1));
    for held in [false, true] {
        let what = if held { "held" } else { "paused" };
        let frame = on_stage(&mut s, what);
        let shown = colours(&mut s, &quadrants());
        assert!(near_colours(&shown, &QUADRANT_COLOURS), "{what}: {shown:?}");
        drag_effect(&mut s, 1, "saturation", 0.0);
        grey(&mut s, what);
        assert_eq!(on_stage(&mut s, what), frame, "{what}");
        drag_effect(&mut s, 1, "saturation", 1.0);
        // The same card below: nothing is left of the two in difference.
        edited(&mut s, mode(BlendMode::Difference));
        let none = colours(&mut s, &quadrants());
        assert!(near_colours(&none, &[BLACK; 4]), "{what}: {none:?}");
        edited(&mut s, mode(BlendMode::Normal));
        assert_eq!(colours(&mut s, &quadrants()), shown, "{what}: back");
        if !held {
            drag_effect(&mut s, 1, "saturation", 0.0);
            s.transport(TransportAction::Resume { cue: id(1) });
            s.run(samples(0.2));
            grey(&mut s, "resumed");
            assert!(on_stage(&mut s, "resumed") > frame);
            drag_effect(&mut s, 1, "saturation", 1.0);
            s.run(samples(1.0));
            expect_state(&s, 1, CueState::Running, "holding its last frame");
        }
    }
    s.transport(TransportAction::HardStopAll);
    s.run(BLOCK);
    drag_effect(&mut s, 1, "saturation", 0.0);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(samples(0.2));
    on_stage(&mut s, "the preview");
    grey(&mut s, "previewed");
}

/// Checklist 9 of the video effects: a second Fade halfway through a first takes the number over
/// from where it is, and where it leaves it it stays, though the first had further to go.
#[test]
fn checklist_9_a_second_fade_takes_an_effect_over_from_where_the_first_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let own = json!({ "picture_effects": [effect(1, "exposure", json!({ "stops": 0.0 }))] });
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        looking(1, &card, 500, own),
        effect_fade(2, 1, 2.0, "exposure", "stops", -4.0),
        effect_fade(3, 1, 1.0, "exposure", "stops", 0.0),
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    start(&mut s, 1);
    s.run(samples(0.1));
    let red = |stops: f64| [[(255.0 * (-stops).exp2()).round() as u8, 0, 0, 255]];
    let first = start(&mut s, 2);
    run_to(&mut s, first + samples(1.0));
    becomes(&mut s, &[CARD_RED], &red(2.0), "the first, halfway");
    let second = start(&mut s, 3);
    s.run(BLOCK);
    // At most a block of the way on: no jump.
    let now = colour(&mut s, CARD_RED)[0];
    assert!((62..=68).contains(&now), "{now}");
    run_to(&mut s, second + samples(0.5));
    becomes(&mut s, &[CARD_RED], &red(1.0), "the second, halfway");
    for later in [1.1, 2.0] {
        run_to(&mut s, second + samples(later));
        becomes(&mut s, &[CARD_RED], &red(0.0), "it stays");
    }
    expect_state(&s, 1, CueState::Running, "through it all");
}

/// Checklist 10 of the video effects: a Text cue's effect and blend mode are drawn, over the
/// cue below it.
#[test]
fn checklist_10_a_text_cues_effect_and_blend_mode_are_drawn() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let mut title = text_cue(1, "H");
    if let CueKind::Text { picture, .. } = &mut title.kind {
        let look = json!({ "picture_effects": [effect(1, "invert", json!({}))] });
        *picture = serde_json::from_value(look).unwrap();
    }
    let inverted = inverted_card(&card);
    let below = looking(2, &card, 100, json!({}));
    let mut s = video_show(vec![title, below, inverted.clone()]);
    effects_are_drawn(&mut s, &inverted);
    start(&mut s, 2);
    start(&mut s, 1);
    s.run(samples(0.3));
    // Green on blue, inverted: magenta on yellow, at the left of the letter in the middle.
    let ground = [0.32, 0.5];
    becomes(&mut s, &[ground], &[YELLOW], "its ground");
    let row = along_x(&mut s, 0.3, 0.7, 0.5, 60);
    assert!(runs_of(&row, [255, 0, 255, 255]) >= 1, "its letter {row:?}");
    let under = {
        stop_at_once(&mut s, 1);
        let under = colour(&mut s, ground);
        start(&mut s, 1);
        s.run(samples(0.3));
        under
    };
    let property = openlab_core::CueProperty::BlendMode {
        value: openlab_core::BlendMode::Difference,
    };
    let id = id(1);
    edited(
        &mut s,
        openlab_core::Command::SetCueProperty { id, property },
    );
    let [r, g, b, _] = under;
    let want = [255 - r, 255 - g, b, 255];
    becomes(&mut s, &[ground], &[want], "with what is below");
}

/// Checklist 11 of the video effects: a stage over two displays with an overlap, a mask and a
/// warp. A white cue in difference over a card is there, on each display and on the monitor,
/// what the card inverted by an effect is: as dark in the overlap, the mask and the warp.
#[test]
fn checklist_11_a_blended_cue_across_two_regions_is_as_a_plain_one_on_each_and_the_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let mask = make(dir.path(), "mask.png", "wide-png", None);
    let white = effect(1, "colour", json!({ "brightness": 1.0 }));
    let look = json!({ "picture_effects": [white], "blend_mode": "difference" });
    let mut ws = split_workspace(vec![
        looking(1, &card, 500, json!({})),
        looking(2, &card, 600, look),
        inverted_card(&card),
    ]);
    let inverted = ws.cue_lists[0].cues[2].clone();
    // 640 pixels are on both.
    let mut stage = regioned_stage(3200, &[(0, 1920, Some(1)), (1280, 1920, Some(2))]);
    stage.regions[1].warp = Some(pulled(3, [900_000, 100_000]));
    ws.stages = vec![stage];
    let mut s = routed_show(ws, "V1:1920x1080,V2:1920x1080", &[(1, "V1"), (2, "V2")]);
    set_monitor(&mut s, stage_id(), true);
    effects_are_drawn(&mut s, &inverted);
    start(&mut s, 90);
    s.run(samples(0.1));
    let bare = display_shows(&mut s, "V1", &[[0.1, 0.5]]).1[0][2];
    stop_at_once(&mut s, 90);
    let value = Some(MediaRef::new(mask.to_str().unwrap()));
    let property = openlab_core::StageProperty::Mask { value };
    let id = stage_id();
    edited(
        &mut s,
        openlab_core::Command::SetStageProperty { id, property },
    );
    let points: Vec<[f32; 2]> = (0..4)
        .flat_map(|y| (0..12).map(move |x| [x as f32 / 12.0 + 0.04, y as f32 / 4.0 + 0.12]))
        .collect();
    let look = |s: &mut OfflineShow| {
        [
            display_shows(s, "V1", &points).1,
            display_shows(s, "V2", &points).1,
            monitor_shows(s, stage_id(), &points).1,
        ]
    };
    start(&mut s, 90);
    s.run(samples(0.1));
    // The mask's first band is red, about half as light: seen once its file is read.
    let first = |s: &mut OfflineShow| display_shows(s, "V1", &[[0.1, 0.5]]).1[0][2];
    let dimmed = |s: &mut OfflineShow| first(s) < bare - 50;
    let masked = (0..3_000).any(|_| {
        s.wait_step();
        dimmed(&mut s)
    });
    assert!(masked, "no mask\n{}", seen(&s));
    let want = look(&mut s);
    // The overlap is darker than the rest, and the two displays share its light.
    let light = |c: [u8; 4]| c[..3].iter().map(|v| u32::from(*v)).sum::<u32>();
    assert!(want.iter().all(|w| w.iter().any(|c| light(*c) > 100)));
    stop_at_once(&mut s, 90);
    start(&mut s, 1);
    s.run(samples(0.1));
    let lower = look(&mut s);
    start(&mut s, 2);
    s.run(samples(0.1));
    let got = look(&mut s);
    let outputs = ["V1", "V2", "the monitor"].iter().zip(&lower);
    for ((what, lower), (got, want)) in outputs.zip(got.iter().zip(&want)) {
        // Each by itself draws the effect, and the blend, which is not the plain card.
        assert_ne!(want, lower, "{what}: the effect");
        assert_ne!(got, lower, "{what}: the blend mode");
        for ((g, w), at) in got.iter().zip(want).zip(&points) {
            let near = g.iter().zip(w).all(|(a, b)| a.abs_diff(*b) <= 4);
            assert!(near, "{what} at {at:?}: {g:?}, not {w:?}");
        }
    }
    assert_eq!(notices(&mut s), Vec::<String>::new());
}

/// Checklist 12 of the video effects: a looping HAP Alpha movie with an effect: at every look
/// across its loop points the picture has its effect.
#[test]
fn checklist_12_a_looping_movie_never_shows_a_frame_without_its_effect() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let movie = make(dir.path(), "loop.mov", "hap-alpha", Some((10, 25)));
    let mut looping = timed_cue(1, &movie, |t| t.last_slice_play_count = 0.into());
    if let CueKind::Video { picture, .. } = &mut looping.kind {
        let look = json!({ "picture_effects": [effect(1, "invert", json!({}))] });
        *picture = serde_json::from_value(look).unwrap();
    }
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![looping, inverted.clone()]);
    effects_are_drawn(&mut s, &inverted);
    let at = start(&mut s, 1);
    let points = [CARD_RED, CARD_YELLOW];
    run_to(&mut s, at + samples(0.02));
    let first = colours(&mut s, &points);
    // The red left of the card, and its yellow, are cyan and blue.
    let [red, yellow] = first[..] else { panic!() };
    assert!(red[0] < 40 && red[2] > 60, "{first:?}");
    assert!(
        yellow[0] < 40 && yellow[1] < 40 && yellow[2] > 60,
        "{first:?}"
    );
    // Three passes of 0.4 s, 10 ms at a time.
    for step in 1..=120 {
        run_to(&mut s, at + samples(0.02 + 0.01 * f64::from(step)));
        let now = colours(&mut s, &points);
        assert!(
            near_colours(&now, &first),
            "step {step}: {now:?}, not {first:?}"
        );
    }
    expect_state(&s, 1, CueState::Running, "looping");
}

/// Checklist 16 of the video effects: the stage host killed while a Fade moves an effect: the
/// picture is back with the effect where the Fade has it, and the Fade goes on to its end.
#[test]
fn checklist_16_a_stage_host_killed_mid_fade_has_the_effect_where_the_fade_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let own = json!({ "picture_effects": [effect(1, "exposure", json!({ "stops": 0.0 }))] });
    let inverted = inverted_card(&card);
    let mut s = video_show(vec![
        looking(1, &card, 500, own),
        effect_fade(2, 1, 4.0, "exposure", "stops", -4.0),
        inverted.clone(),
    ]);
    effects_are_drawn(&mut s, &inverted);
    start(&mut s, 1);
    s.run(samples(0.1));
    let red = |stops: f64| [[(255.0 * (-stops).exp2()).round() as u8, 0, 0, 255]];
    let at = start(&mut s, 2);
    run_to(&mut s, at + samples(1.0));
    becomes(&mut s, &[CARD_RED], &red(1.0), "a quarter in");
    kill_stage_host(&mut s);
    let played = |s: &OfflineShow| (s.now() - at) as f64 / f64::from(RATE);
    let now = played(&s);
    assert!((1.0..3.5).contains(&now), "{now} s in");
    becomes(&mut s, &[CARD_RED], &red(now), "back");
    run_to(&mut s, at + samples(3.0).max(samples(now) + BLOCK));
    let now = played(&s);
    becomes(&mut s, &[CARD_RED], &red(now), "the Fade goes on");
    expect_state(&s, 2, CueState::Running, "the Fade");
    run_to(&mut s, at + samples(4.2));
    becomes(&mut s, &[CARD_RED], &red(4.0), "to its end");
    expect_state(&s, 1, CueState::Running, "the cue");
}

/// Checklist 13 and 14 of auditions (#692), with the stage hosts as they ship: a still plays on
/// the show's display; a movie auditioned beside it plays in a window of another stage host,
/// whose decoder crashes it. At every look the display shows the still; the audition ends with
/// a notice and the show's stage host is the one it was.
#[test]
fn an_auditioned_movie_that_crashes_its_decoder_never_changes_the_shows_display() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let good = movie!(dir.path(), "good.mov", (250, 25));
    let bomb = faulty(dir.path(), &good, "openlab-test-crash-decode");
    let ws = workspace(vec![
        looking(1, &card, 500, json!({})),
        video_cue(2, Some(&good)),
        video_cue(3, Some(&bomb)),
    ]);
    let mut s = two_stage_show(ws, [true, true]);
    start(&mut s, 1);
    s.run(samples(0.1));
    let at = quadrants();
    let still = |s: &mut OfflineShow, what: &str| {
        let now = display_shows(s, "V1", &at).1;
        assert_eq!(now, QUADRANT_COLOURS, "{what}\n{}", seen(s));
    };
    still(&mut s, "in the show");
    let show = s.control().stage_host_pid().unwrap();
    let audition = |s: &mut OfflineShow, n: u128| {
        let cue = id(n);
        s.transport(TransportAction::Start {
            cue,
            audition: true,
        });
        assert!(s.wait_for(|c| c.audition_window_open(stage_id()) && c.audition_pictures() > 0));
    };
    let at_go = s.now();
    audition(&mut s, 2);
    for _ in 0..10 {
        s.run(samples(0.05));
        still(&mut s, "beside a good movie");
    }
    // What the window itself shows: the movie, where the display has the still.
    let probe = ToStage::ProbeMonitor {
        stage: stage_id(),
        width: 640,
        height: 360,
        points: vec![[0.5, 0.5]],
    };
    s.control().send_audition_picture(probe);
    let shows = |c: &openlab_engine::control::Control| {
        (c.show_log().tail(30).iter()).find_map(|e| {
            let shown = e.message.strip_prefix("audition window shows frame ")?;
            Some(shown.to_owned())
        })
    };
    assert!(s.wait_for(|c| shows(c).is_some()), "{}", seen(&s));
    let shown = shows(s.control()).unwrap();
    let frame: u16 = shown.parse().unwrap_or_else(|_| panic!("frame {shown}"));
    let due = frame_at((s.now() - at_go) as f64 / f64::from(RATE));
    assert!(frame > 0 && frame.abs_diff(due) <= 1, "{frame}, due {due}");
    assert_eq!(notices(&mut s), Vec::<String>::new());
    let trial = s.control().audition_host_pid().unwrap();
    assert_ne!(trial, show);
    audition(&mut s, 3);
    let mut told = Vec::new();
    for _ in 0..200 {
        s.run(samples(0.05));
        // Its window is on no display here: this has it drawn, and the movie decoded.
        s.control().send_audition_picture(ToStage::Probe {
            stage: stage_id(),
            points: vec![[0.5, 0.5]],
        });
        still(&mut s, "beside a bad one");
        told.extend(notices(&mut s));
        if !told.is_empty() {
            break;
        }
        s.wait_step();
    }
    assert!(told.iter().all(|c| c == "audition_failed"), "{told:?}");
    assert!(!told.is_empty(), "no notice\n{}", seen(&s));
    still(&mut s, "after it");
    assert!(s.control().engine().auditioning().next().is_none());
    assert_eq!(s.control().stage_host_pid(), Some(show));
    expect_state(&s, 1, CueState::Running, "the show's");
}

/// A stage host that crashes twice with effects shown is started again without them: the cues
/// run on and are seen plain, the operator is told, and the next GO is seen.
#[cfg(unix)]
#[test]
fn a_show_whose_effects_crash_the_stage_host_goes_on_without_them() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let mut cues = blended_stills(dir.path());
    cues.push(placed_still(3, &card, stretched(900)));
    let mut s = video_show(cues);
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(samples(0.3));
    for crash in ["none", "one"] {
        becomes(&mut s, &BLENDED_AT, &BLENDED, crash);
        assert_eq!(notices(&mut s), Vec::<String>::new());
        let pid = s.control().stage_host_pid().unwrap();
        process::abort(pid);
        assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != pid)));
        s.settle_stages();
        s.run(samples(0.1));
    }
    becomes(&mut s, &BLENDED_AT, &PLAIN, "two");
    for n in [1, 2] {
        expect_state(&s, n, CueState::Running, "after two crashes");
    }
    let told = notices(&mut s);
    assert_eq!(told, ["video_effects_off"; 2], "each cue's");
    let pid = s.control().stage_host_pid();
    start(&mut s, 3);
    s.run(samples(0.1));
    assert_eq!(colours(&mut s, &quadrants()), QUADRANT_COLOURS);
    assert_eq!(s.control().stage_host_pid(), pid);
}

/// Cues without effects are drawn to the last bit as they are by a stage host that has nothing
/// to draw effects with: opacity, transparency, turns and layers.
#[test]
fn a_show_without_effects_is_the_same_to_the_pixel() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let clear = make(dir.path(), "alpha.png", "alpha-png", None);
    let turned = VideoGeometry {
        fill_stage: false,
        opacity: 0.37,
        scale: openlab_core::Pair { x: 5.3, y: 3.1 },
        translation: openlab_core::Pair { x: 71.0, y: -33.0 },
        ..stretched(600)
    };
    let faint = VideoGeometry {
        opacity: 0.81,
        ..stretched(500)
    };
    let inverted = json!({ "picture_effects": [effect(1, "invert", json!({}))] });
    let cues = vec![
        placed_still(1, &card, faint),
        placed_still(2, &clear, turned),
        looking(3, &card, 900, inverted),
    ];
    let grid: Vec<[f32; 2]> = (0..64)
        .map(|i| [(i % 8) as f32 / 8.0 + 0.06, (i / 8) as f32 / 8.0 + 0.06])
        .collect();
    let shown = |extra: &[&str]| {
        let mut s = video_show_args(workspace(cues.clone()), extra);
        if extra.is_empty() {
            // Until what draws effects is there.
            start(&mut s, 3);
            s.run(samples(0.1));
            let want = worked(&cues[2], &QUADRANT_COLOURS, &quadrants(), None);
            becomes(&mut s, &quadrants(), &want, "inverted");
            stop_at_once(&mut s, 3);
        }
        start(&mut s, 1);
        start(&mut s, 2);
        s.run(samples(0.1));
        colours(&mut s, &grid)
    };
    let (with, without) = (shown(&[]), shown(&["--effects", "held"]));
    assert_eq!(with, without);
    let kinds: std::collections::BTreeSet<_> = with.iter().collect();
    assert!(
        kinds.len() >= 6,
        "a picture with something in it: {kinds:?}"
    );
}

/// A show file with damaged or hostile effects opens with warnings, and GO draws what is left
/// of them within its ranges: values far out of range or of the wrong type, choices there are
/// not, kinds openLab does not have, one id twice, far too many, no list at all.
#[test]
fn a_damaged_shows_effects_are_drawn_safely() {
    let dir = tempfile::tempdir().unwrap();
    let card = make(dir.path(), "card.png", "png", None);
    let stills = (1..=4).map(|n| placed_still(n, &card, stretched(500)));
    let saved = openlab_core::save_show(&workspace(stills.collect())).unwrap();
    let mut file: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let cues = &mut file["workspace"]["cue_lists"][0]["cues"];
    cues[0]["kind"]["blend_mode"] = json!("sparkle");
    cues[0]["kind"]["picture_effects"] = json!([
        effect(1, "exposure", json!({ "stops": -1e300 })),
        effect(
            1,
            "colour",
            json!({ "hue": "NaN", "saturation": null, "contrast": -5 })
        ),
        effect(
            3,
            "key",
            json!({ "screen": 57, "threshold": 1e9, "softness": -1e9 })
        ),
        effect(4, "kaleidoscope", json!({ "sides": 6 })),
        effect(5, "invert", json!({ "min": 7, "max": -7 })),
    ]);
    let many: Vec<_> = (1..=500)
        .map(|n| effect(n, "tint", json!({ "mode": -3, "amount": 1e308 })))
        .collect();
    cues[1]["kind"]["picture_effects"] = json!(many);
    cues[2]["kind"]["picture_effects"] = json!({ "not": "a list" });
    cues[2]["kind"]["blend_mode"] = json!(["multiply"]);
    let loaded = openlab_core::load_show(&file.to_string()).unwrap();
    let mut s = video_show_args(loaded.workspace.clone(), &[]);
    let at = quadrants();
    for n in 1..=4 {
        let mut warned = loaded.warnings.clone();
        // The stage is put in below, once the file is read.
        let stage = openlab_core::IssueKind::StageMissing { stage: stage_id() };
        warned.retain(|w| w.cue_id == Some(id(n)) && w.kind != stage);
        assert_eq!(warned.is_empty(), n == 4, "cue {n}: {warned:?}");
        let cue = loaded.workspace.find_cue(id(n)).unwrap();
        let want = worked(cue, &QUADRANT_COLOURS, &at, None);
        assert_eq!(want == QUADRANT_COLOURS, n > 2, "cue {n}: {want:?}");
        start(&mut s, n);
        s.run(samples(0.1));
        becomes(&mut s, &at, &want, &format!("cue {n}"));
        expect_state(&s, n, CueState::Running, "damaged effects");
        stop_at_once(&mut s, n);
    }
}

// ---------------------------------------------------------------------------------------------
// A playlist that crossfades: its pictures rise and fall with their sound.

/// How far an S-curve of a second from sample `from` is on `t`.
fn risen(t: u64, from: u64) -> f64 {
    let p = (t.saturating_sub(from) as f64 / f64::from(RATE)).min(1.0);
    (1.0 - (p * std::f64::consts::PI).cos()) / 2.0
}

/// Cue 1, a playlist of `children` that crossfade over 1 s, S-curves both ways, "next" its second
/// trigger.
fn blended(children: Vec<Cue>) -> OfflineShow {
    let mut playlist = cue(
        1,
        CueKind::Group {
            crossfade: Box::new(openlab_core::PlaylistCrossfade {
                on: true,
                duration: 1.0,
                ..Default::default()
            }),
            mode: openlab_core::GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children,
        },
    );
    playlist.second_trigger = openlab_core::SecondTrigger::PlayNext;
    video_show(vec![playlist])
}

/// Red of the stage beside the text and in its background, and the background's blue there, each
/// a share of full.
fn mixed(s: &mut OfflineShow) -> [f64; 3] {
    let read = colours(s, &[[0.1, 0.4], [0.35, 0.45]]);
    let [[beside, ..], [under, _, text, _]] = read[..] else {
        panic!("{read:?}")
    };
    [beside, under, text].map(|c| f64::from(c) / 255.0)
}

#[track_caller]
fn drawn_as(s: &mut OfflineShow, want: [f64; 3], what: &str) {
    let got = mixed(s);
    let near = |(a, b): (&f64, f64)| (a - b).abs() < 0.025;
    assert!(
        got.iter().zip(want).all(near),
        "{what}, on {}: {got:?}, not {want:?}\n{}",
        s.now(),
        seen(s)
    );
}

/// Flow: a crossfading playlist of a movie with sound, a still of 5 s and a text on one stage → GO
/// → picture and sound rise and fall together, no picture flashes at full as it arrives, and layers
/// and places stay as set: the text, in its place on a lower layer, comes up under the still. It has
/// no length of its own, so "next" ends it; "next" from a still with no duration crosses the same way.
#[test]
fn pictures_crossfade() {
    let dir = tempfile::tempdir().unwrap();
    let movie = sound_movie!(dir.path(), "a.mov", (125, 25), "pcm:2:48000");
    let png = make(dir.path(), "card.png", "png", None);
    let mut film = sounding_cue(10, &movie);
    if let CueKind::Video { geometry, .. } = &mut film.kind {
        *geometry = stretched(5);
    }
    // The encoder's red.
    let mut s = video_show(vec![film.clone()]);
    let at = start(&mut s, 10);
    run_to(&mut s, at + samples(0.5));
    let red = mixed(&mut s)[0];
    assert!(red > 0.8, "{red}");
    let still = |n, duration| {
        let mut still = placed_still(n, &png, stretched(5));
        if let CueKind::Video { duration: d, .. } = &mut still.kind {
            *d = duration;
        }
        still
    };
    let text = |n| {
        let mut text = text_cue(n, "A");
        if let CueKind::Text { geometry, .. } = &mut text.kind {
            geometry.layer = 3;
        }
        text
    };
    let mut s = blended(vec![film, still(11, Some(5.0)), text(12)]);
    let at = go(&mut s);
    // The movie alone, from nothing.
    for _ in 0..12 {
        s.run(BLOCK);
        let up = red * risen(s.now(), at);
        drawn_as(&mut s, [up, up, 0.0], "the movie's first frames");
    }
    for tenth in 2..10 {
        run_to(&mut s, at + samples(f64::from(tenth) / 10.0));
        let up = red * risen(s.now(), at);
        drawn_as(&mut s, [up, up, 0.0], "the movie rising");
    }
    // The still over the falling movie: two halves of one card leave the stage's black between.
    let join = at + samples(4.0);
    run_to(&mut s, join - BLOCK);
    drawn_as(&mut s, [red, red, 0.0], "the movie alone");
    let both = |t| {
        let up = risen(t, join);
        up + (1.0 - up) * (1.0 - up) * red
    };
    for step in (0..12).map(|n| n * BLOCK).chain((1..=10).map(|n| n * 800)) {
        run_to(&mut s, join + step);
        let red = both(s.now());
        drawn_as(&mut s, [red, red, 0.0], "the still arriving");
    }
    // Its sound on the same curves: second `n` of its right channel is (n + 1) / 2048.
    for t in [0.25, 0.5, 0.75, 2.5, 4.25, 4.5, 4.75] {
        let on = at + samples(t);
        let heard = f64::from(outputs_at(&s, on).1) * 2048.0 / (t.floor() + 1.0);
        let want = risen(on, at) * (1.0 - risen(on, join));
        assert!((heard - want).abs() < 0.02, "{t} s: {heard}, not {want}");
    }
    run_to(&mut s, join + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 10, CueState::Idle, "the movie is over");
    assert_eq!(s.control().pictures_live(), 1, "and gone from the stage");
    drawn_as(&mut s, [1.0, 1.0, 0.0], "the still alone");
    // The text under it, in its own place.
    let join = join + samples(4.0);
    let under = |t| {
        let up = risen(t, join);
        [1.0 - up, 1.0 - up, up * up]
    };
    for step in (0..12).map(|n| n * BLOCK).chain([2000, 4000]) {
        run_to(&mut s, join + step);
        let want = under(s.now());
        drawn_as(&mut s, want, "the text arriving");
    }
    // Another stage host takes it from there.
    kill_stage_host(&mut s);
    assert!(s.wait_for(|c| c.pictures_opened() == 2), "{}", seen(&s));
    s.run(BLOCK);
    let want = under(s.now());
    drawn_as(&mut s, want, "after a relaunch");
    run_to(&mut s, join + samples(1.0) + 2 * BLOCK);
    drawn_as(&mut s, [0.0, 0.0, 1.0], "the text alone");
    let next = start(&mut s, 1);
    run_to(&mut s, next + samples(0.5));
    let left = 1.0 - risen(s.now(), next);
    drawn_as(&mut s, [0.0, 0.0, left], "the text falling");
    run_to(&mut s, next + samples(1.0) + 2 * BLOCK);
    expect_state(&s, 1, CueState::Idle, "the list is over");
    drawn_as(&mut s, [0.0; 3], "nothing stays");

    let mut s = blended(vec![still(11, None), text(12)]);
    let at = go(&mut s);
    run_to(&mut s, at + samples(20.0));
    drawn_as(&mut s, [1.0, 1.0, 0.0], "a still with no end");
    let next = start(&mut s, 1);
    for step in [0, BLOCK, 2 * BLOCK, 2000, 4000, 6000] {
        run_to(&mut s, next + step);
        let up = risen(s.now(), next);
        drawn_as(&mut s, [1.0 - up, 1.0 - up, up * up], "next");
    }
    run_to(&mut s, next + samples(1.0) + 2 * BLOCK);
    assert_eq!(s.control().pictures_live(), 1);
    drawn_as(&mut s, [0.0, 0.0, 1.0], "the text alone");
}
