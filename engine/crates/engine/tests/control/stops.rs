// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Stops, pauses and panics dated before a voice whose start is already on its way to the mixer.
//! An edit of a playing cue's plan, a seek, a rate fade and a device move each start another
//! voice up to a block ahead; whatever stops the show in that block must reach it. Every flow is
//! tried with the stop on each block around the swap.

use crate::devices::{DEV2_NAME, map_patch, on_both, two_device_show};
use crate::playback_rate::rate_fade;
use crate::show::*;
use openlab_core::protocol::{ClientMessage, LogKind, Outcome, ServerMessage, TransportAction};
use openlab_core::{Command, ContinueMode, Cue, CueKind, CueProperty, CueState, DevampMode};
use openlab_core::{FadeCurve, FadeSpec, GroupMode};
use openlab_engine::control::offline::OfflineShow;
use proptest::prelude::*;

const LEVEL: f32 = 0.5;
/// The panic fade of [`workspace`].
const PANIC: u64 = RATE as u64 / 10;
/// The fade-out of a pause: the mixer's 5 ms.
const PAUSE_FADE: u64 = RATE as u64 / 200;
/// The blocks after an edit tried: the swap is 0.1 s after it (800 samples, 12.5 blocks).
const SWAP: std::ops::Range<u64> = 9..16;

/// Cue `n`: a constant level looped until devamped, then two seconds more.
fn looping(n: u128, out: u32) -> Cue {
    let a = wav(&dc(RATE as usize * 4, LEVEL));
    with_slices(audio(n, &a, out), &[(2.0, 0)], 1)
}

fn command(s: &mut OfflineShow, message: ClientMessage) {
    let replies = s.send(message);
    let ok = |m: &ServerMessage| {
        let ok = |o: &Outcome| matches!(o, Outcome::Ok(_));
        matches!(m, ServerMessage::Result { outcome, .. } if ok(outcome))
    };
    assert!(replies.iter().any(ok), "{replies:?}");
}

fn set_fields(s: &mut OfflineShow, n: u128, fields: &serde_json::Value) {
    let id = s.request_id();
    let command_ = Command::SetCueProperty {
        id: crate::show::id(n),
        property: CueProperty::KindFields {
            value: fields.as_object().cloned().unwrap(),
        },
    };
    command(
        s,
        ClientMessage::Command {
            id,
            command: Box::new(command_),
            coalesce: None,
        },
    );
}

/// The loop's end is moved and put back: the sound goes on in a voice of its own.
fn edit_and_undo(s: &mut OfflineShow, n: u128) {
    let slices = serde_json::json!({ "slices": [{ "time": 1.5, "play_count": 0 }] });
    set_fields(s, n, &slices);
    let id = s.request_id();
    command(s, ClientMessage::Undo { id });
}

/// What the engine says of a voice only the sweep of a hard stop found: the stops missed it.
#[track_caller]
fn none_lost(s: &mut OfflineShow, what: &str) {
    let said = format!("{:?}", s.take_outbound());
    assert!(
        !said.contains("no cue owned"),
        "{what}: a stop missed a voice"
    );
}

/// Nothing is heard from sample `from` on, on any output.
#[track_caller]
fn silent_from(s: &OfflineShow, from: u64, what: &str) {
    for ch in 0..2 {
        if let Some(last) = last_nonzero(&s.channel(ch)[from as usize..]) {
            panic!(
                "{what}: output {ch} still sounds {last} samples after {from} (rendered {})",
                s.rendered()
            );
        }
    }
    assert_eq!(s.stalls(), 0, "{what}");
}

fn hard_stop_all(s: &mut OfflineShow) -> u64 {
    s.transport(TransportAction::HardStopAll);
    0
}

fn double_panic(s: &mut OfflineShow) -> u64 {
    s.transport(TransportAction::PANIC);
    s.transport(TransportAction::PANIC);
    0
}

fn panic(s: &mut OfflineShow) -> u64 {
    s.transport(TransportAction::PANIC);
    PANIC
}

fn fading_stop(s: &mut OfflineShow) -> u64 {
    s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: Some(FadeSpec {
            duration: secs(400),
            curve: FadeCurve::Linear,
        }),
    });
    400
}

fn pause_then_double_panic(s: &mut OfflineShow) -> u64 {
    s.transport(TransportAction::PauseAll);
    s.run(5 * BLOCK);
    let at = s.rendered() as usize;
    s.run(5 * BLOCK);
    assert!(
        s.channel(0)[at..].iter().all(|&v| v == 0.0),
        "the paused cue sounds"
    );
    s.transport(TransportAction::ResumeAll);
    s.run(5 * BLOCK);
    double_panic(s)
}

