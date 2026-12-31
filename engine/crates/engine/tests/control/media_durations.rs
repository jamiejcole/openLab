// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The cue list's Duration column: a group's shown length and a playlist child's time to the
//! next one (`shown_times`, at the end of this file), and each audio cue's media lengths, in the
//! snapshot, and as `media_duration` runtime changes when a probe answers, a trim or slice is
//! edited, the cue is pointed at another file, or its file goes missing; one cue's change costs
//! one change, never a whole-show broadcast. Files are an in-memory `FakeFs` with a fake probe;
//! nothing sleeps.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::show::*;
use openlab_audio::{MediaError, MediaInfo, Probed, Seeking};
use openlab_core::protocol::{
    AudioFileFormat, ClientMessage, CueMediaDuration, Outcome, RequestId, RuntimeChange,
    ServerMessage,
};
use openlab_core::{
    Command, ContinueMode, Cue, CueId, CueKind, CueProperty, GroupMode, MediaRef,
    PlaylistCrossfade, Position, Workspace,
};
use openlab_engine::control::ControlConfig;
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::watch::{FakeFs, WatchConfig, WatchMode};

/// One second at [`RATE`], or two for a file named `long.wav`, ten for `ten.wav` and five for
/// `five.wav`.
fn fake_probe(path: &Path) -> Result<Probed, MediaError> {
    if path.ends_with("gone.wav") {
        return Err(MediaError::NotFound(path.into()));
    }
    let frames = if path.ends_with("long.wav") {
        2 * u64::from(RATE)
    } else if path.ends_with("ten.wav") {
        10 * u64::from(RATE)
    } else if path.ends_with("five.wav") {
        5 * u64::from(RATE)
    } else {
        u64::from(RATE)
    };
    // `wide.wav` has six channels; `broken.wav` claims none (a probe the engine should not trust).
    let channels = if path.ends_with("wide.wav") {
        6
    } else if path.ends_with("broken.wav") {
        0
    } else {
        1
    };
    Ok(Probed {
        // Only `wide.wav` has its codec read; the probe of a file already preloaded gives none.
        codec: path.ends_with("wide.wav").then_some("flac"),
        info: MediaInfo {
            channels,
            sample_rate: RATE,
            frames,
            duration: Duration::from_secs(frames / u64::from(RATE)),
        },
        warnings: vec![],
        seeking: Seeking::Direct,
    })
}

fn sound(n: usize) -> PathBuf {
    PathBuf::from(format!("/show/sounds/{n:04}.wav"))
}

/// A config whose watch runs on `fs` (passes on the test thread) and whose probe is fake.
fn manual(ws: &Workspace, fs: &FakeFs) -> ControlConfig {
    let mut c = config(ws);
    c.watch = WatchConfig {
        fs: Arc::new(fs.clone()),
        mode: WatchMode::Manual,
        ..WatchConfig::default()
    };
    c.probe = fake_probe;
    c
}

/// A show of `cues` audio cues, cue `n + 1` on [`sound`]`(n)`, all probed, first watch pass
/// done, outbound drained.
fn shows(cues: usize, fs: &FakeFs) -> OfflineShow {
    let ws = workspace(
        (0..cues)
            .map(|n| audio(n as u128 + 1, &sound(n), 0))
            .collect(),
    );
    for n in 0..cues {
        fs.put(sound(n), 1);
    }
    let c = manual(&ws, fs);
    let mut s = show_with(ws, c);
    assert!(!s.watch_pass(), "the first pass is silent");
    s.take_outbound();
    s
}

fn lengths(cue: u128, file: f64, trimmed: f64, duration: Option<f64>) -> CueMediaDuration {
    CueMediaDuration {
        audio_file: None,
        cue: id(cue),
        file: Some(file),
        trimmed: Some(trimmed),
        duration,
        channels: Some(1),
        picture: None,
        audio_tracks: Vec::new(),
        audio_track: None,
    }
}

/// The lengths a client that connects now is told.
fn known(s: &OfflineShow) -> Vec<CueMediaDuration> {
    let all = s.control().snapshot().media_durations;
    all.iter().map(|d| (**d).clone()).collect()
}

