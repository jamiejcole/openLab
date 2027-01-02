// SPDX-License-Identifier: GPL-3.0-or-later

//! Mixer feedback through the control loop: pause/resume re-keying, a resume of a voice that had
//! already ended, devamp, Pause All / Resume All, lost events, and a long show that must leave no
//! voice or stream behind.

use crate::show::*;
use openlab_core::protocol::{TransportAction, WireCueState, WireProblem, WireWarning};
use openlab_core::{
    ContinueMode, CueKind, CueState, FadeCurve, FadeLevels, GroupMode, ScrubOf, db_to_gain,
};

#[test]
fn a_pause_on_the_end_sample_comes_after_the_known_end() {
    // 768 frames = 12 blocks: the pause is dated on the voice's end sample. The engine knows the
    // action's length (`ActionLength`), so the cue completes on that sample before the pause;
    // the resume then has nothing to do.
    let path = wav(&dc(768, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let t0 = go(&mut s);
    s.run(768);
    assert_eq!(s.now(), t0 + 768);
    s.transport(TransportAction::Pause { cue: id(1) });
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    s.run(BLOCK * 6);
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(BLOCK * 4);
    assert_eq!(last_nonzero(&s.channel(0)), Some(t0 as usize + 767));
    assert!(s.control().is_idle());
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_resumed_cue_is_metered_and_ends_under_its_fresh_id_only() {
    let path = wav(&dc(3000, 0.5));
    let mut c2 = audio(2, &path, 1);
    c2.pre_wait = 0.0;
    let mut c1 = audio(1, &path, 0);
    c1.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![c1, c2]));
    let t0 = go(&mut s) as usize;
    s.run(1000);
    let p = s.now() as usize;
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(1000);
    let r = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(500);
    let msgs = s.take_outbound();
    // Meters named the cue throughout, also for the entry under its old id after the re-key.
    let metered = msgs.iter().any(|m| {
        matches!(m, openlab_core::protocol::ServerMessage::Meters { cues, .. }
            if cues.iter().any(|c| c.cue == id(1)))
    });
    assert!(metered);
    // Still running: no report under the paused segment's id completed it.
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    run_until_idle(&mut s, id(1), 8000);
    s.run(1000);
    let end1 = t0 + 3000 + (r - p);
    assert_eq!(last_nonzero(&s.channel(0)), Some(end1 - 1));
    // Its auto-follow fired from the fresh id's end.
    let start2 = first_nonzero(&s.channel(1)).unwrap();
    assert!(start2 >= end1 && start2 <= end1 + 2 * BLOCK as usize);
}

#[test]
fn devamp_leaves_the_loop_and_the_cue_ends() {
    // Intro 400 frames, loop 400..1200 until devamped, outro 1200..1600.
    let path = wav(&dc(1600, 0.5));
    let looped = with_slices(audio(1, &path, 0), &[(secs(400), 1), (secs(1200), 0)], 1);
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = show(workspace(vec![looped, devamp]));
    let t0 = go(&mut s) as usize;
    s.run(4000);
    // Still looping.
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    let td = go(&mut s) as usize;
    let end = run_until_idle(&mut s, id(1), 4000) as usize;
    s.run(BLOCK * 4);
    let ch0 = s.channel(0);
    let last = last_nonzero(&ch0).unwrap();
    // It left the loop at the end of the play under way, then played the 400-frame outro.
    let pass = (td - t0 - 400) / 800;
    let loop_end = t0 + 400 + (pass + 1) * 800;
    assert_eq!(last, loop_end + 400 - 1);
    // The engine knew the end from the devamp answer: it completed the cue on it (ahead of the
    // render), not when the mixer's report came.
    assert!(end <= last + 1);
    assert_eq!(s.stalls(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn devamp_with_stop_ends_at_the_loop_boundary() {
    let path = wav(&dc(1600, 0.5));
    let looped = with_slices(audio(1, &path, 0), &[(secs(400), 1), (secs(1200), 0)], 1);
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = show(workspace(vec![looped, devamp]));
    let t0 = go(&mut s) as usize;
    s.run(2000);
    let td = go(&mut s) as usize;
    run_until_idle(&mut s, id(1), 4000);
    s.run(BLOCK * 4);
    let pass = (td - t0 - 400) / 800;
    let loop_end = t0 + 400 + (pass + 1) * 800;
    assert_eq!(last_nonzero(&s.channel(0)), Some(loop_end - 1));
}

/// A Devamp of cue 1 that starts the next cue.
fn devamp_on(stop: bool) -> openlab_core::Cue {
    cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: true,
            stop_target_when_slice_ends: stop,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    )
}

/// Warnings that a devamp of cue 1 had no loop to leave.
fn ignored(s: &mut openlab_engine::control::offline::OfflineShow) -> usize {
    let want = openlab_core::protocol::WireWarning::DevampIgnored { cue: id(1) };
    let said = warnings(&s.take_outbound());
    said.iter().filter(|w| **w == want).count()
}

/// GO on a Devamp that starts the next cue, at every moment around the end of a counted loop, the
/// loop ending its cue or going on to an outro: the next cue starts once, when the loop ends
/// (within the block its answer takes). From the loop's end on there is no loop to leave: the
/// outro plays on to its end and nothing starts.
#[test]
fn a_devamp_at_the_very_end_of_a_counted_loop_never_loses_the_next_cue() {
    let path = wav(&dc(1600, 0.5));
    for (outro, stop) in [(false, false), (false, true), (true, false), (true, true)] {
        let looped = if outro {
            with_slices(audio(1, &path, 0), &[(secs(800), 3)], 1)
        } else {
            with_slices(audio(1, &path, 0), &[(secs(800), 1)], 3)
        };
        let loop_end = if outro { 2400 } else { 3200 };
        for back in (0..=3 * BLOCK).step_by(7) {
            let next = audio(3, &path, 1);
            let mut s = show(workspace(vec![looped.clone(), devamp_on(stop), next]));
            let t0 = go(&mut s);
            s.run(t0 + loop_end - back - s.now());
            let pressed = go(&mut s);
            s.run(3000);
            let what = format!("outro {outro}, stop {stop}, GO at {}", pressed - t0);
            if pressed >= t0 + loop_end {
                assert_eq!(first_nonzero(&s.channel(1)), None, "{what}");
                let over = last_nonzero(&s.channel(0)).unwrap() as u64;
                assert_eq!(over, t0 + 3199, "{what}: plays to its end");
                continue;
            }
            let on = first_nonzero(&s.channel(1)).unwrap_or_else(|| panic!("{what}: lost")) as u64;
            let end = t0 + loop_end;
            assert!(
                on >= end && on <= end + 2 * BLOCK,
                "{what}: started at {}",
                on - t0
            );
            let heard = s.channel(1).iter().filter(|&&x| x != 0.0).count();
            assert_eq!(heard, 1600, "{what}: started once");
        }
    }
}

/// QLab check D3: a Devamp of a slice that does not loop does nothing, wherever in it GO comes,
/// its last blocks included: the cue plays to its end, nothing starts, and it is said once.
#[test]
fn a_devamp_of_a_slice_that_does_not_loop_does_nothing() {
    // GO comes on a block; the slice's end falls anywhere in one.
    for more in [0, 1, 23, 40, 63] {
        let path = wav(&dc(3200 + more, 0.5));
        let more = more as u64;
        let plain = audio(1, &path, 0);
        // A bridge between two loops, and an outro after one.
        let marks = [(secs(800), 2), (secs(1600 + more), 1)];
        let bridge = with_slices(plain.clone(), &marks, 2);
        let outro = with_slices(plain.clone(), &[(secs(800), 2)], 1);
        for (target, from, end, over) in [
            (&plain, 0, 3200 + more, 3200 + more),
            (&bridge, 1600, 2400 + more, 5600 + more),
            (&outro, 1600, 4000 + more, 4000 + more),
        ] {
            for (stop, back) in [(false, 1), (true, 1), (false, 2), (true, 3), (false, 6)] {
                let next = audio(3, &path, 1);
                let mut s = show(workspace(vec![target.clone(), devamp_on(stop), next]));
                let t0 = go(&mut s);
                s.run((end - 1) / BLOCK * BLOCK - (back - 1) * BLOCK);
                s.take_outbound();
                let at = go(&mut s) - t0;
                assert!(from <= at && at < end);
                s.run(6400);
                let what = format!("stop {stop}, GO at {at} of {end}");
                assert_eq!(first_nonzero(&s.channel(1)), None, "{what}: started");
                let last = last_nonzero(&s.channel(0)).unwrap() as u64;
                assert_eq!(last, t0 + over - 1, "{what}: plays to its end");
                assert_eq!(ignored(&mut s), 1, "{what}: said once");
            }
        }
    }
}

/// A counted loop, then an outro shorter than the blocks a devamp's answer takes, so the cue may
/// have ended by then: GO in the loop's last blocks still starts the next cue, once, as the loop
/// ends; GO in the outro starts nothing. By the slice under way at the GO, at any rate.
#[test]
fn a_devamp_in_a_loop_before_a_very_short_outro_starts_the_next_cue() {
    for (tail, rate) in [
        (8, 1.0),
        (40, 1.0),
        (100, 1.0),
        (140, 1.0),
        (100, 2.0),
        (60, 0.5),
    ] {
        for more in [0, 1, 17, 40, 63] {
            let secs = |played: u64| played as f64 * rate / f64::from(RATE);
            let loop_end = 3 * (800 + more);
            let long = ((loop_end / 3 + tail) as f64 * rate).round() as usize;
            let path = wav(&dc(long, 0.5));
            let next_path = wav(&dc(1600, 0.5));
            let mut looped = with_slices(audio(1, &path, 0), &[(secs(800 + more), 3)], 1);
            if let CueKind::Audio { rate: r, .. } = &mut looped.kind {
                *r = rate;
            }
            for back in 0..4 {
                let next = audio(3, &next_path, 1);
                let mut s = show(workspace(vec![looped.clone(), devamp_on(false), next]));
                let t0 = go(&mut s);
                s.run((loop_end + tail - 1) / BLOCK * BLOCK - back * BLOCK);
                s.take_outbound();
                let at = go(&mut s) - t0;
                s.run(3200);
                let what = format!("tail {tail}, rate {rate}, GO at {at} of {loop_end}");
                let on = first_nonzero(&s.channel(1)).map(|on| on as u64 - t0);
                if at >= loop_end {
                    assert_eq!((on, ignored(&mut s)), (None, 1), "{what}");
                    continue;
                }
                let on = on.unwrap_or_else(|| panic!("{what}: lost"));
                assert!(
                    on >= loop_end && on <= loop_end + 2 * BLOCK,
                    "{what}: on {on}"
                );
                let heard = s.channel(1).iter().filter(|&&x| x != 0.0).count();
                assert_eq!((heard, ignored(&mut s)), (1600, 0), "{what}: once");
            }
        }
    }
}

#[test]
fn pause_all_and_resume_all() {
    let a = wav(&dc(3000, 0.5));
    let mut s = show(workspace(vec![audio(1, &a, 0), audio(2, &a, 1)]));
    let t0 = start(&mut s, 1) as usize;
    start(&mut s, 2);
    s.run(1000);
    let p = s.now() as usize;
    s.transport(TransportAction::PauseAll);
    s.run(1000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Paused);
    assert_eq!(s.control().engine().state(id(2)), CueState::Paused);
    let r = s.now() as usize;
    s.transport(TransportAction::ResumeAll);
    run_until_idle(&mut s, id(1), 8000);
    run_until_idle(&mut s, id(2), 8000);
    s.run(BLOCK * 4);
    for ch in 0..2 {
        let x = s.channel(ch);
        assert!(x[p + 40..r].iter().all(|&v| v == 0.0));
        assert!(x[r + 40..r + 100].iter().all(|&v| v == 0.5));
    }
    assert_eq!(last_nonzero(&s.channel(0)), Some(t0 + 3000 + (r - p) - 1));
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_lost_voice_end_is_reconciled() {
    // Cue 1 loops a 50 ms (400 frame) slice for ever: one loop event per 400 frames. With the
    // control thread held off, 1100 of them overflow the mixer's event queue (1024). Cue 2 loops
    // too, so the engine cannot know its end; a Devamp cue (stop) ends it while the queue is
    // full, so both its devamp answer and its end report are lost.
    let looping = wav(&dc(800, 0.25));
    let other = wav(&dc(600, 0.5));
    let c1 = with_slices(audio(1, &looping, 0), &[(secs(400), 0)], 1);
    let c2 = with_slices(audio(2, &other, 1), &[(secs(400), 0)], 1);
    let devamp = cue(
        3,
        CueKind::Devamp {
            target: Some(id(2)),
            start_next_cue: false,
            stop_target_when_slice_ends: true,
            devamp_mode: openlab_core::DevampMode::CurrentSlice,
        },
    );
    let mut s = show(workspace(vec![c1, c2, devamp]));
    start(&mut s, 1);
    start(&mut s, 2);
    // Long enough for meter reads to see both voices.
    s.run(BLOCK * 12);
    s.render_only(400 * 1100);
    start(&mut s, 3);
    s.render_only(1000);
    assert!(s.control().mixer().dropped_events() > 0);
    // Cue 2 has ended in the mixer, but its reports are gone.
    assert_eq!(s.control().engine().state(id(2)), CueState::Running);
    let from = s.rendered() as usize;
    assert!(s.channel(1)[from - 200..].iter().all(|&v| v == 0.0));
    run_until_idle(&mut s, id(2), 4000);
    // Cue 1 still runs, its voice untouched.
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    let msgs = s.take_outbound();
    assert!(msgs.iter().any(|m| matches!(
        m,
        openlab_core::protocol::ServerMessage::Log { message, .. } if message.contains("lost")
    )));
    // It was listed by a meter read before, so it ended (not a rejected start).
    assert!(
        states(&msgs, id(2))
            .iter()
            .all(|(st, _)| *st != WireCueState::Broken)
    );
    s.transport(TransportAction::HardStop { cue: id(1) });
    s.run(BLOCK * 4);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_long_show_leaves_no_voice_or_stream_behind() {
    // 30 cues in auto-continue chains of three, some looping, a devamp, restarts, pauses and
    // stops along the way, then a panic.
    let short = wav(&dc(600, 0.1));
    let looping = wav(&dc(1600, 0.1));
    let mut cues = Vec::new();
    for n in 1..=30u128 {
        let mut c = if n % 5 == 0 {
            with_slices(audio(n, &looping, 0), &[(secs(400), 1), (secs(1200), 0)], 1)
        } else {
            audio(n, &short, (n % 2) as u32)
        };
        if n % 3 != 0 {
            c.continue_mode = ContinueMode::AutoContinue;
            c.post_wait = secs(200);
        }
        cues.push(c);
    }
    cues.push(cue(
        100,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_: true,
                shuffle: true,
            },
            children: vec![audio(101, &short, 0), audio(102, &short, 1)],
        },
    ));
    let mut s = show(workspace(cues));
    for round in 0..12 {
        go(&mut s);
        s.run(700);
        if round % 4 == 1 {
            s.transport(TransportAction::Start {
                cue: id(100),
                audition: false,
            });
            s.transport(TransportAction::PauseAll);
            s.run(300);
            s.transport(TransportAction::ResumeAll);
        }
        if round % 4 == 2 {
            // A second trigger and a stop of a looping cue.
            s.transport(TransportAction::Start {
                cue: id(5),
                audition: false,
            });
            s.transport(TransportAction::Stop {
                cue: id(10),
                fade_out: None,
            });
        }
        s.run(500);
    }
    s.transport(TransportAction::PANIC);
    s.run(2000);
    assert_eq!(s.control().engine().cue_states().count(), 0);
    assert!(s.control().is_idle());
    assert_eq!(s.control().live_voices(), 0);
    s.control_mut().mixer_voice_count();
    assert_eq!(s.control_mut().mixer_voice_count(), 0);
    assert_eq!(s.control().mixer().leaked_returns(), 0);
    // Only the primed streams near the playhead are held.
    assert_eq!(s.control().held_streams(), s.control().primed().len());
    assert_eq!(s.control().mixer().faults(), 0);
    assert_eq!(s.stalls(), 0);
}

#[test]
fn state_changes_are_reported_in_order() {
    let path = wav(&dc(400, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    go(&mut s);
    run_until_idle(&mut s, id(1), 2000);
    let msgs = s.take_outbound();
    let seqs: Vec<u64> = msgs
        .iter()
        .filter_map(|m| match m {
            openlab_core::protocol::ServerMessage::Runtime { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    let st: Vec<WireCueState> = states(&msgs, id(1)).into_iter().map(|s| s.0).collect();
    assert_eq!(st.last(), Some(&WireCueState::Idle));
}

#[test]
fn a_lost_rejection_breaks_the_cue() {
    // One voice in the pool: cue 2's start is refused (`PoolFull`) while the event queue is full,
    // so the refusal is lost. A voice no meter read ever listed was never taken: the cue breaks
    // (`voice_rejected`) instead of completing and firing its continue.
    let looping = wav(&dc(800, 0.25));
    let long = wav(&dc(8000, 0.5));
    let c1 = with_slices(audio(1, &looping, 0), &[(secs(400), 0)], 1);
    let ws = workspace(vec![c1, audio(2, &long, 1)]);
    let mut mixer = mixer_config();
    mixer.max_voices = 1;
    let config = config(&ws);
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer, config).unwrap();
    s.settle_media();
    start(&mut s, 1);
    s.run(BLOCK * 12);
    // More loops than the event queue holds, the guests' part of it included.
    s.render_only(400 * 1500);
    start(&mut s, 2);
    s.render_only(BLOCK * 4);
    assert!(s.control().mixer().dropped_events() > 0);
    s.run(BLOCK * 30);
    assert_eq!(s.control().engine().state(id(2)), CueState::Broken);
    let st = states(&s.take_outbound(), id(2));
    assert_eq!(
        st.last(),
        Some(&(
            WireCueState::Broken,
            Some(openlab_core::protocol::WireBrokenReason::VoiceRejected)
        ))
    );
}

#[test]
fn a_refused_first_start_is_skipped_and_fires_its_auto_follow() {
    // One voice in the pool, so cue 2's start is refused (`PoolFull`). It never played:
    // the binary reports `StartFailed`, so cue 2 is skipped and its auto-follow starts cue 3.
    let long = wav(&dc(8000, 0.5));
    let other = wav(&dc(8000, 0.5));
    let mut c2 = audio(2, &other, 1);
    c2.continue_mode = ContinueMode::AutoFollow;
    let c3 = cue(3, CueKind::Wait { duration: 1.0 });
    let ws = workspace(vec![audio(1, &long, 0), c2, c3]);
    let mut mixer = mixer_config();
    mixer.max_voices = 1;
    let config = config(&ws);
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer, config).unwrap();
    s.settle_media();
    start(&mut s, 1);
    s.run(BLOCK * 4);
    start(&mut s, 2);
    s.run(BLOCK * 8);
    assert_eq!(s.control().engine().state(id(2)), CueState::Broken);
    assert_eq!(
        states(&s.take_outbound(), id(2)).last(),
        Some(&(
            WireCueState::Broken,
            Some(openlab_core::protocol::WireBrokenReason::VoiceRejected)
        ))
    );
    assert_eq!(s.control().engine().state(id(3)), CueState::Running);
}

#[test]
fn a_start_refused_while_a_pause_and_resume_were_on_their_way_is_still_skipped() {
    // As above, with Pause All and Resume All sent before the refusal comes back: the mixer
    // refused the start (under the id it was started with), so the voice never played.
    let long = wav(&dc(8000, 0.5));
    let other = wav(&dc(8000, 0.5));
    let mut c2 = audio(2, &other, 1);
    c2.continue_mode = ContinueMode::AutoFollow;
    let c3 = cue(3, CueKind::Wait { duration: 1.0 });
    let ws = workspace(vec![audio(1, &long, 0), c2, c3]);
    let mut mixer = mixer_config();
    mixer.max_voices = 1;
    let config = config(&ws);
    let mut s = openlab_engine::control::offline::OfflineShow::new(ws, mixer, config).unwrap();
    s.settle_media();
    start(&mut s, 1);
    s.run(BLOCK * 4);
    start(&mut s, 2);
    s.transport(TransportAction::PauseAll);
    s.transport(TransportAction::ResumeAll);
    s.run(BLOCK * 8);
    assert_eq!(s.control().engine().state(id(2)), CueState::Broken);
    assert_eq!(s.control().engine().state(id(3)), CueState::Running);
}

#[test]
fn a_stop_all_and_a_cues_own_panic_end_playback_through_the_control_loop() {
    // OSC `/cue/{n}/panic`, `/stop` and `/hardStop` arrive as these transport actions.
    let long = wav(&dc(40_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &long, 0), audio(2, &long, 1)]));
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    s.run(BLOCK * 4);
    // One cue's own panic fades that cue out and leaves the other playing.
    s.transport(TransportAction::PanicCue { cue: id(1) });
    s.run(8000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().engine().state(id(2)), CueState::Running);
    assert_eq!(s.control().live_voices(), 1);
    // Stop All silences everything at once: no sound after the next few blocks.
    let at = s.now() as usize;
    s.transport(TransportAction::StopAll);
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().cue_states().count(), 0);
    assert!(
        s.channel(0)[at + BLOCK as usize * 2..]
            .iter()
            .all(|&v| v == 0.0)
    );
    assert_eq!(s.control().live_voices(), 0);
    // The same for the hard form.
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(BLOCK * 4);
    s.transport(TransportAction::HardStopAll);
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().cue_states().count(), 0);
    assert_eq!(s.control().live_voices(), 0);
}

#[test]
fn a_second_panic_on_a_fading_cue_stops_it_within_the_next_blocks() {
    // QLab check Q7, through the control loop: the first panic fades the cue over the
    // panic time, the second hard-stops it at once; the other cue plays on.
    let long = wav(&dc(80_000, 0.5));
    let mut s = show(workspace(vec![audio(1, &long, 0), audio(2, &long, 1)]));
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    s.run(BLOCK * 4);
    s.transport(TransportAction::PanicCue { cue: id(1) });
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().state(id(1)), CueState::Stopping);
    s.transport(TransportAction::PanicCue { cue: id(1) });
    let at = s.now() as usize;
    s.run(BLOCK * 6);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().engine().state(id(2)), CueState::Running);
    assert_eq!(s.control().live_voices(), 1);
    assert!(
        s.channel(0)[at + BLOCK as usize * 3..]
            .iter()
            .all(|&v| v == 0.0),
        "cue 1 is silent soon after the second press"
    );
}

