// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The media watch through the control loop (QLab checks R3/R4): a file sent to the Trash breaks its cues within the tick that hears of it, a file
//! put back un-breaks them after two passes and a probe, a replaced file is probed again, an
//! unreadable one is unsupported, a playing cue keeps playing, a volume that stops answering is
//! skipped (with a notice) while the others are still watched, and an idle show costs the
//! control thread nothing. Files are an in-memory `FakeFs`; passes run on the test thread
//! (manual mode) or on the watch thread with a test clock; nothing sleeps.

use crate::common;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::show::*;
use openlab_audio::{MediaError, MediaInfo, Probed, Seeking};
use openlab_core::protocol::{
    ClientMessage, Outcome, Request, RuntimeChange, ServerMessage, TransportAction, WireProblem,
    WireWarning,
};
use openlab_core::{CueKind, CueProblem, CueState, MediaRef, Workspace};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::watch::{FakeFs, WatchConfig, WatchMode};
use openlab_engine::control::{ControlConfig, Inbox, ManualClock};

const WAIT: Duration = Duration::from_secs(30);

/// A config whose watch runs on `fs`, passes on the test thread.
fn manual(ws: &Workspace, fs: &FakeFs) -> ControlConfig {
    let mut c = config(ws);
    c.watch = WatchConfig {
        fs: Arc::new(fs.clone()),
        mode: WatchMode::Manual,
        ..WatchConfig::default()
    };
    c
}

/// A show of `ws` whose files are all in `fs` (device 1) and seen by a first, silent pass.
fn watched(ws: Workspace, fs: &FakeFs, files: &[&Path]) -> OfflineShow {
    for f in files {
        fs.put(f, 1);
    }
    let c = manual(&ws, fs);
    let mut s = show_with(ws, c);
    assert!(!s.watch_pass(), "the first pass is silent");
    // The input thread's first survey lands in the baseline, not in a test that asserts silence.
    s.take_outbound_settled();
    s
}

fn problems(msgs: &[ServerMessage], cue: u128) -> Vec<Vec<WireProblem>> {
    changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::Problems { cue: c, problems } if c == id(cue) => Some(problems),
            _ => None,
        })
        .collect()
}

/// The workspace notices in the last `warnings` message, if one was sent.
fn notices(msgs: &[ServerMessage]) -> Option<Vec<(String, String)>> {
    msgs.iter().rev().find_map(|m| match m {
        ServerMessage::Warnings { warnings } => Some(
            warnings
                .iter()
                .filter_map(|w| match w {
                    WireWarning::Notice { code, message, .. } => {
                        Some((code.clone(), message.clone()))
                    }
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    })
}

#[test]
fn a_file_sent_to_the_trash_breaks_its_cue_within_the_tick() {
    let path = wav(&dc(400, 0.5));
    let fs = FakeFs::new();
    let mut s = watched(workspace(vec![audio(1, &path, 0)]), &fs, &[&path]);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    let probes = s.control().probes_pending();

    fs.trash(&path);
    assert!(s.watch_pass());
    // The pass's batch was handled in one tick: the cue is broken now, no probe asked.
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaMissing { .. }]
    ));
    assert_eq!(s.control().probes_pending(), probes);
    let msgs = s.take_outbound();
    assert!(
        problems(&msgs, 1)
            .iter()
            .any(|p| matches!(p[..], [WireProblem::MediaMissing { .. }])),
        "{msgs:?}"
    );
    // Nothing more is said while it stays gone.
    assert!(!s.watch_pass());
    let more = s.take_outbound();
    assert!(more.is_empty(), "{more:?}");
    // GO plays nothing.
    let at = go(&mut s);
    s.run(800);
    assert!(s.channel(0).iter().skip(at as usize).all(|&v| v == 0.0));
    assert_eq!(s.stalls(), 0);
}

#[test]
fn a_file_put_back_unbreaks_its_cue_after_two_passes_and_a_probe() {
    let path = wav(&dc(400, 0.5));
    let fs = FakeFs::new();
    let mut s = watched(workspace(vec![audio(1, &path, 0)]), &fs, &[&path]);
    fs.trash(&path);
    assert!(s.watch_pass());
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);

    fs.put_back(&path);
    // Once is not enough (it could still be being copied).
    assert!(!s.watch_pass());
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert!(s.watch_pass());
    // Back: probed again; the cue stays broken until the probe says the file plays.
    s.settle_media();
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert!(s.control().engine().problems(id(1)).is_empty());
    let msgs = s.take_outbound();
    assert_eq!(problems(&msgs, 1).last(), Some(&vec![]), "{msgs:?}");
    let at = go(&mut s) as usize;
    s.run(800);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(last_nonzero(&s.channel(0)), Some(at + 399));
    assert_eq!(s.stalls(), 0);
}

#[test]
fn a_replaced_file_is_probed_again_and_plays_its_new_length() {
    let path = wav(&dc(400, 0.5));
    let fs = FakeFs::new();
    let mut s = watched(workspace(vec![audio(1, &path, 0)]), &fs, &[&path]);
    // Another file of twice the length takes its place (written beside it, then renamed over).
    let longer = wav(&dc(800, 0.25));
    std::fs::rename(&longer, &path).unwrap();
    fs.replace(&path);
    assert!(!s.watch_pass());
    assert!(s.watch_pass());
    s.settle_media();
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    let at = go(&mut s) as usize;
    s.run(1600);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(last_nonzero(&s.channel(0)), Some(at + 799));
    assert_eq!(s.channel(0)[at + 500], 0.25);
    assert_eq!(s.stalls(), 0);
}

/// A show of `ws` whose files the watch reads from the disk and has not looked at yet: their
/// probes have answered.
fn unwatched(ws: Workspace) -> OfflineShow {
    let mut c = config(&ws);
    c.watch.mode = WatchMode::Manual;
    show_with(ws, c)
}

/// A file of `frames` at `value` takes the place of the one at `path`, as a save does it.
fn put_over(path: &Path, frames: usize, value: f32) {
    std::fs::rename(wav(&dc(frames, value)), path).unwrap();
}

/// GO on the cue list's next cue: the first and last sample heard, and the one in the middle.
fn heard(s: &mut OfflineShow, frames: u64) -> Option<(usize, f32)> {
    let at = go(s) as usize;
    s.run(frames);
    let out = &s.channel(0)[at..];
    let first = first_nonzero(out)?;
    assert_eq!(first, 0);
    Some((last_nonzero(out)? + 1, out[first + 10]))
}