fn unknown(cue: u128) -> CueMediaDuration {
    CueMediaDuration {
        audio_file: None,
        cue: id(cue),
        file: None,
        trimmed: None,
        duration: None,
        channels: None,
        picture: None,
        audio_tracks: Vec::new(),
        audio_track: None,
    }
}

fn durations(msgs: &[ServerMessage]) -> Vec<CueMediaDuration> {
    changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::MediaDuration(d) => Some(d),
            _ => None,
        })
        .collect()
}

fn edit_kind(s: &mut OfflineShow, cue: u128, edit: impl Fn(&mut CueKind)) -> Vec<ServerMessage> {
    let mut kind = s
        .control()
        .workspace()
        .find_cue(id(cue))
        .unwrap()
        .kind
        .clone();
    edit(&mut kind);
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
    s.settle_media();
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
    let mut msgs = replies;
    msgs.extend(s.take_outbound());
    msgs
}

#[test]
fn the_snapshot_carries_each_probed_cues_lengths_with_its_trims_and_loops() {
    let fs = FakeFs::new();
    let paths: Vec<PathBuf> = (0..3).map(sound).collect();
    let mut trimmed = audio(2, &paths[1], 0);
    if let CueKind::Audio {
        start_time,
        end_time,
        ..
    } = &mut trimmed.kind
    {
        *start_time = 0.25;
        *end_time = Some(0.75);
    }
    // 0.5 s played twice, then 0.5 s once; and a last slice that loops until devamped.
    let looped = with_slices(audio(3, &paths[2], 0), &[(0.5, 2)], 1);
    let forever = with_slices(audio(4, &paths[2], 0), &[], 0);
    let ws = workspace(vec![audio(1, &paths[0], 0), trimmed, looped, forever]);
    for p in &paths {
        fs.put(p, 1);
    }
    let c = manual(&ws, &fs);
    let s = show_with(ws, c);
    assert_eq!(
        known(&s),
        vec![
            lengths(1, 1.0, 1.0, Some(1.0)),
            lengths(2, 1.0, 0.5, Some(0.5)),
            lengths(3, 1.0, 1.0, Some(1.5)),
            lengths(4, 1.0, 1.0, None),
        ]
    );
}

#[test]
fn a_probe_that_answers_later_sends_the_cues_lengths_then() {
    let path = wav(&dc(800, 0.5));
    let ws = workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]);
    let config = config(&ws);
    let mut s = OfflineShow::new(ws, mixer_config(), config).unwrap();
    assert_eq!(s.control().probes_pending(), 1);
    // Not probed yet: not known, so not in the snapshot.
    assert!(known(&s).is_empty());
    s.take_outbound();
    s.settle_media();
    let msgs = s.take_outbound();
    // Both cues on the file, in one runtime message, with the format the real probe read.
    let read = |n| CueMediaDuration {
        audio_file: Some(AudioFileFormat {
            codec: "pcm_float".into(),
            channels: 1,
            sample_rate: 8000,
        }),
        ..lengths(n, 0.1, 0.1, Some(0.1))
    };
    assert_eq!(durations(&msgs), vec![read(1), read(2)]);
    let runtime = msgs
        .iter()
        .filter(|m| {
            matches!(m, ServerMessage::Runtime { changes, .. }
                if changes.iter().any(|c| matches!(c, RuntimeChange::MediaDuration(_))))
        })
        .count();
    assert_eq!(runtime, 1);
    assert_eq!(known(&s), durations(&msgs), "the snapshot agrees");
}

#[test]
fn trims_and_play_counts_change_the_playable_length() {
    let fs = FakeFs::new();
    let mut s = shows(1, &fs);
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio {
            start_time,
            end_time,
            ..
        } = k
        {
            *start_time = 0.125;
            *end_time = Some(0.625);
        }
    });
    assert_eq!(durations(&msgs), vec![lengths(1, 1.0, 0.5, Some(0.5))]);
    // Played three times: the duration triples, one pass does not change.
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio {
            last_slice_play_count,
            ..
        } = k
        {
            *last_slice_play_count = 3.into();
        }
    });
    assert_eq!(durations(&msgs), vec![lengths(1, 1.0, 0.5, Some(1.5))]);
    // Looping until devamped has no duration.
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio {
            last_slice_play_count,
            ..
        } = k
        {
            *last_slice_play_count = 0.into();
        }
    });
    assert_eq!(durations(&msgs), vec![lengths(1, 1.0, 0.5, None)]);
    // An edit that does not touch the lengths (a level) sends none.
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio { preload, .. } = k {
            *preload = !*preload;
        }
    });
    assert!(durations(&msgs).is_empty(), "{msgs:?}");
    assert_eq!(known(&s), vec![lengths(1, 1.0, 0.5, None)]);
}

