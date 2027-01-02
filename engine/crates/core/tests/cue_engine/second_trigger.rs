// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Per-cue second-trigger options (QLab 5):
//! every option on a running, paused, pre-waiting and stopping cue; playlist next/previous;
//! the trigger sources (Start, GO, Start cue, GoTo-and-GO, continue, Devamp "start next cue");
//! the release input; cycles that are cut; editing with undo and validation.
//! Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

use SecondTrigger as ST;

fn with(mut c: Cue, option: SecondTrigger) -> Cue {
    c.second_trigger = option;
    c
}

fn on_release(mut c: Cue) -> Cue {
    c.second_trigger_on_release = true;
    c
}

fn pre(mut c: Cue, seconds: f64) -> Cue {
    c.pre_wait = seconds;
    c
}

fn continuing(mut c: Cue, mode: ContinueMode, post: f64) -> Cue {
    c.continue_mode = mode;
    c.post_wait = post;
    c
}

fn grp(n: u128, mode: GroupMode, children: Vec<Cue>) -> Cue {
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )
}

fn playlist(loop_: bool) -> GroupMode {
    GroupMode::Playlist {
        loop_,
        shuffle: false,
    }
}

fn start_cue(n: u128, target: u128) -> Cue {
    cue(
        n,
        CueKind::Start {
            target: Some(id(target)),
        },
    )
}

fn starts(actions: &[Action]) -> Vec<CueId> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StateChanged {
                cue,
                state: CueState::PreWaiting,
                ..
            } => Some(*cue),
            _ => None,
        })
        .collect()
}

fn voice_starts(actions: &[Action]) -> Vec<(CueId, RunId, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StartVoice { cue, run, at, .. } => Some((*cue, *run, *at)),
            _ => None,
        })
        .collect()
}

fn voice_stops(actions: &[Action]) -> Vec<(CueId, RunId, SampleTime, Option<StopFade>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StopVoice {
                cue, run, at, fade, ..
            } => Some((*cue, *run, *at, *fade)),
            _ => None,
        })
        .collect()
}

fn has_chain_limit(actions: &[Action]) -> bool {
    warnings(actions)
        .iter()
        .any(|w| matches!(w, EngineWarning::ChainLimit { .. }))
}

fn panic_fade(frames: SampleTime) -> Option<StopFade> {
    Some(StopFade {
        frames,
        curve: PANIC_CURVE,
    })
}

// ----- a running cue -----

#[test]
fn nothing_ignores_a_trigger_on_a_running_cue() {
    let mut rig = Rig::panicking(vec![sound(1)]);
    rig.start(0, 1);
    let run = rig.run(1);
    let out = rig.start(100, 1);
    assert_eq!(
        out,
        vec![Action::Warning(EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        })]
    );
    assert_eq!(rig.run(1), run);
}

#[test]
fn panic_fades_a_running_cue_out_over_the_panic_duration() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Panic), sound(2)]);
    rig.start(0, 1);
    rig.start(0, 2);
    let run = rig.run(1);
    let out = rig.start(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, panic_fade(1000))]);
    assert_eq!(changes(&out, 1), vec![(CueState::Stopping, 100)]);
    // Only this cue: the workspace is not in a panic and other cues play on.
    assert_eq!(rig.engine.panic_end(), None);
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(changes(&rig.tick(1100), 1), vec![(CueState::Idle, 1100)]);
    assert_eq!(rig.state(2), CueState::Running);
}

#[test]
fn a_cue_fading_out_in_its_own_panic_restarts_on_the_next_trigger() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Panic)]);
    rig.start(0, 1);
    let first = rig.run(1);
    rig.start(100, 1);
    // Fading out in a panic: a trigger hard-stops it and starts it afresh (as after a Panic).
    let out = rig.start(500, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), first, 500, None)]);
    let fresh = rig.run(1);
    assert_ne!(fresh, first);
    assert_eq!(voice_starts(&out), vec![(id(1), fresh, 500)]);
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn a_zero_panic_duration_stops_the_cue_at_once() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Panic)]);
    rig.ws.settings.panic_duration = 0.0;
    rig.start(0, 1);
    let run = rig.run(1);
    let out = rig.start(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, None)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn stop_and_hard_stop_stop_a_running_cue_at_once() {
    for option in [ST::Stop, ST::HardStop] {
        let mut rig = Rig::panicking(vec![continuing(
            with(sound(1), option),
            ContinueMode::AutoContinue,
            5.0,
        )]);
        rig.start(0, 1);
        let run = rig.run(1);
        let out = rig.start(100, 1);
        assert_eq!(
            voice_stops(&out),
            vec![(id(1), run, 100, None)],
            "{option:?}"
        );
        assert_eq!(changes(&out, 1), vec![(CueState::Idle, 100)]);
        // Its pending auto-continue went with it.
        assert_eq!(rig.engine.next_deadline(), None);
    }
}

#[test]
fn hard_stop_and_restart_starts_a_running_cue_again_from_the_top() {
    let mut rig = Rig::panicking(vec![pre(with(sound(1), ST::HardStopAndRestart), 0.5)]);
    rig.start(0, 1);
    rig.tick(500);
    let run = rig.run(1);
    let out = rig.start(700, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 700, None)]);
    assert_eq!(
        changes(&out, 1),
        vec![(CueState::Idle, 700), (CueState::PreWaiting, 700)]
    );
    // Its pre-wait runs again in full.
    let fresh = rig.run(1);
    assert_ne!(fresh, run);
    assert_eq!(voice_starts(&rig.tick(1200)), vec![(id(1), fresh, 1200)]);
}

#[test]
fn devamp_sends_a_devamp_to_a_running_cue_without_starting_anything() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Devamp), memo(2)]);
    rig.start(0, 1);
    let run = rig.run(1);
    let out = rig.start(100, 1);
    assert_eq!(
        out,
        vec![Action::DevampVoice {
            cue: id(1),
            run,
            at: 100,
            stop: false
        }]
    );
    rig.at(
        100,
        Input::DevampScheduled {
            cue: id(1),
            run,
            at: 400,
        },
    );
    // A second one while it is pending is ignored, as for Devamp cues.
    assert_eq!(
        rig.start(150, 1),
        vec![Action::Warning(EngineWarning::DevampIgnored { cue: id(1) })]
    );
    // No "start next cue": the cue after it does not start when the loop is left.
    assert!(starts(&rig.tick(400)).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn devamp_on_a_cue_that_cannot_devamp_does_nothing_but_say_so() {
    // A non-looping voice: the audio side answers that there is no loop to leave.
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Devamp), with(memo(2), ST::Devamp)]);
    rig.start(0, 1);
    let run = rig.run(1);
    rig.start(100, 1);
    let out = rig.at(100, Input::DevampIgnored { cue: id(1), run });
    assert_eq!(
        warnings(&out),
        vec![EngineWarning::DevampIgnored { cue: id(1) }]
    );
    assert_eq!(rig.state(1), CueState::Running);
    // A Wait cue (any kind but audio and playlists) has nothing to devamp.
    let mut rig = Rig::panicking(vec![with(
        cue(3, CueKind::Wait { duration: 5.0 }),
        ST::Devamp,
    )]);
    rig.start(0, 3);
    assert_eq!(
        rig.start(100, 3),
        vec![Action::Warning(EngineWarning::DevampIgnored { cue: id(3) })]
    );
    assert_eq!(rig.state(3), CueState::Running);
}

// ----- a paused cue -----

#[test]
fn nothing_resumes_a_paused_cue() {
    let mut rig = Rig::panicking(vec![sound(1)]);
    rig.start(0, 1);
    rig.pause(50, 1);
    let out = rig.start(100, 1);
    assert!(
        out.iter()
            .any(|a| matches!(a, Action::ResumeVoice { at: 100, .. }))
    );
    assert_eq!(rig.state(1), CueState::Running);
}