/// A file replaced after its probe read it and before the watch first looked plays its new
/// length, replaced once or twice; a file nobody touched is not probed again.
#[test]
fn a_file_replaced_before_the_watch_first_looks_plays_its_new_length() {
    for twice in [false, true] {
        let (path, same) = (wav(&dc(2000, 0.5)), wav(&dc(300, 0.5)));
        let mut s = unwatched(workspace(vec![audio(1, &path, 0), audio(2, &same, 1)]));
        if twice {
            put_over(&path, 5000, 0.125);
            assert!(!s.watch_pass(), "seen once: it may still be being copied");
        }
        put_over(&path, 12_000, 0.25);
        assert!(!s.watch_pass());
        assert!(s.watch_pass(), "twice: {twice}");
        assert_eq!(s.control().probes_pending(), 1, "only the replaced file");
        s.settle_media();
        assert_eq!(heard(&mut s, 14_000), Some((12_000, 0.25)));
        assert!(!s.watch_pass());
        assert_eq!(s.stalls(), 0);
    }
}

/// The same while its cue plays, or is paused: that run keeps the file it opened to its end, and
/// the next GO plays the new one.
#[test]
fn a_file_replaced_early_under_a_playing_or_paused_cue_plays_on_and_the_next_go_is_the_new_one() {
    for paused in [false, true] {
        let path = wav(&dc(4000, 0.5));
        let mut s = unwatched(workspace(vec![audio(1, &path, 0)]));
        let at = start(&mut s, 1) as usize;
        s.run(1000);
        if paused {
            s.transport(TransportAction::Pause { cue: id(1) });
            s.run(1000);
        }
        put_over(&path, 6000, 0.25);
        assert!(!s.watch_pass());
        assert!(s.watch_pass());
        s.settle_media();
        if paused {
            s.transport(TransportAction::Resume { cue: id(1) });
        }
        s.run(5000);
        let out = &s.channel(0)[at..];
        // (A pause's fades may pass through the new file's value.)
        let new = out.iter().filter(|&&v| v == 0.25).count();
        assert!(new < 10, "the old file to the end, paused {paused}: {new}");
        let full = out.iter().filter(|&&v| v == 0.5).count();
        assert!((3600..=4000).contains(&full), "{paused}: {full}");
        let at = start(&mut s, 1) as usize;
        s.run(7000);
        let out = &s.channel(0)[at..];
        assert_eq!(last_nonzero(out), Some(5999), "paused: {paused}");
        assert_eq!(out[5000], 0.25);
    }
}

/// A probe held up on a slow volume, the file replaced meanwhile, before or after the watch
/// first looked at it: whichever file the probe then read, the cue ends with the new one.
#[test]
fn a_file_replaced_while_its_probe_waits_plays_its_new_length() {
    for looked in [false, true] {
        let path = wav(&dc(2000, 0.5));
        gate(&path);
        let ws = workspace(vec![audio(1, &path, 0)]);
        let mut c = config(&ws);
        c.watch.mode = WatchMode::Manual;
        c.probe = gated_probe;
        let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
        wait_probed(std::slice::from_ref(&path), 1);
        if looked {
            assert!(!s.watch_pass());
        }
        put_over(&path, 12_000, 0.25);
        assert!(!s.watch_pass());
        release(&path);
        s.settle_media();
        for _ in 0..3 {
            s.watch_pass();
            s.settle_media();
        }
        assert_eq!(heard(&mut s, 14_000), Some((12_000, 0.25)), "{looked}");
        assert!(!s.watch_pass(), "nothing more to say");
    }
}

/// A file still being exported when it was probed (its header not written yet) breaks its cue;
/// finished before the watch first looks, or later, it is probed again and plays. One that
/// stays unplayable is not probed over and over.
#[test]
fn a_file_finished_after_its_probe_failed_unbreaks_its_cue() {
    for looked in [false, true] {
        let path = file("wav", &[0; 4096]);
        let mut s = unwatched(workspace(vec![audio(1, &path, 0)]));
        assert!(matches!(
            s.control().engine().problems(id(1)),
            [CueProblem::MediaUnsupported { .. }]
        ));
        if looked {
            for _ in 0..3 {
                assert!(!s.watch_pass(), "nothing changed");
            }
        }
        put_over(&path, 800, 0.25);
        assert!(!s.watch_pass());
        assert!(s.watch_pass(), "looked at while broken: {looked}");
        s.settle_media();
        assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
        assert_eq!(heard(&mut s, 1600), Some((800, 0.25)));
        assert!(!s.watch_pass());
    }
}

/// A Video cue on no stage playing `path`.
fn video(n: u128, path: &Path) -> openlab_core::Cue {
    let kind = CueKind::Video {
        media: Some(MediaRef::new(path.to_str().unwrap())),
        stage: None,
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
        picture: Default::default(),
    };
    cue(n, kind)
}

/// A stand-in for the stage host's probe: a file named `*.txt` is no picture, any other is.
fn any_picture(path: &Path) -> Result<openlab_core::video_probe::ProbeReport, MediaError> {
    if path.extension().is_some_and(|e| e == "txt") {
        return Err(MediaError::Unsupported("no picture".into()));
    }
    Ok(openlab_core::video_probe::ProbeReport::Still {
        format: openlab_core::video_probe::StillFormat::Png,
        width: 4,
        height: 4,
    })
}

/// Whether cue `n` is told its file cannot be played.
fn unsupported(s: &OfflineShow, n: u128) -> bool {
    (s.control().engine().problems(id(n)).iter())
        .any(|p| matches!(p, CueProblem::MediaUnsupported { .. }))
}