#[test]
fn a_cue_pointed_at_another_file_gets_that_files_lengths() {
    // What a relink does to a cue: its media is changed in one edit.
    let fs = FakeFs::new();
    let mut s = shows(2, &fs);
    let long = PathBuf::from("/show/sounds/long.wav");
    fs.put(&long, 1);
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio { media, .. } = k {
            *media = Some(MediaRef::new(long.to_str().unwrap()));
        }
    });
    // Never the old file's length: either cleared first or the new one straight away; the
    // last word is the new file's.
    let told = durations(&msgs);
    assert_eq!(
        told.last(),
        Some(&lengths(1, 2.0, 2.0, Some(2.0))),
        "{told:?}"
    );
    assert!(told.iter().all(|d| d.cue == id(1) && d.file != Some(1.0)));
    assert_eq!(
        known(&s),
        vec![
            lengths(1, 2.0, 2.0, Some(2.0)),
            lengths(2, 1.0, 1.0, Some(1.0))
        ]
    );
}

#[test]
fn a_file_that_goes_missing_clears_its_cues_lengths() {
    let fs = FakeFs::new();
    let mut s = shows(2, &fs);
    fs.remove(sound(0));
    assert!(s.watch_pass());
    assert_eq!(durations(&s.take_outbound()), vec![unknown(1)]);
    assert_eq!(known(&s), vec![lengths(2, 1.0, 1.0, Some(1.0))]);
    // A cue whose file is removed from it (no media) is cleared too.
    let msgs = edit_kind(&mut s, 2, |k| {
        if let CueKind::Audio { media, .. } = k {
            *media = None;
        }
    });
    assert_eq!(durations(&msgs), vec![unknown(2)]);
    assert!(known(&s).is_empty());
}

#[test]
fn a_removed_cues_lengths_are_withdrawn() {
    let fs = FakeFs::new();
    let mut s = shows(2, &fs);
    let request = s.request_id();
    let mut msgs = s.send(ClientMessage::Command {
        id: request,
        command: Box::new(Command::RemoveCue { id: id(1) }),
        coalesce: None,
    });
    s.run(BLOCK);
    msgs.extend(s.take_outbound());
    assert_eq!(durations(&msgs), vec![unknown(1)]);
    assert_eq!(known(&s).len(), 1);
    // Undone, it is told again, once the re-added cue's file is probed: the probe answers from
    // a worker thread, so a block's tick may come before it.
    let request = s.request_id();
    let mut msgs = s.send(ClientMessage::Undo { id: request });
    s.settle_media();
    msgs.extend(s.take_outbound());
    assert_eq!(durations(&msgs), vec![lengths(1, 1.0, 1.0, Some(1.0))]);
}

/// The cost pin: in a show of 2,000 audio cues, opening sends no snapshot of its own, and one
/// cue's edit or file change sends one change for that cue, never a whole-show broadcast.
#[test]
fn one_cues_change_in_two_thousand_sends_one_change_and_no_snapshot() {
    let fs = FakeFs::new();
    let ws = workspace(
        (0..2000)
            .map(|n| audio(n as u128 + 1, &sound(n), 0))
            .collect(),
    );
    for n in 0..2000 {
        fs.put(sound(n), 1);
    }
    let c = manual(&ws, &fs);
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    s.settle_media();
    assert!(!s.watch_pass());
    let opening = s.take_outbound();
    let snapshots = |msgs: &[ServerMessage]| {
        msgs.iter()
            .filter(|m| matches!(m, ServerMessage::Snapshot { .. }))
            .count()
    };
    assert_eq!(snapshots(&opening), 0);
    // Every cue told once while the probes answered.
    assert_eq!(durations(&opening).len(), 2000);
    assert_eq!(known(&s).len(), 2000);

    let msgs = edit_kind(&mut s, 7, |k| {
        if let CueKind::Audio { end_time, .. } = k {
            *end_time = Some(0.5);
        }
    });
    assert_eq!(snapshots(&msgs), 0);
    assert_eq!(durations(&msgs), vec![lengths(7, 1.0, 0.5, Some(0.5))]);

    fs.remove(sound(41));
    assert!(s.watch_pass());
    let msgs = s.take_outbound();
    assert_eq!(snapshots(&msgs), 0);
    assert_eq!(durations(&msgs), vec![unknown(42)]);
}

