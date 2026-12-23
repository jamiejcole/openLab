// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Disk streaming end to end through the offline renderer (AUD-04, AUD-05, AUD-11, AUD-12,
//! CT-16): decode → resample → ring → mixer voice. Tests wait on stream signals (primed, frames
//! written, devamp cut), never on timers; the timeouts are only failsafes, and every loop is
//! bounded. Every render runs with allocation forbidden.

mod common;
#[path = "common/spin.rs"]
mod spin;

use std::time::Duration;

use common::media::*;
use common::*;
use openlab_audio::{
    CommandKind, DiskStreamer, Event, FinishReason, MAX_EXTRA_OPENERS, Media, MediaError,
    MediaInfo, MediaWarning, MixerController, OfflineRenderer, Plays, Seeking, Slice, StreamHandle,
    StreamRequest, StreamerConfig, VoiceId, WarningKind, plan, preload, probe, probe_media,
};

const SR: u32 = 48_000;
const BLOCK: usize = 256;
const FAILSAFE: Duration = Duration::from_secs(10);

/// Renders `frames` (interleaved over the mixer's outputs) with allocation forbidden.
fn render(r: &mut OfflineRenderer, frames: usize) -> Vec<f32> {
    let ch = r.mixer_mut().output_channels();
    let mut out = vec![0.0; frames * ch];
    for chunk in out.chunks_mut(BLOCK * ch) {
        no_alloc(|| r.render_into(chunk, &[chunk.len() / ch]));
    }
    out
}

fn streamer(buffer_ms: u32) -> DiskStreamer {
    let mut c = StreamerConfig::new(SR);
    c.buffer_ms = buffer_ms;
    DiskStreamer::new(c).unwrap()
}

/// A mono 48 kHz float WAV whose frame `i` holds `marker(i)`.
fn marker_file(name: &str, frames: u64) -> (Media, MediaInfo) {
    let path = temp_file(name, &wav(&markers(frames), 1, SR, Pcm::F32));
    let info = probe(&path).unwrap().info;
    assert_eq!(info.frames, frames);
    (Media::Path(path), info)
}

/// Prepares a stream, waits until it is primed and schedules it as voice 1 at `at`, routed to
/// output 0.
fn start_stream(
    d: &mut DiskStreamer,
    ctl: &mut MixerController,
    media: Media,
    info: MediaInfo,
    slices: Vec<Slice>,
    at: u64,
) -> StreamHandle {
    start_warned(d, ctl, media, (info, Seeking::Direct), slices, at)
}

/// As `start_stream`, seeking as the probe found.
fn start_warned(
    d: &mut DiskStreamer,
    ctl: &mut MixerController,
    media: Media,
    (info, seeking): (MediaInfo, Seeking),
    slices: Vec<Slice>,
    at: u64,
) -> StreamHandle {
    let p = d
        .prepare(StreamRequest {
            media,
            info,
            seeking,
            speed: openlab_audio::Speed::ONE,
            slices,
        })
        .unwrap();
    assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    let (mut v, h) = p.into_voice(VoiceId(1), ctl.cue_outputs());
    for i in 0..usize::from(v.channels) {
        v.set_crosspoint(i, i.min(ctl.cue_outputs() - 1), 1.0);
    }
    send_start(ctl, at, v);
    h
}

/// Renders `frames` in blocks, first waiting each time until the stream has written `lead`
/// frames beyond what the voice will have consumed (so a test never races the disk thread).
fn render_synced(
    r: &mut OfflineRenderer,
    ctl: &mut MixerController,
    h: &StreamHandle,
    frames: usize,
    lead: u64,
) -> Vec<f32> {
    let ch = r.mixer_mut().output_channels();
    let mut out = vec![0.0; frames * ch];
    let mut done = 0;
    while done < frames {
        let n = BLOCK.min(frames - done);
        let need = ctl.samples_rendered() + n as u64 + lead;
        assert!(h.wait_written(need, FAILSAFE).unwrap(), "stream stalled");
        no_alloc(|| r.render_into(&mut out[done * ch..(done + n) * ch], &[n]));
        ctl.pump();
        done += n;
    }
    out
}

/// Unrolls a finite slice table independently of the code under test.
fn unrolled(slices: &[Slice]) -> Vec<f32> {
    let mut v = Vec::new();
    for s in slices {
        let Plays::Times(n) = s.plays else {
            panic!("finite tables only")
        };
        for _ in 0..n {
            v.extend((s.start..s.start + s.frames).map(marker));
        }
    }
    v
}

fn assert_plays(out: &[f32], at: usize, want: &[f32]) {
    assert!(
        out[..at].iter().all(|&s| s == 0.0),
        "audio before the start"
    );
    for (i, (g, w)) in out[at..at + want.len()].iter().zip(want).enumerate() {
        assert_eq!(g, w, "frame {i} after the start");
    }
    assert!(
        out[at + want.len()..].iter().all(|&s| s == 0.0),
        "audio after the end"
    );
}

fn slice_ended(at: u64, slice: u32) -> Event {
    Event::SliceEnded {
        voice: VoiceId(1),
        at,
        slice,
    }
}

fn looped(at: u64, slice: u32, count: u64) -> Event {
    Event::LoopReached {
        voice: VoiceId(1),
        at,
        slice,
        count,
    }
}

fn finished(at: u64, reason: FinishReason) -> Event {
    Event::VoiceFinished {
        voice: VoiceId(1),
        at,
        reason,
    }
}

#[test]
fn trimmed_start_and_end_are_sample_exact() {
    let (media, info) = marker_file("trim.wav", 20_000);
    let (mut ctl, mut r) = setup(config(1));
    // A ring smaller than the trimmed region, so the worker refills while playing.
    let mut d = streamer(50);
    let slices = plan(1000..15_000, &[], &[], 1000).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices.clone(), 100);
    let out = render_synced(&mut r, &mut ctl, &h, 15_000, 0);
    assert_plays(&out, 100, &unrolled(&slices));
    assert_eq!(
        events(&mut ctl),
        vec![
            slice_ended(14_100, 0),
            finished(14_100, FinishReason::OutPoint)
        ]
    );
    assert_eq!(ctl.underrun_frames(), 0);
}