/// An Audio and a Video cue naming one file (the app offers no such pairing; a show file, an
/// edit or another client can make one) are each judged by a probe of their own kind, whichever
/// comes first: the Audio cue sounds if the file has sound, else says why not, and the Video
/// cue likewise. Both follow the file.
#[test]
fn an_audio_and_a_video_cue_of_one_file_are_each_told_what_it_is_to_them() {
    let sound = std::fs::read(wav(&dc(400, 0.5))).unwrap();
    for video_first in [false, true] {
        for (ext, bytes, sounds, shows) in [
            ("wav", &sound[..], true, true),
            ("png", &b"a picture"[..], false, true),
            ("txt", &sound[..], true, false),
        ] {
            let what = format!("video first {video_first}, {ext}");
            let path = file(ext, bytes);
            let mut cues = vec![audio(1, &path, 0), video(2, &path)];
            if video_first {
                cues.reverse();
            }
            let ws = workspace(cues);
            let mut c = config(&ws);
            c.watch.mode = WatchMode::Manual;
            c.picture_probe = Some(any_picture);
            let mut s = show_with(ws, c);
            assert_eq!(unsupported(&s, 1), !sounds, "{what}");
            assert_eq!(unsupported(&s, 2), !shows, "{what}");
            assert_eq!(s.control().watched_files(), 1, "{what}");
            let at = start(&mut s, 1) as usize;
            s.run(800);
            let out = &s.channel(0)[at..];
            assert_eq!(last_nonzero(out), sounds.then_some(399), "{what}");

            // Replaced by a file with sound: both probe it again.
            put_over(&path, 800, 0.25);
            assert!(!s.watch_pass());
            assert!(s.watch_pass(), "{what}");
            assert_eq!(s.control().probes_pending(), 2, "{what}");
            s.settle_media();
            assert!(!unsupported(&s, 1), "{what}");
            assert_eq!(unsupported(&s, 2), !shows, "{what}");
            let at = start(&mut s, 1) as usize;
            s.run(1600);
            assert_eq!(last_nonzero(&s.channel(0)[at..]), Some(799), "{what}");

            // Gone: both miss it.
            std::fs::remove_file(&path).unwrap();
            assert!(s.watch_pass());
            for n in [1, 2] {
                let problems = s.control().engine().problems(id(n));
                assert!(
                    (problems.iter()).any(|p| matches!(p, CueProblem::MediaMissing { .. })),
                    "{what}: {problems:?}"
                );
            }
        }
    }
}

/// A cue of the other kind added to a file already known: judged by its own probe from the
/// start, not by what the first kind was told; the first keeps its own answer.
#[test]
fn a_cue_of_the_other_kind_added_later_gets_a_probe_of_its_own() {
    let path = file("txt", &std::fs::read(wav(&dc(400, 0.5))).unwrap());
    let ws = workspace(vec![video(2, &path)]);
    let mut c = config(&ws);
    c.watch.mode = WatchMode::Manual;
    c.picture_probe = Some(any_picture);
    c.probe = gated_probe;
    let mut s = show_with(ws, c);
    assert!(unsupported(&s, 2));
    gate(&path);
    let request = s.request_id();
    s.send(ClientMessage::Command {
        id: request,
        command: Box::new(openlab_core::Command::AddCue {
            at: openlab_core::Position {
                list: list_id(),
                parent: None,
                index: 1,
            },
            cue: audio(1, &path, 0),
            auto_number: false,
        }),
        coalesce: None,
    });
    s.tick();
    assert!(!unsupported(&s, 1), "not judged by the other kind's probe");
    assert!(unsupported(&s, 2));
    release(&path);
    s.settle_media();
    assert!(!unsupported(&s, 1));
    assert!(unsupported(&s, 2));
    let at = start(&mut s, 1) as usize;
    s.run(800);
    assert_eq!(last_nonzero(&s.channel(0)[at..]), Some(399));
}

/// A picture still being written when it was probed: its Video cue un-breaks likewise.
#[test]
fn a_picture_finished_after_its_probe_failed_unbreaks_its_cue() {
    use openlab_core::video_probe::ProbeReport;
    fn still(path: &Path) -> Result<ProbeReport, MediaError> {
        match std::fs::read(path) {
            Ok(b) if b == b"whole" => Ok(ProbeReport::Still {
                format: openlab_core::video_probe::StillFormat::Png,
                width: 4,
                height: 4,
            }),
            _ => Err(MediaError::Unsupported("half a file".into())),
        }
    }
    let path = file("png", b"half");
    let ws = workspace(vec![video(1, &path)]);
    let mut c = config(&ws);
    c.watch.mode = WatchMode::Manual;
    c.picture_probe = Some(still);
    let mut s = show_with(ws, c);
    assert!(unsupported(&s, 1));
    std::fs::write(&path, b"whole").unwrap();
    assert!(!s.watch_pass());
    assert!(s.watch_pass());
    s.settle_media();
    assert!(!unsupported(&s, 1));
    assert!(!s.watch_pass());
}

static DENIED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A probe that cannot read the files in [`DENIED`] (permissions).
fn denying_probe(path: &Path) -> Result<Probed, MediaError> {
    if DENIED.lock().unwrap().iter().any(|d| d == path) {
        return Err(MediaError::Io("permission denied".into()));
    }
    openlab_audio::probe(path)
}

#[test]
fn a_file_that_cannot_be_read_any_more_is_unsupported() {
    let path = wav(&dc(400, 0.5));
    let fs = FakeFs::new();
    fs.put(&path, 1);
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut c = manual(&ws, &fs);
    c.probe = denying_probe;
    let mut s = show_with(ws, c);
    assert!(!s.watch_pass());
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);

    fs.deny(&path);
    DENIED.lock().unwrap().push(path.clone());
    assert!(s.watch_pass());
    s.settle_media();
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaUnsupported { .. }]
    ));
    assert!(
        problems(&s.take_outbound(), 1)
            .iter()
            .any(|p| matches!(p[..], [WireProblem::MediaUnsupported { .. }]))
    );
    // Once per change: nothing more while it stays unreadable.
    assert!(!s.watch_pass());
    // Readable again: back after two passes, playable.
    fs.allow(&path);
    DENIED.lock().unwrap().retain(|d| d != &path);
    assert!(!s.watch_pass());
    assert!(s.watch_pass());
    s.settle_media();
    assert!(s.control().engine().problems(id(1)).is_empty());
}