/// QLab check S1: a trigger on a paused cue resumes it, whatever its option.
#[test]
fn a_trigger_on_a_paused_cue_resumes_it_whatever_its_option() {
    for option in [
        ST::Nothing,
        ST::Stop,
        ST::HardStop,
        ST::Panic,
        ST::HardStopAndRestart,
        ST::Devamp,
    ] {
        let mut rig = Rig::panicking(vec![with(sound(1), option)]);
        rig.start(0, 1);
        rig.pause(50, 1);
        let run = rig.run(1);
        let out = rig.start(100, 1);
        assert!(voice_stops(&out).is_empty(), "{option:?}: {out:?}");
        assert!(voice_starts(&out).is_empty(), "{option:?}: {out:?}");
        assert!(
            out.iter().any(|a| matches!(
                a,
                Action::ResumeVoice { paused, at: 100, .. } if *paused == run
            )),
            "{option:?}: {out:?}"
        );
        assert!(
            !out.iter().any(|a| matches!(a, Action::DevampVoice { .. })),
            "{option:?}: {out:?}"
        );
        assert!(warnings(&out).is_empty(), "{option:?}: {out:?}");
        assert_eq!(rig.state(1), CueState::Running, "{option:?}");
    }
}

/// The release of a cue that asks for a second trigger on release still applies its option to
/// a paused cue (only a trigger resumes it, QLab check S5).
#[test]
fn stop_panic_and_hard_stop_on_release_stop_a_paused_cue_without_resuming_it() {
    for option in [ST::Stop, ST::HardStop, ST::Panic] {
        let mut rig = Rig::panicking(vec![on_release(with(sound(1), option))]);
        rig.start(0, 1);
        rig.pause(50, 1);
        let run = rig.run(1);
        let out = rig.release(100, 1);
        // A paused voice is silent: no fade, and it is not resumed first.
        assert_eq!(
            voice_stops(&out),
            vec![(id(1), run, 100, None)],
            "{option:?}"
        );
        assert!(
            !out.iter().any(|a| matches!(a, Action::ResumeVoice { .. })),
            "{option:?}"
        );
        assert_eq!(rig.state(1), CueState::Idle, "{option:?}");
    }
}

#[test]
fn hard_stop_and_restart_on_release_restarts_a_paused_cue() {
    let mut rig = Rig::panicking(vec![on_release(with(sound(1), ST::HardStopAndRestart))]);
    rig.start(0, 1);
    rig.pause(50, 1);
    let run = rig.run(1);
    let out = rig.release(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, None)]);
    let fresh = rig.run(1);
    assert_eq!(voice_starts(&out), vec![(id(1), fresh, 100)]);
    assert!(!out.iter().any(|a| matches!(a, Action::ResumeVoice { .. })));
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn devamp_on_release_on_a_paused_cue_is_held_for_the_resume() {
    let mut rig = Rig::panicking(vec![on_release(with(sound(1), ST::Devamp))]);
    rig.start(0, 1);
    rig.pause(50, 1);
    // Nothing is sent to the paused voice, and the release does not resume it.
    assert!(rig.release(100, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    let out = rig.at(200, Input::Resume { cue: id(1) });
    let fresh = rig.run(1);
    let voice: Vec<&Action> = out
        .iter()
        .filter(|a| matches!(a, Action::ResumeVoice { .. } | Action::DevampVoice { .. }))
        .collect();
    assert!(matches!(voice[0], Action::ResumeVoice { at: 200, .. }));
    assert_eq!(
        voice[1],
        &Action::DevampVoice {
            cue: id(1),
            run: fresh,
            at: 200,
            stop: false
        }
    );
}

// ----- a pre-waiting cue -----

#[test]
fn options_on_a_pre_waiting_cue() {
    // Nothing: ignored, the pre-wait keeps counting.
    let mut rig = Rig::panicking(vec![pre(sound(1), 1.0)]);
    rig.start(0, 1);
    assert_eq!(
        warnings(&rig.start(100, 1)),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::PreWaiting
        }]
    );
    assert_eq!(voice_starts(&rig.tick(1000)).len(), 1);

    // Stop, hard stop, panic: stopped at once; the action never starts.
    for option in [ST::Stop, ST::HardStop, ST::Panic] {
        let mut rig = Rig::panicking(vec![pre(with(sound(1), option), 1.0)]);
        rig.start(0, 1);
        let out = rig.start(100, 1);
        assert_eq!(changes(&out, 1), vec![(CueState::Idle, 100)], "{option:?}");
        assert!(voice_stops(&out).is_empty());
        assert!(rig.tick(1000).is_empty(), "{option:?}");
    }

    // Restart: the pre-wait starts again in full.
    let mut rig = Rig::panicking(vec![pre(with(sound(1), ST::HardStopAndRestart), 1.0)]);
    rig.start(0, 1);
    let out = rig.start(100, 1);
    assert_eq!(
        changes(&out, 1),
        vec![(CueState::Idle, 100), (CueState::PreWaiting, 100)]
    );
    assert!(rig.tick(1000).is_empty());
    assert_eq!(voice_starts(&rig.tick(1100)).len(), 1);

    // Devamp: nothing to devamp before the action.
    let mut rig = Rig::panicking(vec![pre(with(sound(1), ST::Devamp), 1.0)]);
    rig.start(0, 1);
    assert_eq!(
        rig.start(100, 1),
        vec![Action::Warning(EngineWarning::DevampIgnored { cue: id(1) })]
    );
    assert_eq!(rig.state(1), CueState::PreWaiting);
}

// ----- a stopping cue (stop with a fade) -----

fn stopping_rig(option: SecondTrigger) -> (Rig, RunId) {
    let mut rig = Rig::panicking(vec![with(sound(1), option)]);
    rig.start(0, 1);
    let run = rig.run(1);
    rig.at(
        50,
        Input::Stop {
            cue: id(1),
            fade_out: Some(FadeSpec {
                duration: 2.0,
                curve: FadeCurve::Linear,
            }),
        },
    );
    assert_eq!(rig.state(1), CueState::Stopping);
    (rig, run)
}

#[test]
fn options_on_a_stopping_cue() {
    let (mut rig, _) = stopping_rig(ST::Nothing);
    assert_eq!(
        rig.start(100, 1),
        vec![Action::Warning(EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Stopping
        })]
    );

    for option in [ST::Stop, ST::HardStop] {
        let (mut rig, run) = stopping_rig(option);
        let out = rig.start(100, 1);
        assert_eq!(
            voice_stops(&out),
            vec![(id(1), run, 100, None)],
            "{option:?}"
        );
        assert_eq!(rig.state(1), CueState::Idle);
    }

    // Panic: its stop would end at 2050, after the panic's 1100, so the panic fades it again.
    let (mut rig, run) = stopping_rig(ST::Panic);
    let out = rig.start(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, panic_fade(1000))]);
    assert_eq!(changes(&rig.tick(1100), 1), vec![(CueState::Idle, 1100)]);

    let (mut rig, run) = stopping_rig(ST::HardStopAndRestart);
    let out = rig.start(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, None)]);
    assert_eq!(voice_starts(&out).len(), 1);
    assert_eq!(rig.state(1), CueState::Running);

    let (mut rig, _) = stopping_rig(ST::Devamp);
    assert_eq!(
        rig.start(100, 1),
        vec![Action::Warning(EngineWarning::DevampIgnored { cue: id(1) })]
    );
    assert_eq!(rig.state(1), CueState::Stopping);
}

#[test]
fn a_panic_keeps_a_stop_that_ends_sooner() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Panic)]);
    rig.start(0, 1);
    rig.at(
        50,
        Input::Stop {
            cue: id(1),
            fade_out: Some(FadeSpec {
                duration: 0.5,
                curve: FadeCurve::Linear,
            }),
        },
    );
    assert!(voice_stops(&rig.start(100, 1)).is_empty());
    assert_eq!(changes(&rig.tick(550), 1), vec![(CueState::Idle, 550)]);
}

#[test]
fn stop_on_a_post_waiting_cue_cancels_its_continue() {
    let mut rig = Rig::panicking(vec![
        continuing(with(memo(1), ST::Stop), ContinueMode::AutoContinue, 2.0),
        memo(2),
    ]);
    rig.start(0, 1);
    assert_eq!(rig.state(1), CueState::PostWaiting);
    assert_eq!(changes(&rig.start(100, 1), 1), vec![(CueState::Idle, 100)]);
    assert!(starts(&rig.tick(2000)).is_empty());
}

// ----- groups -----

