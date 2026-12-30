// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(clippy::indexing_slicing)]

//! Media through the control loop: probes on workers feed the cue engine's availability inputs
//! (broken cues before they are triggered, NFR-07), a failing stream breaks its cue with a
//! reason, damaged media plays with a notice, previews play on the cue's patch, and the control
//! loop never waits for the disk.

use std::sync::{Condvar, Mutex, PoisonError};

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, ErrorCode, LogLevel, Outcome, Request, ResultData, WaveformData,
};
use openlab_core::protocol::{
    RuntimeChange, ServerMessage, TransportAction, WireBrokenReason, WireCueState, WireProblem,
    WireWarning,
};
use openlab_core::{
    Command, ContinueMode, Cue, CueKind, CueProblem, CueProperty, CueState, GroupMode,
};
use openlab_engine::control::offline::OfflineShow;

#[test]
fn a_missing_file_breaks_its_cue_before_it_is_triggered() {
    let gone = fresh_path("wav");
    let ok = wav(&dc(400, 0.5));
    let mut c1 = audio(1, &gone, 0);
    c1.continue_mode = ContinueMode::AutoContinue;
    c1.post_wait = secs(300);
    let mut s = show(workspace(vec![c1, audio(2, &ok, 1)]));
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaMissing { .. }]
    ));
    let msgs = s.take_outbound();
    assert!(changes(&msgs).iter().any(|c| matches!(
        c,
        RuntimeChange::Problems { cue, problems }
            if *cue == id(1) && matches!(problems[..], [WireProblem::MediaMissing { .. }])
    )));
    // GO: the broken cue plays nothing but keeps its timing, so its auto-continue fires.
    let at = go(&mut s) as usize;
    s.run(1200);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at + 300));
    assert!(
        warnings(&s.take_outbound())
            .iter()
            .any(|w| matches!(w, WireWarning::CueBroken { cue } if *cue == id(1)))
    );
}

#[test]
fn an_unplayable_file_breaks_its_cue_with_the_reason() {
    let junk = file("wav", b"RIFF\x10\0\0\0WAVEjunkjunkjunk");
    let s = show(workspace(vec![audio(1, &junk, 0)]));
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaUnsupported { .. }]
    ));
}

/// Only damage the operator hears is listed: an MP3 with parts that
/// play as silence is, and so is one that lost a block mid-file (it shows only as being shorter
/// than its header); a WAV a few milliseconds short of its header is not, nor is an MP3 whose
/// header counts one frame more than it holds (as whole libraries of good files do).
#[test]
fn only_audible_damage_is_listed_as_a_warning() {
    // A WAV whose header promises 2000 frames but holds 1000: it plays to its real end.
    let full = std::fs::read(wav(&dc(2000, 0.5))).unwrap();
    let cut = file("wav", &full[..44 + 1000 * 4]);
    let tone = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../audio/tests/fixtures/tone.mp3"
    ))
    .unwrap();
    let mut damaged = tone.clone();
    for x in &mut damaged[3_000..6_000] {
        *x ^= 0x5a;
    }
    let damaged = file("mp3", &damaged);
    let mut counted = tone;
    let at = counted.windows(4).position(|w| w == b"Info").unwrap() + 8;
    let n = u32::from_be_bytes(counted[at..at + 4].try_into().unwrap());
    counted[at..at + 4].copy_from_slice(&(n + 1).to_be_bytes());
    let counted = file("mp3", &counted);
    let mut lost = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../audio/tests/fixtures/tone.mp3"
    ))
    .unwrap();
    for x in &mut lost[4_619..6_200] {
        *x ^= 0x5a;
    }
    let lost = file("mp3", &lost);
    let mut s = show(workspace(vec![
        audio(1, &cut, 0),
        audio(2, &damaged, 0),
        audio(3, &counted, 0),
        audio(4, &lost, 0),
    ]));
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    let msgs = s.take_outbound();
    let listed: Vec<String> = msgs
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Warnings { warnings } => Some(warnings),
            _ => None,
        })
        .next_back()
        .into_iter()
        .flatten()
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } if code == "damaged_media" => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(listed.len(), 2, "{listed:?}");
    // Listed by path, and the fresh paths' numbers do not sort as numbers ("10" < "9").
    let names = |p: &std::path::Path| {
        (listed.iter()).any(|l| {
            l.split(" is damaged")
                .next()
                .and_then(|f| std::path::Path::new(f).file_name())
                == p.file_name()
        })
    };
    assert!(names(&damaged), "{listed:?}");
    assert!(names(&lost), "a block lost mid-file: {listed:?}");
    let at = go(&mut s) as usize;
    s.run(3000);
    assert_eq!(
        last_nonzero(&s.channel(0)),
        Some(at + 999),
        "the cut WAV plays to its real end"
    );
}

/// Sixty files too large to preload (a budget that holds one): the Warnings list names the
/// first fifty and says how many more there are, so it does not grow with the show.
#[test]
fn notices_about_many_media_files_list_fifty_and_count_the_rest() {
    let cues: Vec<_> = (1..=60)
        .map(|n| {
            let mut c = audio(n, &wav(&dc(1000, 0.25)), 0);
            if let CueKind::Audio { preload, .. } = &mut c.kind {
                *preload = true;
            }
            c
        })
        .collect();
    let ws = workspace(cues);
    let mut config = config(&ws);
    config.preload_budget = 4000;
    let mut s = show_with(ws, config);
    s.run(BLOCK);
    let doc = s.control().doc_ids()[0];
    let over: Vec<String> = (s.control().doc(doc).unwrap().warnings().iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } if code == "preload_over_budget" => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        over.len(),
        openlab_core::MAX_NOTICES_OF_A_KIND + 1,
        "{over:?}"
    );
    assert_eq!(
        over.last().map(String::as_str),
        Some("9 more file(s) do not fit the preload memory budget and are streamed")
    );
}