#[test]
fn a_playing_cue_whose_file_goes_keeps_playing() {
    let path = wav(&dc(4000, 0.5));
    let fs = FakeFs::new();
    let mut s = watched(workspace(vec![audio(1, &path, 0)]), &fs, &[&path]);
    let at = go(&mut s) as usize;
    s.run(1000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    // The file goes to the Trash mid-play; the voice holds it open.
    fs.trash(&path);
    #[cfg(unix)]
    std::fs::remove_file(&path).unwrap();
    assert!(s.watch_pass());
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    s.run(4000);
    let ch = s.channel(0);
    assert_eq!(first_nonzero(&ch), Some(at));
    assert_eq!(last_nonzero(&ch), Some(at + 3999));
    assert!(ch[at..at + 4000].iter().all(|&v| v == 0.5), "no gap");
    // Once it ended, it shows the missing file.
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert_eq!(s.stalls(), 0);
}

#[test]
fn a_cue_removed_before_the_batch_is_left_alone() {
    let a = wav(&dc(400, 0.5));
    let fs = FakeFs::new();
    let mut s = watched(workspace(vec![audio(1, &a, 0)]), &fs, &[&a]);
    fs.trash(&a);
    let batch = s.watch_pass_batch().unwrap();
    // The cue (and so the file) goes, then comes back by undo before the batch is handled:
    // the batch belongs to the earlier watch of the file.
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::RemoveCue { id: id(1) }),
        coalesce: None,
    });
    s.tick();
    let rid = s.request_id();
    s.send(ClientMessage::Undo { id: rid });
    fs.put_back(&a);
    s.settle_media();
    let before = s.control().watch_batches();
    s.deliver(Inbox::Watch(
        openlab_engine::control::watch::WatchAnswer::Batch(batch),
    ));
    s.tick();
    assert_eq!(s.control().watch_batches(), before + 1);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    // The new watch's first pass is silent: the file is there.
    assert!(!s.watch_pass());
}

#[test]
fn a_batch_from_before_a_move_to_another_folder_is_dropped() {
    let path = wav(&dc(400, 0.5));
    let fs = FakeFs::new();
    fs.put(&path, 1);
    let ws = workspace(vec![audio(1, &path, 0)]);
    let env = common::env();
    let mut c = manual(&ws, &fs);
    c.app_dirs = Some(env.dirs.clone());
    let mut s = show_with(ws, c);
    assert!(!s.watch_pass());
    let rid = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id: rid,
        request: Request::SaveAs {
            path: env.show_path().to_string_lossy().into_owned(),
        },
    });
    assert!(replies.iter().any(|m| matches!(
        m,
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    )));
    fs.remove(&path);
    let stale = s.watch_pass_batch().unwrap();
    fs.put(&path, 1);
    // Saved into another folder: the catalog (and the watch, its only user) start again.
    let elsewhere = tempfile::tempdir().unwrap();
    let rid = s.request_id();
    s.send(ClientMessage::Request {
        id: rid,
        request: Request::SaveAs {
            path: elsewhere
                .path()
                .join("moved.openlab")
                .to_string_lossy()
                .into_owned(),
        },
    });
    s.settle_media();
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    let before = s.control().watch_batches();
    s.deliver(Inbox::Watch(
        openlab_engine::control::watch::WatchAnswer::Batch(stale),
    ));
    s.tick();
    assert_eq!(s.control().watch_batches(), before, "an older generation");
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert!(!s.watch_pass());
    assert_eq!(s.stalls(), 0);
}

fn fake_probe(_: &Path) -> Result<Probed, MediaError> {
    Ok(Probed {
        codec: None,
        info: MediaInfo {
            channels: 1,
            sample_rate: RATE,
            frames: 400,
            duration: Duration::from_millis(50),
        },
        warnings: vec![],
        seeking: Seeking::Direct,
    })
}

/// The cost pin: a pass over 2,000 unchanged files sends the control thread nothing, so it
/// reads no cue, builds no plan and broadcasts nothing.
#[test]
fn an_unchanged_pass_over_two_thousand_files_costs_control_nothing() {
    let fs = FakeFs::new();
    let paths: Vec<PathBuf> = (0..2000)
        .map(|n| PathBuf::from(format!("/show/sounds/{n:04}.wav")))
        .collect();
    let cues = paths
        .iter()
        .enumerate()
        .map(|(n, p)| audio(n as u128 + 1, p, 0))
        .collect();
    let ws = workspace(cues);
    for p in &paths {
        fs.put(p, 1);
    }
    let mut c = manual(&ws, &fs);
    c.probe = fake_probe;
    let mut s = show_with(ws, c);
    // The watch takes up a doc's files a few hundred a wake.
    for _ in 0..10 {
        if s.control().watched_files() == 2000 {
            break;
        }
        s.tick();
    }
    assert_eq!(s.control().watched_files(), 2000);
    assert!(!s.watch_pass());
    s.take_outbound_settled();
    let (read, builds, stats) = (
        s.control().media_cues_read(),
        s.control().plan_builds(),
        fs.stats(),
    );
    for _ in 0..3 {
        assert!(!s.watch_pass());
    }
    assert_eq!(fs.stats(), stats + 3 * 2000, "every file looked at");
    assert_eq!(s.control().watch_batches(), 0);
    assert_eq!(s.control().media_cues_read(), read);
    assert_eq!(s.control().plan_builds(), builds);
    assert_eq!(s.control().probes_pending(), 0);
    let said = s.take_outbound();
    assert!(said.is_empty(), "{said:?}");
    // One file gone: one batch, one cue.
    fs.remove(&paths[7]);
    assert!(s.watch_pass());
    assert_eq!(s.control().watch_batches(), 1);
    assert_eq!(s.control().engine().state(id(8)), CueState::Broken);
    assert_eq!(s.control().engine().broken_cues().len(), 1);
}

// ----- the watch thread and its watchdog -----

struct Threaded {
    s: OfflineShow,
    fs: FakeFs,
    clock: ManualClock,
}

/// A show whose watch runs on its thread over `fs`, as fast as it can (1 ms passes), with a
/// test clock for the watchdog; cue `n + 1` plays `/Volumes/<V n>/f.wav`.
fn threaded(volumes: usize) -> (Threaded, Vec<PathBuf>) {
    let fs = FakeFs::new();
    let paths: Vec<PathBuf> = (0..volumes)
        .map(|n| PathBuf::from(format!("/Volumes/V{n}/f.wav")))
        .collect();
    for p in &paths {
        fs.put(p, 1 + p.as_os_str().len() as u64);
    }
    let ws = workspace(
        paths
            .iter()
            .enumerate()
            .map(|(n, p)| audio(n as u128 + 1, p, 0))
            .collect(),
    );
    let clock = ManualClock::new(1_000_000);
    let mut c = config(&ws);
    c.probe = fake_probe;
    c.clock = clock.clock();
    c.watch = WatchConfig {
        fs: Arc::new(fs.clone()),
        period: Duration::from_millis(1),
        mode: WatchMode::Thread,
        clock: clock.clock(),
        // Retries in milliseconds: the clock never jumps far while a stat is under way (a jump
        // past the stall limit would make any stat in flight look stalled).
        retry_first: Duration::from_millis(4),
        retry_max: Duration::from_millis(32),
        ..WatchConfig::default()
    };
    let s = show_with(ws, c);
    (Threaded { s, fs, clock }, paths)
}

