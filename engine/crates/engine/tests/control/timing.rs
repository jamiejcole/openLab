// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Control loop on the offline render driver: sample-exact starts, continues, fades, stops
//! (NFR-20, NFR-21, NFR-22).

use crate::common::udp;
use crate::show::*;
use crate::video_effects::{Rig, stage_id, text_cue};
use openlab_audio::RAMP_TOLERANCE;
use openlab_core::protocol::WireWarning;
use openlab_core::protocol::{
    ClientMessage, Outcome, RuntimeChange, ServerMessage, TransportAction, WireCrossfade,
    WireCueState,
};
use openlab_core::protocol::{DocId, RequestId};
use openlab_core::stage_link::ToStage;
use openlab_core::{
    Command, ContinueMode, Cue, CueKind, CueProblem, CueProperty, CueState, FadeCurve, FadeLevels,
    FadeSpec, GroupMode, PictureParam, PictureRamp, PlaylistCrossfade, SecondTrigger,
};
use openlab_engine::control::MAX_WAIT;
use openlab_engine::control::MIN_STALL_WAIT;
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{Inbox, reply_channel};
use openlab_engine::net::{Followed, Mirror, MirrorShow, OscConfig, OscServer, TapSlot};
use openlab_engine::osc::{Osc, OscInput, OverrideSwitch};

#[test]
fn go_starts_audio_exactly_one_block_after_now() {
    let path = wav(&dc(800, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    // Primed while standing by.
    assert_eq!(s.control().primed(), vec![id(1)]);
    s.run(BLOCK * 3);
    let at = go(&mut s);
    assert_eq!(at, s.rendered() + BLOCK);
    s.run(2000);
    let ch0 = s.channel(0);
    assert_eq!(first_nonzero(&ch0), Some(at as usize));
    assert_eq!(last_nonzero(&ch0), Some(at as usize + 799));
    assert!(
        ch0[at as usize..at as usize + 800]
            .iter()
            .all(|&v| v == 0.5)
    );
    assert!(s.channel(1).iter().all(|&v| v == 0.0));
    let msgs = s.take_outbound();
    let st = states(&msgs, id(1));
    assert_eq!(
        st.iter().map(|s| s.0).collect::<Vec<_>>(),
        vec![
            WireCueState::PreWaiting,
            WireCueState::Running,
            WireCueState::Idle
        ]
    );
    assert_eq!(s.stalls(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_group_starts_its_children_on_the_same_sample() {
    let a = wav(&dc(400, 0.25));
    let b = wav(&dc(400, 0.75));
    let group = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![audio(1, &a, 0), audio(2, &b, 1)],
        },
    );
    let mut s = show(workspace(vec![group]));
    s.run(BLOCK);
    let at = go(&mut s) as usize;
    s.run(1000);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    assert_eq!(last_nonzero(&s.channel(0)), last_nonzero(&s.channel(1)));
    assert_eq!(s.stalls(), 0);
}

/// Start Selected on several cues is one `batch`: every cue starts on the same sample
/// (NFR-21), and Stop Selected likewise ends them all on one sample.
#[test]
fn a_batch_starts_and_stops_its_cues_on_the_same_sample() {
    let a = wav(&dc(8000, 0.25));
    let b = wav(&dc(8000, 0.75));
    let mut s = show(workspace(vec![audio(1, &a, 0), audio(2, &b, 1)]));
    s.run(BLOCK * 3 + 17);
    let at = s.now() as usize;
    let starts = [2, 1].map(|n| TransportAction::Start {
        cue: id(n),
        audition: false,
    });
    s.transport(TransportAction::Batch {
        actions: starts.to_vec(),
    });
    s.run(BLOCK * 5 + 3);
    let stops = [1, 2].map(|n| TransportAction::HardStop { cue: id(n) });
    s.transport(TransportAction::Batch {
        actions: stops.to_vec(),
    });
    s.run(BLOCK * 4);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    let end = last_nonzero(&s.channel(0));
    assert!(end.is_some_and(|e| e < at + 8000 - 1), "stopped early");
    assert_eq!(last_nonzero(&s.channel(1)), end);
    for n in [1, 2] {
        assert_eq!(
            s.control().engine().state(id(n)),
            openlab_core::CueState::Idle
        );
    }
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(s.stalls(), 0);
}

/// The contrast the batch exists for: two lone starts handled in different wakes, with the
/// device rendering a block between them (as it does while a client's messages arrive one by
/// one), land a block apart. The offline driver renders nothing between two messages, so
/// without this the batch test above would pass with two lone starts as well.
#[test]
fn lone_starts_handled_in_different_wakes_land_a_block_apart() {
    let a = wav(&dc(8000, 0.25));
    let b = wav(&dc(8000, 0.75));
    let mut s = show(workspace(vec![audio(1, &a, 0), audio(2, &b, 1)]));
    s.run(BLOCK * 3 + 17);
    let at = s.now() as usize;
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    s.run(BLOCK);
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    assert_eq!(first_nonzero(&s.channel(0)), Some(at + BLOCK as usize));
}

/// A cue the batch names that is not in this workspace (deleted meanwhile, or another doc's)
/// gets the `unknown_cue` warning, as a lone `start` does; the others still start together.
#[test]
fn a_batch_with_an_unknown_cue_warns_and_starts_the_rest() {
    let a = wav(&dc(800, 0.5));
    let b = wav(&dc(800, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0), audio(2, &b, 1)]));
    s.run(BLOCK);
    s.take_outbound();
    let at = s.now() as usize;
    let replies = s.transport(TransportAction::Batch {
        actions: [1, 99, 2]
            .map(|n| TransportAction::Start {
                cue: id(n),
                audition: false,
            })
            .to_vec(),
    });
    assert!(
        matches!(
            replies.as_slice(),
            [openlab_core::protocol::ServerMessage::Result {
                outcome: openlab_core::protocol::Outcome::Ok { .. },
                ..
            }]
        ),
        "{replies:?}"
    );
    s.run(1000);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at));
    assert_eq!(
        warnings(&s.take_outbound()),
        vec![WireWarning::UnknownCue { cue: id(99) }]
    );
}

#[test]
fn a_pre_wait_lands_on_its_exact_sample() {
    let path = wav(&dc(200, 0.5));
    let mut c = audio(1, &path, 0);
    // 0.3105 s = 2484 frames: not a multiple of the block.
    c.pre_wait = secs(2484);
    let mut s = show(workspace(vec![c]));
    let at = go(&mut s) as usize;
    s.run(4000);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at + 2484));
    assert_eq!(last_nonzero(&s.channel(0)), Some(at + 2484 + 199));
}

#[test]
fn auto_continue_fires_on_its_exact_sample() {
    let a = wav(&dc(2000, 0.25));
    let b = wav(&dc(200, 0.5));
    let mut c1 = audio(1, &a, 0);
    c1.continue_mode = ContinueMode::AutoContinue;
    c1.post_wait = secs(777);
    let mut s = show(workspace(vec![c1, audio(2, &b, 1)]));
    let at = go(&mut s) as usize;
    s.run(3000);
    assert_eq!(first_nonzero(&s.channel(1)), Some(at + 777));
}

#[test]
fn auto_follow_comes_on_the_exact_end_sample() {
    let a = wav(&dc(500, 0.25));
    let b = wav(&dc(500, 0.5));
    let c = wav(&dc(500, 0.75));
    let mut c1 = audio(1, &a, 0);
    c1.continue_mode = ContinueMode::AutoFollow;
    let mut c2 = audio(2, &b, 1);
    c2.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![c1, c2, audio(3, &c, 0)]));
    let at = go(&mut s) as usize;
    s.run(4000);
    let ch0 = s.channel(0);
    let ch1 = s.channel(1);
    // The engine knows each action's length (`ActionLength`): the next cue starts on the end
    // sample itself, with no gap and no overlap.
    assert_eq!(last_nonzero(&ch0[..at + 600]), Some(at + 499));
    assert_eq!(first_nonzero(&ch1), Some(at + 500));
    assert_eq!(last_nonzero(&ch1), Some(at + 999));
    assert_eq!(
        first_nonzero(&ch0[at + 600..]).map(|i| i + at + 600),
        Some(at + 1000)
    );
    assert_eq!(ch0[at + 1000], 0.75);
    for n in 1..=3 {
        assert_eq!(
            s.control().engine().state(id(n)),
            openlab_core::CueState::Idle
        );
    }
    let msgs = s.take_outbound();
    assert!(
        !warnings(&msgs)
            .iter()
            .any(|w| matches!(w, WireWarning::LateStart { .. }))
    );
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_playlist_moves_on_on_the_exact_end_sample() {
    let a = wav(&dc(700, 0.25));
    let b = wav(&dc(300, 0.5));
    let playlist = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: vec![audio(1, &a, 0), audio(2, &b, 1)],
        },
    );
    let mut s = show(workspace(vec![playlist]));
    let at = go(&mut s) as usize;
    s.run(2000);
    assert_eq!(last_nonzero(&s.channel(0)), Some(at + 699));
    assert_eq!(first_nonzero(&s.channel(1)), Some(at + 700));
}

#[test]
fn auto_follow_after_a_pause_comes_on_the_exact_end_sample() {
    let a = wav(&dc(2000, 0.25));
    let b = wav(&dc(300, 0.5));
    let mut c1 = audio(1, &a, 0);
    c1.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![c1, audio(2, &b, 1)]));
    let at = go(&mut s) as usize;
    s.run(700);
    let p = s.now() as usize;
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(1111);
    let r = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(3000);
    let end = at + 2000 + (r - p);
    assert_eq!(last_nonzero(&s.channel(0)), Some(end - 1));
    assert_eq!(first_nonzero(&s.channel(1)), Some(end));
}

#[test]
fn auto_follow_after_a_devamp_comes_on_the_exact_end_sample() {
    // Intro 400, loop 400..1200 until devamped, outro 1200..1600.
    let a = wav(&dc(1600, 0.25));
    let b = wav(&dc(300, 0.5));
    let mut c1 = with_slices(audio(1, &a, 0), &[(secs(400), 1), (secs(1200), 0)], 1);
    c1.continue_mode = ContinueMode::AutoFollow;
    let devamp = cue(
        3,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = show(workspace(vec![c1, audio(2, &b, 1), devamp]));
    go(&mut s);
    s.run(3000);
    start(&mut s, 3);
    s.run(4000);
    let end = last_nonzero(&s.channel(0)).unwrap() + 1;
    assert_eq!(first_nonzero(&s.channel(1)), Some(end));
}

#[test]
fn a_late_tick_starts_late_and_keeps_the_later_schedule() {
    let a = wav(&dc(4000, 0.25));
    let b = wav(&dc(300, 0.5));
    let mut c1 = audio(1, &a, 0);
    c1.pre_wait = secs(1000);
    c1.continue_mode = ContinueMode::AutoContinue;
    c1.post_wait = secs(2000);
    let mut s = show(workspace(vec![c1, audio(2, &b, 1)]));
    let at = go(&mut s) as usize;
    // The control thread is held off past the pre-wait's end.
    s.render_only(1000 + 300);
    s.run(BLOCK * 3);
    let ch0 = s.channel(0);
    let started = first_nonzero(&ch0).unwrap();
    assert!(started > at + 1000, "{started}");
    assert!(
        warnings(&s.take_outbound())
            .iter()
            .any(|w| matches!(w, WireWarning::LateStart { .. }))
    );
    // The auto-continue counts from the action's deadline, not from the late start.
    s.run(3000);
    assert_eq!(first_nonzero(&s.channel(1)), Some(at + 1000 + 2000));
}

#[test]
fn a_fade_cue_ramps_a_running_voice() {
    let a = wav(&dc(8000, 1.0));
    let fade = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: secs(800),
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(20.0 * 0.5f64.log10()),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: false,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    );
    let mut s = show(workspace(vec![audio(1, &a, 0), fade]));
    go(&mut s);
    s.run(1000);
    let tf = go(&mut s) as usize;
    s.run(2000);
    let ch0 = s.channel(0);
    assert_eq!(ch0[tf - 1], 1.0);
    let half = 0.5f64.powf(1.0);
    let target = openlab_core::db_to_gain(20.0 * half.log10());
    let mid = ch0[tf + 400];
    assert!((mid - (1.0 + target) / 2.0).abs() < 1e-4, "{mid}");
    for &v in &ch0[tf + 800..tf + 1500] {
        assert!(
            f64::from((v - target).abs()) <= f64::from(target) * RAMP_TOLERANCE * 4.0,
            "{v}"
        );
    }
}