#[test]
fn panic_selected_fades_only_the_selection_and_a_second_press_cuts_it() {
    // The app's Panic Selected: one batch of `panic_cue`, at one scheduling time. The
    // unselected cue plays on through both presses (QLab check Q7).
    let long = wav(&dc(80_000, 0.5));
    let ws = workspace(vec![
        audio(1, &long, 0),
        audio(2, &long, 0),
        audio(3, &long, 1),
    ]);
    let mut s = show(ws);
    for n in 1..=3 {
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
    }
    s.run(BLOCK * 4);
    let selected = || TransportAction::Batch {
        actions: vec![
            TransportAction::PanicCue { cue: id(1) },
            TransportAction::PanicCue { cue: id(2) },
        ],
    };
    s.transport(selected());
    s.run(BLOCK * 2);
    assert_eq!(s.control().engine().state(id(1)), CueState::Stopping);
    assert_eq!(s.control().engine().state(id(2)), CueState::Stopping);
    assert_eq!(s.control().engine().state(id(3)), CueState::Running);
    s.transport(selected());
    let at = s.now() as usize;
    s.run(BLOCK * 6);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert_eq!(s.control().engine().state(id(2)), CueState::Idle);
    assert_eq!(s.control().engine().state(id(3)), CueState::Running);
    assert!(
        s.channel(0)[at + BLOCK as usize..]
            .iter()
            .all(|&v| v == 0.0),
        "the selection is silent from the second press"
    );
    assert!(
        s.channel(1)[at..].iter().all(|&v| v == 0.5),
        "the rest plays on"
    );
}