fn pause_resume_at_once_then_hard_stop(s: &mut OfflineShow) -> u64 {
    s.transport(TransportAction::PauseAll);
    s.transport(TransportAction::ResumeAll);
    s.run(5 * BLOCK);
    hard_stop_all(s)
}

/// A stop and how it goes: it returns how long its fade takes.
type Ending = (&'static str, fn(&mut OfflineShow) -> u64);

const ENDINGS: [Ending; 6] = [
    ("hard stop all", hard_stop_all),
    ("double panic", double_panic),
    ("panic", panic),
    ("stop with a fade", fading_stop),
    ("pause, resume, double panic", pause_then_double_panic),
    (
        "pause and resume at once, hard stop all",
        pause_resume_at_once_then_hard_stop,
    ),
];

/// Plays cue 1 of `make`'s show, does `begin` to it, and ends it each way on each block after:
/// it is silent within a block of the end of the stop, and stays so.
fn ends_however_dated(
    make: impl Fn() -> OfflineShow,
    begin: impl Fn(&mut OfflineShow),
    tried: std::ops::Range<u64>,
) {
    let mut wrong = Vec::new();
    for (name, end) in ENDINGS {
        for blocks in tried.clone() {
            let what = format!("{name}, {blocks} blocks after");
            let mut s = make();
            start(&mut s, 1);
            s.run(1600);
            begin(&mut s);
            s.run(blocks * BLOCK);
            let fade = end(&mut s);
            let from = s.now() + fade + BLOCK;
            s.run(PANIC + 2400);
            assert_eq!(s.stalls(), 0, "{what}");
            none_lost(&mut s, &what);
            let heard = (0..2).filter_map(|c| last_nonzero(&s.channel(c)[from as usize..]));
            if let Some(last) = heard.max() {
                wrong.push(format!("{what}: {last} samples more"));
            }
        }
    }
    assert!(wrong.is_empty(), "still sounding:\n{}", wrong.join("\n"));
}

/// The fault a review found: a looping cue's loop end edited and undone while it plays, then
/// stopped. The voice that takes over was sent to start a little after the stop's date, so the
/// mixer did not know it yet: the cue showed idle and sounded on.
#[test]
fn a_stop_in_the_block_an_edited_cues_new_voice_starts_in_silences_it() {
    ends_however_dated(
        || show(workspace(vec![looping(1, 0)])),
        |s| edit_and_undo(s, 1),
        SWAP,
    );
}

/// The same with an echo on the cue: Stop All lets it ring, a hard stop does not, and an echo of
/// what was never heard is not heard either.
#[test]
fn a_stop_dated_before_an_effect_chains_voice_silences_it() {
    ends_however_dated(
        || {
            let c = with_effects(looping(1, 0), &[echo(1, 100, 0.0)]);
            show(workspace(vec![c]))
        },
        |s| edit_and_undo(s, 1),
        SWAP,
    );
}

/// A seek's voice, whose crossfade begins up to a block ahead.
#[test]
fn a_stop_dated_before_a_seeks_voice_silences_it() {
    ends_however_dated(
        || show(workspace(vec![looping(1, 0)])),
        |s| {
            s.transport(TransportAction::Seek {
                cue: id(1),
                position: 1.0,
            });
        },
        0..5,
    );
}

/// A Fade cue moving the rate: the voice is replaced by a gliding one, and by a plain one at the
/// end.
#[test]
fn a_stop_dated_before_a_rate_fades_voice_silences_it() {
    ends_however_dated(
        || {
            show(workspace(vec![
                looping(1, 0),
                rate_fade(2, 1.5, 0.1, false),
            ]))
        },
        |s| {
            start(s, 2);
        },
        0..32,
    );
}

/// A Devamp of a cue whose edited plan's voice waits to take over.
#[test]
fn a_stop_dated_before_a_devamped_cues_voice_silences_it() {
    let devamp = cue(
        2,
        CueKind::Devamp {
            target: Some(id(1)),
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::default(),
        },
    );
    ends_however_dated(
        || show(workspace(vec![looping(1, 0), devamp.clone()])),
        |s| {
            edit_and_undo(s, 1);
            start(s, 2);
        },
        SWAP,
    );
}

/// A Fade cue that stops its target when done, ending on every eighth sample around the swap.
#[test]
fn a_fade_that_stops_its_target_silences_the_voice_that_starts_as_it_ends() {
    for frames in (640..960).step_by(8) {
        let mut fade = crate::live_levels::master_fade(2, 1, frames, -6.0);
        if let CueKind::Fade {
            stop_target_when_done,
            ..
        } = &mut fade.kind
        {
            *stop_target_when_done = true;
        }
        let mut s = show(workspace(vec![looping(1, 0), fade]));
        start(&mut s, 1);
        s.run(1600);
        edit_and_undo(&mut s, 1);
        let at = start(&mut s, 2);
        s.run(4000);
        assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
        silent_from(&s, at + frames + BLOCK, &format!("a fade of {frames}"));
    }
}

/// A cue moved to another device and stopped on each block around the swap: neither device sounds
/// on, whatever is asked of it in between.
#[test]
fn a_stop_dated_before_a_moved_cues_voice_silences_it_on_both_devices() {
    for paused in [false, true] {
        for blocks in SWAP {
            let mut s = two_device_show(vec![looping(1, 0)]);
            s.transport(TransportAction::Start {
                cue: id(1),
                audition: false,
            });
            s.play(1600);
            map_patch(&mut s, patch_id(), DEV2_NAME);
            s.play(blocks * BLOCK);
            if paused {
                s.transport(TransportAction::PauseAll);
                s.play(5 * BLOCK);
                s.transport(TransportAction::ResumeAll);
                s.play(5 * BLOCK);
            }
            let from = s.now() + 2 * BLOCK;
            s.transport(TransportAction::HardStopAll);
            s.play(2400);
            let still = on_both(&s)[from as usize..]
                .iter()
                .rposition(|&(a, b)| a != 0.0 || b != 0.0);
            assert_eq!(still, None, "{blocks} blocks after, paused {paused}");
        }
    }
}

/// Two cues in step, one of them given a new voice: a pause in the block that voice starts in
/// holds both on one sample, so after the resume they are still in step.
#[test]
fn cues_paused_as_one_changes_voice_resume_in_step() {
    let a = wav(&ramp(RATE as usize * 6));
    for blocks in SWAP {
        let one = with_slices(audio(1, &a, 0), &[(5.0, 0)], 1);
        let two = with_slices(audio(2, &a, 1), &[(5.0, 0)], 1);
        let mut s = show(workspace(vec![one, two]));
        for n in [1, 2] {
            start(&mut s, n);
        }
        s.run(1600);
        edit_and_undo(&mut s, 1);
        s.run(blocks * BLOCK);
        s.transport(TransportAction::PauseAll);
        s.run(10 * BLOCK);
        s.transport(TransportAction::ResumeAll);
        s.run(1600);
        let last = |c| *s.channel(c).last().unwrap() * 1_048_576.0;
        assert!(last(0) > 0.0, "{blocks}: not playing");
        assert_eq!(last(0), last(1), "{blocks} blocks after the edit");
    }
}

#[derive(Clone, Debug)]
enum Step {
    Edit(u128),
    Seek(u128, u8),
    Rate,
    Pause,
    Resume,
    Stop(u128),
    Fade(u128),
    Start(u128),
    Panic,
}

fn steps() -> impl Strategy<Value = Vec<(Step, u64)>> {
    let which = 1..=2u128;
    let step = prop_oneof![
        4 => which.clone().prop_map(Step::Edit),
        2 => (which.clone(), 0..15u8).prop_map(|(n, t)| Step::Seek(n, t)),
        1 => Just(Step::Rate),
        2 => Just(Step::Pause),
        3 => Just(Step::Resume),
        1 => which.clone().prop_map(Step::Stop),
        1 => which.clone().prop_map(Step::Fade),
        3 => which.prop_map(Step::Start),
        1 => Just(Step::Panic),
    ];
    // Most waits end around a swap (12.5 blocks after an edit), some at once.
    let wait = prop_oneof![1 => 0..4u64, 3 => 10..15u64];
    proptest::collection::vec((step, wait), 1..8)
}

fn take(s: &mut OfflineShow, step: &Step) {
    let action = match *step {
        Step::Edit(n) => return edit_and_undo(s, n),
        Step::Rate => {
            start(s, 3);
            return;
        }
        Step::Start(n) => {
            start(s, n);
            return;
        }
        Step::Seek(n, t) => TransportAction::Seek {
            cue: id(n),
            position: f64::from(t) / 10.0,
        },
        Step::Pause => TransportAction::PauseAll,
        Step::Resume => TransportAction::ResumeAll,
        Step::Stop(n) => TransportAction::Stop {
            cue: id(n),
            fade_out: None,
        },
        Step::Fade(n) => TransportAction::Stop {
            cue: id(n),
            fade_out: Some(FadeSpec {
                duration: secs(400),
                curve: FadeCurve::Linear,
            }),
        },
        Step::Panic => TransportAction::PANIC,
    };
    s.transport(action);
}

/// Whether the last pause has nothing after it but steps of its own block: its fade-out still
/// sounds, or is still to come.
fn pauses_now(steps: &[(Step, u64)]) -> bool {
    for (step, wait) in steps.iter().rev() {
        match step {
            _ if *wait > 0 => return false,
            Step::Pause => return true,
            Step::Resume => return false,
            _ => {}
        }
    }
    false
}

/// Does `steps` to a show and stops it hard: it is silent within one block, and stays so. A stop in
/// the block of a pause leaves the pause its fade-out, which any stop ends with and none cuts (it is
/// what keeps the pause from clicking). The pause is dated up to a block ahead, where a voice sent
/// earlier starts, so that is over a block and the fade after the stop.
fn hard_stop_silences(steps: &[(Step, u64)], twice: bool) {
    let echoing = with_effects(looping(2, 1), &[echo(1, 300, 50.0)]);
    let cues = vec![looping(1, 0), echoing, rate_fade(3, 1.5, 0.1, false)];
    let mut s = show(workspace(cues));
    for n in [1, 2] {
        start(&mut s, n);
    }
    s.run(640);
    for (step, wait) in steps {
        take(&mut s, step);
        s.run(wait * BLOCK);
    }
    if twice {
        double_panic(&mut s);
    } else {
        hard_stop_all(&mut s);
    }
    let fades = if pauses_now(steps) { PAUSE_FADE } else { 0 };
    let from = s.now() + BLOCK + fades;
    s.run(2400);
    silent_from(&s, from, "hard stop all");
    none_lost(&mut s, "hard stop all");
    for n in 1..=3 {
        assert_eq!(s.control().engine().state(id(n)), CueState::Idle);
    }
}

/// The block of a pause that waits for another cue's new voice.
#[test]
fn a_hard_stop_in_the_block_of_a_pause_is_silent_once_the_pause_has_faded() {
    for twice in [false, true] {
        hard_stop_silences(&[(Step::Edit(2), 12), (Step::Pause, 0)], twice);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// Whatever was done to a show and whenever, Hard Stop All silences it as soon as it may.
    #[test]
    fn hard_stop_all_silences_whatever_went_before(steps in steps(), twice in any::<bool>()) {
        hard_stop_silences(&steps, twice);
    }
}

/// A pause or resume of everything is one message for thousands of cues: it does not look each one
/// up for a log line that is written for its start and its stop only.
#[test]
fn pausing_everything_looks_no_cue_up_for_the_log() {
    let waits: Vec<Cue> = (1..=300)
        .map(|n| cue(n, CueKind::Wait { duration: 100.0 }))
        .collect();
    let ids: Vec<_> = waits.iter().map(|c| c.id).collect();
    let mut s = show(workspace(waits));
    let actions = (ids.iter())
        .map(|&cue| TransportAction::Start {
            cue,
            audition: false,
        })
        .collect();
    s.transport(TransportAction::Batch { actions });
    s.run(BLOCK * 4);
    assert_eq!(s.control().engine().runs(), 300);
    for action in [TransportAction::PauseAll, TransportAction::ResumeAll] {
        let before = s.control().cue_lookups();
        s.transport(action);
        let looked = s.control().cue_lookups() - before;
        assert!(looked < 100, "{looked} cues looked up");
    }
}

/// The log's starts, stops and failures of cue `n`, in order.
fn logged(s: &OfflineShow, n: u128) -> Vec<LogKind> {
    (s.control().show_log().tail(500).into_iter())
        .filter(|e| e.cue == Some(id(n)))
        .map(|e| e.kind)
        .filter(|k| matches!(k, LogKind::CueStart | LogKind::CueStop | LogKind::CueFail))
        .collect()
}

/// Flow: a Timeline group with one sound is started and hard stopped. The log has the start and the
/// stop of both, also when the sound is set to follow, for which both are shown broken at rest.
#[test]
fn the_log_has_the_stops_of_a_group_and_its_child_that_are_shown_broken_at_rest() {
    let path = wav(&dc(RATE as usize * 4, LEVEL));
    for (mode, at_rest) in [
        (ContinueMode::DoNotContinue, CueState::Idle),
        (ContinueMode::AutoFollow, CueState::Broken),
    ] {
        let mut child = audio(1, &path, 0);
        child.continue_mode = mode;
        let kind = CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![child],
        };
        let mut s = show(workspace(vec![cue(10, kind)]));
        go(&mut s);
        s.run(BLOCK * 8);
        s.transport(TransportAction::HardStop { cue: id(10) });
        s.run(BLOCK * 8);
        for n in [1, 10] {
            assert_eq!(s.control().engine().state(id(n)), at_rest, "{mode:?} {n}");
            let log = logged(&s, n);
            assert_eq!(log, [LogKind::CueStart, LogKind::CueStop], "{mode:?} {n}");
        }
    }
}