#[test]
fn an_audio_cues_file_format_follows_its_probe() {
    let fs = FakeFs::new();
    let mut s = shows(1, &fs);
    // The probe read no codec: the format is left out, never guessed.
    assert_eq!(known(&s)[0].audio_file, None);
    let wide = PathBuf::from("/show/sounds/wide.wav");
    fs.put(&wide, 1);
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio { media, .. } = k {
            *media = Some(MediaRef::new(wide.to_str().unwrap()));
        }
    });
    let expected = Some(AudioFileFormat {
        codec: "flac".into(),
        channels: 6,
        sample_rate: RATE,
    });
    assert_eq!(
        durations(&msgs).last().map(|d| d.audio_file.clone()),
        Some(expected.clone())
    );
    assert_eq!(known(&s)[0].audio_file, expected);
    // The file going missing withdraws the format with the lengths.
    fs.remove(&wide);
    assert!(s.watch_pass());
    assert_eq!(durations(&s.take_outbound()), vec![unknown(1)]);
}

#[test]
fn a_cue_relinked_to_a_file_with_another_channel_count_is_told_the_new_count() {
    let fs = FakeFs::new();
    let mut s = shows(1, &fs);
    assert_eq!(known(&s)[0].channels, Some(1));
    let wide = PathBuf::from("/show/sounds/wide.wav");
    fs.put(&wide, 1);
    let msgs = edit_kind(&mut s, 1, |k| {
        if let CueKind::Audio { media, .. } = k {
            *media = Some(MediaRef::new(wide.to_str().unwrap()));
        }
    });
    assert_eq!(durations(&msgs).last().map(|d| d.channels), Some(Some(6)));
    assert_eq!(known(&s)[0].channels, Some(6));
    // The file going missing withdraws the count with the lengths.
    fs.remove(&wide);
    assert!(s.watch_pass());
    assert_eq!(durations(&s.take_outbound()), vec![unknown(1)]);
}

#[test]
fn a_probe_claiming_no_channels_is_never_sent_as_a_channel_count() {
    let fs = FakeFs::new();
    let broken = PathBuf::from("/show/sounds/broken.wav");
    fs.put(&broken, 1);
    let ws = workspace(vec![audio(1, &broken, 0)]);
    let c = manual(&ws, &fs);
    let s = show_with(ws, c);
    let told = known(&s);
    assert!(told.iter().all(|d| d.channels.is_none()), "{told:?}");
}

/// A snapshot shares each cue's lengths with the engine that keeps them: thousands of cues are not
/// copied for every client that connects.
#[test]
fn snapshots_share_the_lengths_and_copy_none() {
    let s = shows(3, &FakeFs::new());
    let [one, two] = [(); 2].map(|()| s.control().snapshot().media_durations);
    assert_eq!(one.len(), 3);
    assert!(one.iter().zip(&two).all(|(a, b)| Arc::ptr_eq(a, b)));
}

// ----- the shown lengths of groups -----

const TEN: &str = "/show/sounds/ten.wav";
const FIVE: &str = "/show/sounds/five.wav";

fn ten(n: u128) -> Cue {
    audio(n, Path::new(TEN), 0)
}