#[test]
fn a_stream_that_fails_breaks_its_cue_with_stream_failed() {
    let path = wav(&dc(2000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut config = config(&ws);
    // No prime, so the stream is opened at the GO, after the file changed.
    config.prime_cues = 0;
    let mut s = show_with(ws, config);
    // The file changes after its probe: the disk worker refuses it (`Changed`).
    changed_rate(&path);
    go(&mut s);
    s.run(1500);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    let st = states(&s.take_outbound(), id(1));
    assert_eq!(
        st.last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 0);
    // The failed stream made the loop probe the file again: it plays as it is now.
    s.settle_media();
    s.transport(TransportAction::Reset { cue: id(1) });
    s.run(BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
}

#[test]
fn a_stream_failing_at_its_end_probes_the_file_once() {
    // Regression: a failure first seen when the mixer reported the voice's end asked for no
    // new probe (the file stayed "ready" on its old answer); one seen by the tick's poll did,
    // and the two must not both ask.
    let path = wav(&dc(2000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut config = config(&ws);
    config.prime_cues = 0;
    let mut s = show_with(ws, config);
    changed_rate(&path);
    let before = s.control().media_tickets();
    go(&mut s);
    s.run(1500);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    s.run(BLOCK * 4);
    s.settle_media();
    assert_eq!(
        s.control().media_tickets(),
        before + 1,
        "one probe for one failure"
    );
}

#[test]
fn a_clean_end_asks_for_no_probe() {
    // An 800-frame cue ends at its out point; a file shorter than its header says ends at the
    // end of its stream (`EndOfStream`) without an error: neither probes again.
    let full = std::fs::read(wav(&dc(2000, 0.5))).unwrap();
    let cut = file("wav", &full[..44 + 1000 * 4]);
    for path in [wav(&dc(800, 0.5)), cut] {
        let ws = workspace(vec![audio(1, &path, 0)]);
        let mut config = config(&ws);
        config.prime_cues = 0;
        let mut s = show_with(ws, config);
        let before = s.control().media_tickets();
        go(&mut s);
        s.run(3000);
        s.settle_media();
        assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
        assert_eq!(
            s.control().media_tickets(),
            before,
            "nothing failed: {path:?}"
        );
    }
}

/// Files the probe hook below was asked about.
static PROBED: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

fn recording_probe(
    p: &std::path::Path,
) -> Result<openlab_audio::Probed, openlab_audio::MediaError> {
    if let Ok(mut v) = PROBED.lock() {
        v.push(p.to_owned());
    }
    openlab_audio::probe(p)
}

#[test]
#[allow(clippy::unwrap_used)]
fn a_failed_stream_probes_the_file_it_read_not_the_cues_current_one() {
    // The cue is relinked to another file while the old file's stream is still starting; the
    // old file is the one that failed, so it is the one probed again.
    let a = wav(&dc(2000, 0.5));
    let b = wav(&dc(40_000, 0.5));
    // Cue 3 still uses `a`: it is the one that keeps a stale answer.
    let ws = workspace(vec![audio(1, &a, 0), audio(2, &b, 1), audio(3, &a, 2)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.probe = recording_probe;
    let mut s = show_with(ws, c);
    s.settle_media();
    std::fs::write(&a, std::fs::read(wav(&dc(1500, 0.5))).unwrap()).unwrap();
    PROBED.lock().unwrap().clear();
    let before = s.control().media_tickets();
    go(&mut s);
    let mut kind = s
        .control()
        .workspace()
        .find_cue(id(1))
        .unwrap()
        .kind
        .clone();
    if let CueKind::Audio { media, .. } = &mut kind {
        *media = Some(openlab_core::MediaRef::new(b.to_str().unwrap()));
    }
    set_kind(&mut s, 1, kind);
    s.settle_media();
    // Ticks with nothing rendered: only the stream poll can see the failure, once the stream's
    // thread has hit it (each pass gives that thread a step: it may not have run yet).
    for _ in 0..5000 {
        // The probe of the failed file answers on its own thread, after the ticket is taken.
        if s.control().media_tickets() > before + 1 || !PROBED.lock().unwrap().is_empty() {
            break;
        }
        s.tick();
        s.settle_media();
        s.wait_step();
    }
    // Long enough for a second, wrong probe to have been asked for and answered.
    for _ in 0..50 {
        s.tick();
        s.settle_media();
    }
    let probed = PROBED.lock().unwrap().clone();
    assert_eq!(probed, vec![a], "only the file that failed is probed");
}

/// A file whose next probe `stale_probe` answers with another file's probe, and that file.
static STALE_PROBE: std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>> =
    std::sync::Mutex::new(None);

/// A probe whose next answer for the file in `STALE_PROBE` describes the other file there: the
/// file changed right after it was read. Nothing is written to the file, so a scanner holding
/// it (on Windows an antivirus scan can make a truncate fail) cannot stop the change.
fn stale_probe(p: &std::path::Path) -> Result<openlab_audio::Probed, openlab_audio::MediaError> {
    let probed = gated_probe(p);
    let mut stale = STALE_PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match stale.take() {
        Some((file, from)) if file == p => openlab_audio::probe(&from),
        other => {
            *stale = other;
            probed
        }
    }
}

/// A file cut short under a playing cue: the cue plays on to the cut, everything its stream
/// read before it heard, and breaks there (`stream_failed`), not when the stream's reading
/// ahead first meets the cut, up to its buffer earlier.
#[test]
fn a_file_cut_short_under_a_playing_cue_plays_to_the_cut_then_breaks() {
    let rate = u64::from(RATE);
    let path = wav(&dc(5 * RATE as usize, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    go(&mut s);
    s.run(rate / 4);
    let now = s.now();
    let cut = rate * 7 / 2;
    cut_once_read(&mut s, &path, cut);
    while s.control().engine().state(id(1)) == CueState::Running && s.now() < now + 5 * rate {
        s.run(BLOCK);
    }
    let started = first_nonzero(&s.channel(0)).unwrap() as u64;
    let broke = s.now() - started;
    let heard = last_nonzero(&s.channel(0)).unwrap() as u64 + 1 - started;
    assert_eq!(heard, cut, "heard to the cut");
    assert!(
        broke >= heard && broke <= heard + 2 * BLOCK,
        "broke at {broke}, heard to {heard}"
    );
    assert_eq!(
        states(&s.take_outbound(), id(1)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
}

/// Cuts `path` (a one-channel [`wav`]) to `frames` once the playing streams have read 1.5 s
/// ahead: the cut is past all they can have read, so their next reads meet it seconds before
/// the voice does.
#[allow(clippy::unwrap_used)]
fn cut_once_read(s: &mut OfflineShow, path: &std::path::Path, frames: u64) {
    let ahead = s.now() + u64::from(RATE) * 3 / 2;
    s.control()
        .wait_playing_streams(ahead, std::time::Duration::from_secs(10));
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_len(44 + frames * 4).unwrap();
}

/// As above at a rate other than 1, its pitch kept (stretched) or not (resampled): the cue
/// plays up to the cut's played frame, what was read before it, then breaks.
#[test]
fn a_file_cut_short_under_a_cue_at_a_rate_plays_to_the_cut_then_breaks() {
    let rate = u64::from(RATE);
    for (speed, keep) in [(1.5, true), (0.7, false)] {
        let path = wav(&dc(10 * RATE as usize, 0.5));
        let mut c = audio(1, &path, 0);
        if let CueKind::Audio {
            rate: r,
            preserve_pitch: p,
            ..
        } = &mut c.kind
        {
            (*r, *p) = (speed, keep);
        }
        let mut s = show(workspace(vec![c]));
        let t0 = go(&mut s);
        s.run(rate / 4);
        let cut = rate * 6;
        cut_once_read(&mut s, &path, cut);
        while s.control().engine().state(id(1)) == CueState::Running && s.now() < t0 + 12 * rate {
            s.run(BLOCK);
        }
        let heard = last_nonzero(&s.channel(0)).unwrap() as u64 + 1 - t0;
        let to = (cut as f64 / speed) as u64;
        let broke = s.now() - t0;
        assert!(heard.abs_diff(to) <= 4, "{speed}: heard {heard} of {to}");
        assert!(
            broke >= heard && broke <= heard + 2 * BLOCK,
            "{speed}: broke at {broke}, heard to {heard}"
        );
        assert_eq!(
            states(&s.take_outbound(), id(1)).last(),
            Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed))),
            "{speed}"
        );
    }
}

/// A file cut short under a playing cue whose voice runs dry before a pause and a resume asked
/// just after apply (the resume re-keyed the voice while the mixer's report of its end was on
/// its way): the cue still breaks, under its fresh run.
#[test]
fn a_cut_voice_ending_before_a_resume_applies_still_breaks_its_cue() {
    let rate = u64::from(RATE);
    let path = wav(&dc(5 * RATE as usize, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let t0 = go(&mut s);
    s.run(rate / 4);
    let cut = rate * 7 / 2;
    cut_once_read(&mut s, &path, cut);
    // Ticked up to the block the voice runs dry in; that block and the next are rendered with no
    // tick, so the end waits in the mixer's events while the pause and resume are handled.
    while s.rendered() + BLOCK <= t0 + cut {
        s.run(BLOCK);
    }
    s.render_only(BLOCK * 2);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(BLOCK * 4);
    assert_eq!(last_nonzero(&s.channel(0)), Some((t0 + cut - 1) as usize));
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert_eq!(
        states(&s.take_outbound(), id(1)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    assert_eq!(s.control().live_voices(), 0);
}

/// A cue stopped after its stream met a cut and before the cut plays ends as stopped, not
/// broken: the operator is told with a notice naming the file, and its probe again lists it as
/// damaged.
#[test]
fn a_cue_stopped_before_the_cut_its_stream_met_is_told_and_listed_damaged() {
    let path = wav(&dc(5 * RATE as usize, 0.5));
    stopped_before_the_cut(&path, vec![audio(1, &path, 0)], CueState::Idle);
}

/// The same of a cue shown broken at rest, for a problem that lets it play.
#[test]
fn a_cue_marked_for_its_continue_stopped_before_the_cut_is_told_too() {
    let path = wav(&dc(5 * RATE as usize, 0.5));
    let mut child = audio(1, &path, 0);
    child.continue_mode = ContinueMode::AutoFollow;
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![child],
    };
    stopped_before_the_cut(&path, vec![cue(10, kind)], CueState::Broken);
}

/// GO of `cues`, cue 1 of them on the file at `path`, which is cut ahead of what plays; cue 1 is
/// stopped before the cut and then rests as `at_rest`.
fn stopped_before_the_cut(path: &std::path::Path, cues: Vec<Cue>, at_rest: CueState) {
    let rate = u64::from(RATE);
    let mut s = show(workspace(cues));
    let t0 = go(&mut s);
    s.run(rate / 4);
    let before = s.control().media_tickets();
    cut_once_read(&mut s, path, rate * 7 / 2);
    // The stream meets the cut: the tick's poll asks for the file to be probed again.
    // Each block waits for the disk worker's read-ahead, in real time, so the stream meets the
    // cut by the same played time on a slow machine too.
    while s.control().media_tickets() == before && s.now() < t0 + 3 * rate {
        let ahead = s.now() + rate * 3 / 2;
        s.control()
            .wait_playing_streams(ahead, std::time::Duration::from_secs(10));
        s.run(BLOCK);
    }
    assert_eq!(s.control().media_tickets(), before + 1);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    s.take_outbound();
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().state(id(1)), at_rest);
    s.settle_media();
    s.run(BLOCK);
    let msgs = s.take_outbound();
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let notices: Vec<(&str, &str)> = msgs
        .iter()
        .flat_map(|m| match m {
            ServerMessage::Warnings { warnings } => warnings.iter().collect::<Vec<_>>(),
            ServerMessage::Runtime { changes, .. } => changes
                .iter()
                .filter_map(|c| match c {
                    RuntimeChange::Warning { warning } => Some(warning),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        })
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } => Some((code.as_str(), message.as_str())),
            _ => None,
        })
        .collect();
    assert!(
        notices
            .iter()
            .any(|(c, m)| *c == "stream_failed_ahead" && m.contains(&name)),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|(c, m)| *c == "damaged_media" && m.contains(&name)),
        "{notices:?}"
    );
    assert_eq!(s.control().media_tickets(), before + 1, "probed once");
}

/// The disk worker is held between publishing a stream's failure and letting go of its ring.
fn hold_after_failure() {
    std::thread::sleep(std::time::Duration::from_millis(50));
}

#[test]
fn a_stream_failure_is_never_missed_by_the_voice_that_ends_with_it() {
    // The voice ends as soon as its stream lets go of the ring; the failure must already be
    // published then, or the end is taken for a clean one: no broken cue, no new probe.
    let path = wav(&dc(2000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.probe = gated_probe;
    c.streamer.after_failure = hold_after_failure;
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    wait_probed(std::slice::from_ref(&path), 1);
    s.settle_media();
    std::fs::write(&path, std::fs::read(wav(&dc(1500, 0.5))).unwrap()).unwrap();
    go(&mut s);
    // Not `run`: that waits for the worker to feed the voice, and so for the failure. To the voice's
    // end, not the cue's: on a busy machine the cue's planned end may come before the worker's.
    let mut blocks = 0;
    while s.control().live_voices() > 0 && blocks < 4000 {
        s.run_unsettled(BLOCK);
        s.wait_step();
        blocks += 1;
    }
    s.settle_media();
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    let st = states(&s.take_outbound(), id(1));
    assert_eq!(
        st.last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    assert_eq!(
        probe_order(std::slice::from_ref(&path)).len(),
        2,
        "probed again"
    );
}

/// Closed: the disk worker is held between publishing a stream's failure and letting go of its ring.
static HELD_FAILURE: Gate = (Mutex::new(false), Condvar::new());
type Gate = (Mutex<bool>, Condvar);

fn hold_until_let_go() {
    let (open, turned) = &HELD_FAILURE;
    let shut = open.lock().unwrap_or_else(PoisonError::into_inner);
    drop(turned.wait_while(shut, |open| !*open));
}

/// The disk stops answering, the cue's time runs out in silence, and only then does the read fail:
/// the cue has ended on its planned sample, what follows it on time, and is still shown broken.
#[test]
fn a_stream_that_fails_after_its_cues_planned_end_still_breaks_the_cue() {
    let path = wav(&dc(2000, 0.5));
    let mut first = audio(1, &path, 0);
    first.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![first, cue(2, CueKind::Wait { duration: 60.0 })]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.probe = gated_probe;
    c.streamer.after_failure = hold_until_let_go;
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    s.settle_media();
    std::fs::write(&path, std::fs::read(wav(&dc(1500, 0.5))).unwrap()).unwrap();
    go(&mut s);
    s.run_unsettled(2000 + 2 * BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().engine().state(id(2)), CueState::Running);
    *HELD_FAILURE.0.lock().unwrap() = true;
    HELD_FAILURE.1.notify_all();
    let mut blocks = 0;
    while s.control().live_voices() > 0 {
        assert!(blocks < 4000, "the voice ends once its stream lets go");
        s.run_unsettled(BLOCK);
        s.wait_step();
        blocks += 1;
    }
    s.settle_media();
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert_eq!(
        states(&s.take_outbound(), id(1)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    assert_eq!(s.control().engine().state(id(2)), CueState::Running);
}

#[test]
#[allow(clippy::unwrap_used)]
fn a_stream_prepared_after_a_relink_probes_the_file_it_read() {
    // Cue 1 waits for `a`'s probe, is relinked to `b`, and its stream is prepared from `b`
    // when b's probe lands. That probe describes a longer file than `b` (b changed right after
    // it was read), so the stream fails: `b` is probed again, not `a` (the file the record was
    // made for).
    let a = wav(&dc(2000, 0.5));
    let b = wav(&dc(1500, 0.5));
    let longer = wav(&dc(40_000, 0.5));
    let ws = workspace(vec![audio(1, &a, 0), audio(2, &a, 1)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.probe = stale_probe;
    c.streamer.after_failure = hold_after_failure;
    // The watchdog's clock stands still: the held probe of `a` is never given up on.
    c.probe_clock = ProbeTime::new().clock();
    gate(&a);
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    wait_probed(std::slice::from_ref(&a), 1);
    *STALE_PROBE.lock().unwrap() = Some((b.clone(), longer));
    go(&mut s);
    let mut kind = s
        .control()
        .workspace()
        .find_cue(id(1))
        .unwrap()
        .kind
        .clone();
    if let CueKind::Audio { media, .. } = &mut kind {
        *media = Some(openlab_core::MediaRef::new(b.to_str().unwrap()));
    }
    set_kind(&mut s, 1, kind);
    // b's probe lands while a's is still held; the stream prepared from it fails on its disk
    // thread, whenever that runs. Render until b is asked for again, so the voice's end is met
    // too (a fixed number of blocks would end before a slow thread got there).
    wait_probed(std::slice::from_ref(&b), 1);
    let both = [a.clone(), b.clone()];
    let mut blocks = 0;
    while probe_order(&both).len() < 3 {
        assert!(blocks < 4000, "b is asked for again once its stream failed");
        s.run_unsettled(BLOCK);
        s.wait_step();
        blocks += 1;
    }
    release(&a);
    s.settle_media();
    s.run(BLOCK * 4);
    s.settle_media();
    let order = probe_order(&[a.clone(), b.clone()]);
    assert_eq!(order, vec![a, b.clone(), b], "b is probed again");
}

#[test]
fn a_preview_plays_on_the_cue_patch_outside_the_show() {
    let path = wav(&dc(800, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    let at = s.now() as usize;
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(400);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    // Not a show state: the cue stays idle and the playhead stays.
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(1)));
    s.transport(TransportAction::StopPreview { cue: Some(id(1)) });
    s.run(1000);
    let previews: Vec<bool> = changes(&s.take_outbound())
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::Preview { cue, active, .. } if cue == id(1) => Some(active),
            _ => None,
        })
        .collect();
    assert_eq!(previews, vec![true, false]);
    assert!(last_nonzero(&s.channel(0)).unwrap() < at + 800);
    assert_eq!(s.control().live_voices(), 0);
}

/// The `preview` runtime changes for `cue`, in order.
fn preview_changes(msgs: &[ServerMessage], cue: openlab_core::CueId) -> Vec<bool> {
    changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::Preview {
                cue: c,
                active,
                fading: false,
            } if c == cue => Some(active),
            _ => None,
        })
        .collect()
}

#[test]
fn a_preview_that_ends_by_itself_reports_inactive_and_leaves_no_voice() {
    // The voice's end comes back as `ActionEnded` with the preview's run.
    let path = wav(&dc(300, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    let at = s.now() as usize;
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 12);
    assert_eq!(
        preview_changes(&s.take_outbound(), id(1)),
        vec![true, false]
    );
    assert_eq!(last_nonzero(&s.channel(0)), Some(at + 299));
    assert!(!s.control().engine().is_previewing(id(1)));
    assert_eq!(s.control().live_voices(), 0);
    // And the cue can be previewed again.
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK);
    assert!(s.control().engine().is_previewing(id(1)));
}

#[test]
fn stopping_a_preview_fades_it_out_over_the_stop_fade() {
    let path = wav(&dc(8000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    let at = s.now() as usize;
    s.transport(TransportAction::StopPreview { cue: None });
    s.run(BLOCK * 8);
    let tail = s.channel(0);
    // Silent within the 50 ms fade (400 frames at 8 kHz) plus the lookahead blocks, but not
    // cut dead on the first sample.
    let last = last_nonzero(&tail).unwrap();
    assert!(
        last > at + 40 && last < at + 400 + BLOCK as usize * 3,
        "{last} vs {at}"
    );
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_preview_that_cannot_open_its_stream_fails_without_breaking_the_show_cue() {
    let path = wav(&dc(2000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut config = config(&ws);
    // No prime, and a preview never uses one: the stream is opened at the Preview.
    config.prime_cues = 0;
    let mut s = show_with(ws, config);
    s.take_outbound();
    // The file changes after its probe: the disk worker refuses it (`Changed`).
    changed_rate(&path);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 8);
    let msgs = s.take_outbound();
    assert_eq!(preview_changes(&msgs, id(1)), vec![true, false]);
    assert!(
        warnings(&msgs).contains(&WireWarning::PreviewFailed {
            cue: id(1),
            reason: WireBrokenReason::StreamFailed,
        }),
        "{:?}",
        warnings(&msgs)
    );
    // The show is untouched: the cue is not broken and has no state.
    assert!(states(&msgs, id(1)).is_empty());
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_preview_of_a_cue_with_a_missing_file_warns_and_plays_nothing() {
    let gone = fresh_path("wav");
    let ok = wav(&dc(800, 0.5));
    let mut s = show(workspace(vec![audio(1, &gone, 0), audio(2, &ok, 1)]));
    s.take_outbound();
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    let msgs = s.take_outbound();
    assert!(preview_changes(&msgs, id(1)).is_empty());
    assert!(warnings(&msgs).contains(&WireWarning::CueBroken { cue: id(1) }));
    assert_eq!(s.control().live_voices(), 0);
    // Another cue previews and plays as usual.
    s.transport(TransportAction::Preview {
        cue: id(2),
        audition: false,
    });
    s.run(BLOCK * 4);
    assert!(s.control().engine().is_previewing(id(2)));
}

#[test]
fn a_preview_plays_beside_the_same_cue_in_the_show_and_stopping_one_leaves_the_other() {
    let path = wav(&dc(40_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    go(&mut s);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 2);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    // Stopping the preview leaves the show's cue playing.
    s.transport(TransportAction::StopPreview { cue: Some(id(1)) });
    s.run(BLOCK * 12);
    assert_eq!(s.control().live_voices(), 1);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    // And stopping the show's cue leaves a preview playing (feedback is matched on cue and run).
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 2);
    s.transport(TransportAction::HardStop { cue: id(1) });
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert!(s.control().engine().is_previewing(id(1)));
    assert_eq!(s.control().live_voices(), 1);
}

/// A preview alone (long file, workspace panic time 0.1 s = 800 frames at `RATE`), `blocks` of
/// playing, then a Panic. Returns the show, the Panic's frame and the outbound so far.
fn previewing_then_panic(blocks: u64) -> (OfflineShow, usize) {
    let path = wav(&dc(40_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * blocks);
    assert_eq!(s.control().live_voices(), 1);
    s.take_outbound();
    let at = s.now() as usize;
    s.transport(TransportAction::PANIC);
    (s, at)
}

#[test]
fn panic_fades_a_playing_preview_over_the_panic_time() {
    // V4/V6: the preview can be started again as of the Panic (is_previewing false), but its voice
    // keeps fading until the panic's end, told as previewing until then, and is gone after it.
    let (mut s, at) = previewing_then_panic(4);
    s.run(BLOCK * 3);
    // Partway (about 128 of 800 frames): voice still alive and sounding, not cut.
    assert_eq!(s.control().live_voices(), 1);
    assert!(!s.control().engine().is_previewing(id(1)));
    assert!(preview_changes(&s.take_outbound(), id(1)).is_empty());
    assert_eq!(s.control().snapshot().previewing, vec![id(1)]);
    let partway = s.channel(0);
    assert!(partway[at + 20..at + 120].iter().any(|&v| v > 0.0));
    assert!(partway[at + 20] > partway[at + 119], "fading down");
    // After the panic time: silent and the voice record is gone.
    s.run(1200);
    let all = s.channel(0);
    assert!(all[at + 800 + BLOCK as usize..].iter().all(|&v| v == 0.0));
    assert!(last_nonzero(&all).unwrap() >= at + 600, "not cut early");
    assert_eq!(s.control().live_voices(), 0);
    // Told once.
    assert_eq!(preview_changes(&s.take_outbound(), id(1)), vec![false]);
}

#[test]
fn a_second_panic_during_the_fade_stops_the_preview_at_once() {
    let (mut s, at) = previewing_then_panic(4);
    s.run(BLOCK * 3);
    assert_eq!(s.control().live_voices(), 1);
    s.take_outbound();
    let second = s.now() as usize;
    s.transport(TransportAction::PANIC);
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 0);
    let all = s.channel(0);
    // Well before the first Panic's end (at + 800), and its mark goes with it.
    assert!(last_nonzero(&all).unwrap() < second + BLOCK as usize * 2);
    assert!(second + 400 < at + 800);
    assert_eq!(preview_changes(&s.take_outbound(), id(1)), vec![false]);
}

#[test]
fn a_paused_preview_stops_at_once_on_panic() {
    let path = wav(&dc(40_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    s.transport(TransportAction::PauseAll);
    s.run(BLOCK * 4);
    // Paused, still a preview.
    assert!(s.control().engine().is_previewing(id(1)));
    s.take_outbound();
    let at = s.now() as usize;
    s.transport(TransportAction::PANIC);
    s.run(BLOCK * 3);
    // Gone at once, not after the 800-frame panic time.
    assert!(!s.control().engine().is_previewing(id(1)));
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(preview_changes(&s.take_outbound(), id(1)), vec![false]);
    assert!(at + 800 > s.now() as usize);
}

#[test]
fn panic_fades_the_show_cue_and_its_preview_together() {
    let path = wav(&dc(40_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    go(&mut s);
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 2);
    s.take_outbound();
    let at = s.now() as usize;
    s.transport(TransportAction::PANIC);
    s.run(BLOCK * 3);
    // Both still fading partway: the show cue is not hard-stopped by the preview's Panic.
    assert_eq!(s.control().live_voices(), 2);
    assert!(preview_changes(&s.take_outbound(), id(1)).is_empty());
    s.run(1200);
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(preview_changes(&s.take_outbound(), id(1)), vec![false]);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    let all = s.channel(0);
    assert!(all[at + 800 + BLOCK as usize..].iter().all(|&v| v == 0.0));
}

/// Pids are reused and the target dir is never cleaned, so files an earlier run left under its
/// pid-named folder must never be handed out as fresh: one was a named pipe, and writing a
/// "fresh" WAV to it blocked the test for ever.
#[test]
fn fresh_paths_never_land_on_an_earlier_runs_files() {
    let first = fresh_path("wav");
    let n: u64 = first
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let old = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("control-{}", std::process::id()));
    std::fs::create_dir_all(&old).unwrap();
    // Other tests take paths meanwhile: cover the next couple of hundred. Created, never
    // opened: something already there may be a pipe a real earlier run left.
    let left: Vec<_> = (n + 1..n + 200)
        .map(|k| old.join(format!("{k}.wav")))
        .filter(|p| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)
                .is_ok()
        })
        .collect();
    let p = fresh_path("wav");
    assert!(std::fs::symlink_metadata(&p).is_err(), "{p:?}");
    let w = wav(&dc(10, 0.5));
    assert_eq!(std::fs::read(&w).unwrap().len(), 44 + 10 * 4);
    for p in &left {
        std::fs::remove_file(p).unwrap();
    }
    // The planted folder may hold a real earlier run's files too: they go with it.
    let _ = std::fs::remove_dir_all(&old);
}

/// A probe on a stalled volume (gated) does not stop the control loop (the probe is on a
/// worker), and a GO meanwhile does not block either.
#[test]
fn the_control_loop_never_waits_for_the_disk() {
    let junk = file(
        "wav",
        b"not audio, but long enough to be read as a header at all",
    );
    let ws = workspace(vec![audio(1, &junk, 0)]);
    let mut config = config(&ws);
    config.probe = gated_probe;
    gate(&junk);
    let mut s =
        openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), config).unwrap();
    s.run(BLOCK * 10);
    assert_eq!(s.control().probes_pending(), 1);
    // Not known to be unplayable yet: no problem.
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    go(&mut s);
    s.run(BLOCK * 10);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    // The volume answers, with something unplayable: the waiting start fails.
    release(&junk);
    s.settle_media();
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaUnsupported { .. }]
    ));
    assert_eq!(s.control().live_voices(), 0);
}

/// A named pipe (or a device) chosen as media is refused by its probe at once, without
/// waiting for a writer: the cue is broken before it is triggered, as for any unplayable file,
/// and a GO plays nothing.
#[cfg(unix)]
#[test]
fn a_fifo_as_media_breaks_its_cue_at_once() {
    let fifo = fresh_path("wav");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let ok = wav(&dc(400, 0.5));
    let mut s = show(workspace(vec![audio(1, &fifo, 0), audio(2, &ok, 1)]));
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    let problems = s.control().engine().problems(id(1));
    assert!(
        matches!(problems, [CueProblem::MediaUnsupported { reason, .. }] if reason.contains("not a regular file")),
        "{problems:?}"
    );
    go(&mut s);
    s.run(BLOCK * 10);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
    let _ = std::fs::remove_file(&fifo);
}

/// A start the probe held up plays as soon as the probe answers, from its head.
#[test]
fn a_start_held_by_its_probe_plays_once_the_probe_answers() {
    let path = wav(&dc(400, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let config = config(&ws);
    let mut s =
        openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), config).unwrap();
    // The probe's answer waits in the inbox: the GO comes first.
    let (reply, _replies) = openlab_engine::control::reply_channel();
    let message = openlab_core::protocol::ClientMessage::Transport {
        id: openlab_core::protocol::RequestId(1),
        action: TransportAction::Go {
            list: list_id(),
            audition: false,
        },
    };
    let at = s.now() as usize;
    s.deliver(openlab_engine::control::Inbox::Client { message, reply });
    assert_eq!(s.control().probes_pending(), 1);
    s.settle_media();
    s.run(2000);
    let first = first_nonzero(&s.channel(0)).unwrap();
    assert!(first >= at);
    assert_eq!(last_nonzero(&s.channel(0)), Some(first + 399));
    assert!(warnings(&s.take_outbound()).iter().any(|w| matches!(
        w,
        WireWarning::Notice { code, .. } if code == "cold_start"
    )));
    run_until_idle(&mut s, id(1), 2000);
}

#[test]
fn files_near_the_playhead_are_probed_first() {
    let paths: Vec<_> = (0..6).map(|_| wav(&dc(200, 0.5))).collect();
    for p in &paths {
        gate(p);
    }
    let cues = paths
        .iter()
        .enumerate()
        .map(|(i, p)| audio(i as u128 + 1, p, 0))
        .collect();
    let ws = workspace(cues);
    let mut c = config(&ws);
    c.probe = gated_probe;
    // The watchdog's clock stands still: no worker is ever counted stuck here.
    c.probe_clock = ProbeTime::new().clock();
    c.prime_cues = 1;
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    // Both workers are stuck on the first files of the workspace.
    wait_probed(&paths, 2);
    s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(6)),
    });
    s.tick();
    // One worker freed: it takes the next job, which must be the file at the playhead (workspace
    // order would probe it last). Freeing both would race them: the one that took the urgent
    // job can be descheduled before it starts it while the other runs through the rest.
    release(&paths[0]);
    wait_probed(&paths, 3);
    let order = probe_order(&paths);
    assert_eq!(order.get(2), Some(&paths[5]), "{order:?}");
    for p in &paths {
        release(p);
    }
    s.settle_media();
    assert_eq!(s.control().probes_pending(), 0);
}

#[test]
fn a_start_held_by_its_probe_fails_after_five_seconds() {
    let path = wav(&dc(200, 0.5));
    let next = wav(&dc(200, 0.5));
    gate(&path);
    // The held start never played, so it is skipped: its auto-follow still fires.
    let mut held = audio(1, &path, 0);
    held.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![held, audio(2, &next, 1)]);
    let mut c = config(&ws);
    c.probe = gated_probe;
    // The hold limit is sample time; the watchdog's clock stands still, so only the limit fails it.
    c.probe_clock = ProbeTime::new().clock();
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    // The follow's own file is probed first, or its start would wait for that probe too (and
    // play late) whenever the other worker runs behind the render.
    settle_probes_to(&mut s, 1);
    let at = go(&mut s);
    // Told at once that it waits.
    assert!(warnings(&s.take_outbound()).iter().any(|w| matches!(
        w,
        WireWarning::Notice { code, .. } if code == "probe_wait"
    )));
    let limit = u64::from(RATE) * 5;
    s.run_until(at + limit - 4 * BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    s.run(BLOCK * 5);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    let msgs = s.take_outbound();
    assert_eq!(
        states(&msgs, id(1)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    assert!(warnings(&msgs).iter().any(|w| matches!(
        w,
        WireWarning::Notice { code, .. } if code == "probe_timeout"
    )));
    s.run(BLOCK * 4);
    assert!(first_nonzero(&s.channel(1)).is_some(), "the follow played");
    s.run(400);
    assert_eq!(s.control().live_voices(), 0);
    release(&path);
}

#[test]
fn a_stuck_probe_worker_is_replaced() {
    let stuck: Vec<_> = (0..2).map(|_| wav(&dc(200, 0.5))).collect();
    let fine = wav(&dc(200, 0.5));
    for p in &stuck {
        gate(p);
    }
    let ws = workspace(vec![
        audio(1, &stuck[0], 0),
        audio(2, &stuck[1], 0),
        audio(3, &fine, 0),
    ]);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = time.clock();
    // No priming: it would queue the stuck files again ahead of the third for the fresh workers.
    c.prime_cues = 0;
    let timeout = c.probe_timeout;
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    wait_probed(&stuck, 2);
    // Both workers have been on their file since the clock's start; not stuck until the timeout.
    time.advance(timeout - std::time::Duration::from_secs(1));
    s.tick();
    assert_eq!(s.control().abandoned_probe_workers(), 0);
    // The watchdog gives up on both stuck workers; the third file is probed by a fresh one,
    // which has been on its file for no time at all, so it is not given up on.
    time.advance(std::time::Duration::from_secs(2));
    s.settle_media();
    assert_eq!(s.control().abandoned_probe_workers(), 2);
    assert_eq!(s.control().engine().state(id(3)), CueState::Idle);
    for n in 1..=2 {
        assert!(matches!(
            s.control().engine().problems(id(n)),
            [CueProblem::MediaUnsupported { .. }]
        ));
    }
    // A late answer still counts.
    for p in &stuck {
        release(p);
    }
    spin::spin_until("the late answers to count", || {
        s.settle_media();
        s.control().engine().state(id(1)) != CueState::Broken
            && s.control().engine().state(id(2)) != CueState::Broken
    });
}

/// A stream of a ready file fails and its re-probe hangs: the error log names the file, its cues
/// stay available, another cue plays on, and the next stream failure asks again.
#[test]
fn a_stuck_reprobe_of_a_ready_file_is_logged_and_changes_no_cue() {
    let path = wav(&dc(2000, 0.5));
    let other = wav(&dc(40_000, 0.5));
    let ws = workspace(vec![
        audio(1, &other, 0),
        audio(2, &path, 1),
        audio(3, &path, 1),
    ]);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = time.clock();
    // No prime, so the streams are opened at the GOs, after the file changed.
    c.prime_cues = 0;
    let timeout = c.probe_timeout;
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    s.settle_media();
    let paths = [path.clone()];
    wait_probed(&paths, 1);

    // The disk worker refuses the changed file, and the read of the re-probe never returns.
    gate(&path);
    changed_rate(&path);
    go(&mut s);
    go(&mut s);
    // Ticks with nothing rendered: the stream's failure is seen by the tick's poll, which asks
    // for the re-probe (a failure first seen at the voice's end asks too, once). The cue
    // breaks as its voice ends, having played what its stream read: nothing (a block to start
    // it, one to end it).
    spin::spin_until("the stream to fail", || {
        s.tick();
        s.control().probes_pending() == 1
    });
    s.run_unsettled(BLOCK * 2);
    assert_eq!(s.control().engine().state(id(2)), CueState::Broken);
    wait_probed(&paths, 2);
    s.take_outbound();

    time.advance(timeout + std::time::Duration::from_secs(1));
    s.tick();
    assert_eq!(s.control().abandoned_probe_workers(), 1);
    assert_eq!(s.control().probes_pending(), 0);
    let msgs = s.take_outbound();
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(
        msgs.iter().any(|m| matches!(
            m,
            ServerMessage::Log { level: LogLevel::Error, message }
                if message.contains("media probe of") && message.contains(name)
        )),
        "{msgs:?}"
    );
    // A tick later the give-up would be in `Availability`, if it had made one.
    s.run(BLOCK * 2);
    let msgs = [msgs, s.take_outbound()].concat();
    assert!(
        !changes(&msgs)
            .iter()
            .any(|c| matches!(c, RuntimeChange::Problems { .. })),
        "{msgs:?}"
    );
    assert!(s.control().engine().problems(id(3)).is_empty());
    assert_eq!(s.control().engine().state(id(3)), CueState::Idle);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);

    // The next cue on the file fails the same way, as its probe still stands: a new job goes out.
    go(&mut s);
    spin::spin_until("the next stream to fail", || {
        s.tick();
        s.control().probes_pending() == 1
    });
    s.run_unsettled(BLOCK * 2);
    assert_eq!(s.control().engine().state(id(3)), CueState::Broken);
    wait_probed(&paths, 3);
    release(&path);
    s.settle_media();
    assert_eq!(s.control().probes_pending(), 0);
}

/// A volume that never answers (the path's mount prefix is what the catalog goes by) with more
/// files than workers, and priming on: its files must not use up the workers, queue ahead of
/// the healthy file, or be probed again while the first probes are stuck.
#[cfg(unix)]
#[test]
fn a_dead_volume_does_not_starve_a_healthy_one_with_priming_on() {
    let dead: Vec<std::path::PathBuf> = (1..=5)
        .map(|n| std::path::PathBuf::from(format!("/mnt/openlab-dead-volume/{n}.wav")))
        .collect();
    let fine = wav(&dc(200, 0.5));
    for p in &dead {
        gate(p);
    }
    let mut cues: Vec<_> = dead
        .iter()
        .zip(1u128..)
        .map(|(p, n)| audio(n, p, 0))
        .collect();
    cues.push(audio(6, &fine, 0));
    let ws = workspace(cues);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = time.clock();
    // Priming stays on (the default): it asks for every dead file again, urgently.
    assert!(c.prime_cues > 0);
    let timeout = c.probe_timeout;
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    wait_probed(&dead, 2);
    time.advance(timeout + std::time::Duration::from_secs(1));
    // One watchdog round later the healthy file is probed (the dead files cannot be: they are
    // pending, or given up on). `step` hands the answers in and ticks.
    spin::spin_until("the healthy file to be probed", || {
        s.step();
        s.control().probes_pending() <= 3
    });
    assert_eq!(s.control().engine().state(id(6)), CueState::Idle);
    assert!(s.control().engine().problems(id(6)).is_empty());
    // Two workers were stuck and replaced; the other files of the dead volume wait for one
    // trial at a time (at most one more probe of it so far), taking no worker.
    assert_eq!(s.control().abandoned_probe_workers(), 2);
    assert!(probe_order(&dead).len() <= 3, "{:?}", probe_order(&dead));
    // The volume answers (its files are not there): every file is probed in the end.
    for p in &dead {
        release(p);
    }
    spin::spin_until("every file of the dead volume to be probed", || {
        s.step();
        (1..=5).all(|n| {
            matches!(
                s.control().engine().problems(id(n)),
                [CueProblem::MediaMissing { .. }]
            )
        })
    });
    assert_eq!(s.control().probes_pending(), 0);
    assert!(s.control().abandoned_probe_workers() <= 3);
}

/// Files this test binary pretends sit on one mounted share (a real mount cannot be made in a
/// test); everything else is where `bucket_of` puts it.
static SHARE_FILES: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

fn on_the_share(path: &std::path::Path) -> String {
    let listed = SHARE_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|p| p == path);
    if listed {
        "/Volumes/TestShare".to_owned()
    } else {
        openlab_engine::control::watch::bucket_of(path)
    }
}

/// A show whose cues 1-4 are on a share where three probes hang (two stuck and given up on,
/// one a trial in flight) and whose cue 5 is a good file on the same share: its probe waits.
/// Returns the show and the hanging files.
#[allow(clippy::unwrap_used)]
fn share_with_a_hung_trial() -> (OfflineShow, Vec<std::path::PathBuf>) {
    let hung: Vec<_> = (0..4).map(|_| wav(&dc(200, 0.5))).collect();
    let good = wav(&dc(200, 0.5));
    for p in &hung {
        gate(p);
    }
    SHARE_FILES
        .lock()
        .unwrap()
        .extend(hung.iter().cloned().chain([good.clone()]));
    let mut cues: Vec<_> = hung
        .iter()
        .zip(1u128..)
        .map(|(p, n)| audio(n, p, 0))
        .collect();
    cues.push(audio(5, &good, 0));
    let ws = workspace(cues);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = time.clock();
    c.probe_volume = Some(on_the_share);
    let timeout = c.probe_timeout;
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    wait_probed(&hung, 2);
    time.advance(timeout + std::time::Duration::from_secs(1));
    spin::spin_until("two stuck workers to be given up on", || {
        s.step();
        s.control().abandoned_probe_workers() >= 2
    });
    // The share is stalled: one trial goes to it (and hangs), the good file waits.
    wait_probed(&hung, 3);
    (s, hung)
}

/// A GO on a cue whose probe is deferred behind a stalled share is held like any start whose
/// probe is not answered (it is not failed early), and plays when the share answers in time.
#[test]
fn a_start_on_a_deferred_file_plays_when_the_share_answers_within_the_hold() {
    let (mut s, hung) = share_with_a_hung_trial();
    let at = s.now() as usize;
    start(&mut s, 5);
    assert!(warnings(&s.take_outbound()).iter().any(|w| matches!(
        w,
        WireWarning::Notice { code, .. } if code == "probe_wait"
    )));
    assert_eq!(s.control().engine().state(id(5)), CueState::Running);
    for p in &hung {
        release(p);
    }
    s.settle_media();
    s.run(2000);
    let first = first_nonzero(&s.channel(0)).unwrap();
    assert!(first >= at);
    assert_ne!(s.control().engine().state(id(5)), CueState::Broken);
}

/// Without an answer the held start fails at the hold limit (probe_timeout), as for any probe
/// that does not answer.
#[test]
fn a_start_on_a_deferred_file_fails_at_the_hold_limit_when_the_share_stays_dead() {
    let (mut s, hung) = share_with_a_hung_trial();
    let at = start(&mut s, 5);
    s.run_until(at + u64::from(RATE) * 5 - 4 * BLOCK);
    assert_eq!(s.control().engine().state(id(5)), CueState::Running);
    s.run(BLOCK * 5);
    assert_eq!(s.control().engine().state(id(5)), CueState::Broken);
    assert!(warnings(&s.take_outbound()).iter().any(|w| matches!(
        w,
        WireWarning::Notice { code, .. } if code == "probe_timeout"
    )));
    for p in &hung {
        release(p);
    }
}

/// The system volume as the engine spells it on this host: `/` on Unix, the system drive
/// (`%SystemDrive%`, `C:` if unset) on Windows. The test files live under the target dir, which
/// need not be on it (GitHub's Windows runners check out to `D:`), so the tests that need the
/// system disk say so instead of relying on where the checkout happens to be.
fn on_the_system_disk(_: &std::path::Path) -> String {
    if cfg!(windows) {
        std::env::var("SystemDrive")
            .map(|d| d.trim_end_matches(['\\', '/']).to_owned())
            .unwrap_or_else(|_| "C:".to_owned())
    } else {
        "/".to_owned()
    }
}

/// Every test file (the target's temp dir) on a volume of its own that is neither `/` nor the
/// system drive; only the open show file can exempt it.
fn on_the_show_disk(path: &std::path::Path) -> String {
    if path.starts_with(env!("CARGO_TARGET_TMPDIR")) {
        "/Volumes/ShowDisk".to_owned()
    } else {
        openlab_engine::control::watch::bucket_of(path)
    }
}

/// Two slow probes and a slow third (all given up on or stuck) on a volume `volume` puts the
/// files on, with the show file at `show_path`: the short file is probed at once and a GO on
/// it plays, or (`delayed`) its probe waits behind the stalled volume.
#[allow(clippy::unwrap_used)]
fn slow_probes_and_a_short_file(
    volume: fn(&std::path::Path) -> String,
    show_path: Option<std::path::PathBuf>,
    delayed: bool,
) {
    let slow: Vec<_> = (0..3).map(|_| wav(&dc(200, 0.5))).collect();
    let short = wav(&dc(200, 0.5));
    for p in &slow {
        gate(p);
    }
    let mut cues: Vec<_> = slow
        .iter()
        .zip(1u128..)
        .map(|(p, n)| audio(n, p, 0))
        .collect();
    let mut short_cue = audio(4, &short, 0);
    let short_kind = short_cue.kind.clone();
    if delayed {
        // The short file comes once the trial has started. Asked for with the slow ones, its
        // probe races the third slow file's for the two fresh workers, and whichever is taken
        // first is the trial: the short file would answer it and end the stall.
        if let CueKind::Audio { media, .. } = &mut short_cue.kind {
            *media = None;
        }
    }
    cues.push(short_cue);
    let ws = workspace(cues);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = time.clock();
    c.probe_volume = Some(volume);
    c.show_path = show_path;
    let timeout = c.probe_timeout;
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    wait_probed(&slow, 2);
    time.advance(timeout + std::time::Duration::from_secs(1));
    if delayed {
        spin::spin_until("two stuck workers to be given up on", || {
            s.step();
            s.control().abandoned_probe_workers() >= 2
        });
        // The volume is stalled: one trial (the third slow file) hangs, the short file waits.
        wait_probed(&slow, 3);
        set_kind(&mut s, 4, short_kind);
        for _ in 0..50 {
            s.step();
        }
        assert_eq!(s.control().probes_pending(), 2);
        assert!(probe_order(std::slice::from_ref(&short)).is_empty());
        for p in &slow {
            release(p);
        }
        return;
    }
    // Both stuck workers are replaced; the third slow file takes one fresh worker, the short
    // file another. Only the third slow file is still pending.
    spin::spin_until("the short file to be probed", || {
        s.step();
        s.control().probes_pending() <= 1
    });
    assert_eq!(s.control().abandoned_probe_workers(), 2);
    let at = start(&mut s, 4);
    s.run(2000);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at as usize));
    for p in &slow {
        release(p);
    }
}

/// On the system disk nothing is ever held back: two slow probes and a slow third (all given
/// up on or stuck) leave a short file probed at once, and a GO on it plays.
#[test]
fn slow_probes_on_the_system_disk_never_delay_a_short_file() {
    slow_probes_and_a_short_file(on_the_system_disk, None, false);
}

/// Nor on the volume holding the open show file, whatever that volume is (on Windows the show
/// and its media usually sit on a drive other than `C:`).
#[test]
fn slow_probes_on_the_show_files_volume_never_delay_a_short_file() {
    let show = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("Show.openlab");
    slow_probes_and_a_short_file(on_the_show_disk, Some(show), false);
}

/// The same volume without the show file on it is an ordinary other volume: the two stuck
/// probes stall it, and the short file's probe waits behind the one trial.
#[test]
fn slow_probes_on_another_volume_delay_a_short_file_on_it() {
    slow_probes_and_a_short_file(on_the_show_disk, None, true);
}

/// A cue whose stream stalls underruns for its whole planned length, so the engine completes
/// it on its planned end; then its audio arrives and the voice sounds on as a tail its cue no
/// longer owns. The stall: its file is on a stalled volume (its open is gated) until the volume
/// answers, within the stream start limit. Returns the show with the tail sounding.
#[allow(clippy::unwrap_used, clippy::panic)]
fn stalled_tail() -> openlab_engine::control::offline::OfflineShow {
    let path = wav(&dc(4000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    gate(&path);
    start(&mut s, 1);
    s.run_unsettled(4000 + 1000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    // The volume answers: the open completes, and cue 1's audio comes.
    release(&path);
    s.run(BLOCK * 4);
    let from = s.channel(0).len() - BLOCK as usize;
    assert!(s.channel(0)[from..].iter().all(|&v| v == 0.5));
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    s
}

/// A cue whose file never opens (its volume hangs after the probe) is stopped once the stream
/// start limit (5 s of sample time) passes: it never played, so it fails as a failed start
/// (`stream_failed`, a `stream_timeout` notice) and its auto-follow fires, instead of running
/// silent and playing late if the volume ever answers. Its open holds no disk worker: the
/// follow plays on the only one.
#[test]
fn a_start_whose_open_hangs_fails_after_five_seconds() {
    // Longer than the limit: a shorter cue completes on its planned end first.
    let path = wav(&dc(10 * RATE as usize, 0.5));
    let next = wav(&dc(200, 0.5));
    let mut held = audio(1, &path, 0);
    held.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![held, audio(2, &next, 1)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.workers = 1;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    gate(&path);
    let at = go(&mut s);
    // Unsettled: the driver would wait for the hung stream.
    let limit = u64::from(RATE) * 5;
    s.run_unsettled(limit - 4 * BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    s.run_unsettled(at + limit + 4 * BLOCK - s.now());
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    let msgs = s.take_outbound();
    assert_eq!(
        states(&msgs, id(1)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    assert!(warnings(&msgs).iter().any(|w| matches!(
        w,
        WireWarning::Notice { code, .. } if code == "stream_timeout"
    )));
    s.run(BLOCK * 8);
    assert!(first_nonzero(&s.channel(1)).is_some(), "the follow played");
    s.run(400);
    assert_eq!(s.control().live_voices(), 0);
    // The volume answers late: the cue stays broken and nothing sounds.
    release(&path);
    s.run(BLOCK * 8);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
}

/// Stream opens are filed under the probe gate's volumes (the media watch's `bucket_of`, or the
/// one a test injects), so opens hung on one share never take every opener (the cap itself is
/// tested in the audio crate's `tests/stream.rs`).
#[test]
fn stream_opens_are_told_apart_by_the_probe_gates_volumes() {
    let share = std::path::Path::new("/Volumes/Share/a.wav");
    let local = std::path::Path::new("/Users/someone/a.wav");
    let s = show(workspace(vec![]));
    assert_eq!(
        s.control().stream_volume(share).as_deref(),
        Some("/Volumes/Share")
    );
    assert_eq!(s.control().stream_volume(local).as_deref(), Some("/"));
    let ws = workspace(vec![]);
    let mut c = config(&ws);
    c.probe_volume = Some(|_| "/Volumes/Injected".to_owned());
    let s = show_with(ws, c);
    assert_eq!(
        s.control().stream_volume(local).as_deref(),
        Some("/Volumes/Injected")
    );
}

/// Time paused does not count towards the stream start limit: a cue paused while its open
/// hangs is still paused well past 5 s, and breaks only after 5 s of running time in all.
#[test]
fn time_paused_does_not_count_towards_the_stream_start_limit() {
    let path = wav(&dc(10 * RATE as usize, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.before_open = gated_open;
    let mut s = show_with(ws, c);
    gate(&path);
    start(&mut s, 1);
    let second = u64::from(RATE);
    s.run_unsettled(2 * second);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run_unsettled(6 * second);
    assert_eq!(s.control().engine().state(id(1)), CueState::Paused);
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run_unsettled(2 * second);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    s.run_unsettled(second + 4 * BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    release(&path);
}

#[test]
fn a_panic_silences_a_stalled_tail_within_its_fade() {
    let mut s = stalled_tail();
    let at = s.now() as usize;
    s.transport(TransportAction::PANIC);
    // panic_duration 0.1 s = 800 frames.
    s.run(1200);
    let ch0 = s.channel(0);
    assert!(ch0[at..at + 400].iter().any(|&v| v > 0.0 && v < 0.5));
    assert!(ch0[at + 800..].iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_hard_stop_silences_a_stalled_tail_at_once() {
    let mut s = stalled_tail();
    let at = s.now() as usize;
    s.transport(TransportAction::HardStop { cue: id(1) });
    s.run(BLOCK * 4);
    assert!(s.channel(0)[at..].iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_reset_silences_a_stalled_tail_at_once() {
    let mut s = stalled_tail();
    let at = s.now() as usize;
    s.transport(TransportAction::Reset { cue: id(1) });
    s.run(BLOCK * 4);
    assert!(s.channel(0)[at..].iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
}

// ----- preload follows the cues' settings -----

#[allow(clippy::unwrap_used)]
fn set_preload(s: &mut OfflineShow, cue: u128, on: bool) {
    let mut kind = s
        .control()
        .workspace()
        .find_cue(id(cue))
        .unwrap()
        .kind
        .clone();
    if let CueKind::Audio { preload, .. } = &mut kind {
        *preload = on;
    }
    set_kind(s, cue, kind);
}

fn set_kind(s: &mut OfflineShow, cue: u128, kind: CueKind) {
    let request = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id: request,
        command: Box::new(Command::SetCueProperty {
            id: id(cue),
            property: CueProperty::Kind { value: kind },
        }),
        coalesce: None,
    });
    assert!(replies.iter().any(|m| matches!(
        m,
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    )));
}

#[test]
fn switching_preload_on_for_a_probed_file_preloads_it_and_off_releases_it() {
    // Regression: only a cue that was new, or a workspace opened, was preloaded; a
    // file probed already stayed streamed after its cue's preload was switched on.
    let path = wav(&dc(400, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]));
    assert_eq!(s.control().probes_pending(), 0);
    assert_eq!(
        s.control().preload_reserved(),
        0,
        "no cue asks for a preload"
    );

    // On, for one cue: the file (400 frames of f32) is preloaded.
    set_preload(&mut s, 1, true);
    s.settle_media();
    assert_eq!(s.control().preload_reserved(), 1600);
    // Another cue on the same file asks too: nothing more is reserved.
    set_preload(&mut s, 2, true);
    s.settle_media();
    assert_eq!(s.control().preload_reserved(), 1600);
    // The first stops asking: the other still wants the file.
    set_preload(&mut s, 1, false);
    assert_eq!(s.control().preload_reserved(), 1600);
    // The last one stops: the reservation is released.
    set_preload(&mut s, 2, false);
    assert_eq!(s.control().preload_reserved(), 0);
    // And switching it on again preloads again.
    set_preload(&mut s, 2, true);
    s.settle_media();
    assert_eq!(s.control().preload_reserved(), 1600);
}

#[test]
fn a_cue_playing_from_a_preload_keeps_playing_when_the_preload_is_released() {
    let path = wav(&dc(200_000, 0.5));
    let mut c = audio(1, &path, 0);
    if let CueKind::Audio { preload, .. } = &mut c.kind {
        *preload = true;
    }
    let mut s = show(workspace(vec![c]));
    assert_eq!(s.control().preload_reserved(), 800_000);
    s.settle_media();
    // GO starts from the prime, and the prime reads the preloaded samples.
    s.run(BLOCK);
    assert!(s.control().primed_from_memory(id(1)));
    let at = go(&mut s) as usize;
    assert_eq!(
        s.control().prime_hits(),
        1,
        "a primed start, not a cold one"
    );
    s.run(BLOCK * 8);
    set_preload(&mut s, 1, false);
    assert_eq!(s.control().preload_reserved(), 0);
    // The file is emptied behind the voice: one that streamed from it would run dry, only one
    // holding the preloaded samples is unaffected.
    std::fs::write(&path, b"").unwrap();
    s.run(4000);
    let ch = s.channel(0);
    assert!(
        ch[at..at + 4000].iter().all(|&v| v == 0.5),
        "the voice kept its samples"
    );
}

/// The child a running playlist plays next has its stream ready, as the playlist goes from one to
/// the next, ahead of the hotkeys; never in place of the cue at the playhead.
#[test]
fn a_running_playlist_plays_each_next_child_from_its_prime() {
    for pool in [1, 2] {
        let path = wav(&dc(4000, 0.5));
        let mut hotkey = audio(20, &path, 0);
        hotkey.triggers.hotkey = Some(openlab_core::Hotkey {
            key: "a".into(),
            modifiers: Default::default(),
        });
        let playlist = CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: (11..=13).map(|n| audio(n, &path, 0)).collect(),
        };
        let ws = workspace(vec![audio(1, &path, 0), hotkey, cue(10, playlist)]);
        let mut c = config(&ws);
        (c.prime_cues, c.max_primes) = (1, pool);
        let mut s = show_with(ws, c);
        s.run(640);
        let ready = |s: &OfflineShow| {
            let mut ids = s.control().primed();
            ids.sort_unstable();
            ids
        };
        let with = |n| {
            if pool == 1 {
                vec![id(1)]
            } else {
                vec![id(1), id(n)]
            }
        };
        assert_eq!(ready(&s), with(20));
        start(&mut s, 10);
        s.run(640);
        assert_eq!(ready(&s), with(12));
        let hits = s.control().prime_hits();
        s.run(4000);
        let taken = if pool == 1 { 0 } else { 1 };
        assert_eq!(s.control().prime_hits(), hits + taken, "cue 12 used it");
        assert_eq!(ready(&s), with(13));
    }
}

#[test]
fn a_cue_primed_from_disk_is_primed_again_from_memory_when_its_preload_lands() {
    // Regression: a preload answer did not dirty the primes, so a stream primed from the file
    // before the preload landed was stale (its source differs) and GO cold-started the cue.
    let path = wav(&dc(2_000_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.settle_media();
    assert_eq!(s.control().primed(), vec![id(1)]);
    assert!(!s.control().primed_from_memory(id(1)));
    // Switching preload on starts the job. Ticking Control directly does not read the inbox, so
    // the preload answer cannot land before this check however fast the worker is: the prime is
    // from the file.
    set_preload(&mut s, 1, true);
    s.control_mut().tick();
    assert!(!s.control().primed_from_memory(id(1)));
    s.settle_media();
    s.run(BLOCK);
    assert!(
        s.control().primed_from_memory(id(1)),
        "re-primed from the preload before GO"
    );
    let hits = s.control().prime_hits();
    go(&mut s);
    assert_eq!(s.control().prime_hits(), hits + 1, "GO used the prime");
}

#[test]
fn a_retargeted_cue_at_the_playhead_has_its_new_target_primed_and_a_reset_primes_the_saved_one() {
    // Start cue 2 stands by (its target, sound 3, primed); a Target cue (1), fired with the
    // playhead left on cue 2, points it at sound 5: 5 is primed instead and GO uses that prime.
    // A reset of cue 2 brings the prime back to 3. One cue looked ahead, so only the standing-by
    // cue's target is primed.
    let path = wav(&dc(48_000, 0.5));
    let ws = workspace(vec![
        cue(
            2,
            CueKind::Start {
                target: Some(id(3)),
            },
        ),
        cue(
            1,
            CueKind::Target {
                target: Some(id(2)),
                new_target: Some(id(5)),
            },
        ),
        audio(3, &path, 0),
        audio(5, &path, 1),
    ]);
    let mut config = config(&ws);
    config.prime_cues = 1;
    let mut s = show_with(ws, config);
    s.run(BLOCK);
    assert_eq!(s.control().primed(), vec![id(3)]);
    start(&mut s, 1);
    s.run(BLOCK);
    assert_eq!(
        s.control().primed(),
        vec![id(5)],
        "the new target is primed"
    );
    let hits = s.control().prime_hits();
    go(&mut s);
    s.run(BLOCK);
    assert_eq!(s.control().prime_hits(), hits + 1, "GO used the prime");
    assert_eq!(s.control().engine().state(id(5)), CueState::Running);
    // Back on cue 2, reset: the saved target is primed again.
    s.transport(TransportAction::StopAll);
    s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(2)),
    });
    // The stopped voice lets go, then cue 5 is primed again for the next GO.
    s.run(BLOCK * 8);
    assert_eq!(s.control().primed(), vec![id(5)]);
    s.transport(TransportAction::Reset { cue: id(2) });
    s.run(BLOCK);
    assert_eq!(
        s.control().primed(),
        vec![id(3)],
        "a reset primes the saved target"
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn an_edit_to_a_primed_cue_is_heard_at_go_not_the_old_prime() {
    // A prime is reused only while its cue's signature (its own file, start, end, slices)
    // matches: a signature that read the neighbouring cue would hand GO the stale prime.
    let path = wav(&ramp(16000));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]));
    s.settle_media();
    s.run(BLOCK);
    assert_eq!(s.control().primed(), vec![id(1), id(2)]);
    let mut kind = s
        .control()
        .workspace()
        .find_cue(id(1))
        .unwrap()
        .kind
        .clone();
    if let CueKind::Audio { start_time, .. } = &mut kind {
        *start_time = 0.0625; // frame 500 at RATE
    }
    set_kind(&mut s, 1, kind);
    let hits = s.control().prime_hits();
    let at = go(&mut s) as usize;
    s.run(BLOCK * 4);
    let ch = s.channel(0);
    let first = first_nonzero(&ch[at..]).map(|i| ch[at + i]);
    assert_eq!(
        first,
        Some(501.0 / 1_048_576.0),
        "the edited start is heard"
    );
    assert_eq!(s.control().prime_hits(), hits, "the old prime was not used");
}

#[test]
fn the_cue_engine_is_told_each_audio_cues_nominal_length_as_it_changes() {
    // From the slice plans the loop checks (QLab check Q2: a playlist halted by a
    // broken child times its auto-follow by them).
    let path = wav(&dc(800, 0.5));
    let gone = fresh_path("wav");
    let looping = with_slices(audio(2, &path, 0), &[(secs(400), 1)], 0);
    let mut s = show(workspace(vec![
        audio(1, &path, 0),
        looping,
        audio(3, &gone, 0),
    ]));
    s.run(BLOCK);
    let length = |s: &OfflineShow, n: u128| s.control().engine().nominal_length(id(n));
    assert_eq!(length(&s, 1), Some(800));
    // A plan that loops forever, or a file that is not there, has no end.
    assert_eq!(length(&s, 2), None);
    assert_eq!(length(&s, 3), None);
    let set_kind = |s: &mut OfflineShow, edit: &dyn Fn(&mut CueKind)| {
        let mut kind = s
            .control()
            .workspace()
            .find_cue(id(1))
            .unwrap()
            .kind
            .clone();
        edit(&mut kind);
        let request = s.request_id();
        s.send(ClientMessage::Command {
            id: request,
            command: Box::new(Command::SetCueProperty {
                id: id(1),
                property: CueProperty::Kind { value: kind },
            }),
            coalesce: None,
        });
        s.run(BLOCK);
    };
    // A trim changes it.
    set_kind(&mut s, &|k| {
        if let CueKind::Audio { end_time, .. } = k {
            *end_time = Some(secs(500));
        }
    });
    assert_eq!(length(&s, 1), Some(500));
    // Looping for ever withdraws it; finite again tells it again.
    for (count, expected) in [(0, None), (1, Some(500))] {
        set_kind(&mut s, &|k| {
            if let CueKind::Audio {
                last_slice_play_count,
                ..
            } = k
            {
                *last_slice_play_count = count.into();
            }
        });
        assert_eq!(length(&s, 1), expected, "play count {count}");
    }
    // A removed cue's length is withdrawn.
    let remove = s.request_id();
    s.send(ClientMessage::Command {
        id: remove,
        command: Box::new(Command::RemoveCue { id: id(1) }),
        coalesce: None,
    });
    s.run(BLOCK);
    assert_eq!(length(&s, 1), None);
}

/// A cue whose slices cannot be played with its probed file is broken before any GO, as soon
/// as its file answers (#410): a GO skips it and its auto-continue fires. The model keeps every
/// slice at least 50 ms long except the last one, which ends at the file's end, so a last slice
/// that loops can be too short for the file it plays: fixed by an edit of its markers or by
/// pointing it at a longer file; pointed at a file that is not there, that is its problem.
#[test]
fn a_cue_whose_last_loop_is_too_short_for_its_file_is_broken_before_go() {
    // 100 ms; the last slice, from 90 ms, is 10 ms played twice: under the 50 ms loop minimum.
    let path = wav(&dc(800, 0.5));
    let longer = wav(&dc(8000, 0.5));
    let other = wav(&dc(400, 0.25));
    let short_loop = |file: &std::path::Path| with_slices(audio(1, file, 0), &[(0.09, 1)], 2);
    let mut c1 = short_loop(&path);
    c1.continue_mode = ContinueMode::AutoContinue;
    let mut s = show(workspace(vec![c1, audio(2, &other, 1)]));
    s.settle_media();
    s.run(BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::SlicesUnplayable { reason }] if reason == "a looping slice is too short"
    ));
    let told = |msgs: &[ServerMessage], broken: bool| {
        changes(msgs).iter().any(|c| {
            matches!(
                c,
                RuntimeChange::Problems { cue, problems }
                    if *cue == id(1)
                        && matches!(problems[..], [WireProblem::SlicesUnplayable { .. }])
                            == broken
            )
        })
    };
    assert!(told(&s.take_outbound(), true), "clients are told");
    // A broken cue, not a second time among the workspace notices.
    let doc = s.control().doc_ids()[0];
    assert!(
        s.control()
            .doc(doc)
            .unwrap()
            .warnings()
            .iter()
            .all(|w| !matches!(w, WireWarning::Notice { cue: Some(c), .. } if *c == id(1)))
    );
    // GO: it plays nothing, and its auto-continue starts cue 2 at once.
    let at = go(&mut s) as usize;
    s.run(1200);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    assert!(
        warnings(&s.take_outbound())
            .iter()
            .any(|w| matches!(w, WireWarning::CueBroken { cue } if *cue == id(1)))
    );

    // A 50 ms last slice: fixed.
    set_kind(
        &mut s,
        1,
        with_slices(audio(1, &path, 0), &[(0.05, 1)], 2).kind,
    );
    s.run(BLOCK);
    assert!(s.control().engine().problems(id(1)).is_empty());
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert!(
        told(&s.take_outbound(), false),
        "clients are told it is fixed"
    );
    // Too short again; then a file that is not there is the problem, not the slices.
    set_kind(&mut s, 1, short_loop(&path).kind);
    s.run(BLOCK);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::SlicesUnplayable { .. }]
    ));
    set_kind(&mut s, 1, short_loop(&fresh_path("wav")).kind);
    s.settle_media();
    s.run(BLOCK);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::MediaMissing { .. }]
    ));
    // A file long enough for the loop: playable.
    set_kind(&mut s, 1, short_loop(&longer).kind);
    s.settle_media();
    s.run(BLOCK);
    assert!(s.control().engine().problems(id(1)).is_empty());
}

/// The fix of a cue's slices and a GO arrive in one burst (one inbox drain, no tick between, so
/// no new plan check yet): the fixed cue plays, as the cue engine holds a slice report only for
/// the plan it was made for (#410).
#[test]
fn a_go_right_after_a_slice_fix_plays_the_fixed_cue() {
    let path = wav(&dc(800, 0.5));
    let mut s = show(workspace(vec![with_slices(
        audio(1, &path, 0),
        &[(0.09, 1)],
        2,
    )]));
    s.settle_media();
    s.run(BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    set_kind(
        &mut s,
        1,
        with_slices(audio(1, &path, 0), &[(0.05, 1)], 2).kind,
    );
    let at = go(&mut s) as usize;
    s.run(1200);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    // Broken again by an edit to another plan that cannot play: reported once checked.
    set_kind(
        &mut s,
        1,
        with_slices(audio(1, &path, 0), &[(0.08, 1)], 2).kind,
    );
    s.run(BLOCK);
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::SlicesUnplayable { .. }]
    ));
}

#[test]
fn a_playlist_child_whose_stream_fails_before_it_plays_is_skipped() {
    // QLab P5/G2: c2's file changes after its probe, so its stream fails before it
    // produced any audio: c2 is skipped (StartFailed), the playlist does not halt and c3 plays.
    let one = wav(&dc(300, 0.5));
    let two = wav(&dc(300, 0.5));
    let three = wav(&dc(300, 0.25));
    let playlist = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: vec![audio(1, &one, 0), audio(2, &two, 0), audio(3, &three, 1)],
        },
    );
    let ws = workspace(vec![playlist]);
    let mut config = config(&ws);
    // No prime, so c2's stream is opened when it starts, after the file changed.
    config.prime_cues = 0;
    let mut s = show_with(ws, config);
    changed_rate(&two);
    let at = go(&mut s) as usize;
    s.run(3000);
    assert_eq!(s.control().engine().state(id(2)), CueState::Broken);
    assert!(!s.control().engine().is_halted(id(10)));
    let first = first_nonzero(&s.channel(1)).expect("c3 played");
    assert!(first > at + 299, "c3 starts after c1: {first}");
    assert_eq!(
        states(&s.take_outbound(), id(2)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
}

#[test]
fn a_playlist_child_whose_stream_fails_after_it_played_halts_the_playlist() {
    // The other side of QLab check Q2: c1 has played audio when its file is cut short
    // under it, so its stream fails mid-play (`Changed`): the binary reports `ActionFailed`,
    // the playlist halts and c2 never plays.
    let long = wav(&dc(40_000, 0.5));
    let next = wav(&dc(300, 0.25));
    let playlist = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: vec![audio(1, &long, 0), audio(2, &next, 1)],
        },
    );
    let mut s = show(workspace(vec![playlist]));
    let at = go(&mut s) as usize;
    s.run(1000);
    assert!(
        first_nonzero(&s.channel(0)).is_some_and(|f| f >= at),
        "c1 played"
    );
    // Only the header is left: the stream's next read comes up short.
    std::fs::write(&long, &std::fs::read(&long).unwrap()[..44]).unwrap();
    let mut waited = 0;
    while s.control().engine().state(id(1)) != CueState::Broken {
        assert!(waited < 30_000, "c1's stream never failed");
        s.step();
        waited += BLOCK;
    }
    assert_eq!(
        states(&s.take_outbound(), id(1)).last(),
        Some(&(WireCueState::Broken, Some(WireBrokenReason::StreamFailed)))
    );
    assert!(s.control().engine().is_halted(id(10)));
    s.run(4000);
    assert!(s.channel(1).iter().all(|&v| v == 0.0), "c2 never plays");
}

/// A start held by its probe that then finds nothing left to play (loaded past the end)
/// ends on the sample it is released on, so its successor starts there with no `late_start`.
#[test]
fn a_held_start_loaded_past_the_end_starts_its_successor_on_release() {
    let path = wav(&dc(200, 0.5));
    let next = wav(&dc(200, 0.5));
    gate(&path);
    let mut held = audio(1, &path, 0);
    held.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![held, audio(2, &next, 1)]);
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = ProbeTime::new().clock();
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer_config(), c).unwrap();
    s.transport(TransportAction::Load {
        cue: id(1),
        at: secs(100_000),
    });
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 10);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    release(&path);
    s.settle_media();
    s.run(2000);
    let msgs = s.take_outbound();
    assert!(
        !warnings(&msgs)
            .iter()
            .any(|w| matches!(w, WireWarning::LateStart { .. })),
        "{:?}",
        warnings(&msgs)
    );
    assert!(
        first_nonzero(&s.channel(1)).is_some(),
        "the successor played"
    );
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    run_until_idle(&mut s, id(2), 2000);
}