#[test]
fn a_batch_panicking_a_group_and_its_child_fades_the_child() {
    // PB-03: an OSC or client batch naming a group and its child is one press of each, so
    // the child fades with its group instead of being cut on the batch's sample.
    let long = wav(&dc(80_000, 0.5));
    let group = cue(
        10,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![audio(1, &long, 0)],
        },
    );
    let mut s = show(workspace(vec![group]));
    s.transport(TransportAction::Start {
        cue: id(10),
        audition: false,
    });
    s.run(BLOCK * 4);
    s.transport(TransportAction::Batch {
        actions: vec![
            TransportAction::PanicCue { cue: id(10) },
            TransportAction::PanicCue { cue: id(1) },
        ],
    });
    let at = s.now() as usize;
    s.run(BLOCK * 6);
    assert_eq!(s.control().engine().state(id(1)), CueState::Stopping);
    let ch = s.channel(0);
    let tail = &ch[at + BLOCK as usize * 2..];
    assert!(tail.iter().all(|&v| v > 0.0), "still sounding: fading");
    assert!(tail.windows(2).all(|w| w[1] <= w[0]), "and falling");
}

#[test]
fn a_fade_with_nothing_to_fade_is_broken_in_the_snapshot_and_go_skips_it() {
    // QLab check F4: the problem reaches the clients, GO skips the Fade, and its
    // "stop target when done" does not stop the target.
    let long = wav(&dc(80_000, 0.5));
    let nothing = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 1.0,
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: None,
                output_db: vec![None],
                crosspoints: vec![],
            },
            stop_target_when_done: true,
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
    let mut s = show(workspace(vec![audio(1, &long, 0), nothing]));
    s.run(BLOCK);
    let found = s
        .control()
        .snapshot()
        .problems
        .into_iter()
        .find(|p| p.cue == id(2))
        .map(|p| p.problems);
    assert_eq!(found, Some(vec![WireProblem::NothingToFade]));
    go(&mut s);
    s.run(BLOCK * 4);
    s.take_outbound();
    s.transport(TransportAction::Go {
        list: list_id(),
        audition: false,
    });
    s.run(BLOCK * 8);
    let sent = warnings(&s.take_outbound());
    assert!(
        sent.contains(&WireWarning::CueBroken { cue: id(2) }),
        "{sent:?}"
    );
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    assert_eq!(s.control().engine().state(id(2)), CueState::Broken);
}