fn five(n: u128) -> Cue {
    audio(n, Path::new(FIVE), 0)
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

const PLAYLIST: GroupMode = GroupMode::Playlist {
    loop_: false,
    shuffle: false,
};

fn opened(cues: Vec<Cue>, fs: &FakeFs) -> OfflineShow {
    let ws = workspace(cues);
    fs.put(TEN, 1);
    fs.put(FIVE, 1);
    let c = manual(&ws, fs);
    let mut s = show_with(ws, c);
    assert!(!s.watch_pass(), "the first pass is silent");
    s.take_outbound();
    s
}

/// `(length, post_wait)` of each cue a client that connects now is told of.
type Times = BTreeMap<CueId, (Option<f64>, Option<f64>)>;

fn times(s: &OfflineShow) -> Times {
    let all = s.control().snapshot().shown_times;
    all.iter()
        .map(|t| (t.cue, (t.length, t.post_wait)))
        .collect()
}

fn length(s: &OfflineShow, group: u128) -> Option<f64> {
    times(s).get(&id(group)).and_then(|t| t.0)
}

fn post_waits(s: &OfflineShow, cues: &[u128]) -> Vec<Option<f64>> {
    let all = times(s);
    cues.iter()
        .map(|n| all.get(&id(*n)).and_then(|t| t.1))
        .collect()
}

/// The cues the `shown_times` changes of `msgs` name.
fn told(msgs: &[ServerMessage]) -> Vec<CueId> {
    changes(msgs)
        .into_iter()
        .filter_map(|c| match c {
            RuntimeChange::ShownTimes(t) => Some(t.cue),
            _ => None,
        })
        .collect()
}

/// Sends `message` and gives what came of it, checking that a client that applies the changes
/// to what it had ends with what a new one is told.
fn act(
    s: &mut OfflineShow,
    message: impl FnOnce(RequestId) -> ClientMessage,
) -> Vec<ServerMessage> {
    let mut held = times(s);
    let request = s.request_id();
    let mut msgs = s.send(message(request));
    assert!(msgs.iter().any(|m| matches!(
        m,
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    )));
    s.settle_media();
    msgs.extend(s.take_outbound());
    for change in changes(&msgs) {
        if let RuntimeChange::ShownTimes(t) = change {
            if t.length.is_none() && t.post_wait.is_none() {
                held.remove(&t.cue);
            } else {
                held.insert(t.cue, (t.length, t.post_wait));
            }
        }
    }
    assert_eq!(held, times(s), "what a client holds");
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
    msgs
}

fn command(s: &mut OfflineShow, command: Command) -> Vec<ServerMessage> {
    act(s, |id| ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    })
}

fn set(s: &mut OfflineShow, cue: u128, property: CueProperty) -> Vec<ServerMessage> {
    command(
        s,
        Command::SetCueProperty {
            id: id(cue),
            property,
        },
    )
}

fn add(s: &mut OfflineShow, group: u128, index: usize, cue: Cue) {
    let at = Position {
        list: list_id(),
        parent: Some(id(group)),
        index,
    };
    command(
        s,
        Command::AddCue {
            at,
            cue,
            auto_number: false,
        },
    );
}

fn crossfade(seconds: f64) -> CueProperty {
    let value = PlaylistCrossfade {
        on: true,
        duration: seconds,
        ..Default::default()
    };
    CueProperty::Crossfade { value }
}

#[test]
fn group_modes_show_their_length() {
    let fs = FakeFs::new();
    let modes = [
        (100, GroupMode::StartFirstAndEnter),
        (200, GroupMode::StartFirstAndGoToNext),
        (300, GroupMode::Timeline),
        (400, PLAYLIST),
        (500, GroupMode::StartRandom),
    ];
    let mut cues: Vec<Cue> = modes
        .map(|(n, mode)| group(n, mode, vec![ten(n + 1), five(n + 2)]))
        .into();
    cues.push(group(600, GroupMode::Timeline, Vec::new()));
    let mut s = opened(cues, &fs);
    let at_rest = BTreeMap::from([
        (id(300), (Some(10.0), None)),
        (id(400), (Some(15.0), None)),
        (id(401), (None, Some(10.0))),
        (id(402), (None, Some(0.0))),
        (id(600), (Some(0.0), None)),
    ]);
    assert_eq!(times(&s), at_rest);
    let msgs = set(&mut s, 301, CueProperty::PreWait { value: 3.0 });
    assert_eq!(told(&msgs), [id(300)], "only what changed is sent");
    set(&mut s, 401, CueProperty::PreWait { value: 3.0 });
    assert_eq!((length(&s, 300), length(&s, 400)), (Some(13.0), Some(18.0)));
    // Children's post-waits and continue modes, and the group's own pre-wait, change neither.
    for n in [301, 401] {
        let msgs = set(&mut s, n, CueProperty::PostWait { value: 2.0 });
        assert!(told(&msgs).is_empty(), "{msgs:?}");
        let value = ContinueMode::AutoFollow;
        let msgs = set(&mut s, n, CueProperty::ContinueMode { value });
        assert!(told(&msgs).is_empty(), "{msgs:?}");
    }
    for n in [300, 400] {
        let msgs = set(&mut s, n, CueProperty::PreWait { value: 7.0 });
        assert!(told(&msgs).is_empty(), "{msgs:?}");
    }
}