#[test]
fn start_offset_plays_from_the_offset() {
    let (media, info) = marker_file("offset.wav", 20_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(50);
    let slices = plan(1000..15_000, &[], &[], 6_789).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
    let out = render_synced(&mut r, &mut ctl, &h, 9_000, 0);
    let want: Vec<f32> = (6_789..15_000).map(marker).collect();
    assert_plays(&out, 0, &want);
}

#[test]
fn slice_loops_n_times_then_continues() {
    let (media, info) = marker_file("loops.wav", 4_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(50);
    let plays = [Plays::Times(1), Plays::Times(3), Plays::Times(1)];
    let slices = plan(0..3_000, &[1_000, 2_000], &plays, 0).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices.clone(), 10);
    let out = render_synced(&mut r, &mut ctl, &h, 6_000, 0);
    assert_plays(&out, 10, &unrolled(&slices));
    assert_eq!(
        events(&mut ctl),
        vec![
            slice_ended(1_010, 0),
            looped(2_010, 1, 1),
            looped(3_010, 1, 2),
            slice_ended(4_010, 1),
            slice_ended(5_010, 2),
            finished(5_010, FinishReason::OutPoint),
        ]
    );
}

#[test]
fn loop_from_a_start_offset_inside_the_loop() {
    let (media, info) = marker_file("offset-loop.wav", 4_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(50);
    let plays = [Plays::Times(1), Plays::Times(2), Plays::Times(1)];
    let slices = plan(0..3_000, &[1_000, 2_000], &plays, 1_500).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
    let out = render_synced(&mut r, &mut ctl, &h, 4_000, 0);
    let want: Vec<f32> = (1_500..2_000).chain(1_000..3_000).map(marker).collect();
    assert_plays(&out, 0, &want);
    assert_eq!(
        events(&mut ctl),
        vec![
            looped(500, 1, 1),
            slice_ended(1_500, 1),
            slice_ended(2_500, 2),
            finished(2_500, FinishReason::OutPoint),
        ]
    );
}

fn infinite_loop_without_drift(frames: usize) {
    let (media, info) = marker_file("vamp.wav", 1_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(100);
    let plays = [Plays::Times(1), Plays::Infinite, Plays::Times(1)];
    let slices = plan(0..1_000, &[200, 300], &plays, 0).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
    let mut out = vec![0.0; BLOCK];
    let mut loops = 0u64;
    let mut t = 0usize;
    while t < frames {
        assert!(h.wait_written(t as u64 + BLOCK as u64, FAILSAFE).unwrap());
        no_alloc(|| r.render_into(&mut out, &[BLOCK]));
        for (j, &s) in out.iter().enumerate() {
            let p = t + j;
            let want = if p < 200 { p } else { 200 + (p - 200) % 100 };
            assert_eq!(s, marker(want as u64), "frame {p}");
        }
        for e in events(&mut ctl) {
            match e {
                Event::SliceEnded {
                    at: 200, slice: 0, ..
                } => {}
                Event::LoopReached {
                    at,
                    slice: 1,
                    count,
                    ..
                } => {
                    loops += 1;
                    assert_eq!((count, at), (loops, 200 + 100 * loops), "loop drifted");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        t += BLOCK;
        ctl.pump();
    }
    assert_eq!(loops, (t as u64 - 200) / 100);
    // Every play after the first came from the loop cache, not a seek.
    assert!(h.cached_frames() >= t as u64 - 300);
    assert_eq!(ctl.underrun_frames(), 0);
    assert_eq!(ctl.dropped_events(), 0);
    // The ring is fixed: the stream never runs further ahead than its buffer.
    assert!(h.frames_written() <= frames as u64 + 4_800 + 4_096);
}

#[test]
fn infinite_loop_runs_many_iterations_without_drift() {
    infinite_loop_without_drift(1_000_000);
}

/// One simulated hour; run in release with `--ignored`.
#[test]
#[ignore = "long soak"]
fn infinite_loop_runs_for_an_hour_without_drift() {
    infinite_loop_without_drift(3600 * SR as usize);
}

/// Devamp tests: slice 1 (1000..2000) loops forever between an intro and an outro. With the
/// default 2 s ring, many stale loop plays are already buffered when the devamp arrives.
fn vamp(stop: bool, devamp_at: u64) -> (Vec<f32>, Vec<Event>) {
    let (media, info) = marker_file("devamp.wav", 4_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(2_000);
    let plays = [Plays::Times(1), Plays::Infinite, Plays::Times(1)];
    let slices = plan(0..3_000, &[1_000, 2_000], &plays, 0).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
    // Let the ring fill, so the cut has to drop stale plays.
    assert!(h.wait_written(90_000, FAILSAFE).unwrap());
    let mut out = render_synced(&mut r, &mut ctl, &h, devamp_at as usize, 0);
    ctl.send(
        devamp_at,
        CommandKind::Devamp {
            voice: VoiceId(1),
            stop,
        },
    );
    // The mixer takes the command in the next block and publishes the cut; wait for the disk.
    out.extend(render_synced(&mut r, &mut ctl, &h, BLOCK, 0));
    if !stop {
        assert!(h.wait_cuts(1, FAILSAFE).unwrap());
        assert!(
            h.wait_written(u64::MAX, FAILSAFE).unwrap(),
            "continuation not written"
        );
    }
    let rest = 5_000 - out.len();
    out.extend(render(&mut r, rest));
    (out, events(&mut ctl))
}

#[test]
fn devamp_continues_exactly_at_the_end_of_the_current_play() {
    let (out, ev) = vamp(false, 1_250);
    let want: Vec<f32> = (0..3_000).map(marker).collect();
    assert_plays(&out, 0, &want);
    assert_eq!(
        ev,
        vec![
            slice_ended(1_000, 0),
            Event::DevampScheduled {
                voice: VoiceId(1),
                at: 2_000
            },
            slice_ended(2_000, 1),
            slice_ended(3_000, 2),
            finished(3_000, FinishReason::OutPoint),
        ]
    );
}

#[test]
fn devamp_in_a_later_play_exits_at_that_play_end() {
    let (out, ev) = vamp(false, 2_600);
    let want: Vec<f32> = (0..2_000).chain(1_000..3_000).map(marker).collect();
    assert_plays(&out, 0, &want);
    assert!(ev.contains(&looped(2_000, 1, 1)));
    assert!(ev.contains(&slice_ended(3_000, 1)));
    assert!(ev.contains(&finished(4_000, FinishReason::OutPoint)));
}

#[test]
fn devamp_stop_ends_the_voice_at_the_end_of_the_current_play() {
    let (out, ev) = vamp(true, 1_250);
    let want: Vec<f32> = (0..2_000).map(marker).collect();
    assert_plays(&out, 0, &want);
    assert_eq!(
        ev,
        vec![
            slice_ended(1_000, 0),
            Event::DevampScheduled {
                voice: VoiceId(1),
                at: 2_000
            },
            slice_ended(2_000, 1),
            finished(2_000, FinishReason::OutPoint),
        ]
    );
}

#[test]
fn devamp_cuts_the_remaining_plays_of_a_finite_loop() {
    let (media, info) = marker_file("devamp-n.wav", 4_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(2_000);
    let plays = [Plays::Times(1), Plays::Times(5), Plays::Times(1)];
    let slices = plan(0..3_000, &[1_000, 2_000], &plays, 0).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
    assert!(h.wait_written(u64::MAX, FAILSAFE).unwrap());
    let mut out = render(&mut r, 1_500);
    ctl.send(
        1_500,
        CommandKind::Devamp {
            voice: VoiceId(1),
            stop: false,
        },
    );
    out.extend(render(&mut r, BLOCK));
    assert!(h.wait_cuts(1, FAILSAFE).unwrap());
    assert!(h.wait_written(u64::MAX, FAILSAFE).unwrap());
    out.extend(render(&mut r, 5_000 - out.len()));
    let want: Vec<f32> = (0..3_000).map(marker).collect();
    assert_plays(&out, 0, &want);
    assert!(events(&mut ctl).contains(&finished(3_000, FinishReason::OutPoint)));
}

#[test]
fn devamp_before_the_ring_reaches_the_boundary_needs_no_skip() {
    let (media, info) = marker_file("devamp-long.wav", 10_000);
    let (mut ctl, mut r) = setup(config(1));
    // 4096-frame ring: the 8000-frame loop end is not buffered yet when the devamp arrives.
    let mut d = streamer(50);
    let plays = [Plays::Times(1), Plays::Infinite, Plays::Times(1)];
    let slices = plan(0..10_000, &[1_000, 9_000], &plays, 0).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
    let mut out = render_synced(&mut r, &mut ctl, &h, 1_280, 0);
    ctl.send(
        1_280,
        CommandKind::Devamp {
            voice: VoiceId(1),
            stop: false,
        },
    );
    out.extend(render_synced(&mut r, &mut ctl, &h, BLOCK, 0));
    out.extend(render_synced(&mut r, &mut ctl, &h, 12_000 - out.len(), 0));
    assert!(h.cuts() == 1);
    let want: Vec<f32> = (0..10_000).map(marker).collect();
    assert_plays(&out, 0, &want);
    assert_eq!(ctl.underrun_frames(), 0);
}

#[test]
fn slow_disk_underrun_recovers_where_it_left_off() {
    let frames = 40_000u64;
    let bytes = wav(&markers(frames), 1, SR, Pcm::F32);
    let len = bytes.len() as u64;
    let gate = Gate::default();
    // Everything after the first ~10000 frames is held back, except the tail (metadata probes).
    let reader = GatedReader::new(bytes, 44 + 10_000 * 4, len - 1024, gate.clone());
    let info = MediaInfo {
        channels: 1,
        sample_rate: SR,
        frames,
        duration: Duration::from_secs_f64(frames as f64 / f64::from(SR)),
    };
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(2_000);
    let slices = plan(0..frames, &[], &[], 0).unwrap();
    let h = start_stream(
        &mut d,
        &mut ctl,
        Media::Reader(Box::new(reader), Some("wav".into())),
        info,
        slices,
        0,
    );
    // The worker writes whole 4096-frame chunks; the third needs data behind the gate.
    assert!(h.wait_written(8_192, FAILSAFE).unwrap());
    assert_eq!(h.frames_written(), 8_192);
    // Play past what the stalled disk could deliver.
    let mut out = render(&mut r, 20_000);
    let ev = events(&mut ctl);
    let gap_at = match ev.as_slice() {
        [Event::Underrun { at, .. }] => *at,
        other => panic!("expected one underrun, got {other:?}"),
    };
    assert_eq!(gap_at, 8_192);
    gate.open();
    assert!(h.wait_written(frames, FAILSAFE).unwrap());
    out.extend(render(&mut r, 40_000));
    // Remove the silent gap: what is left is the whole file, in order, nothing skipped.
    let gap = (20_000 - gap_at) as usize;
    let played: Vec<f32> = out[..gap_at as usize]
        .iter()
        .chain(&out[gap_at as usize + gap..])
        .copied()
        .take(frames as usize)
        .collect();
    assert_eq!(played, markers(frames));
    assert_eq!(ctl.underrun_frames(), gap as u64);
    assert!(events(&mut ctl).contains(&finished(frames + gap as u64, FinishReason::OutPoint)));
}

/// A stream whose open never answers (a dead network share, a stalled USB disk) must not hold
/// up the worker it is given: a stream already playing on that worker keeps refilling and
/// plays on without a gap, far past its 2 s ring. The hung stream is not primed and has no
/// error while its open waits (the engine reports it); once the volume
/// answers, it streams.
#[test]
fn a_hung_open_never_starves_another_stream_on_its_worker() {
    let frames = 5 * u64::from(SR);
    let (media, info) = marker_file("hung_open_neighbour.wav", frames);
    let (mut ctl, mut r) = setup(config(1));
    let mut c = StreamerConfig::new(SR);
    c.workers = 1;
    let mut d = DiskStreamer::new(c).unwrap();
    let h = start_stream(
        &mut d,
        &mut ctl,
        media,
        info,
        plan(0..frames, &[], &[], 0).unwrap(),
        0,
    );
    // Every read of the second file, its header first, waits for the gate.
    let gate = Gate::default();
    let bytes = wav(&markers(1000), 1, SR, Pcm::F32);
    let len = bytes.len() as u64;
    let hung = d
        .prepare(StreamRequest {
            media: Media::Reader(
                Box::new(GatedReader::new(bytes, 0, len, gate.clone())),
                Some("wav".into()),
            ),
            info: MediaInfo {
                channels: 1,
                sample_rate: SR,
                frames: 1000,
                duration: Duration::from_secs_f64(1000.0 / f64::from(SR)),
            },
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: plan(0..1000, &[], &[], 0).unwrap(),
        })
        .unwrap();
    let out = render_synced(&mut r, &mut ctl, &h, frames as usize, 0);
    assert_eq!(out, markers(frames));
    assert_eq!(ctl.underrun_frames(), 0);
    assert!(!hung.handle.is_primed());
    assert_eq!(hung.handle.error(), None);
    gate.open();
    assert!(hung.handle.wait_primed(FAILSAFE).unwrap());
}

/// Opens of files on the dead share below wait here until the share answers.
static DEAD_SHARE: (std::sync::Mutex<bool>, std::sync::Condvar) =
    (std::sync::Mutex::new(false), std::sync::Condvar::new());

fn on_dead_share(path: &std::path::Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().contains("-dead_share_"))
}

fn dead_share_open(path: &std::path::Path) {
    if on_dead_share(path) {
        let mut answered = DEAD_SHARE.0.lock().unwrap();
        while !*answered {
            answered = DEAD_SHARE.1.wait(answered).unwrap();
        }
    }
}

fn share_volume(path: &std::path::Path) -> String {
    if on_dead_share(path) {
        "/Volumes/Dead"
    } else {
        "/"
    }
    .to_owned()
}

/// Opens hung on one volume (a dead network share) hold at most all openers but one, however
/// many there are: a file on another volume still opens and primes at once, and the hung ones
/// prime when the share answers.
#[test]
fn opens_hung_on_one_volume_never_take_every_opener() {
    let mut c = StreamerConfig::new(SR);
    c.before_open = dead_share_open;
    c.volume_of = Some(share_volume);
    let mut d = DiskStreamer::new(c).unwrap();
    let one = |frames| plan(0..frames, &[], &[], 0).unwrap();
    let hung: Vec<_> = (0..c.openers + 2)
        .map(|i| {
            let (media, info) = marker_file(&format!("dead_share_{i}.wav"), 1000);
            d.prepare(StreamRequest {
                media,
                info,
                seeking: Seeking::Direct,
                speed: openlab_audio::Speed::ONE,
                slices: one(1000),
            })
            .unwrap()
        })
        .collect();
    let (media, info) = marker_file("healthy_local.wav", 1000);
    let ok = d
        .prepare(StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: one(1000),
        })
        .unwrap();
    let primed = ok.handle.wait_primed(FAILSAFE);
    let none_primed = hung.iter().all(|p| !p.handle.is_primed());
    *DEAD_SHARE.0.lock().unwrap() = true;
    DEAD_SHARE.1.notify_all();
    assert_eq!(primed, Ok(true), "a local file waited behind a dead share");
    assert!(none_primed);
    for p in &hung {
        assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    }
}

/// A gate for opens of files whose name holds `tag`, its own per test (a gate shared between
/// tests lets one test's release open another's files).
struct ShareGate {
    tag: &'static str,
    answered: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}

impl ShareGate {
    const fn new(tag: &'static str) -> Self {
        ShareGate {
            tag,
            answered: std::sync::Mutex::new(false),
            changed: std::sync::Condvar::new(),
        }
    }

    /// The volume tag of `path` (`<tag><volume>_<n>.wav`), if it is one of this gate's files.
    fn volume(&self, path: &std::path::Path) -> Option<String> {
        let name = path.file_name()?.to_string_lossy().into_owned();
        let rest = name.split_once(&format!("-{}", self.tag))?.1;
        Some(format!("/Volumes/{}", rest.split('_').next()?))
    }

    fn open(&self, path: &std::path::Path) {
        if self.volume(path).is_some() {
            let mut answered = self.answered.lock().unwrap();
            while !*answered {
                answered = self.changed.wait(answered).unwrap();
            }
        }
    }

    fn answer(&self) {
        *self.answered.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

/// Prepares a 1000-frame stream of a fresh file named `name`.
fn prepare_file(d: &mut DiskStreamer, name: &str) -> openlab_audio::PreparedStream {
    let (media, info) = marker_file(name, 1000);
    d.prepare(StreamRequest {
        media,
        info,
        seeking: Seeking::Direct,
        speed: openlab_audio::Speed::ONE,
        slices: plan(0..1000, &[], &[], 0).unwrap(),
    })
    .unwrap()
}

static TWO_SHARES: ShareGate = ShareGate::new("twoshares_");

/// Opens hung on two volumes (one NAS exporting two shares) hold every opener of the base
/// pool between them, each under its per-volume cap: a file on a third volume still gets an
/// extra opener at once and primes. Once the shares answer everything primes and the extra
/// opener exits.
#[test]
fn opens_hung_on_two_volumes_never_hold_up_a_third() {
    let mut c = StreamerConfig::new(SR);
    c.before_open = |p| TWO_SHARES.open(p);
    c.volume_of = Some(|p| TWO_SHARES.volume(p).unwrap_or_else(|| "/".to_owned()));
    let mut d = DiskStreamer::new(c).unwrap();
    let hung: Vec<_> = ["SFX", "Music"]
        .iter()
        .flat_map(|v| (0..3).map(move |i| format!("twoshares_{v}_{i}.wav")))
        .map(|name| prepare_file(&mut d, &name))
        .collect();
    let ok = prepare_file(&mut d, "local_beside_two_shares.wav");
    let primed = ok.handle.wait_primed(FAILSAFE);
    let threads = d.opener_threads();
    let none_primed = hung.iter().all(|p| !p.handle.is_primed());
    TWO_SHARES.answer();
    assert_eq!(
        primed,
        Ok(true),
        "a local file waited behind two dead shares"
    );
    assert!(none_primed);
    // The extra that opened the local file may have exited already: it takes nothing else.
    assert!(threads <= c.openers + MAX_EXTRA_OPENERS);
    for p in &hung {
        assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    }
    spin::spin_until("the extra openers to exit", || {
        d.opener_threads() == c.openers
    });
}

static SEVEN_SHARES: ShareGate = ShareGate::new("sevenshares_");

/// Several opens queued on each of seven dead volumes: an extra opener only takes an open on a
/// volume with nothing in flight, so the queued ones never use up the extras (each dead volume
/// holds at most one) and a local file still opens at once.
#[test]
fn queued_opens_on_dead_volumes_never_use_up_the_extra_openers() {
    let mut c = StreamerConfig::new(SR);
    c.before_open = |p| SEVEN_SHARES.open(p);
    c.volume_of = Some(|p| SEVEN_SHARES.volume(p).unwrap_or_else(|| "/".to_owned()));
    let mut d = DiskStreamer::new(c).unwrap();
    let hung: Vec<_> = (0..7)
        .flat_map(|v| (0..3).map(move |i| format!("sevenshares_v{v}_{i}.wav")))
        .map(|name| prepare_file(&mut d, &name))
        .collect();
    let ok = prepare_file(&mut d, "local_beside_seven_shares.wav");
    let primed = ok.handle.wait_primed(FAILSAFE);
    let threads = d.opener_threads();
    SEVEN_SHARES.answer();
    assert_eq!(
        primed,
        Ok(true),
        "a local file waited behind seven dead shares ({threads} openers)"
    );
    for p in &hung {
        assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    }
}

static MANY_SHARES: ShareGate = ShareGate::new("manyshares_");

/// The hard cap: with every opener, extras included, held by opens hung on as many dead
/// volumes, no more threads start; an open on yet another volume waits, and runs once an
/// opener comes free.
#[test]
fn extra_openers_stop_at_their_cap() {
    let mut c = StreamerConfig::new(SR);
    c.openers = 1;
    c.before_open = |p| MANY_SHARES.open(p);
    c.volume_of = Some(|p| MANY_SHARES.volume(p).unwrap_or_else(|| "/".to_owned()));
    let mut d = DiskStreamer::new(c).unwrap();
    let cap = 1 + MAX_EXTRA_OPENERS;
    let hung: Vec<_> = (0..cap)
        .map(|i| prepare_file(&mut d, &format!("manyshares_v{i}_0.wav")))
        .collect();
    assert_eq!(d.opener_threads(), cap);
    let late = prepare_file(&mut d, "local_beside_many_shares.wav");
    // No opener is free and none may start: the open cannot have run.
    assert_eq!(d.opener_threads(), cap);
    assert!(!late.handle.is_primed());
    MANY_SHARES.answer();
    assert!(late.handle.wait_primed(FAILSAFE).unwrap());
    for p in &hung {
        assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    }
}

#[test]
fn a_streamer_without_openers_is_refused() {
    let mut c = StreamerConfig::new(SR);
    c.openers = 0;
    assert!(matches!(DiskStreamer::new(c), Err(MediaError::Worker)));
}

#[test]
fn preload_plays_the_same_as_streaming() {
    // 44.1 kHz source, so both paths resample; loops make both seek.
    let path = temp_file(
        "preload.wav",
        &wav(&tone(44_100, 44_100), 2, 44_100, Pcm::I16),
    );
    let info = probe(&path).unwrap().info;
    assert_eq!(info.frames_at(SR), 48_000);
    let plays = [Plays::Times(1), Plays::Times(3), Plays::Times(1)];
    let slices = plan(4_000..40_000, &[10_000, 20_000], &plays, 4_000).unwrap();
    let run = |media: Media| {
        let (mut ctl, mut r) = setup(config(2));
        let mut d = streamer(100);
        let h = start_stream(&mut d, &mut ctl, media, info, slices.clone(), 0);
        render_synced(&mut r, &mut ctl, &h, 60_000, 0)
    };
    let streamed = run(Media::Path(path.clone()));
    let pre = preload(Media::Path(path)).unwrap();
    assert_eq!(pre.bytes(), 44_100 * 2 * 4);
    let preloaded = run(Media::Preloaded(pre));
    assert_eq!(streamed.len(), preloaded.len());
    assert!(streamed == preloaded, "preload and streaming differ");
    // 6000 + 3 × 10000 + 20000 frames of tone, then silence.
    assert!(streamed[..56_000 * 2].iter().any(|&s| s != 0.0));
    assert!(streamed[56_000 * 2..].iter().all(|&s| s == 0.0));
}

#[test]
fn resampled_stream_has_exact_length_and_frequency() {
    let path = temp_file(
        "resample.wav",
        &wav(&sine(44_100, 44_100, 1000.0, 0.5), 1, 44_100, Pcm::F32),
    );
    let info = probe(&path).unwrap().info;
    let total = info.frames_at(SR);
    assert_eq!(total, 48_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(100);
    let h = start_stream(
        &mut d,
        &mut ctl,
        Media::Path(path),
        info,
        plan(0..total, &[], &[], 0).unwrap(),
        0,
    );
    let out = render_synced(&mut r, &mut ctl, &h, 50_000, 0);
    assert!(events(&mut ctl).contains(&finished(48_000, FinishReason::OutPoint)));
    let f = frequency(&out[2_000..46_000], SR);
    assert!((f - 1000.0).abs() < 0.05, "{f} Hz");
}

/// AUD-02: a streamer configured for 48 kHz streams a voice for a device at 44.1 kHz
/// (`prepare_at`) from a table planned at 48 kHz and rescaled: the stream has the file's length
/// at 44.1 kHz, plays its trims there, and a 1 kHz sine is still 1 kHz on that device.
#[test]
fn a_stream_prepared_for_another_rate_plays_the_rescaled_plan_at_the_right_pitch() {
    let path = temp_file(
        "other-rate.wav",
        &wav(&sine(48_000, 48_000, 1000.0, 0.5), 1, 48_000, Pcm::F32),
    );
    let info = probe(&path).unwrap().info;
    let (from, to) = (SR, 44_100);
    let total = info.frames_at(to);
    assert_eq!(total, 44_100);
    // Trimmed to 0.1 s .. 0.9 s at 48 kHz: 0.8 s, which is 35 280 frames at 44.1 kHz.
    let planned = plan(4_800..43_200, &[], &[], 4_800).unwrap();
    let slices = openlab_audio::rescale(&planned, from, to, total);
    assert_eq!((slices[0].start, slices[0].frames), (4_410, 35_280));
    let cfg = openlab_audio::MixerConfig {
        sample_rate: to,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    let mut d = streamer(100);
    let p = d
        .prepare_at(
            StreamRequest {
                media: Media::Path(path),
                info,
                seeking: Seeking::Direct,
                speed: openlab_audio::Speed::ONE,
                slices,
            },
            to,
        )
        .unwrap();
    assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    let (mut v, h) = p.into_voice(VoiceId(1), ctl.cue_outputs());
    v.set_crosspoint(0, 0, 1.0);
    send_start(&mut ctl, 0, v);
    let out = render_synced(&mut r, &mut ctl, &h, 40_000, 0);
    assert!(events(&mut ctl).contains(&finished(35_280, FinishReason::OutPoint)));
    assert!(out[35_280..].iter().all(|&s| s == 0.0));
    let f = frequency(&out[1_000..34_000], to);
    assert!((f - 1000.0).abs() < 0.05, "{f} Hz");
    // A rate of 0 is refused, not divided by.
    let (media, info) = marker_file("other-rate-zero.wav", 100);
    let req = StreamRequest {
        media,
        info,
        seeking: Seeking::Direct,
        speed: openlab_audio::Speed::ONE,
        slices: plan(0..100, &[], &[], 0).unwrap(),
    };
    assert!(matches!(d.prepare_at(req, 0), Err(MediaError::Worker)));
}

/// Every format streams from a seek point exactly as a full decode has it there.
#[test]
fn every_format_streams_from_a_seek_point_like_a_full_decode() {
    for name in [
        "tone.flac",
        "tone-alac.m4a",
        "tone.mp3",
        "tone.m4a",
        "tone.ogg",
    ] {
        let info = probe(&fixture(name)).unwrap().info;
        let full = preload(Media::Path(fixture(name))).unwrap();
        let mut c = StreamerConfig::new(44_100);
        c.buffer_ms = 100;
        let mut d = DiskStreamer::new(c).unwrap();
        let cfg = openlab_audio::MixerConfig {
            sample_rate: 44_100,
            ..config(2)
        };
        let (mut ctl, mut r) = setup(cfg);
        let slices = plan(7_000..15_000, &[], &[], 7_000).unwrap();
        let h = start_stream(
            &mut d,
            &mut ctl,
            Media::Path(fixture(name)),
            info,
            slices,
            0,
        );
        let out = render_synced(&mut r, &mut ctl, &h, 8_000, 0);
        let want = &full.samples()[7_000 * 2..15_000 * 2];
        let err = out
            .iter()
            .zip(want)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        // Bit-exact, except AAC: ffmpeg's encoder uses noise substitution, which the decoder
        // fills from a pseudo-random sequence that depends on everything decoded before (see
        // `decode::tests`). An off-by-one frame would be over 0.03.
        let tol = if name == "tone.m4a" { 1e-3 } else { 0.0 };
        assert!(err <= tol, "{name}: max error {err}");
    }
}

#[test]
fn unplayable_streams_fail_with_a_typed_error() {
    let mut d = streamer(100);
    let one = |frames| plan(0..frames, &[], &[], 0).unwrap();
    let info = MediaInfo {
        channels: 1,
        sample_rate: SR,
        frames: 1000,
        duration: Duration::from_millis(20),
    };
    let p = d
        .prepare(StreamRequest {
            media: Media::Path("/nonexistent/openlab.wav".into()),
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: one(1000),
        })
        .unwrap();
    assert!(matches!(
        p.handle.wait_primed(FAILSAFE),
        Err(MediaError::NotFound(_))
    ));

    // The file no longer matches its probe.
    let (media, mut info) = marker_file("changed.wav", 1000);
    info.channels = 2;
    let p = d
        .prepare(StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: one(1000),
        })
        .unwrap();
    assert_eq!(p.handle.wait_primed(FAILSAFE), Err(MediaError::Changed));
}

/// Streams `media` (probed as `info`) as voice 1 from sample 0 until the stream fails. Then
/// checks the voice played exactly what was written, ended on the next sample with
/// `EndOfStream`, and that this took a bounded number of blocks. Returns the error.
fn play_until_failure(media: Media, info: MediaInfo, device_rate: u32) -> MediaError {
    let mut c = StreamerConfig::new(device_rate);
    c.buffer_ms = 100;
    // The worker publishes the failure before it lets go of the ring; holding it there makes
    // the gap between the two, which a slow runner can hit, certain.
    c.after_failure = || std::thread::sleep(std::time::Duration::from_millis(20));
    let mut d = DiskStreamer::new(c).unwrap();
    let cfg = openlab_audio::MixerConfig {
        sample_rate: device_rate,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    let total = info.frames_at(device_rate);
    let h = start_stream(
        &mut d,
        &mut ctl,
        media,
        info,
        plan(0..total, &[], &[], 0).unwrap(),
        0,
    );
    let mut out = Vec::new();
    let mut failed = None;
    for _ in 0..total / BLOCK as u64 + 2 {
        match h.wait_written(ctl.samples_rendered() + BLOCK as u64, FAILSAFE) {
            Ok(true) => out.extend(render(&mut r, BLOCK)),
            Ok(false) => panic!("stream stalled"),
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    let failed = failed.expect("the stream failed");
    assert_eq!(h.error(), Some(failed.clone()));
    // The error is readable before the worker lets go of the ring; until it does, the voice
    // waits for more (an underrun). Once it has, the voice plays out the ring, then ends.
    spin::spin_until("the failed stream to let go of its ring", || {
        d.open_streams() == 0
    });
    let written = h.frames_written();
    assert!(written < total);
    let left = (written - ctl.samples_rendered()) as usize;
    out.extend(render(&mut r, left + BLOCK));
    let ev = events(&mut ctl);
    assert!(
        ev.contains(&finished(written, FinishReason::EndOfStream)),
        "{ev:?}"
    );
    assert!(out[written as usize..].iter().all(|&s| s == 0.0));
    assert_eq!(ctl.underrun_frames(), 0);
    failed
}

/// Held by a test; a worker that has published a failure waits on it before it lets go of the
/// stream's ring.
static FAILED_HELD: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn hold_failed() -> std::sync::MutexGuard<'static, ()> {
    FAILED_HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A driver that renders faster than real time is told a failed stream is fed (its error) only
/// once the worker has let go of the ring, when its voice can end: before, the voice waits for
/// more, and a render then plays that wait as an underrun, the cue breaking late.
#[test]
fn a_failed_stream_reads_as_fed_only_once_its_worker_lets_go_of_the_ring() {
    let held = hold_failed();
    let mut c = StreamerConfig::new(SR);
    c.buffer_ms = 100;
    c.after_failure = || drop(hold_failed());
    let mut d = DiskStreamer::new(c).unwrap();
    let bytes = wav(&markers(20_000), 1, SR, Pcm::F32);
    let info = probe(&temp_file("held-failure.wav", &bytes)).unwrap().info;
    let reader = FailingReader::new(bytes, 44 + 1_000 * 4, Failure::Error);
    let p = d
        .prepare(StreamRequest {
            media: Media::Reader(Box::new(reader), Some("wav".into())),
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: plan(0..20_000, &[], &[], 0).unwrap(),
        })
        .unwrap();
    let h = p.handle;
    spin::spin_until("the stream's failure", || h.error().is_some());
    assert_eq!(d.open_streams(), 1, "the worker still holds the ring");
    assert_eq!(h.wait_fed(u64::MAX, Duration::from_millis(20)), Ok(false));
    drop(held);
    let failed = h.wait_fed(u64::MAX, FAILSAFE);
    assert!(matches!(failed, Err(MediaError::Io(_))), "{failed:?}");
    assert_eq!(d.open_streams(), 0, "let go of before it reads as fed");
}

#[test]
fn read_error_mid_stream_ends_the_voice() {
    let frames = 200_000;
    let bytes = wav(&markers(frames), 1, SR, Pcm::F32);
    let info = probe(&temp_file("read-error.wav", &bytes)).unwrap().info;
    let at = 44 + 100_000 * 4;
    let reader = FailingReader::new(bytes, at, Failure::Error);
    let e = play_until_failure(
        Media::Reader(Box::new(reader), Some("wav".into())),
        info,
        SR,
    );
    assert!(matches!(e, MediaError::Io(_)), "{e:?}");
}

#[test]
fn decoder_panic_mid_stream_is_contained() {
    let frames = 200_000;
    let bytes = wav(&markers(frames), 1, SR, Pcm::F32);
    let info = probe(&temp_file("panic.wav", &bytes)).unwrap().info;
    let reader = FailingReader::new(bytes, 44 + 100_000 * 4, Failure::Panic);
    let e = play_until_failure(
        Media::Reader(Box::new(reader), Some("wav".into())),
        info,
        SR,
    );
    assert!(matches!(e, MediaError::Corrupt(_)), "{e:?}");
    // The worker survived: it still streams.
    let mut d = streamer(100);
    let (media, info) = marker_file("after-panic.wav", 1000);
    let p = d
        .prepare(StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: plan(0..1000, &[], &[], 0).unwrap(),
        })
        .unwrap();
    assert!(p.handle.wait_written(u64::MAX, FAILSAFE).unwrap());
}

#[test]
fn file_truncated_after_probe_ends_the_voice() {
    for (rate, device_rate) in [(SR, SR), (44_100, SR)] {
        let frames = 200_000;
        let bytes = wav(&markers(frames), 1, rate, Pcm::F32);
        let path = temp_file("shrinks.wav", &bytes);
        let info = probe(&path).unwrap().info;
        // The header still claims every frame; the data stops half way.
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        let e = play_until_failure(Media::Path(path), info, device_rate);
        assert!(
            matches!(e, MediaError::Truncated { expected: 200_000, actual } if actual < 110_000),
            "{rate}: {e:?}"
        );
    }
}

/// The FLAC fixture with one whole frame (8192..12288) spliced out.
fn spliced_flac() -> Vec<u8> {
    let bytes = std::fs::read(fixture("tone.flac")).unwrap();
    let syncs: Vec<usize> = bytes
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w == &[0xFF, 0xF8])
        .map(|(i, _)| i)
        .collect();
    bytes[..syncs[2]]
        .iter()
        .chain(&bytes[syncs[3]..])
        .copied()
        .collect()
}

fn missing(at: u64, frames: u64) -> MediaWarning {
    MediaWarning {
        kind: WarningKind::Missing,
        at,
        frames,
    }
}

/// Renders `frames` at 44.1 kHz from a stream started at 0, keeping a lead on the disk.
fn play_44k(
    media: Media,
    probed: (MediaInfo, Seeking),
    slices: Vec<Slice>,
    frames: usize,
) -> (Vec<f32>, Vec<Event>, StreamHandle) {
    let mut c = StreamerConfig::new(44_100);
    c.buffer_ms = 100;
    let mut d = DiskStreamer::new(c).unwrap();
    let cfg = openlab_audio::MixerConfig {
        sample_rate: 44_100,
        ..config(2)
    };
    let (mut ctl, mut r) = setup(cfg);
    let h = start_warned(&mut d, &mut ctl, media, probed, slices, 0);
    let out = render_synced(&mut r, &mut ctl, &h, frames, 0);
    (out, events(&mut ctl), h)
}

/// Damage first met mid-stream (the file changed after its probe): the decoder treats it as the
/// probe would, silence for the missing frames, and reports it on the handle. The voice plays
/// on to its out point: never silent and unreported, never a hang.
#[test]
fn damage_first_found_mid_stream_plays_as_silence_and_is_reported() {
    let path = temp_file(
        "damaged.flac",
        &std::fs::read(fixture("tone.flac")).unwrap(),
    );
    let info = probe(&path).unwrap().info;
    std::fs::write(&path, spliced_flac()).unwrap();
    let clean = preload(Media::Path(fixture("tone.flac"))).unwrap();
    let slices = plan(0..info.frames, &[], &[], 0).unwrap();
    let (out, ev, h) = play_44k(Media::Path(path), (info, Seeking::Direct), slices, 23_000);
    assert_eq!(h.error(), None);
    assert_eq!(h.warnings(), vec![missing(8_192, 4_096)]);
    let c = clean.samples();
    assert!(out[..8_192 * 2] == c[..8_192 * 2], "before the damage");
    assert!(
        out[8_192 * 2..12_288 * 2].iter().all(|&s| s == 0.0),
        "silence"
    );
    assert!(
        out[12_288 * 2..22_050 * 2] == c[12_288 * 2..],
        "after the damage"
    );
    assert!(
        ev.contains(&finished(22_050, FinishReason::OutPoint)),
        "{ev:?}"
    );
}

/// A file probed with damage streams on the probe's timeline, also through loops that seek
/// into, across and out of the damaged region: sample for sample its preload.
#[test]
fn damaged_files_stream_and_loop_on_the_probe_timeline() {
    let mut ogg = std::fs::read(fixture("tone-4s.ogg")).unwrap();
    for x in &mut ogg[10_888..10_904] {
        *x ^= 0x5a;
    }
    for (ext, bytes, marks) in [
        ("flac", spliced_flac(), [6_000u64, 10_000, 14_000]),
        ("ogg", ogg, [40_000, 100_000, 140_000]),
    ] {
        let media = || {
            Media::Reader(
                Box::new(std::io::Cursor::new(bytes.clone())),
                Some(ext.into()),
            )
        };
        let probed = probe_media(media()).unwrap();
        assert_eq!(probed.warnings.len(), 1, "{ext}");
        let pre = preload(media()).unwrap();
        let total = probed.info.frames;
        // Intro, a twice-played slice that starts before the damage and ends inside it, a
        // twice-played slice from inside it to after it, then the rest.
        let plays = [
            Plays::Times(1),
            Plays::Times(2),
            Plays::Times(2),
            Plays::Times(1),
        ];
        let slices = plan(0..total, &marks, &plays, 0).unwrap();
        let mut want = Vec::new();
        for s in &slices {
            let Plays::Times(n) = s.plays else {
                panic!("finite tables only")
            };
            for _ in 0..n {
                want.extend_from_slice(
                    &pre.samples()[s.start as usize * 2..(s.start + s.frames) as usize * 2],
                );
            }
        }
        let frames = want.len() / 2 + 1_000;
        let (out, _, h) = play_44k(
            media(),
            (probed.info, probed.seeking.clone()),
            slices,
            frames,
        );
        assert_eq!(h.error(), None, "{ext}");
        if let Some(i) = out.iter().zip(&want).position(|(a, b)| a != b) {
            panic!("{ext}: sample {i} is {} not {}", out[i], want[i]);
        }
        assert!(out[want.len()..].iter().all(|&s| s == 0.0));
    }
}

/// a devamp that leaves less audio than the integrated fade-out restarts the fade
/// from the gain the voice had, so the gain never jumps, and it still ends exactly at silence on
/// the last frame.
#[test]
fn fade_out_stays_continuous_when_a_devamp_shortens_the_end() {
    // Constant 0.5: the output is the envelope. Intro 0..1000, loop 1000..2000, outro 2000..4000.
    let path = temp_file("level.wav", &wav(&[0.5; 4_000], 1, SR, Pcm::F32));
    let info = probe(&path).unwrap().info;
    for (plays, devamp_at, fade) in [
        // Out of an infinite loop (no fade before) into a 2000-frame outro, fade 4000.
        (Plays::Infinite, 1_250, 4_000),
        // Out of the 2nd of 5 plays while the fade-out (6000) is already running.
        (Plays::Times(5), 1_250, 6_000),
    ] {
        let (mut ctl, mut r) = setup(config(1));
        let mut d = streamer(2_000);
        let slices = plan(
            0..4_000,
            &[1_000, 2_000],
            &[Plays::Times(1), plays, Plays::Times(1)],
            0,
        )
        .unwrap();
        let p = d
            .prepare(StreamRequest {
                media: Media::Path(path.clone()),
                info,
                seeking: Seeking::Direct,
                speed: openlab_audio::Speed::ONE,
                slices,
            })
            .unwrap();
        assert!(p.handle.wait_primed(FAILSAFE).unwrap());
        let (mut v, h) = p.into_voice(VoiceId(1), ctl.cue_outputs());
        v.set_crosspoint(0, 0, 1.0);
        v.fade_out = openlab_audio::Fade::new(fade, openlab_audio::Curve::Linear);
        send_start(&mut ctl, 0, v);
        assert!(h.wait_written(20_000, FAILSAFE).unwrap());
        let mut out = render(&mut r, devamp_at as usize);
        ctl.send(
            devamp_at,
            CommandKind::Devamp {
                voice: VoiceId(1),
                stop: false,
            },
        );
        out.extend(render(&mut r, BLOCK));
        assert!(h.wait_cuts(1, FAILSAFE).unwrap());
        assert!(h.wait_written(u64::MAX, FAILSAFE).unwrap());
        out.extend(render(&mut r, 5_000 - out.len()));
        // The outro is the last 2000 frames played: 2000..4000. Its last frame is exactly 0.
        assert_eq!(out[3_999], 0.0, "{plays:?}: last frame");
        assert!(out[4_000..].iter().all(|&s| s == 0.0));
        // Never a step bigger than a linear fade from 0.5 over the 2000 frames left could take.
        let max_step = 0.5 / 2_000.0 * 1.01;
        for i in 0..3_999 {
            let step = (out[i + 1] - out[i]).abs();
            assert!(
                step <= max_step,
                "{plays:?}: step {step} at frame {i} ({} -> {})",
                out[i],
                out[i + 1]
            );
        }
    }
}

/// Review H1: a devamp out of an infinite loop whose plays fill the whole ring. The ring is
/// FIFO and full of stale plays, so the continuation cannot be in it at the boundary; the voice
/// plays the continuation's start from the loop exit's buffer while the stale frames are
/// skipped and the worker refills. No waiting on the disk until the exit buffer is nearly used
/// up: then only for the frames the next block needs.
#[test]
fn devamp_from_a_full_ring_never_starves_at_the_exit() {
    const END: u64 = 10_000; // loop end
    let exit = u64::from(SR) * u64::from(openlab_audio::DEFAULT_EXIT_MS) / 1000;
    for devamp_at in [END - 1, END - 4_080, END - 4_096] {
        let (media, info) = marker_file("full-ring.wav", 60_000);
        let (mut ctl, mut r) = setup(config(1));
        let mut d = streamer(2_000);
        let plays = [Plays::Times(1), Plays::Infinite, Plays::Times(1)];
        let slices = plan(0..60_000, &[1_000, END], &plays, 0).unwrap();
        let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
        // A full ring: 2 s of stale loop plays.
        // As full as the worker fills it (it writes whole 4096-frame chunks).
        assert!(h.wait_written(96_000 - 4_096, FAILSAFE).unwrap());
        let mut out = render(&mut r, devamp_at as usize);
        ctl.send(
            devamp_at,
            CommandKind::Devamp {
                voice: VoiceId(1),
                stop: false,
            },
        );
        // Through the boundary and a block into the exit buffer, with no help from the disk.
        out.extend(render(&mut r, (END - devamp_at) as usize + BLOCK));
        // The ring is full of stale plays and the voice drops them only while rendering, so the
        // worker can write nothing until the voice has rendered after the cut is published.
        // Waiting for continuation frames right now would deadlock whenever the worker is slower
        // than the render (it was, under load): wait only for the cut, which the exit buffer
        // covers however long the worker takes.
        assert!(h.wait_cuts(1, FAILSAFE).unwrap());
        let resume = h.last_resume().unwrap();
        // From here the ring has to supply the continuation: wait only for what each block
        // needs. The first renders drop the stale plays; the exit buffer plays meanwhile.
        while out.len() < 60_000 + 2 * BLOCK {
            let t = out.len() as u64 + BLOCK as u64;
            let need = resume + t.saturating_sub(END + exit);
            assert!(
                h.wait_written(need.min(resume + 50_000 - exit), FAILSAFE)
                    .unwrap()
            );
            out.extend(render(&mut r, BLOCK));
        }
        let want: Vec<f32> = (0..END).chain(END..60_000).map(marker).collect();
        assert_plays(&out, 0, &want);
        assert_eq!(ctl.underrun_frames(), 0, "devamp at {devamp_at}");
        let ev = events(&mut ctl);
        assert!(
            !ev.iter().any(|e| matches!(e, Event::Underrun { .. })),
            "{ev:?}"
        );
        assert!(
            ev.contains(&Event::DevampScheduled {
                voice: VoiceId(1),
                at: END
            }),
            "{ev:?}"
        );
        assert!(ev.contains(&slice_ended(END, 1)));
        assert!(ev.contains(&finished(60_000, FinishReason::OutPoint)));
    }
}

/// Renders up to sample `t` (from where the render is), then moves the voice's end to entry
/// `entry`, `frames` long, on that sample, telling the voice and its stream as the engine does.
fn end_at(
    r: &mut OfflineRenderer,
    ctl: &mut MixerController,
    h: &StreamHandle,
    out: &mut Vec<f32>,
    t: u64,
    (entry, frames): (usize, u64),
) {
    let done = ctl.samples_rendered();
    out.extend(render_synced(r, ctl, h, (t - done) as usize, 0));
    ctl.send(
        t,
        CommandKind::EndAt {
            voice: VoiceId(1),
            entry,
            frames,
        },
    );
    h.set_end(entry, frames);
}

/// An end moved while the stream plays (its cue's end time edited): the voice and the stream
/// agree on it whatever the ring already holds. Shorter: the sound stops there and nothing past
/// it is heard, also when the ring was written far beyond it. Behind the voice: it ends on the
/// next frame. Longer after the stream had written all of the old end: the stream writes on
/// from there and the voice plays on to the new end. Shorter and then longer again: the stream
/// goes on from what the ring holds, so no frame plays twice or is missed.
#[test]
fn an_end_moved_while_streaming_is_where_voice_and_stream_stop() {
    // (what, the plan's end, each move's sample and new end, the frames heard)
    let cases = [
        ("shorter", 20_000u64, vec![(5_000u64, 10_000u64)], 10_000u64),
        ("behind the voice", 20_000, vec![(6_000, 3_000)], 6_000),
        ("longer", 10_000, vec![(5_000, 25_000)], 25_000),
        (
            "shorter then longer",
            20_000,
            vec![(2_000, 8_000), (4_000, 25_000)],
            25_000,
        ),
        // A ring of 2400 frames: the stream has written past the first new end, and the second
        // grows from what it wrote.
        (
            "longer than the ring holds",
            20_000,
            vec![(500, 1_500), (1_000, 25_000)],
            25_000,
        ),
    ];
    for (what, first, moves, plays) in cases {
        let (media, info) = marker_file("end-moved.wav", 30_000);
        let (mut ctl, mut r) = setup(config(1));
        let small = what.starts_with("longer than");
        let mut d = streamer(if small { 50 } else { 2_000 });
        let slices = plan(0..first, &[], &[], 0).unwrap();
        let h = start_stream(&mut d, &mut ctl, media, info, slices, 0);
        let ahead = if small { 2_000 } else { first };
        assert!(h.wait_written(ahead, FAILSAFE).unwrap(), "{what}");
        let mut out = Vec::new();
        for &(t, frames) in &moves {
            end_at(&mut r, &mut ctl, &h, &mut out, t, (0, frames));
        }
        let done = out.len();
        out.extend(render_synced(&mut r, &mut ctl, &h, 30_000 - done, 0));
        let want: Vec<f32> = (0..plays).map(marker).collect();
        assert_plays(&out, 0, &want);
        let want = vec![
            slice_ended(plays, 0),
            finished(plays, FinishReason::OutPoint),
        ];
        assert_eq!(events(&mut ctl), want, "{what}");
        assert_eq!(ctl.underrun_frames(), 0, "{what}");
    }
}

/// A voice that lets go of the ring before its stream finished leaves nothing to wait for: the
/// waits end at once rather than at their timeout (a voice can end between the stream's last
/// write and the step that marks it finished).
#[test]
fn a_wait_ends_when_the_voice_lets_go_of_the_ring() {
    let (media, info) = marker_file("let-go.wav", 30_000);
    let mut d = streamer(50);
    let p = d
        .prepare(StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: plan(0..30_000, &[], &[], 0).unwrap(),
        })
        .unwrap();
    assert!(p.handle.wait_primed(FAILSAFE).unwrap());
    let (voice, h) = p.into_voice(VoiceId(1), 1);
    drop(voice);
    assert!(h.wait_written(30_000, FAILSAFE).unwrap());
    assert!(h.wait_fed(30_000, FAILSAFE).unwrap());
    assert!(h.frames_written() < 30_000);
    assert!(!h.is_finished());
}

/// A moved end the voice and the stream cannot carry out is left alone by both: a looping
/// entry keeps its length, and an entry with another after it does not grow. The plan plays as
/// it was.
#[test]
fn an_end_the_stream_cannot_follow_changes_nothing() {
    let (media, info) = marker_file("end-refused.wav", 6_000);
    let (mut ctl, mut r) = setup(config(1));
    let mut d = streamer(2_000);
    let plays = [Plays::Times(1), Plays::Times(2), Plays::Times(1)];
    let slices = plan(0..3_000, &[1_000, 2_000], &plays, 0).unwrap();
    let h = start_stream(&mut d, &mut ctl, media, info, slices.clone(), 0);
    assert!(h.wait_written(4_000, FAILSAFE).unwrap());
    let mut out = Vec::new();
    end_at(&mut r, &mut ctl, &h, &mut out, 100, (1, 500));
    end_at(&mut r, &mut ctl, &h, &mut out, 200, (0, 1_500));
    let done = out.len();
    out.extend(render_synced(&mut r, &mut ctl, &h, 6_000 - done, 0));
    assert_plays(&out, 0, &unrolled(&slices));
}

/// A FLAC that overflows symphonia's predictor (see `fuzz-findings/flac-lpc-add-overflow.flac`)
/// fails its stream as a corrupt file, and the worker streams on.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "the overflow is a panic only with overflow checks on; a release build wraps the add"
)]
fn flac_lpc_overflow_panic_fails_the_stream_and_the_worker_lives() {
    let mut d = streamer(100);
    let info = MediaInfo {
        channels: 1,
        sample_rate: 44_100,
        frames: 16,
        duration: Duration::from_secs_f64(16.0 / 44_100.0),
    };
    let media = Media::Reader(
        Box::new(std::io::Cursor::new(flac_lpc_add_overflow())),
        Some("flac".into()),
    );
    let p = d
        .prepare(StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: plan(0..info.frames_at(SR), &[], &[], 0).unwrap(),
        })
        .unwrap();
    assert!(matches!(
        p.handle.wait_primed(FAILSAFE),
        Err(MediaError::Corrupt(_))
    ));
    let (media, info) = marker_file("after-flac-overflow.wav", 1000);
    let p = d
        .prepare(StreamRequest {
            media,
            info,
            seeking: Seeking::Direct,
            speed: openlab_audio::Speed::ONE,
            slices: plan(0..1000, &[], &[], 0).unwrap(),
        })
        .unwrap();
    assert!(p.handle.wait_written(u64::MAX, FAILSAFE).unwrap());
}

/// A live stream on input channels 2..3 of a four-channel input (AUD-20).
fn live_stream(
    d: &mut DiskStreamer,
    taps: &openlab_audio::InputTaps,
) -> openlab_audio::PreparedStream {
    let frames = 1u64 << 40;
    d.prepare(StreamRequest {
        media: Media::Live(openlab_audio::LiveSpec {
            taps: taps.clone(),
            first: 1,
            channels: 2,
            ratio: 1.0,
        }),
        info: MediaInfo {
            channels: 2,
            sample_rate: SR,
            frames,
            duration: Duration::from_secs(1),
        },
        seeking: Seeking::Direct,
        speed: openlab_audio::Speed::ONE,
        slices: vec![Slice {
            index: 0,
            start: 0,
            frames,
            plays: Plays::Times(1),
        }],
    })
    .unwrap()
}

/// Input block `b` of a four-channel input: each sample its index (/ 10^6).
fn input_block(b: usize) -> Vec<f32> {
    (0..BLOCK * 4)
        .map(|k| ((b * BLOCK * 4 + k) as f32) * 1e-6)
        .collect()
}

#[test]
fn a_live_stream_plays_its_input_channels_after_a_cushion_and_ends_when_its_input_goes() {
    let (mut host, taps) = openlab_audio::InputHost::new(4);
    taps.set_block(BLOCK);
    let mut d = streamer(100);
    let p = live_stream(&mut d, &taps);
    assert!(p.handle.is_primed(), "a live stream needs no worker");
    let (mut ctl, mut r) = setup(config(2));
    let (mut v, _handle) = p.into_voice(VoiceId(1), ctl.cue_outputs());
    v.set_crosspoint(0, 0, 1.0);
    v.set_crosspoint(1, 1, 1.0);
    ctl.send(0, CommandKind::StartVoice(Box::new(v)));
    let mut heard = Vec::new();
    for b in 0..8usize {
        let block = input_block(b);
        no_alloc(|| host.write(&block));
        heard.extend(render(&mut r, BLOCK));
    }
    // Three blocks of silence (the cushion, the first callback's own frames not written, and
    // the block that tops up a first read after a skipped callback), then the input from two
    // frames before the second callback's, frame for frame.
    let (cushion, played) = heard.split_at(3 * BLOCK * 2);
    assert!(cushion.iter().all(|&v| v == 0.0));
    let fed: Vec<f32> = (0..8).flat_map(input_block).collect();
    for (f, pair) in played.chunks(2).enumerate() {
        let frame = BLOCK - 2 + f;
        for (c, &v) in pair.iter().enumerate() {
            let want = fed[frame * 4 + 1 + c];
            assert!((v - want).abs() < 1e-6, "frame {f}: {v} for {want}");
        }
    }
    assert_eq!(ctl.underrun_frames(), 0);
    // The input stream closes: its taps go back, the ring ends and the voice with it.
    drop(host);
    taps.collect();
    render(&mut r, 4 * BLOCK);
    assert!(events(&mut ctl).iter().any(|e| matches!(
        e,
        Event::VoiceFinished {
            voice: VoiceId(1),
            reason: FinishReason::EndOfStream,
            ..
        }
    )));
}

/// A live voice whose input stops a while: silence, counted as the input's and not as a slow
/// disk; paused, it goes on taking its input so a resume plays what comes in then.
#[test]
fn a_live_voice_runs_dry_apart_from_the_disk_and_reads_on_while_paused() {
    let (mut host, taps) = openlab_audio::InputHost::new(4);
    taps.set_block(BLOCK);
    let mut d = streamer(100);
    let p = live_stream(&mut d, &taps);
    let (mut ctl, mut r) = setup(config(2));
    let (mut v, _handle) = p.into_voice(VoiceId(1), ctl.cue_outputs());
    v.set_crosspoint(0, 0, 1.0);
    ctl.send(0, CommandKind::StartVoice(Box::new(v)));
    for b in 0..4 {
        host.write(&input_block(b));
        render(&mut r, BLOCK);
    }
    render(&mut r, 4 * BLOCK);
    assert_eq!(ctl.underrun_frames(), 0, "no disk underrun");
    assert!(ctl.live_underrun_frames() > 0);
    let now = 8 * BLOCK as u64;
    ctl.send(now, CommandKind::PauseVoice { voice: VoiceId(1) });
    // Paused for a long while, the input going on: nothing builds up and nothing is dropped.
    for b in 4..200 {
        host.write(&input_block(b));
        render(&mut r, BLOCK);
    }
    assert_eq!(taps.input_monitor().dropped_frames(), 0);
    let now = 200 * BLOCK as u64 + 4 * BLOCK as u64;
    ctl.send(
        now,
        CommandKind::ResumeVoice {
            voice: VoiceId(1),
            new_id: VoiceId(2),
        },
    );
    let mut heard = Vec::new();
    for b in 200..210 {
        host.write(&input_block(b));
        heard.extend(render(&mut r, BLOCK));
    }
    // What plays after the resume is what came in just before it, not what came in when the
    // voice paused.
    let newest = heard.chunks(2).map(|f| f[0]).fold(0.0f32, f32::max);
    let input_newest = input_block(209)[(BLOCK - 1) * 4 + 1];
    assert!(
        newest > input_newest - 4.0 * (BLOCK * 4) as f32 * 1e-6,
        "{newest}"
    );
    assert_eq!(taps.input_monitor().dropped_frames(), 0);
    assert_eq!(taps.input_monitor().repeated_frames(), 0);
}