#[test]
fn stop_with_fade_fades_out_and_ends_on_time() {
    let a = wav(&dc(8000, 1.0));
    let mut s = show(workspace(vec![audio(1, &a, 0)]));
    go(&mut s);
    s.run(1000);
    s.take_outbound();
    let ts = s.now() as usize;
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: Some(FadeSpec {
            duration: secs(800),
            curve: FadeCurve::Linear,
        }),
    });
    s.run(1200);
    let ch0 = s.channel(0);
    assert_eq!(ch0[ts - 1], 1.0);
    assert!((ch0[ts + 400] - 0.5).abs() < 1e-3);
    assert!(ch0[ts + 800..].iter().all(|&v| v == 0.0));
    let st: Vec<_> = states(&s.take_outbound(), id(1))
        .into_iter()
        .map(|s| s.0)
        .collect();
    assert_eq!(st, vec![WireCueState::Stopping, WireCueState::Idle]);
    run_until_idle(&mut s, id(1), 1000);
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn panic_fades_everything_out_together() {
    let a = wav(&dc(16000, 1.0));
    let b = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0), audio(2, &b, 1)]));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(1000);
    let tp = s.now() as usize;
    s.transport(TransportAction::PANIC);
    // panic_duration 0.1 s = 800 frames.
    s.run(1500);
    for ch in 0..2 {
        let x = s.channel(ch);
        assert!(x[tp - 1] > 0.0);
        assert!(x[tp + 400] > 0.0 && x[tp + 400] < x[tp - 1]);
        assert!(x[tp + 800..].iter().all(|&v| v == 0.0), "channel {ch}");
    }
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().cue_states().count(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_second_panic_during_the_fade_cuts_every_output_to_silence() {
    // PB-03 (QLab: Esc twice is a hard stop): the second press, well inside the 800-frame
    // fade, silences both outputs from the sample it is carried out on.
    let a = wav(&dc(16000, 1.0));
    let b = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0), audio(2, &b, 1)]));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(1000);
    let tp = s.now() as usize;
    s.transport(TransportAction::PANIC);
    s.run(200);
    let t2 = s.now() as usize;
    s.transport(TransportAction::PANIC);
    s.run(1500);
    for ch in 0..2 {
        let x = s.channel(ch);
        let cut = x.iter().rposition(|&v| v != 0.0).unwrap() + 1;
        // Still fading when pressed, silent from the second press's sample on: well before
        // the first panic's end.
        assert!(x[t2 - 1] > 0.0, "channel {ch}");
        assert!(
            cut <= t2 + BLOCK as usize,
            "channel {ch}: sound until {cut}, pressed at {t2}"
        );
        assert!(cut < tp + 800);
    }
    assert_eq!(s.control().engine().cue_states().count(), 0);
    assert_eq!(s.control().engine().panic_end(), None);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn reset_all_silences_every_output_at_once_and_rewinds_the_playhead() {
    let a = wav(&dc(16000, 1.0));
    let b = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![
        audio(1, &a, 0),
        audio(2, &b, 1),
        audio(3, &b, 0),
    ]));
    go(&mut s);
    go(&mut s);
    s.run(1000);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(3)));
    // Mid panic fade, so the reset also proves it ends the fade at once.
    s.transport(TransportAction::PANIC);
    s.run(100);
    let at = s.now() as usize;
    s.transport(TransportAction::ResetAll);
    s.run(1500);
    for ch in 0..2 {
        let x = s.channel(ch);
        assert!(x[at - 1] > 0.0, "channel {ch}");
        let cut = x.iter().rposition(|&v| v != 0.0).unwrap() + 1;
        assert!(
            cut <= at + BLOCK as usize,
            "channel {ch}: sound until {cut}, reset at {at}"
        );
    }
    assert_eq!(s.control().engine().cue_states().count(), 0);
    assert_eq!(s.control().engine().panic_end(), None);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(1)));
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn after_reset_all_the_playhead_cue_is_primed_again_and_go_starts_on_time() {
    // Regression: the playhead move re-checked the primes while the stopped voice still
    // existed, and nothing re-checked once it was gone, so the GO after a reset read the
    // file cold (late on a slow disk).
    let path = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]));
    go(&mut s);
    s.run(1000);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(2)));
    s.transport(TransportAction::ResetAll);
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(1)));
    assert!(
        s.control().primed().contains(&id(1)),
        "the cue standing by is primed again: {:?}",
        s.control().primed()
    );
    let hits = s.control().prime_hits();
    let at = go(&mut s);
    assert_eq!(at, s.rendered() + BLOCK);
    assert_eq!(s.control().prime_hits(), hits + 1, "GO used the prime");
    s.run(2000);
    let ch0 = s.channel(0);
    assert_eq!(ch0[at as usize - 1], 0.0);
    assert_eq!(ch0[at as usize], 0.5, "starts on its sample");
}

#[test]
fn a_stopped_cue_set_as_playhead_is_primed_again() {
    // The same gap on Stop All then Set Playhead back to the stopped cue.
    let path = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]));
    go(&mut s);
    s.run(1000);
    s.transport(TransportAction::StopAll);
    s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(1)),
    });
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 0);
    assert!(s.control().primed().contains(&id(1)));
    let hits = s.control().prime_hits();
    go(&mut s);
    assert_eq!(s.control().prime_hits(), hits + 1, "GO used the prime");
}

#[test]
fn pause_and_resume_keep_the_position() {
    let path = wav(&ramp(6000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let t0 = go(&mut s) as usize;
    s.run(1000);
    let p = s.now() as usize;
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(1500);
    let r = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    let end = run_until_idle(&mut s, id(1), 10_000) as usize;
    s.run(BLOCK * 4);
    let ch0 = s.channel(0);
    let ramp = ramp(6000);
    // Before the pause: the file from its first frame.
    assert_eq!(ch0[t0..p], ramp[..p - t0]);
    // Paused (after the 5 ms = 40 frame declick): silence.
    assert!(ch0[p + 40..r].iter().all(|&v| v == 0.0));
    // After the resume's declick: exactly where it paused.
    let k = p - t0;
    assert_eq!(ch0[r + 40..r + 1000], ramp[k + 40..k + 1000]);
    // It ends 6000 frames of play after its start, the pause added.
    assert_eq!(last_nonzero(&ch0), Some(t0 + 6000 + (r - p) - 1));
    // The engine knew the end in advance: it completed the cue on it, ahead of the render.
    assert!(end <= t0 + 6000 + (r - p));
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn load_to_time_starts_part_way_in() {
    let path = wav(&ramp(4000));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.transport(TransportAction::Load {
        cue: id(1),
        at: secs(1000),
    });
    s.run(BLOCK * 2);
    let at = start(&mut s, 1) as usize;
    s.run(4000);
    let ch0 = s.channel(0);
    let ramp = ramp(4000);
    assert_eq!(first_nonzero(&ch0), Some(at));
    assert_eq!(ch0[at..at + 3000], ramp[1000..]);
    assert_eq!(last_nonzero(&ch0), Some(at + 2999));
}

/// Flow: a Load cue with a negative time loads its Audio target that long before its end, from
/// the plan's real length (QLab 5.6.5 measured). A target with a pre-wait is loaded inside its
/// action, so its start plays at once with no pre-wait; a target that loops forever counts
/// back from one pass (QLab 5.6.5 measured).
#[test]
fn a_load_cue_with_a_negative_time_plays_an_audio_target_from_before_its_end() {
    let path = wav(&ramp(4000));
    for (pre_wait, play_count) in [(0.0, 1), (secs(1000), 1), (0.0, 0)] {
        let case = format!("pre-wait {pre_wait}, play count {play_count}");
        let mut target = audio(2, &path, 0);
        target.pre_wait = pre_wait;
        if let CueKind::Audio {
            last_slice_play_count,
            ..
        } = &mut target.kind
        {
            *last_slice_play_count = play_count.into();
        }
        let load = cue(
            1,
            CueKind::Load {
                target: Some(id(2)),
                load_to_time: -secs(1000),
            },
        );
        let mut s = show(workspace(vec![load, target]));
        start(&mut s, 1);
        s.run(BLOCK * 2);
        assert_eq!(
            s.control().engine().state(id(2)),
            openlab_core::CueState::Loaded,
            "{case}"
        );
        let at = start(&mut s, 2) as usize;
        s.run(3000);
        let ch0 = s.channel(0);
        let ramp = ramp(4000);
        // The last second of the ramp, at once: not from the top, no pre-wait.
        assert_eq!(first_nonzero(&ch0), Some(at), "{case}");
        assert_eq!(ch0[at..at + 1000], ramp[3000..], "{case}");
        if play_count == 0 {
            // Looping forever: the next pass follows from the top.
            assert_eq!(ch0[at + 1000..at + 2000], ramp[..1000], "{case}");
        } else {
            assert_eq!(last_nonzero(&ch0), Some(at + 999), "{case}");
        }
    }
}

/// A load past the end of an audio cue's length loads it to its end (QLab 5), and the rest of
/// the time carries into the cue it auto-follows into. Starting it plays nothing and ends on its
/// start sample, so its successor starts on that sample too, from its loaded point, with no
/// `late_start` warning.
#[test]
fn load_past_the_end_starts_the_successor_on_time() {
    let a = wav(&dc(500, 0.25));
    let b = wav(&dc(500, 0.5));
    let mut c1 = audio(1, &a, 0);
    c1.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![c1, audio(2, &b, 1)]));
    // 700 frames: cue 1's 500 and 200 into cue 2.
    s.transport(TransportAction::Load {
        cue: id(1),
        at: secs(700),
    });
    s.run(BLOCK * 2);
    // Loaded, not complete: nothing has played and nothing followed.
    for n in [1, 2] {
        assert_eq!(
            s.control().engine().state(id(n)),
            openlab_core::CueState::Loaded
        );
    }
    let at = start(&mut s, 1) as usize;
    s.run(4000);
    let ch0 = s.channel(0);
    let ch1 = s.channel(1);
    assert_eq!(first_nonzero(&ch0), None);
    assert_eq!(first_nonzero(&ch1), Some(at));
    assert_eq!(
        last_nonzero(&ch1),
        Some(at + 299),
        "the last 300 frames of cue 2"
    );
    let msgs = s.take_outbound();
    assert!(
        !warnings(&msgs)
            .iter()
            .any(|w| matches!(w, WireWarning::LateStart { .. })),
        "{:?}",
        warnings(&msgs)
    );
    assert_eq!(s.control().live_voices(), 0);
}

/// The `wait_hint` the loop would sleep for before each of `ticks` ticks while the device renders
/// nothing (a stall, before the watchdog declares a loss). Sleeping is virtual: only counted.
fn hints_while_frozen(
    s: &mut openlab_engine::control::offline::OfflineShow,
    ticks: usize,
) -> Vec<std::time::Duration> {
    (0..ticks)
        .map(|_| {
            let hint = s.control().wait_hint();
            s.tick();
            hint
        })
        .collect()
}

/// A deadline one frame outside the window gives a one-frame `wait_hint`. With sample
/// time frozen it never comes into the window, so the loop used to wake every frame (125 us at
/// 8 kHz, 21 us at 48 kHz), ticking at full cost for as long as the stall lasts (up to 3 s).
#[test]
fn a_frozen_sample_clock_does_not_spin_the_loop() {
    let path = wav(&dc(200, 0.5));
    let mut c = audio(1, &path, 0);
    c.pre_wait = secs(BLOCK);
    let mut s = show(workspace(vec![c]));
    s.run(BLOCK * 3);
    go(&mut s);
    let frame = std::time::Duration::from_secs(1) / RATE;
    // Time advances: the hint is the exact distance (no added latency on the normal path).
    assert_eq!(s.control().wait_hint(), frame);
    let hints = hints_while_frozen(&mut s, 3000);
    // The first wake after a tick that saw progress may be short; every later one waits at
    // least the floor, so 3000 ticks of a stall cost at least 3000 ms of waiting.
    let waited: std::time::Duration = hints.iter().sum();
    assert!(
        hints[1..].iter().all(|h| *h >= MIN_STALL_WAIT),
        "a hint under the floor"
    );
    assert!(
        waited >= std::time::Duration::from_millis(2999),
        "{waited:?}"
    );
    // Rendering resumes: the tick sees progress again.
    let before = s.rendered();
    s.step();
    assert!(s.rendered() > before);
}

/// A stall with nothing due waits the full bound.
#[test]
fn an_idle_stalled_loop_waits_the_full_bound() {
    let mut s = show(workspace(vec![]));
    s.run(BLOCK);
    let hints = hints_while_frozen(&mut s, 5);
    assert!(hints.iter().all(|h| *h == MAX_WAIT));
}

/// The floor is a quarter block at most: a small device block (here 16 frames = 2 ms) gets a
/// floor under 1 ms, and a deadline entering the window is still started on its sample.
#[test]
fn a_small_block_keeps_its_floor_below_the_window() {
    use openlab_engine::control::stall_floor;
    assert_eq!(stall_floor(64, 8000), std::time::Duration::from_millis(1));
    assert_eq!(
        stall_floor(64, 48000),
        std::time::Duration::from_secs_f64(64.0 / 48000.0 / 4.0)
    );
    let path = wav(&dc(200, 0.5));
    let mut c = audio(1, &path, 0);
    c.pre_wait = secs(1000);
    let ws = workspace(vec![c]);
    let mut cfg = config(&ws);
    cfg.block_frames = 16;
    let mut s = show_with(ws, cfg);
    let at = go(&mut s) as usize;
    s.run(2000);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at + 1000));
}