#[test]
fn crossfade_and_loop_shorten_the_length() {
    let fs = FakeFs::new();
    let mut s = opened(
        vec![group(100, PLAYLIST, vec![ten(1), five(2), five(3)])],
        &fs,
    );
    assert_eq!(length(&s, 100), Some(20.0));
    set(&mut s, 100, crossfade(3.0));
    assert_eq!(length(&s, 100), Some(14.0));
    assert_eq!(
        post_waits(&s, &[1, 2, 3]),
        [Some(7.0), Some(2.0), Some(0.0)]
    );
    let looping = |shuffle| CueProperty::GroupMode {
        value: GroupMode::Playlist {
            loop_: true,
            shuffle,
        },
    };
    set(&mut s, 100, looping(false));
    assert_eq!(length(&s, 100), Some(11.0));
    assert_eq!(post_waits(&s, &[3]), [Some(2.0)]);
    let msgs = set(&mut s, 100, looping(true));
    assert!(told(&msgs).is_empty(), "shuffle changes nothing: {msgs:?}");
    set(&mut s, 100, CueProperty::GroupMode { value: PLAYLIST });
    command(&mut s, Command::RemoveCue { id: id(2) });
    command(&mut s, Command::RemoveCue { id: id(3) });
    assert_eq!(length(&s, 100), Some(10.0), "one child only: its length");
}