impl Threaded {
    /// Waits until the watcher is blocked in a stat of `path`, then lets the stall limit pass
    /// on the clock and ticks.
    fn stall(&mut self, path: &Path) {
        assert!(self.fs.wait_hanging(path, WAIT), "never statted {path:?}");
        // The watchdog sees it busy, then sees it still busy the limit later.
        self.s.tick();
        self.clock.advance(10_000);
        self.s.tick();
    }

    /// Handles watch messages until `done` (bounded).
    fn wait_until(&mut self, mut done: impl FnMut(&OfflineShow) -> bool) {
        for _ in 0..1000 {
            if done(&self.s) {
                return;
            }
            assert!(self.s.wait_watch(), "the watch thread said nothing");
        }
        panic!("never happened");
    }
}

/// The workspace notices in force now.
fn listed(s: &OfflineShow) -> Vec<(String, String)> {
    s.control()
        .snapshot()
        .warnings
        .into_iter()
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } => Some((code, message)),
            _ => None,
        })
        .collect()
}

fn names(s: &OfflineShow, code: &str) -> Vec<String> {
    listed(s)
        .into_iter()
        .filter(|(c, _)| c == code)
        .map(|(_, m)| m)
        .collect()
}

#[test]
fn a_volume_that_stops_answering_is_skipped_with_a_notice_and_the_others_are_watched() {
    let (mut t, paths) = threaded(2);
    t.s.take_outbound();
    let hang = t.fs.hang(&paths[0]);
    t.stall(&paths[0]);
    assert_eq!(t.s.control().abandoned_watchers(), 1);
    let listed_now = notices(&t.s.take_outbound()).unwrap();
    assert!(
        listed_now
            .iter()
            .any(|(code, m)| code == "media_volume_not_responding" && m.contains("/Volumes/V0")),
        "{listed_now:?}"
    );
    // The fresh watcher still sees the other volume.
    t.fs.remove(&paths[1]);
    t.wait_until(|s| s.control().engine().state(id(2)) == CueState::Broken);
    // The stalled volume's file keeps its last state.
    assert_eq!(t.s.control().engine().state(id(1)), CueState::Idle);
    // It answers again (no file is an answer): the notice goes, the abandoned thread has ended
    // and is counted no more, and its files are watched again.
    t.fs.remove(&paths[0]);
    hang.release();
    t.wait_until(|s| s.control().engine().state(id(1)) == CueState::Broken);
    assert_eq!(listed(&t.s), vec![]);
    assert_eq!(t.s.control().abandoned_watchers(), 0);
    assert_eq!(t.s.stalls(), 0);
}

/// A share that hangs on every stat and then fails (a dead SMB mount): each stall costs one
/// watcher, counted back when its stat returns; the volume stays skipped and is retried after
/// a doubling wait (here 4 ms up to 32 ms; 30 s up to 5 min in the engine); its notice stands
/// throughout; the other volumes are watched all along; the watch never stops.
#[test]
fn a_volume_that_stalls_then_fails_again_and_again_never_stops_the_watch() {
    let (mut t, paths) = threaded(2);
    let (bad, good) = (&paths[0], &paths[1]);
    t.fs.deny(bad);
    let mut backoff = 4;
    for round in 0..7 {
        let hang = t.fs.hang(bad);
        if round > 0 {
            // Not before its retry is due.
            t.clock.advance(backoff - 1);
            t.s.tick();
            let stats = t.fs.stats();
            assert!(t.fs.wait_stats(stats, 3, WAIT));
            assert!(!t.fs.wait_hanging(bad, Duration::ZERO), "round {round}");
            // Due: its next stat is a trial.
            t.clock.advance(1);
            backoff = (backoff * 2).min(32);
            t.s.tick();
        }
        t.stall(bad);
        assert_eq!(t.s.control().abandoned_watchers(), 1, "round {round}");
        assert_eq!(names(&t.s, "media_volume_not_responding").len(), 1);
        hang.release();
        // The stat returned with an error: the thread has ended, the volume stays skipped.
        t.wait_until(|s| s.control().abandoned_watchers() == 0);
        let not_responding = names(&t.s, "media_volume_not_responding");
        assert_eq!(not_responding.len(), 1, "round {round}");
        assert!(not_responding[0].contains("/Volumes/V0"));
        assert!(
            names(&t.s, "media_watch_stopped").is_empty(),
            "round {round}"
        );
        if round == 3 {
            // The good volume is watched meanwhile.
            t.fs.remove(good);
            t.wait_until(|s| s.control().engine().state(id(2)) == CueState::Broken);
        }
    }
    assert_eq!(backoff, 32, "the wait stops doubling at its maximum");
    // It comes back: the next trial answers and the notice goes.
    t.fs.allow(bad);
    t.clock.advance(backoff);
    t.s.tick();
    t.wait_until(|s| names(s, "media_volume_not_responding").is_empty());
    assert_eq!(listed(&t.s), vec![]);
    assert_eq!(t.s.stalls(), 0);
}