/// GO as OSC `/go` or a socket message reaches the control loop (the same transport action): with a
/// half-second double-GO interval, GOs a second apart each start the next cue and none is ignored;
/// the log's limit of five trigger lines per source per ten seconds changes nothing about that.
#[test]
fn goes_a_second_apart_each_start_the_next_cue_and_two_close_together_are_one() {
    let path = wav(&dc(100, 0.5));
    let mut ws = workspace((1..=5).map(|n| audio(n, &path, 0)).collect());
    ws.settings.min_go_interval = 0.5;
    let mut s = show(ws);
    s.run(BLOCK);
    let _ = s.take_outbound();
    for n in 1..=5u128 {
        go(&mut s);
        s.run(u64::from(RATE));
        let msgs = s.take_outbound();
        assert!(
            states(&msgs, id(n))
                .iter()
                .any(|st| st.0 == WireCueState::Running),
            "GO {n} started cue {n}"
        );
        assert!(
            !warnings(&msgs)
                .iter()
                .any(|w| matches!(w, WireWarning::GoIgnored { .. })),
            "GO {n} is not ignored"
        );
    }

    // Two GOs 0.2 s apart: the second is a double GO and starts nothing.
    let mut ws = workspace((1..=2).map(|n| audio(n, &path, 0)).collect());
    ws.settings.min_go_interval = 0.5;
    let mut s = show(ws);
    s.run(BLOCK);
    let _ = s.take_outbound();
    go(&mut s);
    s.run(u64::from(RATE) / 5);
    go(&mut s);
    s.run(u64::from(RATE));
    let msgs = s.take_outbound();
    assert!(
        warnings(&msgs)
            .iter()
            .any(|w| matches!(w, WireWarning::GoIgnored { .. })),
        "the second GO is ignored"
    );
    assert!(states(&msgs, id(2)).is_empty(), "cue 2 never started");
}

/// One second of samples.
const SEC: u64 = RATE as u64;
/// The time of a new crossfade.
const X: u64 = 3 * SEC;

/// Cue `n`: `seconds` of a constant level.
fn tone(n: u128, seconds: u64, level: f32, out: u32) -> Cue {
    audio(n, &wav(&dc((seconds * SEC) as usize, level)), out)
}

/// Cue 1, a playlist of `children` that crossfade over 3 s, S-curves both ways.
fn blended(loop_: bool, shuffle: bool, children: Vec<Cue>) -> Cue {
    let crossfade = PlaylistCrossfade {
        on: true,
        ..Default::default()
    };
    cue(
        1,
        CueKind::Group {
            crossfade: Box::new(crossfade),
            mode: GroupMode::Playlist { loop_, shuffle },
            children,
        },
    )
}

fn crossfade_mut(playlist: &mut Cue) -> &mut PlaylistCrossfade {
    match &mut playlist.kind {
        CueKind::Group { crossfade, .. } => crossfade,
        _ => panic!("no group"),
    }
}

/// Cue 1 ([`blended`]) of A (10), B (11) and C (12), 10 s each, B on output 1 and the others on 0;
/// cue 2, 2 s of a low level on output 1, follows it.
fn abc(edit: impl FnOnce(&mut Cue)) -> OfflineShow {
    let children = vec![
        tone(10, 10, 0.5, 0),
        tone(11, 10, 0.5, 1),
        tone(12, 10, 0.5, 0),
    ];
    followed(blended(false, false, children), edit)
}

fn followed(mut playlist: Cue, edit: impl FnOnce(&mut Cue)) -> OfflineShow {
    playlist.continue_mode = ContinueMode::AutoFollow;
    edit(&mut playlist);
    let mut s = show(workspace(vec![playlist, tone(2, 2, 0.1, 1)]));
    s.run(4 * BLOCK);
    s
}

/// How far an S-curve of `frames` from `from` is on `t`.
fn s_curve(t: u64, from: u64, frames: u64) -> f64 {
    let p = (t.saturating_sub(from) as f64 / frames as f64).min(1.0);
    (1.0 - (p * std::f64::consts::PI).cos()) / 2.0
}

/// The level of a child of [`abc`] that starts on `at` and plays its 10 s.
fn whole(t: u64, at: u64) -> f64 {
    if !(at..at + 10 * SEC).contains(&t) {
        return 0.0;
    }
    0.5 * s_curve(t, at, X) * (1.0 - s_curve(t, at + 10 * SEC - X, X))
}

/// Output `ch` has `want` on every sample of `on`.
#[track_caller]
fn hears(s: &OfflineShow, ch: usize, on: std::ops::Range<u64>, want: impl Fn(u64) -> f64) {
    let heard = s.channel(ch);
    assert!(
        heard.len() as u64 >= on.end,
        "only {} rendered",
        heard.len()
    );
    for t in on.clone() {
        let (got, want) = (f64::from(heard[t as usize]), want(t));
        assert!(
            (got - want).abs() < 2e-3,
            "output {ch}, {} s after {}: {got}, not {want}",
            secs(t - on.start),
            on.start
        );
    }
}