#[test]
fn what_counts_in_a_groups_length() {
    let fs = FakeFs::new();
    let mut s = opened(
        vec![
            group(100, GroupMode::Timeline, vec![five(1)]),
            group(200, PLAYLIST, vec![five(2)]),
        ],
        &fs,
    );
    let both = |s: &OfflineShow| (length(s, 100), length(s, 200));
    // A disarmed child: a timeline keeps it, a playlist drops it with its pre-wait.
    for (n, parent) in [(11, 100), (21, 200)] {
        let mut off = ten(n);
        off.armed = false;
        off.pre_wait = 1.0;
        add(&mut s, parent, 1, off);
    }
    assert_eq!(both(&s), (Some(11.0), Some(5.0)));
    // A Memo counts only its pre-wait, a Wait its time.
    for (n, parent) in [(12, 100), (22, 200)] {
        let mut memo = cue(n, CueKind::Memo);
        memo.pre_wait = 2.0;
        add(&mut s, parent, 2, memo);
        add(
            &mut s,
            parent,
            3,
            cue(n + 1, CueKind::Wait { duration: 20.0 }),
        );
    }
    assert_eq!(both(&s), (Some(20.0), Some(27.0)));
    // A trimmed and repeated audio counts what it plays: 7 s three times.
    for (n, parent) in [(14, 100), (24, 200)] {
        let mut trimmed = ten(n);
        if let CueKind::Audio {
            start_time,
            last_slice_play_count,
            ..
        } = &mut trimmed.kind
        {
            *start_time = 3.0;
            *last_slice_play_count = 3.into();
        }
        add(&mut s, parent, 4, trimmed);
    }
    assert_eq!(both(&s), (Some(21.0), Some(48.0)));
    // A missing file counts its pre-wait alone.
    for (n, parent) in [(15, 100), (25, 200)] {
        let mut gone = audio(n, Path::new("/show/sounds/gone.wav"), 0);
        gone.pre_wait = 30.0;
        add(&mut s, parent, 5, gone);
    }
    assert_eq!(both(&s), (Some(30.0), Some(78.0)));
    // A group inside counts its own length, and the groups above follow what is in it.
    add(&mut s, 100, 6, group(16, PLAYLIST, vec![ten(17), ten(18)]));
    add(
        &mut s,
        200,
        6,
        group(26, GroupMode::Timeline, vec![ten(27)]),
    );
    assert_eq!(both(&s), (Some(30.0), Some(88.0)));
    assert_eq!(length(&s, 16), Some(20.0));
    set(&mut s, 17, CueProperty::PreWait { value: 15.0 });
    assert_eq!(both(&s), (Some(35.0), Some(88.0)));
    // A Fade counts its time.
    for (n, parent, target) in [(95, 100, 1), (96, 200, 2)] {
        let none = workspace(Vec::new());
        let mut fade = openlab_core::new_cue(id(n), "fade", &none, None).unwrap();
        if let CueKind::Fade {
            duration,
            target: at,
            levels,
            ..
        } = &mut fade.kind
        {
            (*duration, *at, levels.master_db) = (40.0, Some(id(target)), Some(-6.0));
        }
        add(&mut s, parent, 0, fade);
    }
    assert_eq!(both(&s), (Some(40.0), Some(128.0)));
    // Crossfading: a skipped child (disarmed, too short, broken) adds nothing and takes off no
    // join; a Wait takes off only the join before it.
    let mut off = five(31);
    off.armed = false;
    let children = vec![
        ten(30),
        off,
        cue(32, CueKind::Memo),
        cue(33, CueKind::Wait { duration: 4.0 }),
        five(34),
    ];
    let mut s = opened(vec![group(300, PLAYLIST, children)], &fs);
    set(&mut s, 300, crossfade(3.0));
    assert_eq!(length(&s, 300), Some(16.0), "10 + 4 + 5, less one join");
    assert_eq!(
        post_waits(&s, &[30, 31, 32, 33, 34]),
        [Some(7.0), Some(0.0), Some(0.0), Some(4.0), Some(0.0)]
    );
    // Never below zero.
    let memos = (0..3).map(|n| cue(41 + n, CueKind::Memo)).collect();
    let mut s = opened(vec![group(400, PLAYLIST, memos)], &fs);
    set(&mut s, 400, crossfade(3.0));
    assert_eq!(length(&s, 400), Some(0.0));
}

#[test]
fn an_unknown_or_endless_child() {
    let fs = FakeFs::new();
    let endless = |n| with_slices(ten(n), &[], 0);
    // A Mic cue with no duration runs until it is stopped.
    let mic = |n| crate::mic::mic(n, Some(1), 2, 1);
    let random = |n| group(n, GroupMode::StartRandom, vec![five(n + 1)]);
    let first = |n| group(n, GroupMode::StartFirstAndEnter, vec![five(n + 1)]);
    let mut cues = Vec::new();
    let mut lists = Vec::new();
    for (n, kid) in [
        (100, endless(101)),
        (200, mic(201)),
        (300, random(301)),
        (400, first(401)),
    ] {
        lists.push(n);
        cues.push(group(n, PLAYLIST, vec![five(n + 50), kid]));
    }
    cues.push(group(
        500,
        GroupMode::Timeline,
        vec![five(550), endless(501), mic(502), random(503)],
    ));
    let mut ws = workspace(cues);
    ws.input_patches = vec![crate::mic::input_patch(1, crate::mic::DEVICE)];
    fs.put(TEN, 1);
    fs.put(FIVE, 1);
    let c = manual(&ws, &fs);
    let s = show_with(ws, c);
    for n in lists {
        assert_eq!(length(&s, n), Some(0.0), "playlist {n}");
        assert_eq!(post_waits(&s, &[n + 50, n + 1]), [Some(5.0), Some(0.0)]);
    }
    // One pass of the loop, ten seconds; the others are not counted.
    assert_eq!(length(&s, 500), Some(10.0));
    assert_eq!(length(&s, 301), None);
    assert_eq!(length(&s, 401), None);
    // So does a still: seen with a stage host, without which a picture cannot play.
    let still = |n| {
        let kind = serde_json::json!({
            "type": "video", "media": file("png", b"x"), "stage": crate::video_effects::stage_id(),
            "duration": null,
        });
        cue(n, serde_json::from_value(kind).unwrap())
    };
    let waits = |n| cue(n, CueKind::Wait { duration: 10.0 });
    let cues = vec![
        group(600, PLAYLIST, vec![waits(601), still(602)]),
        group(700, GroupMode::Timeline, vec![waits(701), still(702)]),
    ];
    let mut rig = crate::video_effects::Rig::new(cues, false);
    rig.s.settle_media();
    assert_eq!(rig.s.control().snapshot().problems, []);
    assert_eq!(length(&rig.s, 600), Some(0.0));
    assert_eq!(length(&rig.s, 700), Some(10.0));
}