/// Steps until nothing of the show sounds or is held any more (at most `limit` frames).
#[track_caller]
fn run_until_quiet(s: &mut openlab_engine::control::offline::OfflineShow, limit: u64) {
    let until = s.rendered() + limit;
    while !s.control().is_idle() {
        assert!(s.rendered() < until, "something still rings");
        s.step();
    }
}

/// #786, flow 5: the next cue starts on the sample the file ends, the echoes go on under it, the
/// row shows it while they do, and then nothing is left.
#[test]
fn a_file_with_a_delay_ends_the_next_cue_starts_there_and_the_echoes_go_on() {
    let short = wav(&dc(400, 0.5));
    let mut c1 = with_effects(audio(1, &short, 0), &[echo(1, 1600, 50.0)]);
    c1.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(workspace(vec![c1, audio(2, &wav(&dc(8000, 0.25)), 1)]));
    s.take_outbound();
    let t0 = go(&mut s) as usize;
    s.run(1500);
    let engine = s.control().engine();
    assert_eq!(engine.state(id(1)), CueState::Idle);
    assert_eq!(engine.state(id(2)), CueState::Running);
    let snapshot = s.control().snapshot();
    let shown = |n| {
        (snapshot.cue_states.iter()).find_map(|e| (e.cue == id(n)).then_some((e.state, e.tailing)))
    };
    assert_eq!(shown(1), Some((WireCueState::Idle, true)));
    assert_eq!(shown(2), Some((WireCueState::Running, false)));
    run_until_quiet(&mut s, 60_000);
    let (one, two) = (s.channel(0), s.channel(1));
    assert_eq!(first_nonzero(&two), Some(t0 + 400), "on the file's end");
    assert_level(&one[t0..t0 + 400], 0.5, 1e-6, "the file");
    assert_level(&one[t0 + 400..t0 + 1600], 0.0, 1e-6, "between");
    assert_level(&one[t0 + 1700..t0 + 1990], 0.5, 0.01, "the first echo");
    assert_level(&one[t0 + 3300..t0 + 3590], 0.25, 0.01, "the second echo");
    assert_eq!(tail_marks(&s.take_outbound(), id(1)), [false, true, false]);
    assert_eq!((s.control().live_voices(), s.stalls()), (0, 0));
}