/// Renders up to sample `t`.
fn until(s: &mut OfflineShow, t: u64) {
    s.run_until(t.saturating_sub(BLOCK));
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

fn is_out(s: &OfflineShow, n: u128) -> bool {
    s.control().engine().is_crossfading_out(id(n))
}

/// The marks the wire gave cue `n`, each state with whether it is crossfading out.
fn marks(msgs: &[ServerMessage], n: u128) -> Vec<(WireCueState, bool)> {
    (changes(msgs).into_iter())
        .filter_map(|c| match c {
            RuntimeChange::CueState {
                cue,
                state,
                crossfade,
                ..
            } if cue == id(n) => Some((state, crossfade == Some(WireCrossfade::Out))),
            _ => None,
        })
        .collect()
}

fn set(s: &mut OfflineShow, n: u128, property: CueProperty) {
    let rid = s.request_id();
    let command = Box::new(Command::SetCueProperty {
        id: id(n),
        property,
    });
    let replies = s.send(ClientMessage::Command {
        id: rid,
        command,
        coalesce: None,
    });
    let ok = |m: &ServerMessage| matches!(m, ServerMessage::Result { outcome, .. } if matches!(outcome, Outcome::Ok(_)));
    assert!(replies.iter().any(ok), "{replies:?}");
}

fn set_time(s: &mut OfflineShow, seconds: f64) {
    let value = PlaylistCrossfade {
        on: true,
        duration: seconds,
        ..Default::default()
    };
    set(s, 1, CueProperty::Crossfade { value });
}

/// Nothing sounds on either output on `on`.
#[track_caller]
fn silent(s: &OfflineShow, on: std::ops::Range<u64>) {
    hears(s, 0, on.clone(), |_| 0.0);
    hears(s, 1, on, |_| 0.0);
}

#[test]
fn crossfade_overlaps_sounds() {
    let mut s = abc(|_| ());
    let at = go(&mut s);
    until(&mut s, at + 7 * SEC - 2 * BLOCK);
    let next = |s: &OfflineShow| s.control().engine().next_in_playlist(id(1));
    assert_eq!(next(&s), Some(id(11)));
    assert!(!is_out(&s, 10));
    s.take_outbound();
    until(&mut s, at + 8 * SEC);
    assert_eq!(
        (state(&s, 10), state(&s, 11)),
        (CueState::Running, CueState::Running)
    );
    assert_eq!((is_out(&s, 10), is_out(&s, 11)), (true, false));
    assert_eq!(next(&s), Some(id(12)));
    let msgs = s.take_outbound();
    assert_eq!(marks(&msgs, 10), [(WireCueState::Running, true)]);
    assert!(marks(&msgs, 11).iter().all(|(_, out)| !out));
    let snapshot = s.control().snapshot();
    let out: Vec<_> = (snapshot.cue_states.iter())
        .filter(|c| c.crossfade.is_some())
        .map(|c| c.cue)
        .collect();
    assert_eq!(out, [id(10)]);
    until(&mut s, at + 10 * SEC + 2 * BLOCK);
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(marks(&s.take_outbound(), 10), [(WireCueState::Idle, false)]);
    until(&mut s, at + 23 * SEC);
    assert!(is_out(&s, 12), "the last one falls too");
    until(&mut s, at + 27 * SEC);
    hears(&s, 0, at - 1..at + 27 * SEC, |t| {
        whole(t, at) + whole(t, at + 14 * SEC)
    });
    // What follows the playlist starts as its 24 s are over.
    hears(&s, 1, at - 1..at + 27 * SEC, |t| {
        let follows = (at + 24 * SEC..at + 26 * SEC).contains(&t);
        whole(t, at + 7 * SEC) + if follows { 0.1 } else { 0.0 }
    });
    assert_eq!(s.stalls(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn each_side_follows_its_own_curve() {
    use openlab_core::{CrossfadeSide, CurvePoint, CurveShape, CurveType};
    let mut s = abc(|p| {
        let crossfade = crossfade_mut(p);
        crossfade.fade_out = CrossfadeSide {
            shape: CurveShape {
                kind: CurveType::Linear,
                ..Default::default()
            },
            start: 1.0 / 3.0,
            end: 1.0,
        };
        crossfade.fade_in.shape = CurveShape {
            kind: CurveType::Custom,
            points: vec![CurvePoint { t: 0.5, v: 0.2 }],
            ..Default::default()
        };
    });
    let at = go(&mut s);
    let join = at + 7 * SEC;
    until(&mut s, join + X + SEC);
    hears(&s, 0, join - SEC..join + X, |t| {
        let gone = t.saturating_sub(join + SEC) as f64 / (2 * SEC) as f64;
        0.5 * (1.0 - gone)
    });
    let shape = openlab_core::RampCurve::of_fade(
        &openlab_core::FadeCueCurve {
            audio_domain: openlab_core::AudioDomain::Linear,
            rising: crossfade_of(&s).fade_in.shape.clone(),
            falling: crossfade_of(&s).fade_in.shape.clone(),
        },
        openlab_core::AudioDomain::Linear,
        -60.0,
    );
    hears(&s, 1, join..join + X, |t| {
        0.5 * f64::from(shape.gain(0.0, 1.0, t - join, X))
    });
    // Drawn down by its point: at half the time 0.35 of the way up (a curve passes near its points).
    let half = f64::from(s.channel(1)[(join + X / 2) as usize]);
    assert!((half - 0.5 * 0.35).abs() < 2e-3, "{half}");
}

fn crossfade_of(s: &OfflineShow) -> PlaylistCrossfade {
    match &s.control().workspace().find_cue(id(1)).unwrap().kind {
        CueKind::Group { crossfade, .. } => (**crossfade).clone(),
        _ => panic!("no group"),
    }
}

/// [`abc`] with A looping for ever, moved by `by`: 20 s in.
fn by_hand(by: SecondTrigger) -> (OfflineShow, u64) {
    let mut s = abc(|p| {
        p.second_trigger = by;
        if let CueKind::Group { children, .. } = &mut p.kind {
            children[0] = with_slices(children[0].clone(), &[], 0);
        }
    });
    let at = go(&mut s);
    until(&mut s, at + 20 * SEC);
    assert_eq!(state(&s, 10), CueState::Running);
    assert!(!is_out(&s, 10));
    let now = start(&mut s, 1);
    (s, now)
}

#[test]
fn next_by_hand_crossfades() {
    let (mut s, now) = by_hand(SecondTrigger::PlayNext);
    until(&mut s, now + SEC);
    assert_eq!((is_out(&s, 10), is_out(&s, 11)), (true, false));
    assert_eq!(state(&s, 12), CueState::Idle, "one trigger, one child");
    until(&mut s, now + X + 2 * BLOCK);
    assert_eq!(state(&s, 10), CueState::Idle);
    // A never comes back; C comes X before the end of B.
    until(&mut s, now + 12 * SEC);
    hears(&s, 0, now - SEC..now + 12 * SEC, |t| {
        0.5 * (1.0 - s_curve(t, now, X)) + whole(t, now + 7 * SEC)
    });
    hears(&s, 1, now - SEC..now + 12 * SEC, |t| whole(t, now));
    assert_eq!(s.control().live_voices(), 1);
}

#[test]
fn next_again_mid_crossfade() {
    let (mut s, first) = by_hand(SecondTrigger::PlayNext);
    until(&mut s, first + SEC);
    let again = start(&mut s, 1);
    until(&mut s, again + BLOCK);
    assert_eq!(
        [is_out(&s, 10), is_out(&s, 11), is_out(&s, 12)],
        [true, true, false]
    );
    until(&mut s, again + 5 * SEC);
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(state(&s, 11), CueState::Idle);
    assert_eq!(state(&s, 12), CueState::Running);
    let reached = 0.5 * s_curve(again, first, X);
    hears(&s, 1, first..again, |t| whole(t, first));
    hears(&s, 1, again..again + 5 * SEC, |t| {
        reached * (1.0 - s_curve(t, again, X))
    });
    hears(&s, 0, first..again + 5 * SEC, |t| {
        0.5 * (1.0 - s_curve(t, first, X)) + whole(t, again)
    });
    assert_eq!(s.control().live_voices(), 1);
}

#[test]
fn previous_by_hand_crossfades() {
    let back = |loop_: bool| {
        abc(|p| {
            p.second_trigger = SecondTrigger::PlayPrevious;
            if let CueKind::Group { mode, .. } = &mut p.kind {
                *mode = GroupMode::Playlist {
                    loop_,
                    shuffle: false,
                };
            }
        })
    };
    let mut s = back(false);
    let at = go(&mut s);
    until(&mut s, at + 12 * SEC);
    let now = start(&mut s, 1);
    until(&mut s, now + 9 * SEC);
    // From its beginning: it is 10 s long again.
    hears(&s, 0, now..now + 7 * SEC, |t| whole(t, now));
    hears(&s, 1, now..now + 7 * SEC, |t| {
        0.5 * (1.0 - s_curve(t, now, X))
    });
    // The first child, and no loop: it falls, nothing arrives, and the list has been stopped.
    let mut s = back(false);
    let at = go(&mut s);
    until(&mut s, at + 5 * SEC);
    let now = start(&mut s, 1);
    until(&mut s, now + SEC);
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(s.control().engine().next_in_playlist(id(1)), None);
    until(&mut s, now + 6 * SEC);
    hears(&s, 0, now..now + 6 * SEC, |t| {
        0.5 * (1.0 - s_curve(t, now, X))
    });
    hears(&s, 1, at..now + 6 * SEC, |_| 0.0);
    assert_eq!(
        (state(&s, 1), state(&s, 2)),
        (CueState::Idle, CueState::Idle)
    );
    // With a loop the last one arrives.
    let mut s = back(true);
    let at = go(&mut s);
    until(&mut s, at + 5 * SEC);
    let now = start(&mut s, 1);
    until(&mut s, now + 5 * SEC);
    assert_eq!(state(&s, 12), CueState::Running);
    hears(&s, 0, now..now + 5 * SEC, |t| {
        0.5 * (1.0 - s_curve(t, now, X)) + whole(t, now)
    });
}

/// The children of cue 1 in the order they began to run.
fn order(msgs: &[ServerMessage], children: std::ops::Range<u128>) -> Vec<u128> {
    let mut before = std::collections::HashMap::new();
    let mut order = Vec::new();
    for change in changes(msgs) {
        if let RuntimeChange::CueState { cue, state, .. } = change
            && let Some(n) = children.clone().find(|n| id(*n) == cue)
            && before.insert(n, state) != Some(WireCueState::Running)
            && state == WireCueState::Running
        {
            order.push(n);
        }
    }
    order
}

#[test]
fn loop_and_shuffle_crossfade_round_the_end() {
    for shuffle in [false, true] {
        // The two S-curves add up to one: with every child on one output, any join that is late,
        // early or missing is heard as a dip or a bump.
        let children = (10..14).map(|n| tone(n, 7, 0.5, 0)).collect();
        let mut s = show(workspace(vec![blended(true, shuffle, children)]));
        s.run(BLOCK);
        let at = go(&mut s);
        until(&mut s, at + 50 * SEC);
        hears(&s, 0, at..at + 50 * SEC, |t| 0.5 * s_curve(t, at, X));
        let order = order(&s.take_outbound(), 10..14);
        assert_eq!(order.len(), 13, "one every 4 s: {order:?}");
        for pass in order.chunks(4).take(3) {
            let mut pass = pass.to_vec();
            pass.sort_unstable();
            assert_eq!(pass, [10, 11, 12, 13], "{order:?}");
        }
        assert!(order.windows(2).all(|w| w[0] != w[1]), "{order:?}");
        assert_eq!(s.control().live_voices(), 2);
    }
    // Alone it follows itself, end to start.
    let mut s = show(workspace(vec![blended(
        true,
        false,
        vec![tone(10, 10, 0.5, 0)],
    )]));
    s.run(BLOCK);
    let at = go(&mut s);
    until(&mut s, at + 30 * SEC);
    hears(&s, 0, at..at + 30 * SEC, |t| {
        whole(t, at) + whole(t, at + 10 * SEC) + whole(t, at + 20 * SEC)
    });
}

#[test]
fn pause_mid_crossfade_holds_both() {
    let mut s = abc(|_| ());
    let at = go(&mut s);
    let join = at + 7 * SEC;
    until(&mut s, join + SEC);
    let paused = s.now();
    s.transport(TransportAction::Pause { cue: id(1) });
    until(&mut s, paused + 20 * SEC);
    assert_eq!(
        [state(&s, 10), state(&s, 11), state(&s, 12)],
        [CueState::Paused, CueState::Paused, CueState::Idle]
    );
    let settled = SEC / 100;
    silent(&s, paused + settled..paused + 20 * SEC);
    let resumed = s.now();
    s.transport(TransportAction::Resume { cue: id(1) });
    until(&mut s, resumed + 17 * SEC);
    // The 2 s left are played from the levels they had, and C comes later by the pause.
    let by = resumed - paused;
    let on = resumed + settled..resumed + 15 * SEC;
    hears(&s, 0, on.clone(), |t| {
        whole(t - by, at) + whole(t - by, at + 14 * SEC)
    });
    hears(&s, 1, on, |t| whole(t - by, join));
}

#[test]
fn panic_and_stop_mid_crossfade() {
    let falling = || {
        let mut s = abc(|_| ());
        let at = go(&mut s);
        until(&mut s, at + 8 * SEC + SEC / 2);
        (s, at)
    };
    let over = |s: &OfflineShow| {
        assert_eq!([1, 2, 10, 11, 12].map(|n| state(s, n)), [CueState::Idle; 5]);
        assert_eq!(s.control().live_voices(), 0);
    };
    // Both end together, smoothly.
    let (mut s, _) = falling();
    let now = s.now();
    s.transport(TransportAction::Panic { over: Some(1.0) });
    until(&mut s, now + SEC / 2);
    assert_eq!(
        (state(&s, 10), state(&s, 11)),
        (CueState::Stopping, CueState::Stopping)
    );
    until(&mut s, now + 20 * SEC);
    for ch in 0..2 {
        let heard = s.channel(ch);
        let end = last_nonzero(&heard).unwrap() as u64;
        assert!(end.abs_diff(now + SEC) < SEC / 10, "output {ch}: {end}");
        assert!(largest_step(&heard[now as usize..]) < 1e-3, "output {ch}");
    }
    over(&s);
    // Twice, and Hard Stop: at once.
    let twice = |s: &mut OfflineShow| {
        s.transport(TransportAction::PANIC);
        s.transport(TransportAction::PANIC);
    };
    let hard = |s: &mut OfflineShow| {
        s.transport(TransportAction::HardStop { cue: id(1) });
    };
    let stop = |s: &mut OfflineShow| {
        s.transport(TransportAction::Stop {
            cue: id(1),
            fade_out: None,
        });
    };
    for at_once in [&twice as &dyn Fn(&mut OfflineShow), &hard, &stop] {
        let (mut s, _) = falling();
        let now = s.now();
        at_once(&mut s);
        until(&mut s, now + 20 * SEC);
        silent(&s, now + SEC / 100..now + 20 * SEC);
        over(&s);
    }
}

#[test]
fn stopping_one_of_the_two() {
    let stopped = |n: u128| {
        let mut s = abc(|_| ());
        let at = go(&mut s);
        until(&mut s, at + 8 * SEC);
        let now = s.now();
        s.transport(TransportAction::Stop {
            cue: id(n),
            fade_out: None,
        });
        until(&mut s, at + 27 * SEC);
        (s, at, now + SEC / 100)
    };
    // The one that leaves: the other goes on, and so does the list.
    let (s, at, after) = stopped(10);
    hears(&s, 0, after..at + 27 * SEC, |t| whole(t, at + 14 * SEC));
    hears(&s, 1, at..at + 24 * SEC, |t| whole(t, at + 7 * SEC));
    assert_eq!(state(&s, 2), CueState::Idle, "2 s from 24 s");
    assert!(f64::from(s.channel(1)[(at + 25 * SEC) as usize]) > 0.05);
    // The one that arrives: the other finishes its fall, and that was the list.
    let (s, at, after) = stopped(11);
    hears(&s, 0, at..at + 27 * SEC, |t| whole(t, at));
    hears(&s, 1, after..at + 27 * SEC, |_| 0.0);
    assert_eq!(
        (state(&s, 1), state(&s, 2)),
        (CueState::Idle, CueState::Idle)
    );
}

#[test]
fn cues_without_levels_in_the_list() {
    let group = cue(
        13,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![tone(14, 8, 0.25, 1)],
        },
    );
    let children = vec![
        tone(10, 10, 0.5, 0),
        cue(12, CueKind::Wait { duration: 5.0 }),
        tone(11, 10, 0.5, 1),
        group,
        tone(15, 10, 0.5, 0),
    ];
    let mut s = followed(blended(false, false, children), |_| ());
    let at = go(&mut s);
    for (second, waits) in [(6, false), (8, true), (11, true)] {
        until(&mut s, at + second * SEC);
        assert_eq!(state(&s, 12) == CueState::Running, waits, "{second} s");
        assert_eq!(state(&s, 11), CueState::Idle, "{second} s");
    }
    until(&mut s, at + 35 * SEC);
    // The wait from 7 s to 12 s, B then, the group 3 s before its end, and C 3 s before the group's.
    hears(&s, 0, at..at + 34 * SEC, |t| {
        whole(t, at) + whole(t, at + 24 * SEC)
    });
    hears(&s, 1, at..at + 34 * SEC, |t| {
        let grouped = (at + 19 * SEC..at + 27 * SEC).contains(&t);
        whole(t, at + 12 * SEC) + if grouped { 0.25 } else { 0.0 }
    });
    let heard = s.channel(1)[(at + 34 * SEC + BLOCK) as usize];
    assert_eq!(heard, 0.1, "what follows starts at its 34 s");
}

#[test]
fn a_child_shorter_than_the_crossfade_is_broken() {
    let short = || {
        let children = vec![
            tone(10, 10, 0.5, 0),
            tone(11, 2, 0.5, 1),
            cue(13, CueKind::Memo),
            tone(12, 10, 0.5, 0),
        ];
        followed(blended(false, false, children), |_| ())
    };
    let broken = |s: &OfflineShow, n: u128| {
        s.control().engine().problems(id(n)) == [CueProblem::ShorterThanCrossfade]
    };
    let mut s = short();
    assert!(broken(&s, 11) && broken(&s, 13) && !broken(&s, 10));
    let at = go(&mut s);
    until(&mut s, at + 11 * SEC);
    // One output: the S-curves add up.
    hears(&s, 0, at..at + 11 * SEC, |t| 0.5 * s_curve(t, at, X));
    hears(&s, 1, at..at + 11 * SEC, |_| 0.0);
    // At 1 s the 2 s are enough; the memo has no length at any.
    let mut s = short();
    set_time(&mut s, 1.0);
    assert!(!broken(&s, 11) && broken(&s, 13));
    let at = go(&mut s);
    until(&mut s, at + 9 * SEC + SEC / 2);
    assert_eq!(state(&s, 11), CueState::Running);
    // Raised while it plays, it has its whole length: it only falls sooner.
    set_time(&mut s, 5.0);
    assert!(broken(&s, 11));
    let ends = at + 11 * SEC;
    until(&mut s, at + 12 * SEC);
    let last = last_nonzero(&s.channel(1)).unwrap() as u64;
    assert!((ends - SEC / 20..ends).contains(&last), "{last}, {ends}");
    assert!(largest_step(&s.channel(1)) < 1e-3);
    assert_eq!(state(&s, 12), CueState::Running);
}

#[test]
fn the_next_file_is_missing_or_late() {
    // Missing: from A to C.
    let children = vec![
        tone(10, 10, 0.5, 0),
        audio(11, &fresh_path("wav"), 1),
        tone(12, 10, 0.5, 0),
    ];
    let mut s = followed(blended(false, false, children), |_| ());
    let at = go(&mut s);
    until(&mut s, at + 12 * SEC);
    hears(&s, 0, at..at + 12 * SEC, |t| 0.5 * s_curve(t, at, X));
    hears(&s, 1, at..at + 12 * SEC, |_| 0.0);
    // Its disk answers a second after the join.
    let slow = wav(&dc(10 * SEC as usize, 0.5));
    let children = vec![
        tone(10, 10, 0.5, 0),
        audio(11, &slow, 1),
        tone(12, 10, 0.5, 0),
    ];
    let ws = workspace(vec![blended(false, false, children)]);
    let mut c = config(&ws);
    c.probe = gated_probe;
    c.probe_clock = ProbeTime::new().clock();
    gate(&slow);
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    assert!(s.wait_for(|c| c.probes_pending() == 1));
    s.run(4 * BLOCK);
    let at = go(&mut s);
    let join = at + 7 * SEC;
    until(&mut s, join + SEC);
    assert_eq!(state(&s, 11), CueState::Running);
    release(&slow);
    s.settle_media();
    until(&mut s, join + X + SEC);
    hears(&s, 0, at..join + X + SEC, |t| whole(t, at));
    let first = first_nonzero(&s.channel(1)).unwrap() as u64;
    assert!(
        (join + SEC..join + SEC + SEC / 4).contains(&first),
        "{first}"
    );
    // Up with the clock, not with its own late start.
    // The rest of the way on the curve, there on time.
    let had = whole(first, join);
    hears(&s, 1, first..join + X + SEC, |t| {
        had + (0.5 - had) * s_curve(t, first, join + X - first)
    });
    let said = notices(&s.take_outbound(), id(11));
    assert!(said.iter().any(|code| code == "cold_start"), "{said:?}");
}

#[test]
fn fades_edits_effects_during_a_crossfade() {
    let mut p = blended(
        false,
        false,
        vec![
            with_effects(tone(10, 10, 0.5, 0), &[echo(1, 4000, 90.0)]),
            tone(11, 10, 0.5, 1),
        ],
    );
    p.continue_mode = ContinueMode::DoNotContinue;
    let db = -12.0_f64;
    let fade = cue(
        3,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(11)),
            duration: 1.0,
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(db),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: false,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    );
    let mut s = show(workspace(vec![p, fade]));
    s.run(BLOCK);
    let at = go(&mut s);
    let join = at + 7 * SEC;
    until(&mut s, join + SEC / 2);
    let faded = start(&mut s, 3);
    until(&mut s, join + SEC);
    let was = f64::from(*s.channel(0).last().unwrap());
    let edited = s.now();
    let levels = openlab_core::CueLevels {
        master_db: -20.0,
        ..match &s.control().workspace().find_cue(id(10)).unwrap().kind {
            CueKind::Audio { levels, .. } => (**levels).clone(),
            _ => panic!("no audio"),
        }
    };
    let value = serde_json::json!({ "levels": levels });
    let value = value.as_object().cloned().unwrap();
    set(&mut s, 10, CueProperty::KindFields { value });
    until(&mut s, edited + SEC / 5);
    // Heard at once under the fall, which goes on and is not ended by it.
    let now = f64::from(*s.channel(0).last().unwrap());
    assert!(now < was / 3.0, "{was} to {now}");
    assert!(is_out(&s, 10) && now > 0.0);
    until(&mut s, join + 6 * SEC);
    silent(&s, 0..at);
    hears(&s, 0, join + X..join + 6 * SEC, |_| 0.0);
    assert_eq!(state(&s, 10), CueState::Idle);
    // B arrives where the fade took it, with no step.
    let there = 0.5 * 10_f64.powf(db / 20.0);
    hears(&s, 1, faded + SEC + BLOCK..join + 6 * SEC, |t| {
        there * s_curve(t, join, X)
    });
    assert!(largest_step(&s.channel(1)) < 1e-3);
}

#[test]
fn load_to_time_into_a_crossfade() {
    let loaded = |seconds: f64| {
        let mut s = abc(|_| ());
        s.run(9 * SEC);
        s.transport(TransportAction::Load {
            cue: id(1),
            at: seconds,
        });
        s.run(4 * BLOCK);
        let at = go(&mut s);
        (s, at)
    };
    let (mut s, at) = loaded(5.0);
    until(&mut s, at + 6 * SEC);
    let start = at - 5 * SEC;
    // From where it was loaded it comes up over the crossfade, and falls for its own end.
    let from = |t: u64, at: u64, start: u64| {
        let falls = 1.0 - s_curve(t, start + 7 * SEC, X);
        0.5 * s_curve(t, at, X) * falls
    };
    hears(&s, 0, at..at + 6 * SEC, |t| from(t, at, start));
    hears(&s, 1, at..at + 6 * SEC, |t| whole(t, start + 7 * SEC));
    // Into the overlap: A has 2 s left to fall in, and B comes at once.
    let (mut s, at) = loaded(8.0);
    until(&mut s, at + 5 * SEC);
    hears(&s, 0, at..at + 5 * SEC, |t| {
        0.5 * s_curve(t, at, X) * (1.0 - s_curve(t, at, 2 * SEC))
    });
    hears(&s, 1, at..at + 5 * SEC, |t| whole(t, at));
    // Past the end: nothing plays, and what follows starts.
    let (mut s, at) = loaded(24.5);
    until(&mut s, at + SEC);
    hears(&s, 0, at..at + SEC, |_| 0.0);
    hears(&s, 1, at..at + SEC, |_| 0.1);
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// Cue `n`: a movie of 4 s and a constant level, on output `out`.
fn film(n: u128, out: u32) -> Cue {
    let sound = include_bytes!("../../../audio/tests/fixtures/level-4s.m4a");
    let path = file("mp4", sound);
    let mut film = crate::video_effects::video_cue(n, &path, serde_json::json!([]));
    let CueKind::Audio { levels, .. } = audio(n, &path, out).kind else {
        panic!("another kind")
    };
    *film.kind.levels_mut().unwrap() = *levels;
    film
}

/// Cue `n`: a still, so many seconds of it if any.
fn still(n: u128, seconds: Option<f64>) -> Cue {
    let kind = serde_json::json!({
        "type": "video", "media": file("png", b"x"), "stage": stage_id(),
        "duration": seconds,
    });
    cue(n, serde_json::from_value(kind).unwrap())
}

/// Cue 1 ([`blended`]) of `children`, which crossfade over 1 s, "next" its second trigger, and
/// cue 2, with a stage host that writes down what it is sent.
fn pictures(children: Vec<Cue>, second: Cue) -> Rig {
    let mut playlist = blended(false, false, children);
    playlist.second_trigger = SecondTrigger::PlayNext;
    crossfade_mut(&mut playlist).duration = 1.0;
    let mut rig = Rig::new(vec![playlist, second], true);
    rig.s.settle_media();
    rig.s.run(4 * BLOCK);
    rig
}

/// One picture as the lines sent of it have it (docs/protocol.md): the stretches it plays, and
/// each `cross` by its sample.
#[derive(Default)]
struct Drawn {
    file: String,
    text: bool,
    played: Vec<std::ops::Range<u64>>,
    crosses: Vec<(u64, PictureRamp, PictureRamp)>,
}

impl Drawn {
    /// Every picture that played, in the order they were loaded.
    fn all(sent: &[ToStage]) -> Vec<Self> {
        let mut all: std::collections::BTreeMap<u64, Self> = Default::default();
        let end = |of: &mut Self, at: u64| {
            if let Some(last) = of.played.last_mut() {
                last.end = last.end.min(at);
            }
        };
        for m in sent {
            match m {
                ToStage::Load {
                    picture,
                    file,
                    text,
                    ..
                } => {
                    let new = Self {
                        file: file.clone(),
                        text: text.is_some(),
                        ..Self::default()
                    };
                    all.insert(*picture, new);
                }
                ToStage::Play { picture, at, .. } => {
                    let of = all.get_mut(picture).unwrap();
                    end(of, *at);
                    of.played.push(*at..u64::MAX);
                }
                ToStage::Pause { picture, at, .. } => end(all.get_mut(picture).unwrap(), *at),
                ToStage::Stop {
                    picture, at, fade, ..
                } => end(all.get_mut(picture).unwrap(), at + fade),
                ToStage::Cross {
                    picture,
                    at,
                    rise,
                    fall,
                } => {
                    let of = all.get_mut(picture).unwrap();
                    of.crosses.retain(|c| c.0 < *at);
                    of.crosses.push((*at, (**rise).clone(), (**fall).clone()));
                }
                _ => {}
            }
        }
        all.retain(|_, d| !d.played.is_empty());
        all.into_values().collect()
    }

    /// What the crossfade leaves of it on sample `t`.
    fn left(&self, t: u64) -> f64 {
        let due = self.crosses.iter().rev().find(|c| c.0 <= t);
        (due.or(self.crosses.first())).map_or(1.0, |(_, rise, fall)| rise.value(t) * fall.value(t))
    }

    fn plays(&self, t: u64) -> bool {
        self.played.iter().any(|p| p.contains(&t))
    }
}

/// A `cross` of each picture goes before its first `play` on every stage host.
#[track_caller]
fn none_plays_uncrossed(sent: &[ToStage]) {
    let mut crossed = Vec::new();
    for m in sent {
        match m {
            ToStage::Cross { picture, .. } => crossed.push(*picture),
            ToStage::Play { picture, at, .. } => {
                assert!(
                    crossed.contains(picture),
                    "picture {picture} played on {at}"
                );
            }
            _ => {}
        }
    }
}

/// Whatever moves a movie of a crossfading playlist, its picture is left what its sound is, on every
/// sample.
#[test]
fn a_movies_picture_and_its_sound_cross_together() {
    type Act = fn(&mut Rig);
    let seek = |rig: &mut Rig, n, position| {
        rig.s.transport(TransportAction::Seek {
            cue: id(n),
            position,
        });
    };
    // Each done so long after GO; A plays to 4 s, B from 3 s.
    let ways: [(&str, Vec<(f64, Act)>); 8] = [
        ("left alone", vec![]),
        (
            "next, and again in the rise",
            vec![
                (1.5, |r| {
                    start(&mut r.s, 1);
                }),
                (1.8, |r| {
                    start(&mut r.s, 1);
                }),
            ],
        ),
        (
            "paused in the crossfade",
            vec![
                (3.4, |r| {
                    r.s.transport(TransportAction::Pause { cue: id(1) });
                }),
                (5.0, |r| {
                    r.s.transport(TransportAction::Resume { cue: id(1) });
                }),
            ],
        ),
        (
            "paused and resumed at once",
            vec![(3.4, |r| {
                r.s.transport(TransportAction::Pause { cue: id(1) });
                r.s.transport(TransportAction::Resume { cue: id(1) });
            })],
        ),
        ("the rising one moved in time", vec![(3.4, |_| ())]),
        ("the falling one moved back", vec![(3.4, |_| ())]),
        ("the last one moved back as it falls", vec![(9.4, |_| ())]),
        (
            "the crossfade switched off",
            vec![(3.4, |r| {
                let value = PlaylistCrossfade::default();
                set(&mut r.s, 1, CueProperty::Crossfade { value });
            })],
        ),
    ];
    for (way, acts) in ways {
        let films = vec![film(10, 0), film(11, 1), film(12, 0)];
        let outs: Vec<(String, usize)> = (films.iter().zip([0, 1, 0]))
            .map(|(c, out)| match &c.kind {
                CueKind::Video { media: Some(m), .. } => (m.as_str().to_owned(), out),
                _ => panic!("no movie"),
            })
            .collect();
        let mut rig = pictures(films, text_cue(2, Default::default()));
        let at = go(&mut rig.s);
        let mut done = Vec::new();
        for (after, act) in acts {
            until(&mut rig.s, at + (after * SEC as f64) as u64);
            done.push(rig.s.now());
            act(&mut rig);
            match way {
                "the rising one moved in time" => seek(&mut rig, 11, 2.0),
                "the falling one moved back" => seek(&mut rig, 10, 1.0),
                "the last one moved back as it falls" => seek(&mut rig, 12, 1.0),
                _ => {}
            }
        }
        until(&mut rig.s, at + 14 * SEC);
        let sent = rig.sent();
        // Switched off, what starts from then on has none.
        if way != "the crossfade switched off" {
            none_plays_uncrossed(&sent);
        }
        let drawn = Drawn::all(&sent);
        let heard = [rig.s.channel(0), rig.s.channel(1)];
        let mut moved = 0;
        for t in at..at + 13 * SEC {
            // Past the declicks of what was done.
            if done.iter().any(|d| (*d..d + SEC / 50).contains(&t)) {
                continue;
            }
            for (out, heard) in heard.iter().enumerate() {
                let seen: f64 = (drawn.iter())
                    .filter(|d| d.plays(t) && outs.contains(&(d.file.clone(), out)))
                    .map(|d| 0.5 * d.left(t))
                    .sum();
                let heard = f64::from(heard[t as usize]);
                moved += u32::from(seen > 0.01 && seen < 0.49);
                assert!(
                    (heard - seen).abs() < 2e-3,
                    "{way}: output {out}, {} s in: heard {heard}, seen {seen}",
                    secs(t - at)
                );
            }
        }
        assert!(moved > 2 * RATE, "{way}: {moved}");
    }
}

/// Pictures without a sound cross on the same samples a sound would, held by a pause; a Fade cue of
/// the opacity goes on beside it, and a new stage host has all of it before it draws. Without a
/// crossfade no `cross` is sent.
#[test]
fn silent_pictures_cross_as_sounds_do() {
    let mut fade = crate::live_levels::master_fade(2, 11, 2 * SEC, 0.0);
    if let CueKind::Fade {
        geometry, levels, ..
    } = &mut fade.kind
    {
        levels.master_db = None;
        (geometry.fade_opacity, geometry.opacity) = (true, 0.5);
    }
    let children = || {
        vec![
            still(10, Some(4.0)),
            still(11, None),
            text_cue(12, Default::default()),
        ]
    };
    let mut rig = pictures(children(), fade.clone());
    let at = go(&mut rig.s);
    // A falls for its end, and B rises.
    until(&mut rig.s, at + 3 * SEC + SEC / 2);
    let paused = rig.s.now();
    rig.s.transport(TransportAction::Pause { cue: id(1) });
    until(&mut rig.s, paused + 5 * SEC);
    let resumed = rig.s.now();
    rig.s.transport(TransportAction::Resume { cue: id(1) });
    until(&mut rig.s, resumed + SEC / 4);
    start(&mut rig.s, 2);
    until(&mut rig.s, resumed + 6 * SEC);
    // Nothing ends B: "next" does.
    let next = start(&mut rig.s, 1);
    until(&mut rig.s, next + SEC / 2);
    let sent = rig.sent();
    none_plays_uncrossed(&sent);
    let [a, b, c] = &Drawn::all(&sent)[..] else {
        panic!("{sent:#?}")
    };
    assert!(c.text);
    let by = resumed - paused;
    // The time a paused run has come to on sample `t`.
    let own = |t: u64| match t {
        _ if t < paused => t,
        _ if t < resumed => paused,
        _ => t - by,
    };
    #[track_caller]
    fn near(got: f64, want: f64, t: u64) {
        assert!((got - want).abs() < 1e-3, "on {t}: {got}, not {want}");
    }
    for t in at..next + 2 * SEC {
        let whole = s_curve(own(t), at, SEC) * (1.0 - s_curve(own(t), at + 3 * SEC, SEC));
        near(a.left(t), whole, t);
        let falls = 1.0 - s_curve(t, next, SEC);
        near(b.left(t), s_curve(own(t), at + 3 * SEC, SEC) * falls, t);
        near(c.left(t), s_curve(t, next, SEC), t);
    }
    assert_eq!(a.played.last().unwrap().end, at + 4 * SEC + by);
    let opacity = |sent: &[ToStage]| {
        sent.iter().any(|m| {
            matches!(m, ToStage::Ramp { param: PictureParam::Opacity, ramp, .. } if ramp.to == 0.5)
        })
    };
    assert!(opacity(&sent));

    // The next stage host is told where both are before it plays them, and takes it from there.
    rig.crash();
    let sent = rig.sent();
    none_plays_uncrossed(&sent);
    assert!(opacity(&sent));
    let [b, c] = &Drawn::all(&sent)[..] else {
        panic!("{sent:#?}")
    };
    for t in rig.s.now()..next + 2 * SEC {
        near(b.left(t), 1.0 - s_curve(t, next, SEC), t);
        near(c.left(t), s_curve(t, next, SEC), t);
    }
    until(&mut rig.s, next + SEC + 2 * BLOCK);
    let sent = rig.sent();
    assert_eq!(Drawn::all(&sent)[0].played.last().unwrap().end, next + SEC);

    let mut rig = pictures(children(), fade);
    let value = PlaylistCrossfade::default();
    set(&mut rig.s, 1, CueProperty::Crossfade { value });
    let at = go(&mut rig.s);
    until(&mut rig.s, at + 5 * SEC);
    let sent = rig.sent();
    assert_eq!(Drawn::all(&sent).len(), 2);
    assert!(!sent.iter().any(|m| matches!(m, ToStage::Cross { .. })));
}

/// However close to a join a playlist is paused, and however soon it is resumed, each picture is left
/// what the time it has played says: held where it is held, going on where it goes on.
#[test]
fn a_pause_near_a_join_holds_the_crossfade_of_a_silent_picture_with_it() {
    // The join is dated inside a block: a start before it is due can be paused.
    let whole = 4 * SEC + 24;
    for (before, sounds) in (0..12).map(|n| (n / 2, n % 2 == 1)) {
        for held in [0, BLOCK, SEC] {
            // A sound that arrives as it is paused holds what is paused with it on its own start.
            let arrives = if sounds {
                film(11, 0)
            } else {
                still(11, Some(secs(whole)))
            };
            let children = vec![still(10, Some(secs(whole))), arrives];
            let mut rig = pictures(children, text_cue(2, Default::default()));
            let at = go(&mut rig.s);
            rig.s.run_until(at + 3 * SEC + BLOCK - before * BLOCK / 2);
            let pause = rig.s.now();
            rig.s.transport(TransportAction::Pause { cue: id(1) });
            rig.s.run(held);
            rig.s.transport(TransportAction::Resume { cue: id(1) });
            until(&mut rig.s, at + 9 * SEC);
            for (n, d) in Drawn::all(&rig.sent()).iter().enumerate() {
                // The movie is 4 s to the sample.
                let whole = if sounds && n == 1 { 4 * SEC } else { whole };
                let mut own = 0;
                for t in d.played[0].start..at + 9 * SEC {
                    let want = s_curve(own, 0, SEC) * (1.0 - s_curve(own, whole - SEC, SEC));
                    assert!(
                        own > whole || (d.left(t) - want).abs() < 1e-3,
                        "paused on {pause} for {held} ({sounds}), picture {n} on {t}: {}, not {want}",
                        d.left(t)
                    );
                    own += u64::from(d.plays(t));
                }
            }
        }
    }
}

/// Pause All as an edit gives another cue a new sound holds a crossfading picture on the sample that
/// sound starts on, later than the pause's own, and its crossfade with it; resumed at once or later.
#[test]
fn a_crossfade_is_held_on_the_sample_its_picture_is() {
    // The new sound comes 0.1 s after the edit, 12.5 blocks.
    for (blocks, held) in (20..32).map(|n| (n / 2, n % 2 * SEC)) {
        let mut rig = pictures(vec![still(10, None)], film(2, 0));
        start(&mut rig.s, 2);
        let at = go(&mut rig.s);
        until(&mut rig.s, at + SEC / 2);
        let fields = serde_json::json!({ "slices": [{ "time": 3.0, "play_count": 0 }] });
        let value = fields.as_object().cloned().unwrap();
        set(&mut rig.s, 2, CueProperty::KindFields { value });
        rig.s.run(blocks * BLOCK);
        rig.s.transport(TransportAction::PauseAll);
        rig.s.run(held);
        rig.s.transport(TransportAction::ResumeAll);
        until(&mut rig.s, at + 3 * SEC);
        let still = |d: &&Drawn| !d.crosses.is_empty();
        let drawn = Drawn::all(&rig.sent());
        let d = drawn.iter().find(still).unwrap();
        let mut own = 0;
        for t in at..at + 3 * SEC {
            let (left, want) = (d.left(t), s_curve(own, 0, SEC));
            assert!(
                (left - want).abs() < 1e-3,
                "paused {blocks} blocks after for {held}, on {t}: {left}, not {want}"
            );
            own += u64::from(d.plays(t));
        }
    }
}

/// A picture whose file is still being read as its cue starts comes up where the clock is, and is
/// told so before it plays.
#[test]
fn a_picture_held_by_its_file_joins_the_rise() {
    let mut rig = pictures(vec![still(10, None)], text_cue(2, Default::default()));
    let path = file("png", b"y");
    gate(&path);
    let value = Some(openlab_core::MediaRef::new(path.to_str().unwrap()));
    set(&mut rig.s, 10, CueProperty::Media { value });
    let at = go(&mut rig.s);
    rig.s.run_unsettled(SEC / 2);
    release(&path);
    rig.s.settle_media();
    rig.s.run(4 * BLOCK);
    let sent = rig.sent();
    none_plays_uncrossed(&sent);
    let [a] = &Drawn::all(&sent)[..] else {
        panic!("{sent:#?}")
    };
    let first = a.played[0].start;
    assert!(first >= at + SEC / 2, "{first}");
    assert!((a.left(first) - s_curve(first, at, SEC)).abs() < 1e-6);
}

/// `address` as a remote sends it: decoded and judged by the OSC side against its copy of the show,
/// and what comes of it given to the engine. The values answered; `Err` for an error reply.
fn say(
    s: &mut OfflineShow,
    address: &str,
    args: &[rosc::OscType],
) -> Result<Vec<serde_json::Value>, ()> {
    say_to(s, None, address, args)
}

/// [`say`]; `server`: the OSC server of the show, whose copy also reads what the control loop
/// publishes beside its messages.
fn say_to(
    s: &mut OfflineShow,
    server: Option<&OscServer>,
    address: &str,
    args: &[rosc::OscType],
) -> Result<Vec<serde_json::Value>, ()> {
    let mut copy = Mirror::from_snapshot(s.control().snapshot());
    if let Some(server) = server {
        copy.follow(Followed {
            doc: DocId(0),
            progress: Default::default(),
            overrides_off: Default::default(),
            go_windows: Default::default(),
            playlist_currents: server.playlist_currents(),
        });
    }
    let message = rosc::OscPacket::Message(rosc::OscMessage {
        addr: address.to_owned(),
        args: args.to_vec(),
    });
    let bytes = rosc::encoder::encode(&message).unwrap();
    let out =
        Osc::new().handle_datagram(udp(), std::time::Duration::ZERO, &bytes, &MirrorShow(&copy));
    let replies: Vec<serde_json::Value> = (out.replies.iter())
        .map(|reply| match reply.args.first() {
            Some(rosc::OscType::String(body)) => serde_json::from_str(body).unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    if replies.iter().any(|r| r["status"] != "ok") {
        assert!(out.inputs.is_empty(), "{address}: {out:?}");
        return Err(());
    }
    for input in out.inputs {
        match input {
            OscInput::Here(here) => {
                let (reply, mut told) = reply_channel();
                s.control_mut().handle(Inbox::OscHere {
                    doc: DocId(0),
                    id: RequestId(77),
                    here,
                    input: OverrideSwitch::NetworkExternalInput,
                    source: "a test".into(),
                    answer: Default::default(),
                    reply,
                });
                let done = told.try_recv().unwrap();
                if !took(&done) {
                    return Err(());
                }
            }
            other => {
                let id = s.request_id();
                let replies = s.send(other.into_client_message(id).unwrap());
                if !replies.iter().any(took) {
                    return Err(());
                }
            }
        }
    }
    Ok(replies
        .iter()
        .filter_map(|r| r.get("data").cloned())
        .collect())
}

fn took(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    )
}

#[test]
fn osc_reads_and_sets_the_crossfade() {
    use rosc::OscType::{Float, Int};
    use serde_json::json;
    let mut s = abc(|p| {
        crossfade_mut(p).on = false;
    });
    let ask = |s: &mut OfflineShow, address: &str| say(s, address, &[]).unwrap().remove(0);
    let (on, time) = (
        "/cue/1/playlist/doCrossfade",
        "/cue/1/playlist/crossfade/duration",
    );
    assert_eq!(ask(&mut s, on), json!(false));
    assert_eq!(ask(&mut s, time), json!(3.0));
    say(&mut s, on, &[Int(1)]).unwrap();
    assert_eq!(ask(&mut s, on), json!(true));
    say(&mut s, "/cue/1/playlist/doCrossfade/toggle", &[]).unwrap();
    assert!(!crossfade_of(&s).on);
    // The names of before 5.0.4.
    say(&mut s, "/cue/1/playlistCrossfade", &[Int(1)]).unwrap();
    say(&mut s, "/cue/1/playlistCrossfadeDuration", &[Float(5.0)]).unwrap();
    assert_eq!(
        (crossfade_of(&s).on, crossfade_of(&s).duration),
        (true, 5.0)
    );
    say(&mut s, time, &[Int(2)]).unwrap();
    say(&mut s, "/cue/1/playlist/crossfade/duration/+/1.5", &[]).unwrap();
    say(
        &mut s,
        "/cue/1/playlist/crossfade/duration/-",
        &[Float(0.5)],
    )
    .unwrap();
    assert_eq!(ask(&mut s, time), json!(3.0));
    for (address, bad) in [(time, Float(-1.0)), (time, Float(f32::NAN)), (on, Int(7))] {
        assert_eq!(say(&mut s, address, &[bad]), Err(()), "{address}");
    }
    assert_eq!(
        (crossfade_of(&s).on, crossfade_of(&s).duration),
        (true, 3.0)
    );
    // Not a playlist: nothing to read, set or move on.
    for (address, args) in [
        ("/cue/10/playlist/doCrossfade", vec![]),
        ("/cue/10/playlist/crossfade/duration", vec![Int(1)]),
        ("/cue/10/playlist/next", vec![]),
    ] {
        assert_eq!(say(&mut s, address, &args), Err(()), "{address}");
    }

    let out = "/cue/10/isCrossfadingOut";
    let at = go(&mut s);
    until(&mut s, at + SEC * 4);
    assert_eq!(ask(&mut s, out), json!(false));
    let next = s.now();
    say(&mut s, "/cue/1/playlist/next", &[]).unwrap();
    until(&mut s, next + SEC);
    assert_eq!(ask(&mut s, out), json!(true));
    assert_eq!(ask(&mut s, "/cue/11/isCrossfadingOut"), json!(false));
    assert_eq!(state(&s, 12), CueState::Idle, "one message, one child");
    until(&mut s, next + X + 2 * BLOCK);
    assert_eq!(state(&s, 10), CueState::Idle);
    let back = s.now();
    say(&mut s, "/cue/1/playlist/previous", &[]).unwrap();
    until(&mut s, back + SEC);
    assert_eq!(ask(&mut s, "/cue/11/isCrossfadingOut"), json!(true));
    assert_eq!(state(&s, 10), CueState::Running);
    until(&mut s, back + X + 2 * BLOCK);
    // B fell from its set level as A rose again from its start.
    hears(&s, 1, back..back + X, |t| 0.5 * (1.0 - s_curve(t, back, X)));
    hears(&s, 0, back..back + X, |t| 0.5 * s_curve(t, back, X));
    // A playlist that does not play takes neither.
    say(&mut s, "/cue/1/hardStop", &[]).unwrap();
    say(&mut s, "/cue/1/playlist/next", &[]).unwrap();
    s.run(SEC);
    assert_eq!(
        (state(&s, 1), state(&s, 11)),
        (CueState::Idle, CueState::Idle)
    );
}

/// Panic and Stop in a playlist's crossfade leave no picture up and start nothing, and the playlist
/// starts again from nothing seen; loaded into the crossfade, its first frame is where it would be.
#[test]
fn panic_stop_and_load_mid_crossfade_of_pictures() {
    let show = || {
        let children = vec![still(10, Some(4.0)), still(11, None), still(12, None)];
        pictures(children, text_cue(2, Default::default()))
    };
    let panic = |s: &mut OfflineShow| {
        s.transport(TransportAction::Panic { over: Some(1.0) });
    };
    let twice = |s: &mut OfflineShow| {
        s.transport(TransportAction::PANIC);
        s.transport(TransportAction::PANIC);
    };
    let stop = |s: &mut OfflineShow| {
        s.transport(TransportAction::Stop {
            cue: id(1),
            fade_out: None,
        });
    };
    let ways = [&panic as &dyn Fn(&mut OfflineShow), &twice, &stop];
    for (act, over) in ways.into_iter().zip([SEC, 0, 0]) {
        let mut rig = show();
        let at = go(&mut rig.s);
        until(&mut rig.s, at + 3 * SEC + SEC / 2);
        let now = rig.s.now();
        act(&mut rig.s);
        until(&mut rig.s, now + 8 * SEC);
        let drawn = Drawn::all(&rig.sent());
        assert_eq!(drawn.len(), 2, "nothing else starts");
        for d in &drawn {
            assert!(d.played.iter().all(|p| p.start <= now), "{:?}", d.played);
            let end = d.played.last().unwrap().end;
            assert!(end.abs_diff(now + over) < SEC / 10, "{end}, at {now}");
        }
        assert_eq!(
            [1, 2, 10, 11].map(|n| state(&rig.s, n)),
            [CueState::Idle; 4]
        );

        let again = start(&mut rig.s, 1);
        until(&mut rig.s, again + SEC / 2);
        let drawn = Drawn::all(&rig.sent());
        let new = drawn.last().unwrap();
        assert_eq!((drawn.len(), new.played[0].start), (3, again));
        for t in [again, again + SEC / 4] {
            assert!((new.left(t) - s_curve(t, again, SEC)).abs() < 1e-3, "{t}");
        }
    }

    let mut rig = show();
    rig.s.transport(TransportAction::Load {
        cue: id(1),
        at: 3.5,
    });
    rig.s.settle_media();
    rig.s.run(4 * BLOCK);
    let at = go(&mut rig.s);
    until(&mut rig.s, at + SEC);
    let sent = rig.sent();
    none_plays_uncrossed(&sent);
    let mut drawn = Drawn::all(&sent);
    // The files are read side by side, so B may be loaded before A. Their names are numbered in the
    // order the cues were made.
    drawn.sort_by_key(|d| (d.file.len(), d.file.clone()));
    let [a, b] = &drawn[..] else {
        panic!("{sent:#?}")
    };
    // A has half a second left to fall in, and B comes at once.
    assert_eq!((a.played[0].start, b.played[0].start), (at, at));
    for t in [at, at + SEC / 4, at + SEC / 2 - 1] {
        let falls = 1.0 - s_curve(t, at, SEC / 2);
        assert!(
            (a.left(t) - s_curve(t, at, SEC) * falls).abs() < 1e-3,
            "{t}"
        );
        assert!((b.left(t) - s_curve(t, at, SEC)).abs() < 1e-3, "{t}");
    }
}

/// [`abc`] with no crossfade unless `edit` turns it on.
fn cuts(edit: impl FnOnce(&mut Cue)) -> OfflineShow {
    abc(|p| {
        crossfade_mut(p).on = false;
        edit(p);
    })
}

fn switches(s: &OfflineShow) -> (bool, bool) {
    match &s.control().workspace().find_cue(id(1)).unwrap().kind {
        CueKind::Group {
            mode: GroupMode::Playlist { loop_, shuffle },
            ..
        } => (*loop_, *shuffle),
        other => panic!("no playlist: {other:?}"),
    }
}

/// Writing `address` ticks the box `pick` takes, as one undo step, and with no argument reads it.
fn ticks_a_box(address: &str, pick: fn((bool, bool)) -> bool) {
    use rosc::OscType::Int;
    let mut s = cuts(|_| ());
    let read = |s: &mut OfflineShow| say(s, address, &[]).unwrap().remove(0);
    assert_eq!(read(&mut s), serde_json::json!(false));
    say(&mut s, address, &[Int(1)]).unwrap();
    assert!(pick(switches(&s)));
    assert_eq!(read(&mut s), serde_json::json!(true));
    let undo = s.request_id();
    s.send(ClientMessage::Undo { id: undo });
    assert_eq!(switches(&s), (false, false), "one step takes it back");
}

#[test]
fn osc_ticks_a_playlists_loop_box_with_one_undo_step() {
    ticks_a_box("/cue/1/playlist/doLoop", |(loop_, _)| loop_);
}

#[test]
fn osc_ticks_a_playlists_shuffle_box_with_one_undo_step() {
    ticks_a_box("/cue/1/playlist/doShuffle", |(_, shuffle)| shuffle);
}

#[test]
fn osc_toggle_flips_a_playlists_loop_and_shuffle() {
    use rosc::OscType::String;
    let mut s = cuts(|_| ());
    say(&mut s, "/cue/1/playlist/doLoop/toggle", &[]).unwrap();
    assert_eq!(switches(&s), (true, false));
    say(
        &mut s,
        "/cue/1/playlist/doShuffle",
        &[String("toggle".into())],
    )
    .unwrap();
    assert_eq!(switches(&s), (true, true));
    say(&mut s, "/cue/1/playlist/doLoop", &[String("toggle".into())]).unwrap();
    say(&mut s, "/cue/1/playlist/doShuffle/toggle", &[]).unwrap();
    assert_eq!(switches(&s), (false, false));
}

#[test]
fn osc_takes_the_older_spellings_of_loop_and_shuffle() {
    use rosc::OscType::Int;
    let mut s = cuts(|_| ());
    say(&mut s, "/cue/1/playlistLoop", &[Int(1)]).unwrap();
    say(&mut s, "/cue/1/playlistShuffle", &[Int(1)]).unwrap();
    assert_eq!(switches(&s), (true, true));
    say(&mut s, "/cue/1/playlistLoop/toggle", &[]).unwrap();
    let read = say(&mut s, "/cue/1/playlistShuffle", &[]).unwrap();
    assert_eq!(read, [serde_json::json!(true)]);
    assert_eq!(switches(&s), (false, true));
}

#[test]
fn a_playlist_playing_follows_the_loop_and_shuffle_set_over_osc() {
    use rosc::OscType::Int;
    // On before the last child ends: it goes round. Off: it ends after the last.
    let mut s = cuts(|_| ());
    let at = go(&mut s);
    until(&mut s, at + 25 * SEC);
    say(&mut s, "/cue/1/playlist/doLoop", &[Int(1)]).unwrap();
    until(&mut s, at + 31 * SEC);
    assert_eq!(state(&s, 10), CueState::Running, "round again");
    until(&mut s, at + 55 * SEC);
    say(&mut s, "/cue/1/playlist/doLoop", &[Int(0)]).unwrap();
    until(&mut s, at + 61 * SEC);
    assert_eq!(state(&s, 1), CueState::Idle);
    assert_eq!(state(&s, 10), CueState::Idle);

    // Shuffle on while it plays: as the inspector's box, child by child.
    let heard = |by_osc: bool| {
        let mut s = cuts(|_| ());
        let at = go(&mut s);
        until(&mut s, at + 5 * SEC);
        if by_osc {
            say(&mut s, "/cue/1/playlist/doShuffle", &[Int(1)]).unwrap();
        } else {
            let value = GroupMode::Playlist {
                loop_: false,
                shuffle: true,
            };
            set(&mut s, 1, CueProperty::GroupMode { value });
        }
        (1..6)
            .map(|n| {
                until(&mut s, at + (5 + 5 * n) * SEC);
                [1, 10, 11, 12].map(|c| state(&s, c))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(heard(true), heard(false));
}

/// A show whose OSC server the control loop publishes to, with [`abc`]'s cues.
fn remote(edit: impl FnOnce(&mut Cue)) -> (OfflineShow, std::sync::Arc<OscServer>) {
    let (inbox, _rx) = crossbeam_channel::unbounded();
    let bind = std::net::Ipv4Addr::LOCALHOST.into();
    let listen = OscConfig {
        bind,
        port: 0,
        ..OscConfig::default()
    };
    let server = OscServer::start(listen, inbox, TapSlot::default());
    let children = vec![
        tone(10, 10, 0.5, 0),
        tone(11, 10, 0.5, 1),
        tone(12, 10, 0.5, 0),
    ];
    let mut playlist = blended(false, false, children);
    playlist.continue_mode = ContinueMode::AutoFollow;
    edit(&mut playlist);
    let ws = workspace(vec![playlist, tone(2, 2, 0.1, 1)]);
    let mut c = config(&ws);
    c.osc = Some(server.clone());
    let mut s = show_with(ws, c);
    s.run(4 * BLOCK);
    (s, server)
}

/// The number and the id `/cue/1/playlist/currentCue` and `currentCueID` answer.
fn on_cue(s: &mut OfflineShow, server: &OscServer) -> (String, String) {
    let mut read = |address: &str| {
        let value = say_to(s, Some(server), address, &[]).unwrap().remove(0);
        value.as_str().unwrap().to_owned()
    };
    (
        read("/cue/1/playlist/currentCue"),
        read("/cue/1/playlist/currentCueID"),
    )
}

fn child(number: &str) -> (String, String) {
    let n: u128 = number.parse().unwrap();
    (
        number.to_owned(),
        id(n).0.hyphenated().to_string().to_uppercase(),
    )
}

#[test]
fn osc_answers_the_cue_a_playlist_is_on() {
    let (mut s, server) = remote(|_| ());
    let none = ("none".to_owned(), "none".to_owned());
    assert_eq!(on_cue(&mut s, &server), none, "never played");
    let at = go(&mut s);
    until(&mut s, at + 2 * SEC);
    assert_eq!(on_cue(&mut s, &server), child("10"), "playing");
    say(&mut s, "/cue/1/pause", &[]).unwrap();
    s.run(SEC);
    assert_eq!(on_cue(&mut s, &server), child("10"), "paused");
    say(&mut s, "/cue/1/resume", &[]).unwrap();
    // A falls and B rises from about 7 s of A, 1 s later for the pause.
    until(&mut s, at + 10 * SEC);
    assert_eq!(state(&s, 10), CueState::Running);
    assert_eq!(state(&s, 11), CueState::Running);
    assert_eq!(on_cue(&mut s, &server), child("11"), "in a crossfade");
    say(&mut s, "/cue/1/stop", &[]).unwrap();
    s.run(SEC);
    assert_eq!(on_cue(&mut s, &server), none, "stopped in the middle");
    say(&mut s, "/cue/1/load", &[]).unwrap();
    s.run(4 * BLOCK);
    assert_eq!(on_cue(&mut s, &server), child("10"), "loaded");
    say(&mut s, "/cue/1/reset", &[]).unwrap();
    let at = go(&mut s);
    until(&mut s, at + 30 * SEC);
    assert_eq!(on_cue(&mut s, &server), none, "played to its end");
}

#[test]
fn osc_sets_the_cue_of_a_playing_and_a_stopped_playlist() {
    use rosc::OscType::{Int, String};
    let set_number = "/cue/1/playlist/currentCue";
    // Stopped: it starts there at once, without the playlist's pre-wait.
    let (mut s, server) = remote(|p| p.pre_wait = 5.0);
    say(&mut s, set_number, &[String("11".into())]).unwrap();
    s.run(4 * BLOCK);
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(state(&s, 11), CueState::Running);
    assert_eq!(state(&s, 10), CueState::Idle);
    assert_eq!(on_cue(&mut s, &server), child("11"));
    // Playing, with the crossfade: the one it was on falls.
    s.run(4 * SEC);
    say(&mut s, set_number, &[Int(10)]).unwrap();
    s.run(SEC);
    assert!(is_out(&s, 11) && !is_out(&s, 10));
    assert_eq!(on_cue(&mut s, &server), child("10"));
    s.run(X);
    assert_eq!(state(&s, 11), CueState::Idle);
    // By id; with no crossfade the one it was on plays on, and the playlist goes on from the new.
    let (mut s, server) = remote(|p| crossfade_mut(p).on = false);
    let at = go(&mut s);
    until(&mut s, at + 2 * SEC);
    let by_id = "/cue/1/playlist/currentCueID";
    say(&mut s, by_id, &[String(child("11").1)]).unwrap();
    s.run(SEC);
    assert_eq!(state(&s, 10), CueState::Running);
    assert_eq!(state(&s, 11), CueState::Running);
    assert_eq!(on_cue(&mut s, &server), child("11"));
    // Paused: it resumes on the new child.
    say(&mut s, "/cue/1/pause", &[]).unwrap();
    s.run(SEC);
    say(&mut s, set_number, &[String("12".into())]).unwrap();
    s.run(SEC);
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(state(&s, 12), CueState::Running);
    assert_eq!(state(&s, 11), CueState::Idle);
}

/// A child that would not start is answered with an error, and nothing changes: one that plays by
/// itself, whatever its second trigger, or is disarmed, on a playlist that does not run, and one that
/// still plays from before on one that does.
#[test]
fn osc_is_told_that_a_playlist_leaves_a_cue_that_would_not_start() {
    use rosc::OscType::Int;
    let set = "/cue/1/playlist/currentCue";
    let (mut s, _server) = remote(|p| {
        crossfade_mut(p).on = false;
        if let CueKind::Group { children, .. } = &mut p.kind {
            children[0].second_trigger = SecondTrigger::Stop;
            children[2].armed = false;
        }
    });
    let states = |s: &OfflineShow| [1, 10, 11, 12].map(|c| state(s, c));
    say(&mut s, "/cue/10/start", &[]).unwrap();
    s.run(SEC);
    let was = states(&s);
    assert_eq!(was[1], CueState::Running);
    for child in [10, 12] {
        assert_eq!(say(&mut s, set, &[Int(child)]), Err(()), "{child}");
        s.run(SEC);
        assert_eq!(states(&s), was, "{child}");
    }
    say(&mut s, "/cue/10/stop", &[]).unwrap();
    for child in [10, 11] {
        say(&mut s, set, &[Int(child)]).unwrap();
        s.run(SEC);
    }
    let was = states(&s);
    assert_eq!(was[1..3], [CueState::Running; 2]);
    assert_eq!(say(&mut s, set, &[Int(10)]), Err(()), "left behind");
    say(&mut s, set, &[Int(11)]).expect("on it already");
    assert_eq!(states(&s), was);
}

#[test]
fn osc_refuses_the_playlist_addresses_it_cannot_take() {
    use rosc::OscType::{Float, Int, String};
    let mut s = cuts(|_| ());
    let at = go(&mut s);
    until(&mut s, at + 2 * SEC);
    let before = (switches(&s), [10, 11, 12, 2].map(|c| state(&s, c)));
    let number = "/cue/1/playlist/currentCue";
    // Not a child, not a cue, nothing, and more than one thing.
    for args in [
        vec![String("2".into())],
        vec![String("1".into())],
        vec![String("zz".into())],
        vec![String("none".into())],
        vec![String("".into())],
        vec![Float(11.5)],
        vec![Int(11), Int(12)],
    ] {
        assert_eq!(say(&mut s, number, &args), Err(()), "{args:?}");
    }
    let by_id = "/cue/1/playlist/currentCueID";
    let lower = id(11).0.hyphenated().to_string() + "x";
    assert_eq!(say(&mut s, by_id, &[String(lower)]), Err(()));
    assert_eq!(say(&mut s, by_id, &[String("11".into())]), Err(()));
    assert_eq!(say(&mut s, "/cue/1/playlist/doLoop", &[Int(7)]), Err(()));
    assert_eq!(
        before,
        (switches(&s), [10, 11, 12, 2].map(|c| state(&s, c)))
    );
    // Any other cue, and a group of another mode.
    let mut timeline = cuts(|p| {
        if let CueKind::Group { mode, .. } = &mut p.kind {
            *mode = GroupMode::Timeline;
        }
    });
    for (s, cue) in [(&mut s, 10), (&mut timeline, 1)] {
        for word in ["doLoop", "doShuffle", "currentCue", "currentCueID"] {
            let address = format!("/cue/{cue}/playlist/{word}");
            assert_eq!(say(s, &address, &[]), Err(()), "{address}");
            assert_eq!(
                say(s, &address, &[String("11".into())]),
                Err(()),
                "{address}"
            );
            assert_eq!(say(s, &address, &[Int(1)]), Err(()), "{address}");
        }
    }
}