#[test]
fn the_length_follows_edits_undo_and_late_files() {
    let fs = FakeFs::new();
    let inner = group(200, PLAYLIST, vec![ten(1), five(2)]);
    let outer = group(100, GroupMode::Timeline, vec![inner]);
    let mut s = opened(vec![group(50, PLAYLIST, vec![outer])], &fs);
    let all = |s: &OfflineShow| [length(s, 200), length(s, 100), length(s, 50)];
    assert_eq!(all(&s), [Some(15.0); 3]);
    let trim = |value| CueProperty::KindFields {
        value: serde_json::Map::from_iter([("start_time".to_owned(), value)]),
    };
    let steps: [(u128, CueProperty, f64); 5] = [
        (1, CueProperty::PreWait { value: 3.0 }, 18.0),
        (1, trim(2.0.into()), 16.0),
        (
            2,
            CueProperty::KindFields {
                value: serde_json::Map::from_iter([("rate".to_owned(), 2.0.into())]),
            },
            13.5,
        ),
        (200, crossfade(1.0), 12.5),
        (
            200,
            CueProperty::GroupMode {
                value: GroupMode::Timeline,
            },
            11.0,
        ),
    ];
    let mut was = 15.0;
    for (cue, property, now) in steps {
        set(&mut s, cue, property);
        assert_eq!(all(&s), [Some(now); 3]);
        act(&mut s, |id| ClientMessage::Undo { id });
        assert_eq!(all(&s), [Some(was); 3], "undone from {now}");
        act(&mut s, |id| ClientMessage::Redo { id });
        assert_eq!(all(&s), [Some(now); 3], "redone to {now}");
        was = now;
    }
    // A child moved out of every group, and back.
    let out = Position {
        list: list_id(),
        parent: None,
        index: 0,
    };
    command(&mut s, Command::ReparentCue { id: id(1), to: out });
    assert_eq!(all(&s), [Some(2.5); 3]);
    assert_eq!(times(&s).get(&id(1)), None, "its own post-wait again");
    act(&mut s, |id| ClientMessage::Undo { id });
    assert_eq!(all(&s), [Some(was); 3]);
    // A whole group removed takes what was told of it and its children with it.
    command(&mut s, Command::RemoveCue { id: id(100) });
    assert_eq!(times(&s), BTreeMap::from([(id(50), (Some(0.0), None))]));
    act(&mut s, |id| ClientMessage::Undo { id });
    assert_eq!(all(&s), [Some(was); 3]);
    // A file that goes missing: its length is gone, the rest counts on.
    fs.remove(FIVE);
    assert!(s.watch_pass());
    s.settle_media();
    assert_eq!(all(&s), [Some(11.0), Some(11.0), Some(11.0)]);
}

#[test]
fn a_playlists_length_appears_once_its_files_are_read() {
    let path = wav(&dc(800, 0.5));
    let children = vec![audio(1, &path, 0), cue(2, CueKind::Wait { duration: 1.0 })];
    let ws = workspace(vec![group(100, PLAYLIST, children)]);
    let config = config(&ws);
    let mut s = OfflineShow::new(ws, mixer_config(), config).unwrap();
    assert_eq!(length(&s, 100), Some(0.0), "not read yet");
    s.take_outbound();
    s.settle_media();
    assert_eq!(told(&s.take_outbound()), [id(1), id(100)]);
    assert_eq!(length(&s, 100), Some(1.1));
}