/// A child that only rings holds up neither its group's follow-on nor a playlist's next child.
#[test]
fn a_ringing_child_holds_up_neither_a_group_nor_a_playlist() {
    let short = wav(&dc(400, 0.5));
    let ringing = |n| with_effects(audio(n, &short, 0), &[echo(1, 1600, 50.0)]);
    let in_order = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    for mode in [GroupMode::Timeline, in_order] {
        let playlist = mode != GroupMode::Timeline;
        let mut children = vec![ringing(2)];
        if playlist {
            children.push(audio(4, &short, 1));
        }
        let mut group = cue(1, group_kind(mode, children));
        group.continue_mode = ContinueMode::AutoFollow;
        let after = audio(3, &wav(&dc(400, 0.25)), 1);
        let mut s = show(workspace(vec![group, after]));
        let t0 = go(&mut s) as usize;
        s.run(12_000);
        let out = s.channel(1);
        assert_eq!(first_nonzero(&out), Some(t0 + 400), "{mode:?}");
        let last = if playlist { t0 + 1200 } else { t0 + 800 };
        assert_eq!(last_nonzero(&out), Some(last - 1), "{mode:?}");
        assert!(s.channel(0)[t0 + 1700] > 0.4, "{mode:?}: it rang meanwhile");
    }
}

fn group_kind(mode: GroupMode, children: Vec<openlab_core::Cue>) -> CueKind {
    CueKind::Group {
        crossfade: Default::default(),
        mode,
        children,
    }
}

/// #786, flow 4: Stop ends the cue and its time, its echoes die away while its row says so, and a
/// start meanwhile plays the cue afresh over them.
#[test]
fn stop_lets_the_echoes_ring_and_a_start_meanwhile_plays_the_cue_afresh() {
    let long = wav(&dc(20_000, 0.25));
    let c = with_effects(audio(1, &long, 0), &[echo(1, 1600, 50.0)]);
    let mut s = show(workspace(vec![c]));
    start(&mut s, 1);
    s.run(8400);
    s.take_outbound();
    let t = s.now() as usize;
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle, "at once");
    s.run(1000);
    let one = s.channel(0);
    // What the delay held plays on: the sound of the last 200 ms.
    let held = one[t - 1] - 0.25;
    assert!(held > 0.4, "{held}");
    assert_level(&one[t + 60..t + 900], held, 0.01, "ringing");
    assert!(s.control().engine().is_tailing(id(1)));
    let again = start(&mut s, 1) as usize;
    s.run(300);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    assert!(s.control().engine().is_tailing(id(1)), "of the run before");
    let one = s.channel(0);
    assert_level(&one[again..again + 50], held + 0.25, 0.01, "both");
    s.transport(TransportAction::HardStop { cue: id(1) });
    run_until_quiet(&mut s, 2000);
    assert_eq!(tail_marks(&s.take_outbound(), id(1)), [false, true, false]);
}

/// #786, flow 6: a hard stop, of the cue or of all, playing or only ringing, is silent on its
/// sample; Stop All rings.
#[test]
fn a_hard_stop_is_silent_at_once_and_stop_all_rings() {
    let long = wav(&dc(20_000, 0.25));
    let hard = || TransportAction::HardStop { cue: id(1) };
    let cases = [
        (vec![hard()], false),
        (vec![TransportAction::HardStopAll], false),
        (vec![TransportAction::Reset { cue: id(1) }], false),
        (vec![TransportAction::StopAll], true),
        (vec![TransportAction::StopAll, hard()], false),
        (
            vec![TransportAction::StopAll, TransportAction::HardStopAll],
            false,
        ),
    ];
    for (actions, rings) in cases {
        let c = with_effects(audio(1, &long, 0), &[echo(1, 1600, 50.0)]);
        let mut s = show(workspace(vec![c]));
        start(&mut s, 1);
        s.run(8000);
        let mut t = 0;
        for action in actions.clone() {
            s.run(BLOCK * 4);
            t = s.now() as usize;
            s.transport(action);
        }
        s.run(1000);
        let after = &s.channel(0)[t..];
        let heard = after.iter().filter(|x| x.abs() > 1e-6).count();
        assert_eq!(heard > 0, rings, "{actions:?}: {heard}");
        assert_eq!(s.control().is_idle(), !rings, "{actions:?}");
    }
}

/// #786, flow 6: a Panic fades what plays and what only rings over the panic time, and nothing
/// rings after it; a second one cuts.
#[test]
fn a_panic_fades_the_echoes_with_the_sound_and_leaves_none() {
    let long = wav(&dc(20_000, 0.25));
    for (stopped, twice) in [(false, false), (true, false), (true, true)] {
        let c = with_effects(audio(1, &long, 0), &[echo(1, 1600, 50.0)]);
        let mut s = show(workspace(vec![c]));
        start(&mut s, 1);
        s.run(8000);
        if stopped {
            s.transport(TransportAction::Stop {
                cue: id(1),
                fade_out: None,
            });
            s.run(1000);
        }
        let t = s.now() as usize;
        s.transport(TransportAction::PANIC);
        let mut end = t + 800;
        if twice {
            s.run(BLOCK * 2);
            end = s.now() as usize;
            s.transport(TransportAction::PANIC);
        }
        s.run(3000);
        let one = s.channel(0);
        let case = format!("stopped {stopped}, twice {twice}");
        let from = one[t - 1];
        assert!(from > 0.4, "{case}: {from}");
        if !twice {
            let half = one[t + 400];
            assert!((half - from / 2.0).abs() < 0.02, "{case}: {half} of {from}");
        }
        assert_level(&one[end..], 0.0, 1e-7, &case);
        assert!(s.control().is_idle(), "{case}");
    }
}

/// #786, flow 7: a paused loop's echoes die away while its time stands still, and it plays on from
/// where it was with no step.
#[test]
fn a_paused_loops_echoes_die_away_and_it_plays_on_from_the_same_place() {
    let looped = with_slices(audio(1, &wav(&dc(4000, 0.25)), 0), &[], 0);
    let c = with_effects(looped, &[echo(1, 800, 0.0)]);
    let mut s = show(workspace(vec![c]));
    start(&mut s, 1);
    s.run(6000);
    let p = s.now() as usize;
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(4000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Paused);
    assert!(!s.control().engine().is_tailing(id(1)), "a pause, no tail");
    let r = s.now() as usize;
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(3000);
    let one = s.channel(0);
    assert_level(&one[p + 100..p + 780], 0.25, 0.01, "the echo");
    assert_level(&one[p + 1000..r], 0.0, 1e-4, "silence");
    assert_level(&one[r + 1000..], 0.5, 0.01, "playing on");
    assert!(largest_step(&one[p - 100..]) < 0.02, "a step is a click");
    s.transport(TransportAction::HardStopAll);
    run_until_quiet(&mut s, 1000);
}

/// Effects with no tail are found quiet within 50 ms: no row flickers, and nothing is left.
#[test]
fn an_equaliser_alone_shows_no_tail() {
    let c = with_effects(audio(1, &wav(&dc(2000, 0.5)), 0), &[trim(1, -6.0)]);
    let mut s = show(workspace(vec![c]));
    s.take_outbound();
    let t0 = start(&mut s, 1) as usize;
    s.run(4000);
    assert_eq!(tail_marks(&s.take_outbound(), id(1)), [false]);
    let one = s.channel(0);
    assert_level(&one[t0 + 5..t0 + 2000], 0.2506, 0.001, "6 dB down");
    assert!(s.control().is_idle());
}