#[test]
fn a_groups_option_applies_to_the_group_as_a_whole() {
    let mut rig = Rig::panicking(vec![with(
        grp(1, GroupMode::Timeline, vec![sound(2), sound(3)]),
        ST::HardStopAndRestart,
    )]);
    rig.start(0, 1);
    let (two, three) = (rig.run(2), rig.run(3));
    let out = rig.start(100, 1);
    let mut stopped: Vec<RunId> = voice_stops(&out).iter().map(|s| s.1).collect();
    stopped.sort();
    assert_eq!(stopped, vec![two, three]);
    let started: Vec<CueId> = voice_starts(&out).iter().map(|s| s.0).collect();
    assert_eq!(started, vec![id(2), id(3)]);
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn a_childs_option_applies_when_the_child_itself_is_triggered() {
    let mut rig = Rig::panicking(vec![grp(
        1,
        GroupMode::Timeline,
        vec![with(sound(2), ST::Stop)],
    )]);
    rig.start(0, 1);
    // The group's own option (nothing) applies to the group.
    assert_eq!(
        warnings(&rig.start(100, 1)),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        }]
    );
    assert_eq!(rig.state(2), CueState::Running);
    // The child's applies to the child; its group then has no busy child and stops too.
    let out = rig.start(200, 2);
    assert_eq!(changes(&out, 2), vec![(CueState::Idle, 200)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

// ----- playlists: play next / play previous -----

fn playlist_rig(loop_: bool, option: SecondTrigger) -> Rig {
    let group = continuing(
        with(
            grp(1, playlist(loop_), vec![sound(11), sound(12), sound(13)]),
            option,
        ),
        ContinueMode::AutoFollow,
        0.0,
    );
    let mut rig = Rig::panicking(vec![group, memo(2)]);
    let out = rig.start(0, 1);
    assert_eq!(voice_starts(&out)[0].0, id(11));
    rig
}

fn playing(out: &[Action]) -> Vec<CueId> {
    voice_starts(out).iter().map(|s| s.0).collect()
}

#[test]
fn play_next_moves_a_playlist_on_and_completes_it_after_the_last_child() {
    let mut rig = playlist_rig(false, ST::PlayNext);
    let eleven = rig.run(11);
    let out = rig.start(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(11), eleven, 100, None)]);
    assert_eq!(playing(&out), vec![id(12)]);
    assert_eq!(playing(&rig.start(200, 1)), vec![id(13)]);
    // Past the last child the playlist completes, as if that child had ended: auto-follow fires.
    let out = rig.start(300, 1);
    assert!(playing(&out).is_empty());
    assert_eq!(changes(&out, 1), vec![(CueState::Idle, 300)]);
    assert_eq!(starts(&out), vec![id(2)]);
}

#[test]
fn play_next_wraps_a_looping_playlist() {
    let mut rig = playlist_rig(true, ST::PlayNext);
    rig.start(100, 1);
    rig.start(200, 1);
    assert_eq!(playing(&rig.start(300, 1)), vec![id(11)]);
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn play_previous_goes_back_wrapping_when_the_playlist_loops() {
    let mut rig = playlist_rig(true, ST::PlayPrevious);
    let out = rig.start(100, 1);
    assert_eq!(playing(&out), vec![id(13)]);
    assert_eq!(playing(&rig.start(200, 1)), vec![id(12)]);
    assert_eq!(playing(&rig.start(300, 1)), vec![id(11)]);

    // Without loop, "previous" on the first child stops the playlist (QLab check S4):
    // nothing starts and its auto-follow does not fire.
    let mut rig = playlist_rig(false, ST::PlayPrevious);
    let first = rig.run(11);
    let out = rig.start(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(11), first, 100, None)]);
    assert!(playing(&out).is_empty(), "{out:?}");
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.state(11), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.engine.next_deadline(), None);
}

#[test]
fn play_previous_after_moving_on_returns_to_the_child_before() {
    let mut rig = playlist_rig(false, ST::PlayPrevious);
    let run = rig.run(11);
    // 11 ends by itself: 12 plays.
    let out = rig.at(
        500,
        Input::ActionEnded {
            cue: id(11),
            run,
            at: 500,
        },
    );
    assert_eq!(playing(&out), vec![id(12)]);
    assert_eq!(playing(&rig.start(600, 1)), vec![id(11)]);
    // And the playlist goes on from there when that child ends.
    let run = rig.run(11);
    let out = rig.at(
        900,
        Input::ActionEnded {
            cue: id(11),
            run,
            at: 900,
        },
    );
    assert_eq!(playing(&out), vec![id(12)]);
}

#[test]
fn play_next_on_release_on_a_paused_playlist_resumes_it_on_the_next_child() {
    let mut rig = playlist_rig(false, ST::PlayNext);
    rig.ws.cue_lists[0].cues[0].second_trigger_on_release = true;
    rig.pause(50, 1);
    let eleven = rig.run(11);
    let out = rig.release(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(11), eleven, 100, None)]);
    assert!(!out.iter().any(|a| matches!(a, Action::ResumeVoice { .. })));
    assert_eq!(playing(&out), vec![id(12)]);
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn play_next_follows_a_shuffled_pass() {
    let group = with(
        grp(
            1,
            GroupMode::Playlist {
                loop_: true,
                shuffle: true,
            },
            vec![sound(11), sound(12), sound(13)],
        ),
        ST::PlayNext,
    );
    let mut rig = Rig::panicking(vec![group]);
    let mut pass = playing(&rig.start(0, 1));
    for t in 1..3 {
        pass.extend(playing(&rig.start(t * 100, 1)));
    }
    let mut sorted = pass.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec![id(11), id(12), id(13)],
        "one pass plays each child once"
    );
    // The next pass never opens with the child that closed this one.
    let next = playing(&rig.start(300, 1));
    assert_eq!(next.len(), 1);
    assert_ne!(next[0], pass[2]);
}

#[test]
fn play_next_on_a_playlist_not_in_its_action_is_ignored() {
    let group = pre(
        with(grp(1, playlist(false), vec![sound(11)]), ST::PlayNext),
        1.0,
    );
    let mut rig = Rig::panicking(vec![group]);
    rig.start(0, 1);
    assert_eq!(
        rig.start(100, 1),
        vec![Action::Warning(EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::PreWaiting
        })]
    );
}