/// A preview whose voice ends on the Pause All sample has ended (the mixer dates the end
/// on the first sample after its last, so nothing was left to pause). The engine ends the
/// preview, and no record of the voice is left waiting for a resume that never comes.
#[test]
fn a_preview_ending_on_the_pause_all_sample_leaves_no_voice() {
    // On, just before and just after a block boundary (where the Pause All lands).
    for len in [
        BLOCK * 10,
        BLOCK * 11,
        BLOCK * 12,
        BLOCK * 11 - 4,
        BLOCK * 11 + 1,
    ] {
        let path = wav(&dc(len as usize, 0.5));
        let mut s = show(workspace(vec![audio(1, &path, 0)]));
        s.take_outbound();
        let at = s.now();
        assert_eq!(at % BLOCK, 0);
        s.transport(TransportAction::Preview {
            cue: id(1),
            audition: false,
        });
        s.run(len);
        assert_eq!(s.now(), at + len.next_multiple_of(BLOCK), "len {len}");
        s.transport(TransportAction::PauseAll);
        s.run(BLOCK * 4);
        s.transport(TransportAction::ResumeAll);
        s.run(BLOCK * 8);
        assert!(!s.control().engine().is_previewing(id(1)), "len {len}");
        assert_eq!(s.control().live_voices(), 0, "len {len}");
        assert!(s.control().is_idle(), "len {len}");
    }
}