/// The mixer's reports lost to a full event queue, of the sound's end and of the tail's: the cue
/// ends, its echoes ring and are over, and nothing is left ringing.
#[test]
fn a_tail_whose_reports_are_lost_still_ends() {
    let looping = with_slices(audio(1, &wav(&dc(800, 0.25)), 1), &[(secs(400), 0)], 1);
    let ringing = with_slices(audio(2, &wav(&dc(600, 0.5)), 0), &[(secs(400), 0)], 1);
    let ringing = with_effects(ringing, &[echo(1, 1600, 50.0)]);
    let mut s = show(workspace(vec![looping, ringing]));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(BLOCK * 12);
    // The queue fills with the loops' reports.
    s.render_only(400 * 1100);
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    s.render_only(BLOCK * 4);
    assert!(s.control().mixer().dropped_events() > 0);
    s.run(1200);
    assert!(s.control().engine().is_tailing(id(2)));
    s.render_only(400 * 1100);
    s.run(400);
    assert!(!s.control().engine().is_tailing(id(2)));
    assert_eq!(s.control().mixer().ringing_voices().count(), 0);
    s.transport(TransportAction::HardStop { cue: id(1) });
    run_until_quiet(&mut s, 4000);
    // A tail lost for good would hold its cue's stream back too.
    assert_eq!(s.control().live_voices(), 0);
}

/// More effects at once than the processor has room for: the cues that find none play dry, on
/// time, and say so; the others keep theirs. Once there is room a start has its effects again.
#[test]
fn a_cue_there_is_no_room_for_plays_dry_and_says_so() {
    let path = wav(&dc(16_000, 0.1));
    // Eight reverbs each: at 48 kHz six such cues fill the budget.
    let heavy = |n: u128| {
        let mut list: Vec<_> = (1..=7)
            .map(|k| effect(k, "reverb", serde_json::json!({ "mix": 0.0, "decay": 0.2 })))
            .collect();
        list.push(effect(
            8,
            "reverb",
            serde_json::json!({ "mix": 100.0, "decay": 0.2 }),
        ));
        with_effects(audio(n, &path, u32::from(n == 7)), &list)
    };
    let children: Vec<_> = (1..=7).map(heavy).collect();
    let all = cue(10, group_kind(GroupMode::Timeline, children));
    let mut s = show_at(workspace(vec![all]), 48_000, 512);
    s.take_outbound();
    let t0 = go(&mut s) as usize;
    s.run(4096);
    let msgs = s.take_outbound();
    let told: Vec<u128> = (1..=7)
        .filter(|&n| notices(&msgs, id(n)).contains(&"effects_over_budget".to_owned()))
        .collect();
    assert_eq!(told, [7]);
    // Its reverb gives nothing of the dry sound; without it that is all there is.
    assert_level(
        &s.channel(1)[t0 + 200..t0 + 900],
        0.1,
        0.001,
        "dry, on time",
    );
    s.transport(TransportAction::HardStopAll);
    s.run(1024);
    s.take_outbound();
    let t = start(&mut s, 7) as usize;
    s.run(4096);
    assert!(notices(&s.take_outbound(), id(7)).is_empty());
    assert_level(
        &s.channel(1)[t..t + 900],
        0.0,
        0.001,
        "all reverb, not here yet",
    );
}

/// Chains that are not built yet when their cues start: the show's timing stands and a cue is never
/// heard without its effects meanwhile. It is silent, in step with what started with it, and comes
/// in where it then is, through them. One whose chain is too late is heard dry, says so, and has
/// its effects once they are there; one whose effects are all off waits for nothing.
#[test]
fn a_cue_whose_effects_are_late_is_silent_for_a_moment_and_never_dry() {
    let len = 8000;
    let path = wav(&ramp(len));
    // 50 ms and a block.
    let longest = 400 + BLOCK as usize;
    let quiet = db_to_gain(-24.0);
    for late in [2 * BLOCK as usize, 2000] {
        let children = vec![
            audio(1, &path, 0),
            with_effects(audio(2, &path, 1), &[trim(1, 0.0)]),
        ];
        let group = cue(10, group_kind(GroupMode::Timeline, children));
        let mut s = show(workspace(vec![group]));
        s.run(BLOCK * 2);
        // Another list, so another chain; and one that waits behind others is wanted at once.
        s.control_mut().hold_chains(true);
        edit_effects(
            &mut s,
            2,
            serde_json::json!({ "type": "add", "index": 1, "effect": trim(2, -24.0) }),
        );
        s.run(BLOCK * 2);
        s.take_outbound();
        let t0 = go(&mut s) as usize;
        s.run(late as u64);
        s.control_mut().hold_chains(false);
        s.run(9000);
        let msgs = s.take_outbound();
        let (dry, wet) = (s.channel(0), s.channel(1));
        assert_eq!(dry[t0..t0 + len], ramp(len)[..], "what started with it");
        let there = t0 + late;
        let begins = first_nonzero(&wet).unwrap();
        if late < longest {
            assert!((there..=there + BLOCK as usize).contains(&begins));
            assert!(
                notices(&msgs, id(2)).is_empty(),
                "{:?}",
                notices(&msgs, id(2))
            );
        } else {
            assert!((t0 + longest..t0 + longest + 3).contains(&begins));
            assert_eq!(notices(&msgs, id(2)), ["effects_late"]);
            let (x, w) = (
                &wet[t0 + longest + 40..there],
                &dry[t0 + longest + 40..there],
            );
            assert!(x.iter().zip(w).all(|(x, w)| (x - w).abs() < 1e-6), "dry");
        }
        // The de-zipper later all of it goes through them, each sample where it belongs.
        let from = there + BLOCK as usize + 45;
        for (i, (x, w)) in wet[from..t0 + len].iter().zip(&dry[from..]).enumerate() {
            assert!((x - w * quiet).abs() < 1e-5, "late {late}: {i}: {x} {w}");
        }
        assert!(s.control().is_idle());
    }
    let mut off = trim(1, -24.0);
    off["on"] = false.into();
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.control_mut().hold_chains(true);
    let add = serde_json::json!({ "type": "add", "index": 0, "effect": off });
    edit_effects(&mut s, 1, add);
    let t0 = go(&mut s) as usize;
    s.run(1000);
    assert_eq!(s.channel(0)[t0..t0 + 900], ramp(len)[..900], "all off");
}

/// A cue no longer than that silence would be over before it was heard: it plays dry at once, whole
/// and on time, and says so.
#[test]
fn a_cue_shorter_than_the_wait_for_its_effects_is_heard_dry_and_says_so() {
    for len in [40, 400] {
        let c = with_effects(audio(1, &wav(&ramp(len)), 0), &[trim(1, 0.0)]);
        let mut s = show(workspace(vec![c]));
        s.control_mut().hold_chains(true);
        let add = serde_json::json!({ "type": "add", "index": 1, "effect": trim(2, -24.0) });
        edit_effects(&mut s, 1, add);
        s.take_outbound();
        let t0 = go(&mut s) as usize;
        s.run(1000);
        assert_eq!(s.channel(0)[t0..t0 + len], ramp(len)[..], "{len} frames");
        let told = notices(&s.take_outbound(), id(1));
        assert_eq!(told, ["effects_late"], "{len} frames");
        s.control_mut().hold_chains(false);
        s.run(BLOCK * 2);
        assert!(s.control().is_idle());
    }
}