#[test]
fn with_four_watchers_stuck_a_fifth_stall_stops_the_watch_until_the_volume_answers() {
    let (mut t, paths) = threaded(5);
    let mut held = Vec::new();
    for (n, p) in paths.iter().take(4).enumerate() {
        held.push(t.fs.hang(p));
        t.stall(p);
        assert_eq!(t.s.control().abandoned_watchers(), n + 1);
    }
    t.s.take_outbound();
    let fifth = t.fs.hang(&paths[4]);
    t.stall(&paths[4]);
    // Not abandoned: no fifth thread is left behind.
    assert_eq!(t.s.control().abandoned_watchers(), 4);
    let msgs = t.s.take_outbound();
    let listed_now = notices(&msgs).unwrap();
    assert!(
        listed_now
            .iter()
            .any(|(code, m)| code == "media_watch_stopped" && m.contains("/Volumes/V4")),
        "{listed_now:?}"
    );
    assert_eq!(
        listed_now
            .iter()
            .filter(|(code, _)| code == "media_volume_not_responding")
            .count(),
        4
    );
    assert!(msgs.iter().any(|m| matches!(
        m,
        ServerMessage::Log { level: openlab_core::protocol::LogLevel::Error, message }
            if message.contains("media watch stops")
    )));
    // Its stat returns: the watch goes on, with that volume skipped too (it cannot hold the
    // only watcher again) until a retry finds it answering.
    let stats = t.fs.stats();
    fifth.release();
    assert!(t.fs.wait_stats(stats, 1, WAIT));
    t.s.tick();
    assert!(names(&t.s, "media_watch_stopped").is_empty());
    assert_eq!(names(&t.s, "media_volume_not_responding").len(), 5);
    t.clock.advance(4);
    t.s.tick();
    t.wait_until(|s| names(s, "media_volume_not_responding").len() == 4);
    // The stuck threads return: counted back, their volumes watched again.
    drop(held);
    t.wait_until(|s| s.control().abandoned_watchers() == 0);
    t.wait_until(|s| names(s, "media_volume_not_responding").is_empty());
    assert_eq!(t.s.stalls(), 0);
}

/// A show opened before its drive is mounted: the probe finds no file, and the file appears
/// before or after the watch first looks. Either way it is reported back and the cue
/// un-breaks (it used to be taken silently on the first pass).
#[test]
fn a_file_that_appears_after_its_probe_failed_unbreaks_its_cue() {
    for appears_before_first_pass in [true, false] {
        let real = wav(&dc(400, 0.5));
        let path = fresh_path("wav");
        let fs = FakeFs::new();
        let ws = workspace(vec![audio(1, &path, 0)]);
        let c = manual(&ws, &fs);
        let mut s = show_with(ws, c);
        assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
        if !appears_before_first_pass {
            // The watch already knows from the probe: nothing to say.
            assert!(!s.watch_pass());
        }
        std::fs::rename(&real, &path).unwrap();
        fs.put(&path, 1);
        assert!(!s.watch_pass(), "seen once");
        assert!(s.watch_pass(), "seen twice: back");
        s.settle_media();
        assert_eq!(
            s.control().engine().state(id(1)),
            CueState::Idle,
            "appears before the first pass: {appears_before_first_pass}"
        );
        assert!(s.control().engine().problems(id(1)).is_empty());
        assert!(!s.watch_pass());
    }
}

// ----- a doc taking up a file another doc watches -----

static PROBED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// [`fake_probe`] that notes each path it probes in [`PROBED`].
fn noting_probe(path: &Path) -> Result<Probed, MediaError> {
    PROBED.lock().unwrap().push(path.to_path_buf());
    fake_probe(path)
}

fn probes_of(path: &Path) -> usize {
    PROBED.lock().unwrap().iter().filter(|p| *p == path).count()
}

/// Doc A open on `shared` (cue 1), then doc B opened beside it on 2,000 files of its own and
/// `shared` last (cue 9000), its probes answered: the media watch takes up B's files a few
/// hundred a wake, so `shared` is not yet B's.
fn shared_beside_a_big_doc(
    fs: &FakeFs,
    shared: &Path,
) -> (OfflineShow, openlab_core::protocol::DocId) {
    fs.put(shared, 1);
    let a = workspace(vec![audio(1, shared, 0)]);
    let mut c = manual(&a, fs);
    c.probe = noting_probe;
    let mut s = show_with(a, c);
    assert!(!s.watch_pass());
    let dir = shared.parent().unwrap();
    let mut cues: Vec<_> = (0..2000)
        .map(|n| {
            let p = dir.join(format!("own-{n:04}.wav"));
            fs.put(&p, 1);
            audio(10_000 + n, &p, 0)
        })
        .collect();
    cues.push(audio(9000, shared, 0));
    let mut b = workspace(cues);
    b.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(7));
    let doc = s
        .open_doc(openlab_engine::control::DocSource::Workspace(Box::new(b)))
        .unwrap();
    s.settle_media();
    assert!(
        s.control().watched_files() < 2001,
        "the share has not taken up all of B's files yet"
    );
    (s, doc)
}

/// Passes and wakes until the watch has every file and has seen the change.
fn follow(s: &mut OfflineShow) {
    for _ in 0..20 {
        s.watch_pass();
        s.tick();
    }
    s.settle_media();
    s.tick();
}

fn problems_in(s: &OfflineShow, doc: openlab_core::protocol::DocId, n: u128) -> Vec<CueProblem> {
    s.control()
        .doc(doc)
        .unwrap()
        .engine()
        .problems(id(n))
        .to_vec()
}

#[test]
fn a_doc_that_takes_up_a_watched_file_late_hears_it_went_missing() {
    let fs = FakeFs::new();
    let shared = PathBuf::from("/late-gone/shared.wav");
    let (mut s, b) = shared_beside_a_big_doc(&fs, &shared);
    // The file goes before B's change for it was handled: only A hears it at once.
    fs.remove(&shared);
    follow(&mut s);
    assert_eq!(s.control().watched_files(), 2001);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaMissing { .. }]
    ));
    assert!(
        matches!(
            problems_in(&s, b, 9000)[..],
            [CueProblem::MediaMissing { .. }]
        ),
        "B hears the shared file is gone: {:?}",
        problems_in(&s, b, 9000)
    );
}

#[test]
fn a_doc_that_takes_up_a_watched_file_late_probes_it_again_once_replaced() {
    let fs = FakeFs::new();
    let shared = PathBuf::from("/late-replaced/shared.wav");
    let (mut s, _) = shared_beside_a_big_doc(&fs, &shared);
    assert_eq!(probes_of(&shared), 2, "one probe per doc");
    // Another file takes its place before B's change for it was handled.
    fs.put(&shared, 2);
    follow(&mut s);
    assert_eq!(probes_of(&shared), 4, "each doc probes the new file");
}