/// The move asked for by itself (OSC's next and previous) needs no second trigger on the playlist,
/// reaches one that only auditions, and leaves one that fades out in a panic alone.
#[test]
fn a_playlist_is_moved_on_and_back_without_a_second_trigger() {
    let skip = |back| Input::PlaylistSkip { cue: id(1), back };
    let children = vec![sound(11), sound(12)];
    let mut rig = Rig::panicking(vec![grp(1, playlist(false), children)]);
    rig.start(0, 1);
    assert_eq!(playing(&rig.at(100, skip(false))), vec![id(12)]);
    assert_eq!(playing(&rig.at(200, skip(true))), vec![id(11)]);
    rig.at(300, Input::PanicCue { cue: id(1) });
    assert_eq!(
        rig.at(400, skip(false)),
        vec![Action::Warning(EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Stopping
        })]
    );
    rig.at(500, Input::HardStop { cue: id(1) });
    rig.at(600, Input::AuditionStart { cue: id(1) });
    let out = rig.at(700, skip(false));
    let auditions = out.iter().filter_map(|a| match a {
        Action::Audition { action, .. } => Some((**action).clone()),
        _ => None,
    });
    assert_eq!(playing(&auditions.collect::<Vec<_>>()), vec![id(12)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

/// A remote setting the cue a playlist is on (QLab 5.6.5, measured): a stopped one starts there at
/// once, without its pre-wait; a playing one starts the cue and, with no crossfade, lets the other
/// play on; a paused one resumes on it. What would not play, or still plays from before, is left.
#[test]
fn a_playlist_goes_to_the_child_it_is_told() {
    let to = |child| Input::PlaylistGo {
        cue: id(1),
        child: id(child),
    };
    let ignored = |n, state| {
        vec![Action::Warning(EngineWarning::TriggerIgnored {
            cue: id(n),
            state,
        })]
    };
    let mut off = sound(14);
    off.armed = false;
    let children = vec![sound(11), sound(12), sound(13), off];
    let mut group = grp(1, playlist(false), children);
    group.pre_wait = 5.0;
    let mut rig = Rig::panicking(vec![group, sound(20)]);
    let current = |rig: &Rig| rig.engine.current_in_playlist(id(1));
    assert_eq!(current(&rig), None);
    assert_eq!(playing(&rig.at(0, to(12))), vec![id(12)]);
    assert_eq!(current(&rig), Some(id(12)));
    // Already there; not a child; disarmed: nothing changes.
    assert_eq!(playing(&rig.at(100, to(12))), vec![]);
    assert_eq!(rig.at(110, to(20)), ignored(20, CueState::Idle));
    assert_eq!(rig.at(120, to(14)), ignored(14, CueState::Idle));
    let moved = rig.at(200, to(11));
    assert_eq!(playing(&moved), vec![id(11)]);
    assert_eq!(rig.state(12), CueState::Running, "no crossfade: it goes on");
    assert_eq!(current(&rig), Some(id(11)));
    // The one left behind still plays.
    assert_eq!(rig.at(300, to(12)), ignored(12, CueState::Running));
    rig.at(400, Input::Pause { cue: id(1) });
    assert_eq!(current(&rig), Some(id(11)), "paused");
    let moved = rig.at(500, to(13));
    assert_eq!(playing(&moved), vec![id(13)]);
    assert_eq!(rig.state(11), CueState::Idle, "the paused one stops");
    assert_eq!(rig.state(1), CueState::Running);
    rig.at(600, Input::HardStop { cue: id(1) });
    assert_eq!(current(&rig), None);
    // In its pre-wait: left alone.
    rig.start(700, 1);
    assert_eq!(rig.at(800, to(12)), ignored(1, CueState::PreWaiting));
    rig.at(900, Input::HardStop { cue: id(1) });
    // Loaded: it stands before its first child, and starts at the one told.
    rig.at(
        1000,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
    );
    assert_eq!(current(&rig), Some(id(11)), "loaded");
    assert_eq!(playing(&rig.at(1100, to(13))), vec![id(13)]);
    assert_eq!(rig.state(11), CueState::Idle);
}

/// A child that already plays by itself, whatever its second trigger, leaves a playlist that does not
/// run as it was, loaded or not: it is not cut, and no other child starts in its place.
#[test]
fn a_playlist_told_a_child_that_plays_alone_leaves_both() {
    for option in [
        ST::Nothing,
        ST::Panic,
        ST::Stop,
        ST::HardStop,
        ST::HardStopAndRestart,
    ] {
        for loaded in [false, true] {
            let children = vec![with(sound(11), option), sound(12)];
            let mut rig = Rig::panicking(vec![grp(1, playlist(false), children)]);
            if loaded {
                let (cue, time) = (id(1), 0.0);
                rig.at(0, Input::Load { cue, time });
            }
            rig.start(100, 11);
            let was = [1, 11, 12].map(|n| rig.state(n));
            let told = Input::PlaylistGo {
                cue: id(1),
                child: id(11),
            };
            assert!(!rig.engine.takes_child(&rig.ws, id(1), id(11)));
            assert_eq!(
                rig.at(200, told),
                vec![Action::Warning(EngineWarning::TriggerIgnored {
                    cue: id(11),
                    state: CueState::Running
                })],
                "{option:?}"
            );
            assert_eq!([1, 11, 12].map(|n| rig.state(n)), was, "{option:?}");
        }
    }
}

/// A paused playlist whose cue was stopped meanwhile resumes on the one asked for, told or stepped to.
#[test]
fn a_paused_playlist_whose_cue_was_stopped_goes_where_it_is_told() {
    let cue = id(1);
    let moves = [
        (Input::PlaylistGo { cue, child: id(13) }, 13),
        (Input::PlaylistSkip { cue, back: false }, 13),
        (Input::PlaylistSkip { cue, back: true }, 11),
    ];
    for (to, child) in moves {
        let children = vec![sound(11), sound(12), sound(13)];
        let mut rig = Rig::panicking(vec![grp(1, playlist(false), children)]);
        rig.at(0, Input::PlaylistGo { cue, child: id(12) });
        rig.pause(100, 1);
        rig.stop(200, 12);
        assert_eq!(rig.state(1), CueState::Paused);
        assert_eq!(playing(&rig.at(300, to.clone())), vec![id(child)], "{to:?}");
        assert_eq!(rig.state(1), CueState::Running, "{to:?}");
    }
}

/// Every state of a playlist by every state of the child it is told: that child plays, or nothing new
/// does and all is as it was with the remote told; and a stop of the playlist then leaves nothing playing.
#[test]
fn a_playlist_told_a_child_starts_that_one_or_none() {
    const GROUP: [&str; 8] = [
        "idle", "loaded", "waits", "plays", "paused", "blends", "stops", "panics",
    ];
    const CHILD: [&str; 9] = [
        "idle", "loaded", "alone", "listed", "falls", "disarmed", "broken", "failed", "lost",
    ];
    let options = [ST::Nothing, ST::Stop, ST::Panic, ST::HardStopAndRestart];
    let cue = id(1);
    for (g, c) in GROUP
        .iter()
        .flat_map(|g| CHILD.iter().map(move |c| (*g, *c)))
    {
        for (option, blend) in options.iter().flat_map(|o| [(*o, false), (*o, true)]) {
            let case = format!("group {g}, child {c}, {option:?}, crossfade {blend}");
            // 11 is the one a start begins with, 12 the next.
            let n = if matches!(c, "listed" | "falls") {
                11
            } else {
                12
            };
            let children = [11, 12, 13].map(|n| with(sound(n), option)).to_vec();
            let mut group = grp(1, playlist(false), children);
            group.pre_wait = if g == "waits" { 5.0 } else { 0.0 };
            if let CueKind::Group {
                crossfade,
                children,
                ..
            } = &mut group.kind
            {
                (crossfade.on, crossfade.duration) = (blend || g == "blends", 2.0);
                children[1].armed = c != "disarmed";
                if let (CueKind::Audio { media, .. }, "broken") = (&mut children[1].kind, c) {
                    *media = None;
                }
            }
            let mut rig = Rig::panicking(vec![group, sound(20)]);
            if matches!(c, "alone" | "failed" | "lost") {
                rig.start(10, 12);
            }
            match c {
                "failed" => drop(rig.failed(20, 12)),
                "lost" => drop(rig.at(20, Input::DeviceLost)),
                "loaded" => {
                    let (cue, time) = (id(12), 0.0);
                    rig.at(20, Input::Load { cue, time });
                }
                _ => {}
            }
            match g {
                "idle" => {}
                "loaded" => drop(rig.at(100, Input::Load { cue, time: 0.0 })),
                _ => drop(rig.start(100, 1)),
            }
            if c == "falls" || g == "blends" {
                rig.at(200, Input::PlaylistSkip { cue, back: false });
            }
            match g {
                "paused" => drop(rig.pause(300, 1)),
                "stops" => {
                    let fade_out = Some(FadeSpec {
                        duration: 1.0,
                        ..no_fade()
                    });
                    rig.at(300, Input::Stop { cue, fade_out });
                }
                "panics" => drop(rig.at(300, Input::PanicCue { cue })),
                _ => {}
            }
            let all = [1, 11, 12, 13];
            let was = all.map(|n| rig.state(n));
            let takes = rig.engine.takes_child(&rig.ws, cue, id(n));
            let busy = matches!(g, "waits" | "stops" | "panics");
            assert!(takes != busy || c != "idle", "{case}");
            let on = g != "loaded" && rig.engine.current_in_playlist(cue) == Some(id(n));
            let out = rig.at(400, Input::PlaylistGo { cue, child: id(n) });
            let new = playing(&out);
            if takes && !on {
                assert_eq!(new, vec![id(n)], "{case}");
                assert_eq!(rig.engine.current_in_playlist(cue), Some(id(n)), "{case}");
                assert_eq!(rig.state(1), CueState::Running, "{case}");
            } else {
                assert_eq!(new, vec![], "{case}");
                assert_eq!(all.map(|n| rig.state(n)), was, "{case}");
                assert_eq!(warnings(&out).len(), usize::from(!takes), "{case}");
            }
            rig.at(500, Input::HardStop { cue });
            for at in [500, 1500, 9000] {
                assert_eq!(playing(&rig.tick(at)), vec![], "{case}");
            }
            let active = all.map(|n| rig.state(n).is_active() && !rig.engine.is_lost(id(n)));
            assert_eq!(active, [false; 4], "{case}");
        }
    }
}

/// Shuffled, a pass begun by setting the cue opens with it and plays the others once each; a
/// running pass goes on in its order from it. One that only auditions is told there.
#[test]
fn a_shuffled_or_auditioned_playlist_goes_to_the_child_it_is_told() {
    let to = |child| Input::PlaylistGo {
        cue: id(1),
        child: id(child),
    };
    let children = vec![sound(11), sound(12), sound(13)];
    let shuffled = GroupMode::Playlist {
        loop_: false,
        shuffle: true,
    };
    let mut rig = Rig::panicking(vec![grp(1, shuffled, children.clone())]);
    let mut played = playing(&rig.at(0, to(12)));
    assert_eq!(played, vec![id(12)]);
    for at in [100, 200] {
        played.extend(playing(&rig.at(
            at,
            Input::PlaylistSkip {
                cue: id(1),
                back: false,
            },
        )));
    }
    played.sort_unstable();
    assert_eq!(played, vec![id(11), id(12), id(13)]);

    let mut rig = Rig::panicking(vec![grp(1, playlist(false), children)]);
    rig.at(0, Input::AuditionStart { cue: id(1) });
    let out = rig.at(100, to(13));
    let auditions = out.iter().filter_map(|a| match a {
        Action::Audition { action, .. } => Some((**action).clone()),
        _ => None,
    });
    assert_eq!(playing(&auditions.collect::<Vec<_>>()), vec![id(13)]);
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.engine.current_in_playlist(id(1)), Some(id(13)));
    assert_eq!(
        rig.engine.playlist_currents().collect::<Vec<_>>(),
        vec![(id(1), id(13))]
    );
}

#[test]
fn a_restarted_current_child_keeps_its_place_in_the_playlist() {
    let group = grp(
        1,
        playlist(false),
        vec![with(sound(11), ST::HardStopAndRestart), sound(12)],
    );
    let mut rig = Rig::panicking(vec![group]);
    rig.start(0, 1);
    let old = rig.run(11);
    rig.start(100, 11);
    let fresh = rig.run(11);
    assert_ne!(old, fresh);
    // The old run's end is stale; the new run's end moves the playlist on.
    assert!(
        playing(&rig.at(
            150,
            Input::ActionEnded {
                cue: id(11),
                run: old,
                at: 150
            }
        ))
        .is_empty()
    );
    let out = rig.at(
        500,
        Input::ActionEnded {
            cue: id(11),
            run: fresh,
            at: 500,
        },
    );
    assert_eq!(playing(&out), vec![id(12)]);
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn play_next_and_previous_on_another_cue_act_as_nothing_and_validation_warns() {
    let mut rig = Rig::panicking(vec![
        with(sound(1), ST::PlayNext),
        with(
            grp(2, GroupMode::Timeline, vec![sound(3)]),
            ST::PlayPrevious,
        ),
        with(grp(4, playlist(true), vec![sound(5)]), ST::PlayNext),
    ]);
    let issues = validate(&rig.ws);
    let flagged: Vec<Option<CueId>> = issues
        .iter()
        .filter(|i| i.kind == IssueKind::SecondTriggerNeedsPlaylist)
        .map(|i| i.cue_id)
        .collect();
    assert_eq!(flagged, vec![Some(id(1)), Some(id(2))]);
    assert!(
        issues
            .iter()
            .all(|i| i.severity == Severity::Warning && !i.to_string().is_empty())
    );
    // Kept, not repaired: the file loads with the warning and the value.
    let loaded = load_show(&show_text(&rig.ws)).unwrap();
    assert_eq!(loaded.workspace, rig.ws);
    assert!(
        loaded
            .warnings
            .iter()
            .any(|i| i.kind == IssueKind::SecondTriggerNeedsPlaylist)
    );

    rig.start(0, 1);
    rig.start(0, 2);
    assert_eq!(
        warnings(&rig.start(100, 1)),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        }]
    );
    assert_eq!(
        warnings(&rig.start(100, 2)),
        vec![EngineWarning::TriggerIgnored {
            cue: id(2),
            state: CueState::Running
        }]
    );
    // As `nothing`, a paused one resumes.
    rig.pause(200, 1);
    rig.start(300, 1);
    assert_eq!(rig.state(1), CueState::Running);
}