/// Stopped, paused, and its effects taken away while it waits for them: nothing of it is heard that
/// should not be, and a cue left with none does not wait on.
#[test]
fn a_cue_that_waits_for_its_effects_obeys_what_comes_meanwhile() {
    let play = || {
        let c = with_effects(audio(1, &wav(&dc(8000, 0.5)), 0), &[trim(1, 0.0)]);
        let mut s = show(workspace(vec![c]));
        s.control_mut().hold_chains(true);
        edit_effects(
            &mut s,
            1,
            serde_json::json!({ "type": "add", "index": 1, "effect": trim(2, -24.0) }),
        );
        let t0 = go(&mut s) as usize;
        s.run(BLOCK * 2);
        (s, t0)
    };
    let quiet = 0.5 * db_to_gain(-24.0);
    let (mut s, _) = play();
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    s.run(BLOCK * 2);
    s.control_mut().hold_chains(false);
    s.run(2000);
    assert_eq!(first_nonzero(&s.channel(0)), None, "stopped");
    assert!(s.control().is_idle());

    let (mut s, _) = play();
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(2000);
    s.control_mut().hold_chains(false);
    s.run(BLOCK * 4);
    let resumed = s.now() as usize;
    s.take_outbound();
    s.transport(TransportAction::Resume { cue: id(1) });
    s.run(1000);
    let x = s.channel(0);
    assert!(x[..resumed].iter().all(|x| *x == 0.0), "paused");
    assert_level(&x[resumed + 60..resumed + 900], quiet, 0.001, "resumed");
    assert!(notices(&s.take_outbound(), id(1)).is_empty());

    let (mut s, t0) = play();
    for n in [1, 2] {
        let gone = uuid::Uuid::from_u128(n);
        edit_effects(
            &mut s,
            1,
            serde_json::json!({ "type": "remove", "id": gone }),
        );
    }
    s.run(1000);
    assert_level(&s.channel(0)[t0 + 260..t0 + 900], 0.5, 0.001, "none left");
}

/// A cue that plays, started again (its second trigger), and a preview have their chains made ahead
/// as a GO has: through them from the first sample, whatever the thread that builds them does then.
#[test]
fn a_restart_and_a_preview_have_their_effects_from_the_first_sample() {
    let mut c = with_effects(audio(1, &wav(&dc(8000, 0.5)), 0), &[trim(1, -24.0)]);
    c.second_trigger = openlab_core::SecondTrigger::HardStopAndRestart;
    let quiet = 0.5 * db_to_gain(-24.0);
    for preview in [false, true] {
        let mut s = show(workspace(vec![c.clone(), audio(2, &wav(&dc(800, 0.0)), 0)]));
        s.run(BLOCK * 2);
        if !preview {
            go(&mut s);
            s.run(1000);
        }
        s.control_mut().hold_chains(true);
        let t = s.now() as usize;
        s.transport(match preview {
            true => TransportAction::Preview {
                cue: id(1),
                audition: false,
            },
            false => TransportAction::Start {
                cue: id(1),
                audition: false,
            },
        });
        s.run(1000);
        let x = &s.channel(0)[t + 41..t + 900];
        assert_level(x, quiet, 0.001, "at once");
        s.control_mut().hold_chains(false);
        s.run(BLOCK);
    }
}

/// A cue without effects sounds the same to the bit beside one that has some.
#[test]
fn a_cue_without_effects_is_untouched_by_one_with_them() {
    let path = wav(&ramp(12_000));
    let mut plain = audio(1, &path, 0);
    if let CueKind::Audio { fade_in, .. } = &mut plain.kind {
        fade_in.duration = 0.2;
    }
    let other = with_effects(audio(2, &path, 1), &[echo(1, 800, 50.0), trim(2, 3.0)]);
    let play = |cues| {
        let mut s = show(workspace(cues));
        start(&mut s, 1);
        start(&mut s, 2);
        s.run(3000);
        s.transport(TransportAction::Pause { cue: id(1) });
        s.run(BLOCK * 10);
        s.transport(TransportAction::Resume { cue: id(1) });
        s.run(3000);
        s.transport(TransportAction::Stop {
            cue: id(1),
            fade_out: None,
        });
        s.run(1000);
        s.channel(0)
    };
    let with = play(vec![plain.clone(), other]);
    assert!(first_nonzero(&with).is_some());
    assert_eq!(with, play(vec![plain, audio(2, &path, 1)]));
}

/// A cue whose effects fault in the mixer plays on without them, and says so; edits and a stop
/// find nothing more to do there, and its next start has its effects again.
#[test]
fn a_cue_whose_effects_fault_plays_on_dry_and_says_so() {
    let c = with_effects(audio(1, &wav(&dc(40_000, 0.5)), 0), &[trim(1, -6.02)]);
    let mut s = show(workspace(vec![c]));
    start(&mut s, 1);
    s.run(2000);
    s.take_outbound();
    let from = s.now() as usize;
    s.control_mut().break_effects(id(1));
    s.run(1000);
    let edit = serde_json::json!({"type": "set_param", "id": uuid::Uuid::from_u128(1),
        "param": "output", "value": -5.0});
    edit_effects(&mut s, 1, edit);
    s.run(1000);
    let msgs = s.take_outbound();
    assert_eq!(notices(&msgs, id(1)), ["effect_fault"]);
    let one = s.channel(0);
    assert_level(&one[from + 60..], 0.5, 1e-4, "dry");
    assert!(largest_step(&one[from..]) < 0.01);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    let logged = s.control().show_log().tail(50);
    assert!(
        logged
            .iter()
            .any(|e| e.message.contains("lost their effects"))
    );
    let stop = TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    };
    s.transport(stop);
    run_until_quiet(&mut s, 1000);
    let again = start(&mut s, 1) as usize;
    s.run(1000);
    let half = 0.5 * openlab_core::db_to_gain(-5.0);
    assert_level(&s.channel(0)[again + 5..], half, 0.001, "again");
}

/// #786, flow 9: a Video cue's picture ends on its own time and the cue with it, while the sound's
/// effects ring; stopped, they ring too, hard stopped not. While a picture holds its last frame
/// the cue goes on, whatever its sound's effects do. (No stage host here: the pictures play
/// unseen, on the same clock.)
#[test]
fn a_video_cues_effects_ring_after_its_picture_ends_and_when_it_is_stopped() {
    use openlab_core::video_probe::{ProbeReport, VideoCodec};
    fn half_a_second(_: &std::path::Path) -> Result<ProbeReport, openlab_audio::MediaError> {
        Ok(ProbeReport::Video {
            codec: VideoCodec::H264,
            width: 640,
            height: 360,
            fps: 25.0,
            duration: 0.5,
        })
    }
    // Half a second of tones, as a movie's sound.
    let movie = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../audio/tests/fixtures/tone.m4a"
    );
    let play = |hold: bool| {
        let levels = audio(1, std::path::Path::new(movie), 0)
            .kind
            .levels()
            .cloned();
        let stage = openlab_core::StageId(uuid::Uuid::from_u128(5));
        let kind = CueKind::Video {
            media: Some(openlab_core::MediaRef::new(movie)),
            stage: Some(stage),
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
            picture: Default::default(),
        };
        let mut c = cue(1, kind);
        if let CueKind::Video { sound, timing, .. } = &mut c.kind {
            sound.patch = Some(patch_id());
            sound.levels = levels.unwrap();
            sound.effects =
                serde_json::from_value(serde_json::json!([echo(1, 4800, 0.0)])).unwrap();
            timing.hold_at_end = hold;
        }
        let mut ws = workspace(vec![c]);
        ws.stages = vec![openlab_core::Stage::new(stage, "Stage 1", 1920, 1080)];
        let mut config = config(&ws);
        config.picture_probe = Some(half_a_second);
        let mut s = show_with(ws, config);
        let t0 = start(&mut s, 1) as usize;
        (s, t0)
    };
    let loud = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));

    let (mut s, t0) = play(false);
    s.run(3000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    s.run(2200);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    assert!(s.control().engine().is_tailing(id(1)));
    run_until_quiet(&mut s, 20_000);
    let one = s.channel(0);
    assert!(loud(&one[t0 + 500..t0 + 3500]) > 0.3, "its sound");
    assert!(loud(&one[t0 + 4300..t0 + 4700]) < 0.01, "between");
    assert!(loud(&one[t0 + 5300..t0 + 8300]) > 0.3, "its echo");

    for hard in [false, true] {
        let (mut s, t0) = play(false);
        s.run(2000);
        let t = s.now() as usize;
        s.transport(match hard {
            true => TransportAction::HardStop { cue: id(1) },
            false => TransportAction::StopAll,
        });
        run_until_quiet(&mut s, 20_000);
        s.run(8000);
        let one = s.channel(0);
        let rang = loud(&one[t.max(t0 + 5300)..t0 + 6500]);
        assert_eq!(rang > 0.3, !hard, "hard {hard}: {rang}");
        assert!(loud(&one[t0 + 7500..]) < 0.01, "hard {hard}");
    }

    let (mut s, _) = play(true);
    s.run(16_000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running, "held");
    assert!(!s.control().engine().is_tailing(id(1)));
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    run_until_quiet(&mut s, 1000);
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
}