#[test]
fn a_doc_closing_while_another_takes_up_their_shared_file_leaves_it_heard() {
    let fs = FakeFs::new();
    let shared = PathBuf::from("/late-closing/shared.wav");
    let (mut s, b) = shared_beside_a_big_doc(&fs, &shared);
    let a = s.control().doc_ids()[0];
    // A closes while B's files are still being taken up, and the file goes.
    s.close_doc(a, false).unwrap();
    fs.remove(&shared);
    follow(&mut s);
    assert_eq!(
        s.control().watched_files(),
        2001,
        "B's own and the shared file"
    );
    assert!(
        matches!(
            problems_in(&s, b, 9000)[..],
            [CueProblem::MediaMissing { .. }]
        ),
        "{:?}",
        problems_in(&s, b, 9000)
    );
}

#[test]
fn a_doc_beside_one_that_lets_go_of_a_replaced_shared_file_probes_it_again() {
    let fs = FakeFs::new();
    let shared = PathBuf::from("/late-released/shared.wav");
    let (mut s, _) = shared_beside_a_big_doc(&fs, &shared);
    assert_eq!(probes_of(&shared), 2, "one probe per doc");
    // Replaced: seen the same on two passes, then A closes before B's other files are all
    // taken up. Each doc probed the new file.
    fs.put(&shared, 2);
    assert!(!s.watch_pass());
    assert!(s.watch_pass());
    s.settle_media();
    let a = s.control().doc_ids()[0];
    s.close_doc(a, false).unwrap();
    follow(&mut s);
    assert_eq!(probes_of(&shared), 4, "B probed the new file too");
}

#[test]
fn a_shared_file_gone_and_back_while_a_doc_opens_beside_it_is_present_for_both() {
    use openlab_engine::control::watch::WatchAnswer;
    let fs = FakeFs::new();
    let shared = PathBuf::from("/late-back/shared.wav");
    let (mut s, b) = shared_beside_a_big_doc(&fs, &shared);
    fs.remove(&shared);
    assert!(s.watch_pass(), "A hears it is gone");
    fs.put(&shared, 1);
    assert!(s.watch_pass_batch().is_none(), "seen once: not back yet");
    let back = s.watch_pass_batch().expect("back on the second pass");
    // B's last files are taken up in the wake that hears the file is back.
    while 2001 - s.control().watched_files() > 256 {
        s.tick();
    }
    s.deliver(Inbox::Watch(WatchAnswer::Batch(back)));
    s.tick();
    follow(&mut s);
    assert_eq!(s.control().watched_files(), 2001);
    assert!(s.control().engine().problems(id(1)).is_empty());
    assert!(
        problems_in(&s, b, 9000).is_empty(),
        "{:?}",
        problems_in(&s, b, 9000)
    );
}

#[test]
fn two_docs_opened_back_to_back_on_the_same_files_both_hear_them_go() {
    use openlab_engine::control::DocSource;
    let fs = FakeFs::new();
    let first = PathBuf::from("/two-docs/first.wav");
    fs.put(&first, 1);
    let ws = workspace(vec![audio(1, &first, 0)]);
    let mut c = manual(&ws, &fs);
    c.probe = fake_probe;
    let mut s = show_with(ws, c);
    let paths: Vec<PathBuf> = (0..2000)
        .map(|n| PathBuf::from(format!("/two-docs/sounds/{n:04}.wav")))
        .collect();
    for p in &paths {
        fs.put(p, 1);
    }
    // Two shows on the same 2,000 files, the second opened before the watch has the first's.
    let mut docs = Vec::new();
    for n in 0..2u128 {
        let cues = paths
            .iter()
            .enumerate()
            .map(|(i, p)| audio(20_000 + i as u128, p, 0))
            .collect();
        let mut ws = workspace(cues);
        ws.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(40 + n));
        let rid = s.request_id();
        let (tx, _rx) = openlab_engine::control::reply_channel();
        s.control_mut()
            .open_doc(DocSource::Workspace(Box::new(ws)), rid, &tx);
        let answer = s.next_doc_answer().expect("the document worker answers");
        s.deliver(answer);
        let (_, doc) = s.control_mut().take_opened().pop().expect("opened");
        docs.push(doc);
    }
    s.settle_media();
    for _ in 0..20 {
        if s.control().watched_files() == 2001 {
            break;
        }
        s.tick();
    }
    assert_eq!(s.control().watched_files(), 2001);
    for p in &paths {
        fs.remove(p);
    }
    s.watch_pass();
    follow(&mut s);
    for doc in docs {
        let missing = (0..2000u128)
            .filter(|i| {
                problems_in(&s, doc, 20_000 + i)
                    .iter()
                    .any(|p| matches!(p, CueProblem::MediaMissing { .. }))
            })
            .count();
        assert_eq!(missing, 2000, "doc {doc}: cues with their file missing");
    }
}