/// Show cue: a voice ending on the Pause All sample ends before the pause (the engine
/// carries out its known end first, and the mixer's end report on that sample is an end), and
/// leaves no record behind that would keep the cue from being primed for its next GO. (The
/// mixer-report path itself is pinned by `voices.rs`'s unit test: offline, a show voice's
/// known length always ends it on its deadline first.)
#[test]
fn a_show_voice_ending_on_the_pause_all_sample_is_primed_again() {
    let full = std::fs::read(wav(&dc(4096, 0.5))).unwrap();
    let cut = file("wav", &full[..44 + 1024 * 4]);
    let mut s = show(workspace(vec![audio(1, &cut, 0)]));
    s.take_outbound();
    let at = go(&mut s);
    assert_eq!(at % BLOCK, 0);
    s.run(1024);
    assert_eq!(s.now(), at + 1024);
    s.transport(TransportAction::PauseAll);
    s.run(BLOCK * 4);
    assert_eq!(last_nonzero(&s.channel(0)), Some(at as usize + 1023));
    s.transport(TransportAction::ResumeAll);
    s.run(BLOCK * 8);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().live_voices(), 0);
    assert!(s.control().is_idle());
    s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(1)),
    });
    s.run(BLOCK * 4);
    s.settle_media();
    s.run(BLOCK * 4);
    assert!(
        s.control().primed().contains(&id(1)),
        "{:?}",
        s.control().primed()
    );
}