/// Whatever is done to cues with effects, in any order and close together, a hard stop of all
/// leaves silence, nothing ringing, and none of the effects' budget held.
#[test]
fn any_mix_of_actions_on_cues_with_effects_ends_in_silence() {
    use serde_json::json;
    let uuid = uuid::Uuid::from_u128;
    let long = wav(&dc(20_000, 0.1));
    let short = wav(&dc(700, 0.1));
    let list = [echo(1, 300, 60.0), trim(2, -3.0)];
    let looped = with_slices(audio(3, &short, 0), &[], 0);
    let mut followed = with_effects(audio(1, &long, 0), &list);
    followed.continue_mode = ContinueMode::AutoFollow;
    let mut fade = cue(
        5,
        CueKind::Fade {
            target: Some(id(1)),
            duration: 0.1,
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-10.0),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: true,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Box::new(openlab_core::FadeRate { on: true, to: 1.3 }),
            target_patch: None,
            target_type: Default::default(),
            picture_effects: Default::default(),
            effects: Default::default(),
        },
    );
    fade = with_effects(fade, &[echo(1, 500, 0.0), trim(2, -9.0)]);
    let cues = vec![
        followed,
        with_effects(audio(2, &short, 1), &list),
        with_effects(looped, &list),
        audio(4, &long, 1),
        fade,
    ];
    let mut s = show(workspace(cues));
    let mut seed = 0x9e37_79b9_u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for round in 0..60 {
        let mut done = Vec::new();
        for _ in 0..12 {
            let n = u128::from(next(4)) + 1;
            let c = id(n);
            let what = next(18);
            done.push((what, n));
            let action = match what {
                0..=3 => TransportAction::Start {
                    cue: c,
                    audition: false,
                },
                4 => TransportAction::Start {
                    cue: id(5),
                    audition: false,
                },
                5 | 6 => TransportAction::Stop {
                    cue: c,
                    fade_out: None,
                },
                7 => TransportAction::HardStop { cue: c },
                8 => TransportAction::Pause { cue: c },
                9 => TransportAction::Resume { cue: c },
                10 if next(2) == 0 => TransportAction::Scrub {
                    cue: c,
                    to: next(20) as f64 / 10.0,
                    of: [ScrubOf::Action, ScrubOf::Pass, ScrubOf::PostWait][next(3) as usize],
                },
                10 => TransportAction::Seek {
                    cue: c,
                    position: next(20) as f64 / 10.0,
                },
                11 if next(3) == 0 => TransportAction::PANIC,
                11 => TransportAction::StopAll,
                12 => TransportAction::Preview {
                    cue: c,
                    audition: false,
                },
                13 => {
                    let db = next(12) as f64 - 6.0;
                    let edit = json!({"type": "set_param", "id": uuid(2), "param": "output",
                        "value": db});
                    edit_effects(&mut s, n.min(3), edit);
                    continue;
                }
                14 => {
                    let edit = json!({"type": "move", "id": uuid(2), "index": next(2)});
                    edit_effects(&mut s, n.min(3), edit);
                    continue;
                }
                16 | 17 => {
                    // The chains asked for from here on are late, or come at last.
                    s.control_mut().hold_chains(what == 16);
                    continue;
                }
                _ => {
                    let edit = json!({"type": "set_on", "id": uuid(1), "value": next(2) == 0});
                    edit_effects(&mut s, n.min(3), edit);
                    continue;
                }
            };
            s.transport(action);
            s.run(BLOCK * next(8));
        }
        let t = s.now() as usize;
        s.transport(TransportAction::HardStopAll);
        s.run(BLOCK * 2);
        s.control_mut().hold_chains(false);
        s.run(1000);
        let case = format!("round {round}: {done:?}");
        assert_level(&s.channel(0)[t + 1..], 0.0, 1e-7, &case);
        assert_level(&s.channel(1)[t + 1..], 0.0, 1e-7, &case);
        let mixer = s.control().mixer();
        assert_eq!(mixer.ringing_voices().count(), 0, "{case}");
        assert_eq!(mixer.effects_cost(), 0, "{case}");
        assert_eq!((mixer.leaked_returns(), mixer.faults()), (0, 0), "{case}");
        assert!(s.control().is_idle(), "{case}");
        assert_eq!(s.control().live_voices(), 0, "{case}");
        let engine = s.control().engine();
        assert_eq!(engine.tailing().count(), 0, "{case}");
        let states: Vec<_> = (1..=5).map(|n| engine.state(id(n))).collect();
        assert!(
            states.iter().all(|s| *s == CueState::Idle),
            "{case}: {states:?}"
        );
    }
    assert_eq!(s.stalls(), 0);
}

/// A GO of a group with more cues than one wake's feedback rounds, none of which gets a stream:
/// every start's failure still reaches the cue engine, so the group ends. The cue after it, on
/// auto-follow, starts, and nothing is logged as cut.
#[test]
fn a_group_of_more_cues_than_a_wake_follows_with_no_stream_left_ends() {
    const CUES: u128 = 60;
    let path = wav(&dc(800, 0.25));
    let children = (1..=CUES).map(|n| audio(n, &path, 0)).collect();
    let mut group = cue(
        10_000,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children,
        },
    );
    group.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![group, cue(10_001, CueKind::Wait { duration: 60.0 })]);
    let mut c = config(&ws);
    c.prime_cues = 0;
    c.streamer.max_streams = 1;
    c.feedback_limit = 20;
    let mut s = show_with(ws, c);
    s.take_outbound();
    go(&mut s);
    s.run(u64::from(RATE));
    let engine = s.control().engine();
    let left = (1..=CUES)
        .filter(|&n| engine.state(id(n)).is_active())
        .count();
    assert_eq!(left, 0, "cues still shown running");
    assert!(!engine.state(id(10_000)).is_active(), "the group ended");
    assert_eq!(engine.state(id(10_001)), CueState::Running);
    let cut = (s.control().show_log().tail(2000).into_iter())
        .filter(|e| e.message.contains("feedback loop"))
        .count();
    assert_eq!(cut, 0);
}