// ----- trigger sources -----

#[test]
fn go_applies_the_option_and_still_moves_the_playhead() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Stop), memo(2)]);
    rig.go(0);
    rig.at(
        50,
        Input::SetPlayhead {
            list: list_id(1),
            cue: Some(id(1)),
        },
    );
    let out = rig.go(100);
    assert_eq!(changes(&out, 1), vec![(CueState::Idle, 100)]);
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(2)));
}

#[test]
fn double_go_protection_still_filters_before_the_option() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Stop), memo(2)]);
    rig.ws.settings.min_go_interval = 1.0;
    rig.go(0);
    rig.at(
        50,
        Input::SetPlayhead {
            list: list_id(1),
            cue: Some(id(1)),
        },
    );
    let out = rig.go(100);
    assert_eq!(
        out,
        vec![Action::GoIgnored {
            list: list_id(1),
            reason: GoIgnoredReason::DoubleGo
        }]
    );
    assert_eq!(rig.state(1), CueState::Running);
    // Once the interval has passed, GO reaches the cue and its option applies.
    assert_eq!(changes(&rig.go(1000), 1), vec![(CueState::Idle, 1000)]);
}

#[test]
fn a_start_cue_is_a_second_trigger() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Stop), start_cue(2, 1)]);
    rig.start(0, 1);
    let run = rig.run(1);
    let out = rig.start(100, 2);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, None)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_continue_is_a_second_trigger() {
    let mut rig = Rig::panicking(vec![
        continuing(memo(1), ContinueMode::AutoContinue, 0.0),
        with(sound(2), ST::Stop),
    ]);
    rig.start(0, 2);
    let out = rig.start(100, 1);
    assert_eq!(changes(&out, 2), vec![(CueState::Idle, 100)]);
}

#[test]
fn a_devamp_cues_start_next_cue_is_a_second_trigger() {
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: true,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    let mut rig = Rig::panicking(vec![sound(1), devamp, with(sound(3), ST::Stop)]);
    rig.start(0, 1);
    rig.start(0, 3);
    let run = rig.run(1);
    rig.start(100, 2);
    rig.at(
        100,
        Input::DevampScheduled {
            cue: id(1),
            run,
            at: 300,
        },
    );
    let out = rig.tick(300);
    assert_eq!(changes(&out, 3), vec![(CueState::Idle, 300)]);
}

#[test]
fn a_broken_cue_is_not_affected_by_its_option() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::HardStopAndRestart)]);
    rig.start(0, 1);
    let run = rig.run(1);
    rig.at(
        50,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(
        rig.start(100, 1),
        vec![Action::Warning(EngineWarning::CueBroken { cue: id(1) })]
    );
}

#[test]
fn a_cue_fading_out_in_a_workspace_panic_restarts_whatever_its_option() {
    for option in [ST::Nothing, ST::Stop, ST::Devamp] {
        let mut rig = Rig::panicking(vec![with(sound(1), option)]);
        rig.start(0, 1);
        rig.at(100, Input::PANIC);
        let out = rig.start(200, 1);
        assert_eq!(voice_starts(&out).len(), 1, "{option:?}");
        assert_eq!(rig.state(1), CueState::Running);
    }
}

// ----- on release -----