/// A file two docs share goes while one of them is being saved into another folder (after the
/// Save As is asked, before it is answered): both docs hear it is gone, the saved one under its
/// reference re-spelled for the new folder too, and both hear it come back.
#[test]
fn a_shared_file_gone_during_a_save_as_elsewhere_is_heard_by_both_docs() {
    use openlab_core::{CueKind, MediaRef, save_show};
    use openlab_engine::control::{DocSource, SaveHook, reply_channel};
    use openlab_engine::persist::JobKind;
    let env = common::env();
    let show_dir = env.show_dir();
    let shared = show_dir.join("shared.wav");
    std::fs::copy(wav(&dc(400, 0.5)), &shared).unwrap();
    let fs = FakeFs::new();
    fs.put(&shared, 1);
    let a = workspace(vec![audio(1, &shared, 0)]);
    // B is saved beside the file and names it relative to its folder.
    let mut b = workspace(vec![audio(2, &shared, 0)]);
    b.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(8));
    if let CueKind::Audio { media, .. } = &mut b.cue_lists[0].cues[0].kind {
        *media = Some(MediaRef::new("shared.wav"));
    }
    let b_show = show_dir.join("b.openlab");
    std::fs::write(&b_show, save_show(&b).unwrap()).unwrap();
    // The writer holds B's save until the test lets it go.
    let (go, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            let _ = held.lock().unwrap().recv();
        }
    }));
    let mut c = manual(&a, &fs);
    c.app_dirs = Some(env.dirs.clone());
    c.save_hook = Some(hook);
    let mut s = show_with(a, c);
    // Dropped before the show, so a failing test lets the held writer go at once.
    let go = go;
    let b_doc = s
        .open_doc(DocSource::Open {
            path: b_show,
            recovery: None,
            standby: None,
        })
        .unwrap();
    follow(&mut s);
    assert!(s.control().engine().problems(id(1)).is_empty());
    assert!(problems_in(&s, b_doc, 2).is_empty());

    let elsewhere = tempfile::tempdir().unwrap();
    let (tx, mut replies) = reply_channel();
    let rid = s.request_id();
    s.control_mut().handle_doc(
        b_doc,
        ClientMessage::Request {
            id: rid,
            request: Request::SaveAs {
                path: elsewhere
                    .path()
                    .join("b.openlab")
                    .to_string_lossy()
                    .into_owned(),
            },
        },
        &tx,
    );
    // The file goes while B is being written.
    let aside = show_dir.join("aside.wav");
    std::fs::rename(&shared, &aside).unwrap();
    fs.remove(&shared);
    assert!(s.watch_pass(), "the watch hears it is gone");
    go.send(()).unwrap();
    s.settle_docs();
    let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
    assert!(
        answers.iter().any(|m| matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )),
        "{answers:?}"
    );
    follow(&mut s);
    let view = s.control().doc(b_doc).unwrap();
    assert_eq!(view.moves_taken_up(), 1);
    let CueKind::Audio { media, .. } = &view.workspace().cue_lists[0].cues[0].kind else {
        panic!("not an audio cue");
    };
    assert_eq!(
        media.as_ref().map(|m| Path::new(m.as_str())),
        Some(shared.as_path())
    );
    let gone = |p: &[CueProblem]| matches!(p, [CueProblem::MediaMissing { .. }]);
    assert!(gone(s.control().engine().problems(id(1))));
    assert!(
        gone(&problems_in(&s, b_doc, 2)),
        "{:?}",
        problems_in(&s, b_doc, 2)
    );

    // Put back: both hear it.
    std::fs::rename(&aside, &shared).unwrap();
    fs.put(&shared, 1);
    follow(&mut s);
    assert!(s.control().engine().problems(id(1)).is_empty());
    assert!(
        problems_in(&s, b_doc, 2).is_empty(),
        "{:?}",
        problems_in(&s, b_doc, 2)
    );
    // Gone again, now only the watch can tell B: B hears it under its new reference.
    std::fs::rename(&shared, &aside).unwrap();
    fs.remove(&shared);
    follow(&mut s);
    assert!(gone(s.control().engine().problems(id(1))));
    assert!(
        gone(&problems_in(&s, b_doc, 2)),
        "{:?}",
        problems_in(&s, b_doc, 2)
    );
    assert_eq!(s.stalls(), 0);
}

/// A file two docs share goes in the wake after a Save As elsewhere was answered, before the
/// moved doc's new keys have reached the watch share (they are handed over at the start of the
/// next wake, before any batch is read): the batch the watch made then reaches the moved doc
/// under its new key, so its cue is broken as the other doc's is.
#[test]
fn a_shared_file_gone_before_the_new_keys_of_a_moved_doc_are_handed_over_is_heard_by_both() {
    use openlab_core::{CueKind, MediaRef, save_show};
    use openlab_engine::control::{DocSource, SaveHook, reply_channel};
    use openlab_engine::persist::JobKind;
    let env = common::env();
    let show_dir = env.show_dir();
    let shared = show_dir.join("shared.wav");
    std::fs::copy(wav(&dc(400, 0.5)), &shared).unwrap();
    let fs = FakeFs::new();
    fs.put(&shared, 1);
    let a = workspace(vec![audio(1, &shared, 0)]);
    // B is saved beside the file and names it relative to its folder.
    let mut b = workspace(vec![audio(2, &shared, 0)]);
    b.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(8));
    if let CueKind::Audio { media, .. } = &mut b.cue_lists[0].cues[0].kind {
        *media = Some(MediaRef::new("shared.wav"));
    }
    let b_show = show_dir.join("b.openlab");
    std::fs::write(&b_show, save_show(&b).unwrap()).unwrap();
    // The writer holds B's save until the test lets it go.
    let (go, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            let _ = held.lock().unwrap().recv();
        }
    }));
    let mut c = manual(&a, &fs);
    c.app_dirs = Some(env.dirs.clone());
    c.save_hook = Some(hook);
    let mut s = show_with(a, c);
    // Dropped before the show, so a failing test lets the held writer go at once.
    let go = go;
    let b_doc = s
        .open_doc(DocSource::Open {
            path: b_show,
            recovery: None,
            standby: None,
        })
        .unwrap();
    follow(&mut s);
    assert!(s.control().engine().problems(id(1)).is_empty());
    assert!(problems_in(&s, b_doc, 2).is_empty());

    let elsewhere = tempfile::tempdir().unwrap();
    let (tx, _replies) = reply_channel();
    let rid = s.request_id();
    s.control_mut().handle_doc(
        b_doc,
        ClientMessage::Request {
            id: rid,
            request: Request::SaveAs {
                path: elsewhere
                    .path()
                    .join("b.openlab")
                    .to_string_lossy()
                    .into_owned(),
            },
        },
        &tx,
    );
    go.send(()).unwrap();
    // Wake by wake until the answer is taken up: B's new keys wait for the next wake.
    for _ in 0..500 {
        s.tick();
        if s.control().doc(b_doc).unwrap().moves_taken_up() == 1 {
            break;
        }
        s.wait_step();
    }
    assert_eq!(s.control().doc(b_doc).unwrap().moves_taken_up(), 1);
    assert!(s.control().doc(b_doc).unwrap().key_changes_pending() > 0);
    let aside = show_dir.join("aside.wav");
    std::fs::rename(&shared, &aside).unwrap();
    fs.remove(&shared);
    let batch = s
        .control_mut()
        .watch_pass_unfollowed()
        .expect("the watch hears it is gone");
    s.deliver(Inbox::Watch(
        openlab_engine::control::watch::WatchAnswer::Batch(batch),
    ));
    s.tick();
    s.settle_media();
    s.tick();
    let gone = |p: &[CueProblem]| matches!(p, [CueProblem::MediaMissing { .. }]);
    assert!(gone(s.control().engine().problems(id(1))));
    assert!(
        gone(&problems_in(&s, b_doc, 2)),
        "{:?}",
        problems_in(&s, b_doc, 2)
    );
    assert_eq!(s.stalls(), 0);
}