/// Sends a `waveform` request for cue `n` the way a connection does: its answer may come on a
/// later tick, so the reply channel is handed back.
fn ask_waveform(
    s: &mut OfflineShow,
    n: u128,
    (start, end, buckets): (f64, f64, u32),
) -> openlab_engine::control::ReplyRx {
    let (reply, rx) = openlab_engine::control::reply_channel();
    let request_id = s.request_id();
    let message = ClientMessage::Request {
        id: request_id,
        request: Request::Waveform {
            cue: id(n),
            start,
            end,
            buckets,
        },
    };
    s.deliver(openlab_engine::control::Inbox::Client { message, reply });
    rx
}

#[allow(clippy::panic)]
fn waveform_of(m: Option<ServerMessage>) -> WaveformData {
    match m {
        Some(ServerMessage::Result {
            outcome: Outcome::Ok(ok),
            ..
        }) => match ok.data {
            Some(ResultData::Waveform(w)) => *w,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[allow(clippy::panic)]
fn error_code(m: Option<ServerMessage>) -> ErrorCode {
    match m {
        Some(ServerMessage::Result {
            outcome: Outcome::Error(e),
            ..
        }) => e.code,
        other => panic!("{other:?}"),
    }
}

/// AUD-14: a cue's waveform is read on a probe worker (never in the control loop), answered
/// with each bucket's min and max, and kept, so a zoom is answered at once.
#[test]
fn a_waveform_is_read_on_a_worker_and_kept_for_every_zoom() {
    let mut samples = dc(4096, 0.5);
    samples.extend(dc(4096, -0.25));
    let path = wav(&samples);
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let mut rx = ask_waveform(&mut s, 1, (0.0, 1e9, 2));
    // Nothing yet: the read is a worker's.
    assert!(rx.try_recv().is_err());
    assert_eq!(s.control().waveforms_pending(), 1);
    s.settle_media();
    let w = waveform_of(rx.try_recv().ok());
    assert_eq!(w.cue, id(1));
    // Halves of 4096 frames: the buckets fall on whole level buckets.
    assert_eq!(w.duration, 8192.0 / 8000.0);
    assert_eq!(
        (w.start, w.end),
        (0.0, w.duration),
        "the end is clamped to the file"
    );
    assert_eq!(w.channels.len(), 1);
    assert_eq!(w.channels[0].max, vec![16384, -8192]);
    assert_eq!(w.channels[0].min, vec![16384, -8192]);
    assert_eq!(s.control().waveforms_pending(), 0);
    // A zoom into the first half is cut from what was kept, in the same breath.
    let mut rx = ask_waveform(&mut s, 1, (0.0, 0.5, 4));
    let w = waveform_of(rx.try_recv().ok());
    assert_eq!(w.channels[0].max, vec![16384; 4]);
    assert_eq!(s.control().waveforms_pending(), 0);
}

/// AUD-14: while a long file is read, the request is sent the start of its answer: at least one
/// `waveform_partial` before the `result`, each holding more columns than the last, the same
/// total each time, and the `result` last with the whole answer.
#[test]
fn a_long_waveform_read_sends_growing_partials_before_its_result() {
    // Four times the frames between two partials: a half of 0.5 then a half of -0.25.
    let half = 2 * openlab_audio::MIN_PARTIAL_FRAMES as usize;
    let mut samples = dc(half, 0.5);
    samples.extend(dc(half, -0.25));
    let path = wav(&samples);
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let mut rx = ask_waveform(&mut s, 1, (0.0, 1e9, 64));
    s.settle_media();
    let mut partials = Vec::new();
    let mut last = None;
    while let Ok(m) = rx.try_recv() {
        assert!(last.is_none(), "nothing follows the result");
        match m {
            ServerMessage::WaveformPartial { .. } => partials.push(m),
            other => last = Some(other),
        }
    }
    assert!(!partials.is_empty(), "a partial before the result");
    let whole = waveform_of(last);
    assert_eq!(whole.channels[0].max.len(), 64);
    let mut seen = 0;
    for m in partials {
        let ServerMessage::WaveformPartial {
            cue,
            duration,
            start,
            end,
            buckets,
            channels,
            ..
        } = m
        else {
            continue;
        };
        assert_eq!(cue, id(1));
        assert_eq!((duration, start, end), (whole.duration, 0.0, whole.end));
        assert_eq!(buckets, 64, "the columns the result will have");
        let n = channels[0].max.len();
        assert!(n > seen && n < 64, "{n} columns after {seen}");
        assert_eq!(channels[0].min.len(), n);
        seen = n;
        // The first half of the file is 0.5 throughout.
        assert!(channels[0].max[..n.min(30)].iter().all(|&v| v == 16384));
    }
    assert_eq!(s.control().waveforms_pending(), 0);
}

/// A waveform of a cue that is not an Audio cue, has no playable file or does not exist is
/// refused at once, each with its own code.
#[test]
fn a_waveform_of_no_playable_file_is_refused() {
    let gone = fresh_path("wav");
    let mut s = show(workspace(vec![audio(1, &gone, 0), cue(2, CueKind::Memo)]));
    let mut rx = ask_waveform(&mut s, 1, (0.0, 1.0, 10));
    assert_eq!(error_code(rx.try_recv().ok()), ErrorCode::Unsupported);
    let mut rx = ask_waveform(&mut s, 2, (0.0, 1.0, 10));
    assert_eq!(error_code(rx.try_recv().ok()), ErrorCode::BadRequest);
    let mut rx = ask_waveform(&mut s, 3, (0.0, 1.0, 10));
    assert_eq!(error_code(rx.try_recv().ok()), ErrorCode::NotFound);
    assert_eq!(s.control().waveforms_pending(), 0);
}

/// A waveform read stuck on a disk that stops answering never holds up the show: other cues
/// play meanwhile, and the waveform reader gives up on it after `waveform_timeout`, failing the
/// request with `io`; the probe pool never counts it as a stuck worker.
#[test]
fn a_waveform_read_stuck_on_a_dead_disk_fails_and_the_show_runs_on() {
    let stuck = wav(&dc(4000, 0.5));
    let fine = wav(&dc(4000, 0.5));
    let ws = workspace(vec![audio(1, &stuck, 0), audio(2, &fine, 1)]);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.waveform = gated_waveform;
    c.probe_clock = time.clock();
    let timeout = c.waveform_timeout;
    let mut s = show_with(ws, c);
    gate(&stuck);
    let mut rx = ask_waveform(&mut s, 1, (0.0, 1.0, 100));
    wait_probed(std::slice::from_ref(&stuck), 1);
    // The show runs on while the read hangs.
    let at = start(&mut s, 2) as usize;
    s.run(BLOCK * 4);
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    assert!(rx.try_recv().is_err());
    time.advance(timeout + std::time::Duration::from_secs(1));
    s.tick();
    assert_eq!(error_code(rx.try_recv().ok()), ErrorCode::Io);
    assert_eq!(s.control().waveforms_pending(), 0);
    assert_eq!(s.control().abandoned_waveform_reads(), 1);
    assert_eq!(
        s.control().abandoned_probe_workers(),
        0,
        "never a stuck probe"
    );
    release(&stuck);
    // Asked again once the disk answers, the file is read by a fresh worker.
    let mut rx = ask_waveform(&mut s, 1, (0.0, 1.0, 1));
    s.settle_media();
    assert_eq!(waveform_of(rx.try_recv().ok()).channels[0].max, vec![16384]);
}

/// Waveform reads hanging on two files never hold up a probe: a cue given a new file meanwhile is
/// probed at once and plays on its GO, rather than being held and broken by the probe hold limit.
#[test]
fn hanging_waveform_reads_never_hold_up_a_probe() {
    let slow: Vec<_> = (0..2).map(|_| wav(&dc(4000, 0.5))).collect();
    let fresh = wav(&dc(4000, 0.5));
    let ws = workspace(vec![
        audio(1, &slow[0], 0),
        audio(2, &slow[1], 0),
        audio(3, &fresh_path("wav"), 1),
    ]);
    let mut c = config(&ws);
    c.waveform = gated_waveform;
    // The watchdogs' clock stands still: nothing is given up on, the reads hang for good.
    c.probe_clock = ProbeTime::new().clock();
    let mut s = show_with(ws, c);
    for p in &slow {
        gate(p);
    }
    let mut first = ask_waveform(&mut s, 1, (0.0, 1.0, 10));
    let mut second = ask_waveform(&mut s, 2, (0.0, 1.0, 10));
    wait_probed(std::slice::from_ref(&slow[0]), 1);
    let request_id = s.request_id();
    s.send(ClientMessage::Command {
        id: request_id,
        command: Box::new(Command::SetCueProperty {
            id: id(3),
            property: CueProperty::Media {
                value: Some(openlab_core::MediaRef::new(fresh.to_str().unwrap())),
            },
        }),
        coalesce: None,
    });
    spin::spin_until("the new file to be probed while the reads hang", || {
        s.tick();
        s.control().probes_pending() == 0
    });
    let at = start(&mut s, 3) as usize;
    s.run(BLOCK * 4);
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    assert_ne!(s.control().engine().state(id(3)), CueState::Broken);
    for p in &slow {
        release(p);
    }
    s.settle_media();
    assert_eq!(
        waveform_of(first.try_recv().ok()).channels[0].max,
        vec![16384; 10]
    );
    assert_eq!(
        waveform_of(second.try_recv().ok()).channels[0].max,
        vec![16384; 10]
    );
}

/// A test can lengthen or shorten the offline driver's waits for other threads (for tests whose
/// workers lean on a slow platform framework): with a zero wait, a condition that never holds
/// is looked at once and the wait counted as a stall, not looked at for the default 30 s.
#[test]
fn the_offline_drivers_waits_end_at_the_settle_timeout_a_test_sets() {
    let mut s = show(workspace(vec![]));
    s.set_settle_timeout(std::time::Duration::ZERO);
    let looks = std::cell::Cell::new(0);
    let held = s.wait_for(|_| {
        looks.set(looks.get() + 1);
        false
    });
    assert!(!held);
    assert_eq!(looks.get(), 1);
    assert_eq!(s.stalls(), 1);
}

/// A wait for another thread that takes the slow-wait time or longer is reported as it ends,
/// naming what was waited for, the test and the line that waited, so a run that is only slow
/// still says where its time went; a quick wait is not reported.
#[test]
fn the_offline_driver_reports_a_slow_wait_with_the_test_and_line_that_waited() {
    let mut s = show(workspace(vec![]));
    assert!(s.wait_for(|_| true));
    assert!(s.slow_waits().is_empty(), "{:?}", s.slow_waits());
    s.set_settle_timeout(std::time::Duration::ZERO);
    s.set_slow_wait(std::time::Duration::ZERO);
    let line = line!() + 1;
    assert!(!s.wait_for(|_| false));
    let [report] = s.slow_waits() else {
        panic!("{:?}", s.slow_waits())
    };
    assert!(report.contains("a condition (gave up)"), "{report}");
    assert!(
        report
            .contains("the_offline_driver_reports_a_slow_wait_with_the_test_and_line_that_waited"),
        "{report}"
    );
    assert!(report.contains(&format!("media.rs:{line}:")), "{report}");
}