#[test]
fn release_is_a_second_trigger_when_the_cue_asks_for_it() {
    let mut rig = Rig::panicking(vec![on_release(with(sound(1), ST::Stop))]);
    rig.start(0, 1);
    let run = rig.run(1);
    let out = rig.release(100, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 100, None)]);
    assert_eq!(rig.state(1), CueState::Idle);
    // Released on an idle cue: nothing (it never starts a cue).
    assert!(rig.release(200, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn release_is_ignored_silently_without_the_flag() {
    let mut rig = Rig::panicking(vec![with(sound(1), ST::Stop)]);
    rig.start(0, 1);
    assert!(rig.release(100, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn release_with_nothing_never_resumes_or_warns() {
    let mut rig = Rig::panicking(vec![on_release(sound(1))]);
    rig.start(0, 1);
    assert!(rig.release(50, 1).is_empty());
    rig.pause(60, 1);
    assert!(rig.release(100, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
}

#[test]
fn release_applies_to_a_paused_cue_and_restarts_like_a_trigger() {
    let mut rig = Rig::panicking(vec![
        on_release(with(sound(1), ST::Stop)),
        on_release(with(sound(2), ST::HardStopAndRestart)),
    ]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.pause(50, 1);
    rig.release(100, 1);
    assert_eq!(rig.state(1), CueState::Idle);
    let run = rig.run(2);
    let out = rig.release(100, 2);
    assert_eq!(voice_starts(&out).len(), 1);
    assert_ne!(rig.run(2), run);
}

#[test]
fn release_leaves_a_cue_fading_out_in_a_panic_alone() {
    let mut rig = Rig::panicking(vec![on_release(with(sound(1), ST::Panic))]);
    rig.start(0, 1);
    // Sampler use: press to start, release to fade out.
    let out = rig.release(100, 1);
    assert_eq!(voice_stops(&out).len(), 1);
    assert_eq!(rig.state(1), CueState::Stopping);
    // A second release during that fade does not restart it (only a trigger does).
    assert!(rig.release(200, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Stopping);
}

#[test]
fn release_of_an_unknown_cue_warns() {
    let mut rig = Rig::panicking(vec![]);
    assert_eq!(
        rig.release(0, 9),
        vec![Action::Warning(EngineWarning::UnknownCue { cue: id(9) })]
    );
}

// ----- cycles are cut -----

/// A sound that auto-continues into a Start cue targeting it: with "hard stop and
/// restart", the Start cue's trigger reaches the sound on the sample the sound was triggered
/// on, so it is ignored. A restart happens at most once per sample, so a GO plays the sound
/// once instead of restarting it until the cycle is cut.
#[test]
fn a_restart_reached_again_on_the_same_sample_is_ignored() {
    let mut rig = Rig::panicking(vec![
        continuing(
            with(sound(1), ST::HardStopAndRestart),
            ContinueMode::AutoContinue,
            0.0,
        ),
        start_cue(2, 1),
    ]);
    let out = rig.go(0);
    assert_eq!(starts(&out), vec![id(1), id(2)]);
    assert_eq!(voice_starts(&out).len(), 1);
    assert!(voice_stops(&out).is_empty());
    assert!(!has_chain_limit(&out));
    assert!(warnings(&out).contains(&EngineWarning::TriggerIgnored {
        cue: id(1),
        state: CueState::Running
    }));
    // A trigger on a later sample restarts it, once: the Start cue it continues into again
    // reaches the new run on its own sample.
    let run = rig.run(1);
    let out = rig.start(1000, 1);
    assert_eq!(voice_stops(&out), vec![(id(1), run, 1000, None)]);
    assert_eq!(voice_starts(&out).len(), 1);
    assert_eq!(starts(&out), vec![id(1), id(2)]);
    assert!(!has_chain_limit(&out));
    // So does a second call on the same sample.
    let run = rig.run(1);
    assert!(voice_stops(&rig.start(1000, 1)).is_empty());
    assert_eq!(rig.run(1), run);
    assert_eq!(rig.engine.next_deadline(), None);
}

/// A group that restarts on a second trigger, holding a Start cue that targets it: the Start
/// cue reaches the group on the sample it was triggered on, so it is not restarted again.
#[test]
fn a_group_restart_cycle_restarts_at_most_once_per_sample() {
    let mut rig = Rig::panicking(vec![with(
        grp(1, GroupMode::Timeline, vec![start_cue(2, 1), sound(3)]),
        ST::HardStopAndRestart,
    )]);
    let out = rig.start(0, 1);
    assert_eq!(starts(&out), vec![id(1), id(2), id(3)]);
    assert!(!has_chain_limit(&out));
    let out = rig.start(500, 1);
    assert_eq!(starts(&out), vec![id(1), id(2), id(3)]);
    assert_eq!(voice_starts(&out).len(), voice_stops(&out).len());
    assert!(starts(&rig.tick(500)).is_empty());
    assert!(starts(&rig.tick(501)).is_empty());
}

/// A restart cycle that takes time (a pre-wait) is a timed loop: one restart per lap.
#[test]
fn a_timed_restart_cycle_restarts_once_per_lap() {
    let mut rig = Rig::panicking(vec![
        continuing(
            with(sound(1), ST::HardStopAndRestart),
            ContinueMode::AutoContinue,
            0.0,
        ),
        pre(start_cue(2, 1), 0.1),
    ]);
    rig.start(0, 1);
    for lap in 1..=3u64 {
        let out = rig.tick(lap * 100);
        assert_eq!(voice_starts(&out).len(), 1, "lap {lap}");
        assert_eq!(voice_stops(&out).len(), 1, "lap {lap}");
        assert!(!has_chain_limit(&out));
    }
}

/// A looping playlist whose children are Start cues targeting it with "play next": the playlist
/// moves on once per sample (the next child's trigger on the same sample is ignored); its
/// zero-length children then loop until they are cut, as in any such playlist, and
/// the playlist completes.
#[test]
fn a_play_next_cycle_is_cut() {
    let mut rig = Rig::panicking(vec![
        with(
            grp(1, playlist(true), vec![start_cue(2, 1), start_cue(3, 1)]),
            ST::PlayNext,
        ),
        memo(4),
    ]);
    let out = rig.start(0, 1);
    assert!(starts(&out).len() < CHAIN_WORK);
    assert!(has_chain_limit(&out));
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.engine.next_deadline(), None);
}

/// A Stop option cannot make a cycle: it starts nothing.
#[test]
fn a_stop_option_ends_a_start_cycle() {
    let mut rig = Rig::panicking(vec![
        continuing(with(sound(1), ST::Stop), ContinueMode::AutoContinue, 0.0),
        start_cue(2, 1),
    ]);
    let out = rig.start(0, 1);
    assert_eq!(starts(&out), vec![id(1), id(2)]);
    assert!(!has_chain_limit(&out));
    assert_eq!(rig.state(1), CueState::Idle);
}

// ----- editing -----

#[test]
fn the_options_are_edited_with_undo_and_redo() {
    let mut ws = workspace(vec![memo(1), memo(2), grp(3, playlist(false), vec![])]);
    let original = ws.clone();
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            Command::SetCueProperty {
                id: id(1),
                property: CueProperty::SecondTrigger {
                    value: ST::HardStopAndRestart,
                },
            },
        )
        .unwrap();
    history
        .execute(
            &mut ws,
            Command::BatchSet {
                ids: vec![id(1), id(2)],
                property: CueProperty::SecondTriggerOnRelease { value: true },
            },
        )
        .unwrap();
    // Play next on a non-playlist is accepted (kept, acts as nothing, validation warns), so
    // undoing a group-mode change can always put it back.
    history
        .execute(
            &mut ws,
            Command::SetCueProperty {
                id: id(2),
                property: CueProperty::SecondTrigger {
                    value: ST::PlayNext,
                },
            },
        )
        .unwrap();
    let edited = ws.clone();
    let find = |ws: &Workspace, n| ws.find_cue(id(n)).unwrap().clone();
    assert_eq!(find(&ws, 1).second_trigger, ST::HardStopAndRestart);
    assert!(find(&ws, 1).second_trigger_on_release);
    assert!(find(&ws, 2).second_trigger_on_release);
    assert_eq!(find(&ws, 2).second_trigger, ST::PlayNext);
    assert!(
        validate(&ws)
            .iter()
            .any(|i| i.kind == IssueKind::SecondTriggerNeedsPlaylist && i.cue_id == Some(id(2)))
    );
    // It saves and loads back unchanged.
    let text = save_show(&ws).unwrap();
    assert_eq!(load_show(&text).unwrap().workspace, ws);

    for _ in 0..3 {
        assert!(history.undo(&mut ws).unwrap());
    }
    assert_eq!(ws, original);
    for _ in 0..3 {
        assert!(history.redo(&mut ws).unwrap());
    }
    assert_eq!(ws, edited);
}

#[test]
fn a_group_mode_change_keeps_a_playlist_option_and_undo_restores_both() {
    let mut ws = workspace(vec![with(grp(1, playlist(true), vec![]), ST::PlayPrevious)]);
    assert!(validate(&ws).is_empty());
    let original = ws.clone();
    let inverse = ws
        .apply(Command::SetCueProperty {
            id: id(1),
            property: CueProperty::GroupMode {
                value: GroupMode::Timeline,
            },
        })
        .unwrap();
    assert_eq!(ws.find_cue(id(1)).unwrap().second_trigger, ST::PlayPrevious);
    assert!(
        validate(&ws)
            .iter()
            .any(|i| i.kind == IssueKind::SecondTriggerNeedsPlaylist)
    );
    ws.apply(inverse).unwrap();
    assert_eq!(ws, original);
}

// ----- follow-up cases from review -----

/// A paused cue whose option has nothing to act on (a playlist paused in its
/// pre-wait, a sound paused in its pre-wait with "devamp") resumes, as with `nothing`.
#[test]
fn a_paused_cue_whose_option_cannot_act_resumes() {
    let group = pre(
        with(grp(1, playlist(false), vec![sound(11)]), ST::PlayNext),
        5.0,
    );
    let mut rig = Rig::panicking(vec![group, pre(with(sound(2), ST::Devamp), 5.0)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.at(100, Input::PauseAll);
    for n in [1, 2] {
        assert_eq!(rig.state(n), CueState::Paused);
        let out = rig.start(200, n);
        assert!(warnings(&out).is_empty(), "{out:?}");
        assert_eq!(rig.state(n), CueState::PreWaiting, "cue {n}");
    }
    // The pre-waits kept the time they had left: both actions start at 5100.
    let out = rig.tick(5100);
    let mut started: Vec<CueId> = voice_starts(&out).iter().map(|s| s.0).collect();
    started.sort();
    assert_eq!(started, vec![id(2), id(11)]);
}

/// On release, a paused cue whose option can act gets it; a trigger resumes it
/// (QLab check S1) and sends the devamp held for the resume.
#[test]
fn a_paused_cue_whose_option_can_act_gets_it_on_release() {
    let mut rig = Rig::panicking(vec![on_release(with(sound(1), ST::Devamp))]);
    rig.start(0, 1);
    rig.pause(50, 1);
    assert!(rig.release(100, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    let out = rig.start(200, 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(
        out.iter()
            .any(|a| matches!(a, Action::DevampVoice { at: 200, .. }))
    );
}

/// "play previous" passes over children that would refuse to start, as moving on
/// does, instead of coming back round to the child playing.
#[test]
fn play_previous_passes_over_broken_and_disarmed_children() {
    let mut broken = sound(12);
    if let CueKind::Audio { media, .. } = &mut broken.kind {
        *media = None;
    }
    let mut disarmed = sound(13);
    disarmed.armed = false;
    let group = with(
        grp(
            1,
            playlist(false),
            vec![sound(11), broken, disarmed, sound(14)],
        ),
        ST::PlayPrevious,
    );
    let mut rig = Rig::panicking(vec![group]);
    rig.start(0, 1);
    // Get 14 playing: 11 ends, 12 and 13 are passed at once.
    let run = rig.run(11);
    let out = rig.at(
        100,
        Input::ActionEnded {
            cue: id(11),
            run,
            at: 100,
        },
    );
    assert_eq!(playing(&out), vec![id(14)]);
    let out = rig.start(200, 1);
    assert_eq!(playing(&out), vec![id(11)]);
    assert_eq!(rig.state(14), CueState::Idle);
    // Looping: from the first child back to the last playable one.
    let group = with(
        grp(
            1,
            playlist(true),
            vec![sound(11), sound(12), {
                let mut c = sound(13);
                c.armed = false;
                c
            }],
        ),
        ST::PlayPrevious,
    );
    let mut rig = Rig::panicking(vec![group]);
    rig.start(0, 1);
    assert_eq!(playing(&rig.start(100, 1)), vec![id(12)]);
}

/// A playlist moves on at most once per sample.
#[test]
fn play_next_moves_a_playlist_on_at_most_once_per_sample() {
    let mut rig = playlist_rig(false, ST::PlayNext);
    assert_eq!(playing(&rig.start(100, 1)), vec![id(12)]);
    let out = rig.start(100, 1);
    assert!(playing(&out).is_empty());
    assert_eq!(
        warnings(&out),
        vec![EngineWarning::TriggerIgnored {
            cue: id(1),
            state: CueState::Running
        }]
    );
    assert_eq!(playing(&rig.start(101, 1)), vec![id(13)]);
}

#[test]
fn only_a_hard_stop_second_trigger_cuts_what_the_effects_still_sound() {
    use SecondTrigger::{HardStop, HardStopAndRestart, Stop};
    for (option, ring) in [(Stop, true), (HardStop, false), (HardStopAndRestart, false)] {
        let mut rig = Rig::new(vec![with(echoing(1), option)]);
        rig.start(0, 1);
        let run = rig.run(1);
        let a = rig.start(500, 1);
        assert_eq!(rings(&a), vec![(run, 500, None, ring)], "{option:?}");
    }
}

// ----- a cue list or cart started itself -----

fn second() -> CueListId {
    list_id(2)
}

/// List 1 holding `first`, and list 2 holding `cues`, whose own settings `set` changes.
fn two_lists(first: Vec<Cue>, cues: Vec<Cue>, set: impl FnOnce(&mut ListSettings)) -> Rig {
    let mut ws = workspace(first);
    ws.settings.panic_duration = 1.0;
    let mut settings = ListSettings::default();
    set(&mut settings);
    ws.cue_lists.push(CueList {
        id: second(),
        name: "Two".into(),
        number: None,
        cues,
        timecode: Default::default(),
        cart: None,
        settings: Box::new(settings),
    });
    Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap())
}

fn start_list(rig: &mut Rig, now: SampleTime) -> Vec<Action> {
    rig.at(
        now,
        Input::StartList {
            list: second(),
            room: MAX_CART_LOADS - rig.engine.loaded_count(),
        },
    )
}

fn ignored(out: &[Action]) -> Option<GoIgnoredReason> {
    out.iter().find_map(|a| match a {
        Action::GoIgnored { reason, .. } => Some(*reason),
        _ => None,
    })
}

#[test]
fn starting_a_list_is_a_go_on_it_and_at_its_end_starts_nothing() {
    let mut rig = two_lists(vec![wait(1, 9.0)], vec![wait(2, 9.0), wait(3, 9.0)], |s| {
        // With nothing at the playhead, nothing else is stopped either.
        s.fade_and_stop_others.enabled = true;
    });
    start_list(&mut rig, 0);
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(rig.engine.playhead(second()), Some(id(3)));
    assert_eq!(rig.engine.playhead(list()), Some(id(1)));
    // Cue 2 still runs: the next start is the next GO all the same.
    start_list(&mut rig, 10);
    assert_eq!(rig.state(3), CueState::Running);
    assert_eq!(rig.engine.playhead(second()), None);
    rig.start(20, 1);
    let out = start_list(&mut rig, 30);
    assert_eq!(ignored(&out), Some(GoIgnoredReason::NoCue));
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn a_disarmed_list_is_not_started_but_a_go_on_it_works() {
    let mut rig = two_lists(vec![], vec![wait(2, 9.0)], |s| s.armed = false);
    assert!(start_list(&mut rig, 0).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
    rig.at(10, Input::Go { list: second() });
    assert_eq!(rig.state(2), CueState::Running);
}

#[test]
fn a_list_is_protected_from_a_double_start_by_its_own_gos_only() {
    let mut rig = two_lists(vec![wait(1, 9.0)], vec![wait(2, 9.0), wait(3, 9.0)], |_| {});
    rig.ws.settings.min_go_interval = 1.0;
    // A GO on the other list just before does not cost the trigger its cue.
    rig.go(0);
    start_list(&mut rig, 100);
    assert_eq!(rig.state(2), CueState::Running);
    let out = start_list(&mut rig, 200);
    assert_eq!(ignored(&out), Some(GoIgnoredReason::DoubleGo));
    let out = rig.at(1099, Input::Go { list: second() });
    assert_eq!(ignored(&out), Some(GoIgnoredReason::DoubleGo));
    assert_eq!(rig.state(3), CueState::Idle);
    start_list(&mut rig, 1100);
    assert_eq!(rig.state(3), CueState::Running);
}

#[test]
fn a_lists_second_trigger_acts_on_its_running_cues_instead_of_a_go() {
    let cues = || {
        vec![
            grp(2, GroupMode::Timeline, vec![wait(21, 9.0)]),
            wait(3, 9.0),
        ]
    };
    let mut rig = two_lists(vec![wait(1, 9.0)], cues(), |s| s.second_trigger = ST::Stop);
    rig.start(0, 1);
    start_list(&mut rig, 0);
    start_list(&mut rig, 10);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(21), CueState::Idle);
    assert_eq!(rig.state(3), CueState::Idle, "no GO with the stop");
    assert_eq!(rig.state(1), CueState::Running, "another list");
    // Nothing of it runs now: a GO again.
    start_list(&mut rig, 20);
    assert_eq!(rig.state(3), CueState::Running);
    // A restart stops what runs and makes the GO in one.
    let mut rig = two_lists(vec![], cues(), |s| {
        s.second_trigger = ST::HardStopAndRestart;
    });
    start_list(&mut rig, 0);
    start_list(&mut rig, 10);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(3), CueState::Running);
}

/// A list's second trigger ends the effects of its cues as a group's does: a stop lets them ring; a
/// hard stop cuts them, those of a cue that has ended too, and a panic fades both.
#[test]
fn a_lists_second_trigger_ends_what_the_effects_of_its_cues_sound() {
    for option in [ST::Stop, ST::HardStop, ST::HardStopAndRestart, ST::Panic] {
        let cues = vec![wait(4, 9.0), echoing(2), echoing(3)];
        let mut rig = two_lists(vec![echoing(1)], cues, |s| s.second_trigger = option);
        for n in [1, 2] {
            rig.start(0, n);
            let run = rig.run(n);
            rig.at(
                300,
                Input::ActionEnded {
                    cue: id(n),
                    run,
                    at: 300,
                },
            );
            rig.tail_began(300, n, run);
            assert!(rig.engine.is_tailing(id(n)));
        }
        // Only echoes: nothing of the list runs, so its start is a GO.
        start_list(&mut rig, 400);
        assert!(rig.engine.is_tailing(id(2)), "{option:?}");
        rig.start(400, 3);
        let run = rig.run(3);
        let out = start_list(&mut rig, 500);
        let mine: Vec<_> = (rings(&out).into_iter())
            .map(|(r, at, fade, ring)| (r == run, at, fade, ring))
            .collect();
        let (stop, cut, fade) = (
            vec![(true, 500, None, true)],
            vec![(true, 500, None, false), (false, 500, None, false)],
            vec![
                (true, 500, Some(1000), false),
                (false, 500, Some(1000), false),
            ],
        );
        let wanted = match option {
            ST::Stop => stop,
            ST::Panic => fade,
            _ => cut,
        };
        assert_eq!(mine, wanted, "{option:?}");
        assert!(rig.engine.is_tailing(id(1)), "another list's: {option:?}");
    }
}

#[test]
fn a_list_with_its_second_trigger_on_release_plays_while_the_key_is_held() {
    let mut rig = two_lists(vec![], vec![wait(2, 9.0)], |s| {
        s.second_trigger = ST::HardStop;
        s.second_trigger_on_release = true;
    });
    start_list(&mut rig, 0);
    assert_eq!(rig.state(2), CueState::Running);
    rig.at(500, Input::ListTriggerReleased { list: second() });
    assert_eq!(rig.state(2), CueState::Idle);
    // Off, the release does nothing.
    let mut rig = two_lists(vec![], vec![wait(2, 9.0)], |s| {
        s.second_trigger = ST::HardStop
    });
    start_list(&mut rig, 0);
    rig.at(500, Input::ListTriggerReleased { list: second() });
    assert_eq!(rig.state(2), CueState::Running);
}

/// The release stops each cue of the list that runs, on its own or in groups, paused ones too, in one
/// order, and nothing of another list; a loaded cue stays loaded.
#[test]
fn a_release_stops_all_that_runs_in_its_list_and_nothing_else() {
    let inner = cue(5, group(vec![sound(6), sound(7)]));
    let own = vec![sound(9), cue(4, group(vec![inner])), sound(3), sound(2)];
    let mut rig = two_lists(vec![sound(1)], own, |s| {
        s.second_trigger = ST::Stop;
        s.second_trigger_on_release = true;
    });
    for n in [1, 9, 3, 6] {
        rig.start(0, n);
    }
    rig.at(0, Input::Pause { cue: id(3) });
    let load = Input::Load {
        cue: id(2),
        time: 0.0,
    };
    rig.at(0, load);
    let out = rig.at(500, Input::ListTriggerReleased { list: second() });
    let idle: Vec<CueId> = (out.iter())
        .filter_map(|a| match a {
            Action::StateChanged { cue, state, at } => {
                assert_eq!((*state, *at), (CueState::Idle, 500));
                Some(*cue)
            }
            _ => None,
        })
        .collect();
    assert_eq!(idle, [id(3), id(6), id(9)]);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(2), CueState::Loaded);
}

#[test]
fn a_started_list_fades_out_the_other_lists_and_not_its_own_cues() {
    let mut rig = two_lists(vec![wait(1, 9.0)], vec![wait(2, 9.0), wait(3, 9.0)], |s| {
        s.fade_and_stop_others.enabled = true;
    });
    rig.start(0, 2);
    rig.start(0, 1);
    rig.at(
        0,
        Input::SetPlayhead {
            list: second(),
            cue: Some(id(3)),
        },
    );
    // A GO on it is no start of it.
    rig.at(5, Input::Go { list: second() });
    assert_eq!(rig.state(1), CueState::Running);
    rig.at(
        6,
        Input::Stop {
            cue: id(3),
            fade_out: None,
        },
    );
    rig.at(
        6,
        Input::SetPlayhead {
            list: second(),
            cue: Some(id(3)),
        },
    );
    start_list(&mut rig, 10);
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(rig.state(3), CueState::Running);
}

#[test]
fn a_started_list_ducks_the_other_lists_until_none_of_its_cues_is_active() {
    let duck_of = |out: &[Action], n: u128| -> Vec<f32> {
        out.iter()
            .filter_map(|a| match a {
                Action::DuckVoice { cue, gain, .. } if *cue == id(n) => Some(*gain),
                _ => None,
            })
            .collect()
    };
    let mut first = wait(2, 1.0);
    first.continue_mode = ContinueMode::AutoFollow;
    let mut rig = two_lists(vec![cue(1, audio())], vec![first, wait(3, 1.0)], |s| {
        s.duck_others.enabled = true;
    });
    rig.start(0, 1);
    let out = start_list(&mut rig, 100);
    assert_eq!(duck_of(&out, 1), [db_to_gain(-12.0)]);
    // The cue that follows keeps it down.
    assert!(duck_of(&rig.tick(1100), 1).is_empty());
    assert_eq!(rig.state(3), CueState::Running);
    assert_eq!(duck_of(&rig.tick(2100), 1), [1.0]);
}

#[test]
fn a_list_set_to_auto_load_loads_the_cue_each_go_leaves_standing_by() {
    let mut rig = two_lists(vec![], vec![wait(2, 9.0), wait(3, 9.0)], |s| {
        s.auto_load = true
    });
    start_list(&mut rig, 0);
    assert_eq!(rig.state(3), CueState::Loaded);
}

#[test]
fn starting_a_cart_loads_its_armed_cues_up_to_the_limit_and_starts_none() {
    let tiles: Vec<Cue> = (0..90u16)
        .map(|n| {
            let mut c = wait(100 + u128::from(n), 9.0);
            c.cart_position = Some(CartPosition {
                row: 1 + n / 15,
                column: 1 + n % 15,
            });
            c.armed = n != 1;
            c
        })
        .collect();
    let mut rig = two_lists(vec![], tiles, |_| {});
    rig.ws.cue_lists[1].cart = Some(CartGrid {
        rows: 15,
        columns: 15,
    });
    rig.start(0, 102);
    start_list(&mut rig, 10);
    assert_eq!(rig.state(100), CueState::Loaded);
    assert_eq!(rig.state(101), CueState::Idle, "disarmed");
    assert_eq!(rig.state(102), CueState::Running, "left as it is");
    let loaded = |rig: &Rig| {
        let states = rig.engine.cue_states();
        states.filter(|(_, s)| *s == CueState::Loaded).count()
    };
    assert_eq!(loaded(&rig), MAX_CART_LOADS);
    assert_eq!(
        rig.engine.cart_cues_not_loaded().map(|(_, left)| left),
        Some(90 - 2 - MAX_CART_LOADS)
    );
    // Again: no more of them.
    start_list(&mut rig, 20);
    assert_eq!(loaded(&rig), MAX_CART_LOADS);
}

#[test]
fn a_start_of_a_list_that_plays_nothing_stops_and_ducks_nothing() {
    type Make = fn(&mut Cue);
    let quiet: [(&str, Make); 3] = [
        ("disarmed", |c| c.armed = false),
        ("broken", |c| c.kind = CueKind::Start { target: None }),
        ("an empty group", |c| c.kind = group(vec![])),
    ];
    for (what, make) in quiet {
        let mut standing = wait(2, 9.0);
        make(&mut standing);
        let mut rig = two_lists(vec![cue(1, audio())], vec![standing], |s| {
            s.fade_and_stop_others.enabled = true;
            s.duck_others.enabled = true;
        });
        rig.start(0, 1);
        let out = start_list(&mut rig, 10);
        assert_eq!(rig.state(1), CueState::Running, "{what}");
        assert!(voice_stops(&out).is_empty(), "{what}");
        assert!(
            !out.iter().any(|a| matches!(a, Action::DuckVoice { .. })),
            "{what}"
        );
    }
}
