// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Preview (CUE-05) and audition (PB-09). Virtual sample clock at
//! 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

use ContinueMode::{AutoContinue as AC, AutoFollow as AF};

/// Everything that is not a preview action or a warning: what the show would notice.
fn show_actions(actions: &[Action]) -> Vec<&Action> {
    actions
        .iter()
        .filter(|a| {
            !matches!(
                a,
                Action::PreviewStart { .. }
                    | Action::PreviewStop { .. }
                    | Action::PreviewChanged { .. }
                    | Action::Warning(_)
            )
        })
        .collect()
}

fn preview_start(actions: &[Action]) -> Option<(CueId, RunId, SampleTime)> {
    actions.iter().find_map(|a| match a {
        Action::PreviewStart { cue, run, at } => Some((*cue, *run, *at)),
        _ => None,
    })
}

fn changed(actions: &[Action]) -> Vec<(CueId, bool, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::PreviewChanged { cue, active, at } => Some((*cue, *active, *at)),
            _ => None,
        })
        .collect()
}

fn stops(actions: &[Action]) -> Vec<(CueId, RunId, SampleTime, Option<StopFade>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::PreviewStop { cue, run, at, fade } => Some((*cue, *run, *at, *fade)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_preview_plays_the_cue_from_its_start_now() {
    let mut rig = Rig::new(vec![timed(sound(1), 2.0, 3.0, AC), sound(2)]);
    let p = rig.preview(500, 1);
    let (cue, run, at) = preview_start(&p).unwrap();
    assert_eq!((cue, at), (id(1), 500), "no pre-wait");
    assert_eq!(changed(&p), vec![(id(1), true, 500)]);
    assert!(show_actions(&p).is_empty(), "{p:?}");
    assert!(rig.engine.is_previewing(id(1)));
    assert_eq!(rig.engine.preview_run(id(1)), Some(run));
    assert_eq!(rig.engine.previewing().collect::<Vec<_>>(), vec![id(1)]);
    // Not a show run: far from the show's ids, and the cue has no show state.
    assert!(run.0 >= PREVIEW_RUN_BASE);
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.engine.run_of(id(1)), None);
    assert_eq!(rig.engine.cue_states().count(), 0);
}

#[test]
fn a_preview_triggers_no_continue_and_ends_with_the_voice() {
    // Auto-follow and auto-continue are both the show's business.
    for mode in [AF, AC] {
        let mut rig = Rig::new(vec![timed(sound(1), 0.0, 1.0, mode), sound(2)]);
        let p = rig.preview(0, 1);
        let (_, run, _) = preview_start(&p).unwrap();
        // The post-wait would have fired at 1000; the voice ends at 1500.
        let tick = rig.at(1200, Input::Tick);
        assert!(tick.is_empty(), "{tick:?}");
        let end = rig.at(
            1500,
            Input::ActionEnded {
                cue: id(1),
                run,
                at: 1500,
            },
        );
        assert_eq!(changed(&end), vec![(id(1), false, 1500)]);
        assert!(
            show_actions(&end).is_empty() && warnings(&end).is_empty(),
            "{end:?}"
        );
        assert!(!rig.engine.is_previewing(id(1)));
        assert_eq!(rig.state(2), CueState::Idle);
        assert_eq!(rig.engine.next_deadline(), None);
    }
}

#[test]
fn a_preview_leaves_the_playhead_the_double_go_timer_and_groups_alone() {
    let child = sound(11);
    let g = cue(10, group(vec![child]));
    let mut rig = Rig::new(vec![sound(1), g, sound(2)]);
    rig.ws.settings.min_go_interval = 1.0;
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(1)));
    // Previewing neither starts the double-GO interval...
    let p = rig.preview(0, 2);
    assert!(show_actions(&p).is_empty());
    let go = rig.go(10);
    assert!(!go.iter().any(|a| matches!(a, Action::GoIgnored { .. })));
    // ...nor restarts it.
    let playhead = rig.engine.playhead(list_id(1));
    rig.preview(900, 11);
    assert_eq!(rig.engine.playhead(list_id(1)), playhead);
    // A previewed child does not make its idle group run (nor does a started one).
    assert_eq!(rig.state(10), CueState::Idle);
    let early = rig.go(950);
    assert!(early.contains(&Action::GoIgnored {
        list: list_id(1),
        reason: GoIgnoredReason::DoubleGo
    }));
    let ok = rig.go(1010);
    assert!(!ok.iter().any(|a| matches!(a, Action::GoIgnored { .. })));
    assert!(rig.engine.is_previewing(id(11)) && rig.engine.is_previewing(id(2)));
}

#[test]
fn a_preview_is_independent_of_the_same_cue_in_the_show() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.go(0);
    let show_run = rig.engine.run_of(id(1)).unwrap();
    let p = rig.preview(100, 1);
    let (_, run, _) = preview_start(&p).unwrap();
    assert_ne!(run, show_run);
    assert_eq!(rig.state(1), CueState::Running);
    // Stopping the show's cue does not stop the preview...
    let stop = rig.at(
        200,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    assert!(stops(&stop).is_empty());
    assert!(rig.engine.is_previewing(id(1)));
    assert_eq!(rig.state(1), CueState::Idle);
    // ...and the show's end report does not end it: only its own run does.
    let end = rig.at(
        300,
        Input::ActionEnded {
            cue: id(1),
            run: show_run,
            at: 300,
        },
    );
    assert!(end.is_empty(), "stale show run: {end:?}");
    assert!(rig.engine.is_previewing(id(1)));
    // Resetting and starting the show's cue again leave it too; stopping the preview leaves the show.
    rig.at(400, Input::Start { cue: id(1) });
    assert_eq!(rig.state(1), CueState::Running);
    let sp = rig.stop_preview(500, 1);
    assert_eq!(stops(&sp).len(), 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(show_actions(&sp).is_empty());
}

#[test]
fn the_shows_run_ids_do_not_depend_on_previews() {
    let ids = |preview: bool| {
        let mut rig = Rig::new(vec![sound(1), sound(2), sound(3)]);
        if preview {
            rig.preview(0, 2);
            rig.preview(0, 3);
        }
        rig.go(10);
        let a = rig.engine.run_of(id(1));
        if preview {
            rig.stop_preview(20, 2);
            rig.preview(20, 2);
        }
        rig.go(30);
        (a, rig.engine.run_of(id(2)))
    };
    assert_eq!(ids(false), ids(true));
}

#[test]
fn a_second_preview_of_a_previewing_cue_is_ignored() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.preview(0, 1);
    let run = rig.engine.preview_run(id(1));
    let again = rig.preview(100, 1);
    assert_eq!(
        again,
        vec![Action::Warning(EngineWarning::PreviewIgnored {
            cue: id(1),
            reason: PreviewIgnoredReason::AlreadyPreviewing
        })]
    );
    assert_eq!(rig.engine.preview_run(id(1)), run, "never restarted");
}

/// A group's preview plays all of it that plays by itself, at once and whatever its mode: its Text
/// cues' pictures with the sounds, each once, and it lasts until the last is stopped. A message is
/// only sent from its own cue.
#[test]
fn a_group_preview_plays_its_text_cues_too_whatever_its_mode_and_sends_no_message() {
    let playlist = GroupMode::Playlist {
        shuffle: false,
        loop_: false,
    };
    for mode in [
        GroupMode::Timeline,
        GroupMode::StartFirstAndEnter,
        GroupMode::StartFirstAndGoToNext,
        playlist,
        GroupMode::StartRandom,
    ] {
        let mut off = cue(4, text());
        off.armed = false;
        let inner = cue(5, group(vec![cue(6, text())]));
        let children = vec![
            sound(1),
            timed(cue(2, text()), 3.0, 0.0, AF),
            crate::network::network(3),
            off,
            inner,
        ];
        let mut ws = workspace(vec![
            cue(
                10,
                CueKind::Group {
                    crossfade: Default::default(),
                    mode,
                    children,
                },
            ),
            sound(20),
        ]);
        ws.stages = vec![Stage::new(stage_id(1), "Stage", 1920, 1080)];
        let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
        let p = rig.preview(500, 10);
        let started = [1, 2, 6].map(|n| (id(n), true, 500));
        assert_eq!(changed(&p)[..3], started, "{mode:?}");
        assert_eq!(changed(&p)[3..], [(id(10), true, 500)], "{mode:?}");
        assert!(show_actions(&p).is_empty(), "{mode:?}: {p:?}");
        assert!(warnings(&p).is_empty(), "{mode:?}: {p:?}");
        assert_eq!(rig.tick(60_000), vec![], "{mode:?}: a text stays");
        let stopped = rig.at(60_000, Input::StopPreview { cue: Some(id(10)) });
        assert_eq!(stops(&stopped).len(), 3, "{mode:?}");
        assert_eq!(rig.engine.previewing().count(), 0, "{mode:?}");
    }
}

#[test]
fn only_playable_audio_cues_are_previewed() {
    let mut rig = Rig::new(vec![memo(1), sound(2), cue(3, group(vec![memo(4)]))]);
    assert_eq!(
        rig.preview(0, 1),
        vec![Action::Warning(EngineWarning::PreviewIgnored {
            cue: id(1),
            reason: PreviewIgnoredReason::NotAudio
        })]
    );
    // A group with no audio cue in it has nothing to play (QLab check V1).
    assert_eq!(
        rig.preview(0, 3),
        vec![Action::Warning(EngineWarning::PreviewIgnored {
            cue: id(3),
            reason: PreviewIgnoredReason::NothingToPreview
        })]
    );
    assert!(!rig.engine.is_previewing(id(3)));
    assert_eq!(
        rig.preview(0, 99),
        vec![Action::Warning(EngineWarning::UnknownCue { cue: id(99) })]
    );
    // A cue with problems is refused, as any start is.
    rig.at(
        1,
        Input::MediaStatus {
            media: MediaRef::new("media/a.wav"),
            status: MediaStatus::Missing,
        },
    );
    let broken = rig.preview(2, 2);
    assert_eq!(
        warnings(&broken),
        vec![EngineWarning::CueBroken { cue: id(2) }]
    );
    assert!(preview_start(&broken).is_none());
    assert!(!rig.engine.is_previewing(id(2)));
}

/// QLab check V2: QLab does not play a preview of a disarmed cue.
#[test]
fn a_disarmed_cue_cannot_be_previewed() {
    let mut c = sound(1);
    c.armed = false;
    let mut rig = Rig::new(vec![c]);
    assert_eq!(
        rig.preview(0, 1),
        vec![Action::Warning(EngineWarning::PreviewIgnored {
            cue: id(1),
            reason: PreviewIgnoredReason::Disarmed
        })]
    );
    assert!(!rig.engine.is_previewing(id(1)));
}

#[test]
fn stopping_a_preview_fades_it_out_briefly_and_is_idempotent() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.preview(100, 1);
    rig.preview(100, 2);
    let (_, run1) = (id(1), rig.engine.preview_run(id(1)).unwrap());
    let stop = rig.stop_preview(400, 1);
    let fade = StopFade {
        frames: 50,
        curve: FadeCurve::Linear,
    };
    assert_eq!(stops(&stop), vec![(id(1), run1, 400, Some(fade))]);
    assert_eq!(changed(&stop), vec![(id(1), false, 400)]);
    assert!(rig.engine.is_previewing(id(2)), "only that cue");
    // Already stopped: nothing. The voice's late end report is stale.
    assert!(rig.stop_preview(410, 1).is_empty());
    let late = rig.at(
        460,
        Input::ActionEnded {
            cue: id(1),
            run: run1,
            at: 450,
        },
    );
    assert!(late.is_empty(), "{late:?}");
    // None stops every preview, in id order.
    let all = rig.at(500, Input::StopPreview { cue: None });
    assert_eq!(stops(&all).len(), 1);
    assert!(rig.engine.previewing().next().is_none());
    // And it can be previewed again, on a new voice.
    let p = rig.preview(600, 1);
    assert_ne!(preview_start(&p).unwrap().1, run1);
}

#[test]
fn a_stop_is_never_dated_before_the_preview_started() {
    // The clock going back (device restart) must not date a stop before its start.
    let mut rig = Rig::new(vec![sound(1)]);
    rig.preview(1000, 1);
    let stop = rig.stop_preview(10, 1);
    assert_eq!(stops(&stop)[0].2, 1000);
}

#[test]
fn a_panic_with_no_panic_time_stops_previews_at_once() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.ws.settings.panic_duration = 0.0;
    rig.preview(0, 1);
    rig.preview(0, 2);
    let panic = rig.at(300, Input::PANIC);
    let s = stops(&panic);
    assert_eq!(s.len(), 2);
    assert!(
        s.iter()
            .all(|(_, _, at, fade)| *at == 300 && fade.is_none())
    );
    assert_eq!(changed(&panic).len(), 2);
    assert_eq!(rig.engine.previewing().count(), 0);
    assert_eq!(rig.engine.next_deadline(), None);
}

#[test]
fn a_failed_preview_frees_its_voice_and_does_not_break_the_cue() {
    let mut rig = Rig::new(vec![sound(1)]);
    let (_, run, _) = preview_start(&rig.preview(0, 1)).unwrap();
    let fail = rig.at(
        50,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(stops(&fail), vec![(id(1), run, 50, None)]);
    assert_eq!(changed(&fail), vec![(id(1), false, 50)]);
    assert_eq!(
        warnings(&fail),
        vec![EngineWarning::PreviewFailed {
            cue: id(1),
            reason: BrokenReason::StreamFailed
        }]
    );
    assert_eq!(rig.state(1), CueState::Idle, "the show's cue is not broken");
    assert_eq!(rig.engine.broken_reason(id(1)), None);
}

#[test]
fn deleting_or_changing_a_previewed_cue_stops_its_preview() {
    let mut rig = Rig::new(vec![sound(1), sound(2), memo(3)]);
    rig.preview(0, 1);
    rig.preview(0, 2);
    rig.ws.cue_lists[0].cues.remove(0);
    let edit = rig.at(10, Input::Tick);
    assert_eq!(stops(&edit).len(), 1);
    assert_eq!(stops(&edit)[0].3, None, "hard");
    assert!(!rig.engine.is_previewing(id(1)));
    // Changed into a cue that is not audio: the voice no longer belongs to it.
    rig.ws.cue_lists[0].cues[0].kind = CueKind::Memo;
    let edit = rig.at(20, Input::Tick);
    assert_eq!(stops(&edit).len(), 1);
    assert_eq!(rig.engine.previewing().count(), 0);
}

#[test]
fn a_preview_does_not_use_the_chain_budget_nor_start_other_cues() {
    // A Start cue's target and a cycle are the show's; previewing a sound next to them does
    // nothing to either.
    let mut rig = Rig::new(vec![
        cue(
            1,
            CueKind::Start {
                target: Some(id(2)),
            },
        ),
        sound(2),
    ]);
    let p = rig.preview(0, 2);
    assert!(show_actions(&p).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Idle);
}

// ----- auditions (PB-09) -----

const PHONES: u128 = 2;

fn phones() -> AuditionOutputs {
    AuditionOutputs {
        audio: AuditionOutput::Patch(patch_id(PHONES)),
        ..AuditionOutputs::default()
    }
}

/// `cues` on patch 1, the house, with auditions on patch 2, the operator's headphones.
fn stage_and_phones(cues: Vec<Cue>) -> Rig {
    let mut ws = workspace(cues);
    ws.patches.push(patch(PHONES, 2));
    ws.settings.audition = phones();
    ws.settings.panic_duration = 1.0;
    Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap())
}

impl Rig {
    fn audition(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::AuditionStart { cue: id(n) })
    }

    fn audition_go(&mut self, now: SampleTime) -> Vec<Action> {
        self.at(now, Input::AuditionGo { list: list() })
    }

    /// The run of the cue's audition, or its preview's.
    fn audition_run(&self, n: u128) -> RunId {
        let mut runs = self.engine.audition_runs();
        runs.find(|(c, ..)| *c == id(n)).unwrap().1
    }

    /// The voice of the cue's audition ends on `now`.
    fn audition_ended(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        let (cue, run) = (id(n), self.audition_run(n));
        self.at(now, Input::ActionEnded { cue, run, at: now })
    }

    fn audition_state(&self, n: u128) -> CueState {
        self.engine.audition_state(id(n))
    }

    /// The state a client draws.
    fn shown(&self, n: u128) -> CueState {
        self.engine.shown_state(id(n))
    }

    fn auditioning(&self) -> Vec<CueId> {
        self.engine.auditioning().collect()
    }

    fn patch_reads(&mut self, now: SampleTime, n: u128, resolution: PatchResolution) {
        let patch = patch_id(n);
        self.at(now, Input::PatchStatus { patch, resolution });
    }
}

/// The auditions' voice actions, taken out of their wrapping, with where they go.
fn auditioned(actions: &[Action]) -> Vec<(AuditionOutputs, Action)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Audition { outputs, action } => Some((*outputs, (**action).clone())),
            _ => None,
        })
        .collect()
}

fn audition_voices(actions: &[Action]) -> Vec<Action> {
    auditioned(actions).into_iter().map(|(_, a)| a).collect()
}

/// Whether anything of `actions` reaches a voice or an output of the show.
fn reaches_house(action: &Action) -> bool {
    !matches!(
        action,
        Action::Audition { .. }
            | Action::AuditionChanged { .. }
            | Action::AuditionStateChanged { .. }
            | Action::StateChanged { .. }
            | Action::PreviewChanged { .. }
            | Action::PreviewFading { .. }
            | Action::PlayheadChanged { .. }
            | Action::Went { .. }
            | Action::Warning(_)
    )
}

#[track_caller]
fn house_untouched(actions: &[Action]) {
    let heard: Vec<&Action> = actions.iter().filter(|a| reaches_house(a)).collect();
    assert!(heard.is_empty(), "{heard:?}");
}

fn marks(actions: &[Action]) -> Vec<(CueId, bool)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::AuditionChanged { cue, active, .. } => Some((*cue, *active)),
            _ => None,
        })
        .collect()
}

fn left_alone(cue: u128, by: Option<u128>) -> EngineWarning {
    EngineWarning::AuditionInShow {
        cue: id(cue),
        by: by.map(id),
    }
}

/// The 50 ms with which a cue started in the show leaves its audition.
const LEAVES: Option<StopFade> = Some(StopFade {
    frames: 50,
    curve: FadeCurve::Linear,
});

#[test]
fn an_audition_go_is_told_as_one_and_only_when_it_starts_something() {
    let mut rig = stage_and_phones(vec![sound(1), sound(2), sound(3)]);
    assert_eq!(gone(&rig.audition_go(100)), [(id(1), true)]);
    // It plays in the show, so nothing auditions; and that is not told of a later start.
    rig.start(200, 2);
    assert!(gone(&rig.audition_go(300)).is_empty());
    assert!(gone(&rig.audition(400, 2)).is_empty());
    assert!(gone(&rig.audition(500, 3)).is_empty());
    rig.at(600, Input::HardStopAll);
    assert_eq!(gone(&rig.audition_go(700)), [(id(3), true)]);
    // One that is paused goes on.
    rig.pause(800, 3);
    rig.set_playhead(900, 3);
    assert_eq!(gone(&rig.audition_go(1000)), [(id(3), true)]);
    rig.set_playhead(1100, 1);
    assert_eq!(gone(&rig.go(1200)), [(id(1), false)]);
}

#[test]
fn an_audition_stays_one_through_its_whole_chain() {
    let mut rig = stage_and_phones(vec![
        timed(sound(1), 0.0, 0.2, AC),
        timed(sound(2), 0.1, 0.0, AF),
        sound(3),
        sound(4),
    ]);
    let go = rig.audition_go(100);
    house_untouched(&go);
    assert_eq!(voice_starts(&audition_voices(&go)), vec![(id(1), 100)]);
    assert_eq!(auditioned(&go)[0].0, phones());
    assert_eq!(marks(&go), vec![(id(1), true)]);
    // The playhead passes the sequence, as at any GO.
    assert_eq!(rig.playhead(), Some(id(4)));
    let second = rig.tick(400);
    house_untouched(&second);
    assert_eq!(voice_starts(&audition_voices(&second)), vec![(id(2), 400)]);
    let third = rig.audition_ended(900, 2);
    house_untouched(&third);
    assert_eq!(voice_starts(&audition_voices(&third)), vec![(id(3), 900)]);
    assert_eq!(marks(&third), vec![(id(3), true), (id(2), false)]);
    assert_eq!(rig.auditioning(), vec![id(1), id(3)]);
    assert!(is_audition_run(rig.audition_run(3)));
    // Tried, not played.
    assert_eq!(rig.engine.played().count(), 0);
    // The next GO is the show's.
    let house = rig.go(1000);
    assert_eq!(voice_starts(&house), vec![(id(4), 1000)]);
    assert!(auditioned(&house).is_empty());
}

#[test]
fn auditions_of_a_group_run_its_children_as_auditions_and_leave_the_shows_run_of_it_alone() {
    let playlist = |n, children| {
        let mode = GroupMode::Playlist {
            loop_: false,
            shuffle: false,
        };
        cue(
            n,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        )
    };
    let mut rig = stage_and_phones(vec![playlist(10, vec![sound(11), sound(12)])]);
    let go = rig.audition_go(0);
    house_untouched(&go);
    assert_eq!(voice_starts(&audition_voices(&go)), vec![(id(11), 0)]);
    let next = rig.audition_ended(500, 11);
    house_untouched(&next);
    assert_eq!(voice_starts(&audition_voices(&next)), vec![(id(12), 500)]);
    rig.audition_ended(900, 12);
    assert!(rig.auditioning().is_empty());
    // In the show, with a child tried beside it: the playlist does not move on.
    let mut rig = stage_and_phones(vec![playlist(10, vec![sound(11), sound(12), sound(13)])]);
    rig.start(0, 10);
    house_untouched(&rig.audition(100, 12));
    let ended = rig.audition_ended(200, 12);
    house_untouched(&ended);
    assert!(auditioned(&ended).is_empty(), "{ended:?}");
    assert_eq!(rig.state(11), CueState::Running);
    // The playlist gets to a child being tried: the show has it.
    rig.audition(300, 12);
    let moved = rig.ended(400, 11, 400);
    assert_eq!(voice_starts(&moved), vec![(id(12), 400)]);
    assert_eq!(
        voice_stops(&audition_voices(&moved)),
        vec![(id(12), 400, LEAVES)]
    );
}

#[test]
fn an_auditioned_cue_never_touches_one_playing_in_the_show() {
    let target = Some(id(1));
    let kinds = [
        CueKind::Start { target },
        CueKind::Stop { target },
        CueKind::Pause { target },
        CueKind::Reset {
            target,
            target_type: Default::default(),
            target_patch: None,
        },
        fade(1),
    ];
    for kind in kinds {
        let mut rig = stage_and_phones(vec![sound(1), cue(2, kind.clone())]);
        rig.start(0, 1);
        let acts = rig.audition(100, 2);
        house_untouched(&acts);
        assert!(auditioned(&acts).is_empty(), "{kind:?}: {acts:?}");
        let by = (!matches!(kind, CueKind::Start { .. })).then_some(2);
        assert_eq!(warnings(&acts), vec![left_alone(1, by)], "{kind:?}");
        assert_eq!(rig.state(1), CueState::Running);
        // A Fade that stops its target when done stops nothing either.
        house_untouched(&rig.tick(6000));
        assert_eq!(rig.state(1), CueState::Running);
    }
    // Nor one it stops or ducks as one of the others.
    let mut others = sound(2);
    others.fade_and_stop_others.enabled = true;
    others.duck_others.enabled = true;
    let mut rig = stage_and_phones(vec![sound(1), others, sound(3)]);
    rig.start(0, 1);
    rig.audition(10, 3);
    let acts = rig.audition(100, 2);
    house_untouched(&acts);
    // What is auditioning beside it is another matter.
    assert_eq!(voice_stops(&audition_voices(&acts)).len(), 1);
    assert_eq!(
        warnings(&acts),
        vec![left_alone(1, Some(2)), left_alone(1, Some(2))]
    );
    assert_eq!(rig.state(1), CueState::Running);
}

#[test]
fn a_cue_of_the_show_never_touches_an_audition_but_by_starting_it() {
    let target = Some(id(1));
    for kind in [
        CueKind::Stop { target },
        CueKind::Pause { target },
        CueKind::Reset {
            target,
            target_type: Default::default(),
            target_patch: None,
        },
        fade(1),
    ] {
        let mut others = cue(2, kind.clone());
        others.fade_and_stop_others.enabled = true;
        others.duck_others.enabled = true;
        let mut rig = stage_and_phones(vec![sound(1), others]);
        rig.audition(0, 1);
        let acts = rig.start(100, 2);
        assert!(auditioned(&acts).is_empty(), "{kind:?}: {acts:?}");
        assert!(auditioned(&rig.tick(6000)).is_empty());
        assert_eq!(rig.auditioning(), vec![id(1)], "{kind:?}");
    }
}

/// A Fade of a group with one cue playing in the show and one auditioning moves only those of its
/// own side, each from its own level.
#[test]
fn fades_and_level_edits_keep_to_their_side() {
    let mut fade_group = cue(3, fade(10));
    if let CueKind::Fade { levels, .. } = &mut fade_group.kind {
        levels.master_db = Some(-6.0);
    }
    let mut rig = stage_and_phones(vec![
        cue(10, group(vec![sound(1), sound(2)])),
        fade_group.clone(),
    ]);
    rig.start(0, 1);
    rig.audition(0, 2);
    let ramped = |actions: &[Action]| -> Vec<CueId> {
        (actions.iter())
            .filter_map(|a| match a {
                Action::Ramp { cue, .. } => Some(*cue),
                _ => None,
            })
            .collect()
    };
    let tried = rig.audition(100, 3);
    house_untouched(&tried);
    assert_eq!(ramped(&audition_voices(&tried)), vec![id(2)]);
    let shown = rig.start(200, 3);
    assert_eq!(ramped(&shown), vec![id(1)]);
    // An edit reaches each voice by its own way.
    for n in [1, 2] {
        if let CueKind::Audio { levels, .. } = &mut rig.find_mut(n).kind {
            levels.outputs = vec![out(-3.0), out(0.0)];
        }
    }
    let edit = rig.tick(300);
    assert_eq!(ramped(&edit), vec![id(1)]);
    assert_eq!(ramped(&audition_voices(&edit)), vec![id(2)]);
    // So does a live level, which leaves a preview alone as an edit does.
    let mut live = |now, n| {
        let values = vec![(LevelParam::Master, -20.0)];
        rig.at(now, Input::SetLive { cue: id(n), values })
    };
    let (shown, tried) = (live(400, 1), live(400, 2));
    assert_eq!(ramped(&shown), vec![id(1)]);
    house_untouched(&tried);
    assert_eq!(ramped(&audition_voices(&tried)), vec![id(2)]);
    let heard = rig.engine.live_values(id(2), 500);
    assert!(heard.contains(&(LevelParam::Master, db_to_gain(-20.0))));
}

#[test]
fn a_cue_started_in_the_show_leaves_its_audition() {
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.audition(0, 1);
    let go = rig.go(500);
    assert_eq!(voice_starts(&go), vec![(id(1), 500)]);
    assert_eq!(
        voice_stops(&audition_voices(&go)),
        vec![(id(1), 500, LEAVES)]
    );
    // The state to draw is the show's from now on.
    assert_eq!(rig.shown(1), CueState::Running);
    assert_eq!(rig.audition_state(1), CueState::Stopping);
    let states: Vec<CueState> = changes(&go, 1).into_iter().map(|(s, _)| s).collect();
    assert_eq!(states, vec![CueState::PreWaiting, CueState::Running]);
    // It fades out undisturbed, and only then loses its mark.
    let during = rig.tick(520);
    assert!(during.is_empty(), "{during:?}");
    let after = rig.tick(550);
    assert_eq!(marks(&after), vec![(id(1), false)]);
    assert!(changes(&after, 1).is_empty(), "{after:?}");
    assert_eq!(rig.state(1), CueState::Running);
    // A paused one goes at once, and the show plays from the start.
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.audition(0, 1);
    rig.pause(100, 1);
    assert_eq!(rig.shown(1), CueState::Paused);
    assert_eq!(rig.state(1), CueState::Idle, "the show has none of it");
    let go = rig.go(500);
    assert!(go.contains(&Action::StartVoice {
        cue: id(1),
        run: rig.run(1),
        at: 500,
        offset: 0
    }));
    assert_eq!(voice_stops(&audition_voices(&go)), vec![(id(1), 500, None)]);
    assert!(rig.auditioning().is_empty());
}

/// Flow "Already in the show": the cue goes on, whatever its second trigger, paused too.
#[test]
fn a_cue_playing_in_the_show_is_not_auditioned() {
    let mut twice = sound(1);
    twice.second_trigger = SecondTrigger::HardStopAndRestart;
    let mut rig = stage_and_phones(vec![twice, sound(2)]);
    rig.start(0, 1);
    let refused = rig.audition_go(100);
    house_untouched(&refused);
    assert_eq!(warnings(&refused), vec![left_alone(1, None)]);
    assert_eq!(rig.playhead(), Some(id(2)), "a GO all the same");
    rig.pause(200, 1);
    house_untouched(&rig.audition(300, 1));
    assert_eq!(rig.state(1), CueState::Paused);
    assert!(rig.auditioning().is_empty());
}

/// The cue plays in the show and is previewed on the audition outputs: two voices, which end,
/// fail, seek and pause apart.
#[test]
fn a_cue_plays_in_the_show_and_in_an_audition_preview_at_once() {
    let mut rig = stage_and_phones(vec![timed(sound(1), 1.0, 0.5, AC), sound(2)]);
    rig.start(0, 1);
    rig.tick(1000);
    let cue = id(1);
    let tried = rig.at(1100, Input::AuditionPreview { cue });
    house_untouched(&tried);
    let (outputs, start) = auditioned(&tried)[0].clone();
    assert_eq!(outputs, phones());
    assert!(matches!(start, Action::PreviewStart { at: 1100, .. }));
    assert_eq!(marks(&tried), vec![(cue, true)]);
    let run = rig.audition_run(1);
    assert_ne!(run, rig.run(1));
    // Previewed once at a time, wherever.
    let again = rig.preview(1200, 1);
    let reason = PreviewIgnoredReason::AlreadyPreviewing;
    assert_eq!(
        warnings(&again),
        vec![EngineWarning::PreviewIgnored { cue, reason }]
    );
    // The show's stop is not the preview's, nor the other way round.
    rig.stop(1300, 1);
    assert_eq!(rig.auditioning(), vec![cue]);
    rig.start(1400, 1);
    let failed = rig.at(
        1500,
        Input::ActionFailed {
            cue,
            run,
            reason: BrokenReason::DeviceLost,
        },
    );
    house_untouched(&failed);
    assert_eq!(marks(&failed), vec![(cue, false)]);
    assert_eq!(rig.state(1), CueState::PreWaiting);
}

#[test]
fn an_audition_whose_output_is_gone_is_skipped_and_its_sequence_keeps_time() {
    let away = PatchResolution::DeviceMissing {
        device: "Phones".into(),
    };
    let unusable = |n, resolution: &PatchResolution| EngineWarning::AuditionOutputUnusable {
        cue: id(n),
        problem: CueProblem::DeviceUnavailable {
            patch: patch_id(PHONES),
            resolution: resolution.clone(),
        },
    };
    for resolution in [away.clone(), PatchResolution::Unmapped] {
        let mut rig = stage_and_phones(vec![timed(sound(1), 0.0, 0.3, AC), sound(2), sound(3)]);
        rig.patch_reads(0, PHONES, resolution.clone());
        let go = rig.audition_go(100);
        house_untouched(&go);
        assert!(auditioned(&go).is_empty(), "{go:?}");
        assert_eq!(warnings(&go), vec![unusable(1, &resolution)]);
        assert_eq!(rig.state(1), CueState::Idle, "the row is not broken");
        // Back in time for the next of the sequence, which plays when it would have.
        let channels = vec![0, 1];
        let device = "Phones".into();
        rig.patch_reads(200, PHONES, PatchResolution::Mapped { device, channels });
        let next = rig.tick(400);
        house_untouched(&next);
        assert_eq!(voice_starts(&audition_voices(&next)), vec![(id(2), 400)]);
        // In the show nothing was ever wrong.
        assert_eq!(voice_starts(&rig.go(500)), vec![(id(3), 500)]);
    }
    // Gone while the cue waits: told then.
    let mut rig = stage_and_phones(vec![timed(sound(1), 0.5, 0.0, AF), sound(2)]);
    rig.audition(0, 1);
    rig.patch_reads(100, PHONES, away.clone());
    let due = rig.tick(500);
    house_untouched(&due);
    assert!(auditioned(&due).is_empty(), "{due:?}");
    assert_eq!(warnings(&due), vec![unusable(1, &away), unusable(2, &away)]);
}

/// Flow "Away from the theatre".
#[test]
fn a_cue_broken_only_for_its_own_output_is_auditioned_elsewhere() {
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.patch_reads(0, 1, PatchResolution::Unmapped);
    assert_eq!(rig.state(1), CueState::Broken);
    let tried = rig.audition(100, 1);
    house_untouched(&tried);
    assert_eq!(voice_starts(&audition_voices(&tried)), vec![(id(1), 100)]);
    assert_eq!(rig.shown(1), CueState::Running);
    rig.audition_ended(900, 1);
    assert_eq!(rig.shown(1), CueState::Broken);
    // Left on its own output it is as broken as in the show.
    rig.ws.settings.audition = AuditionOutputs::default();
    let left = rig.audition(1000, 1);
    assert!(auditioned(&left).is_empty());
    assert!(matches!(
        warnings(&left)[..],
        [EngineWarning::AuditionOutputUnusable { .. }]
    ));
    // A cue with no file plays nowhere.
    rig.ws.settings.audition = phones();
    if let CueKind::Audio { media, .. } = &mut rig.find_mut(1).kind {
        *media = None;
    }
    let cue = id(1);
    let broken = rig.audition(1100, 1);
    assert_eq!(warnings(&broken), vec![EngineWarning::CueBroken { cue }]);
}

/// Sent to the house in the settings while a sequence is tried in the headphones: what was begun
/// there stays there to its end.
#[test]
fn an_audition_keeps_the_outputs_it_began_on() {
    let mut rig = stage_and_phones(vec![
        timed(sound(1), 0.2, 0.0, AF),
        cue(10, group(vec![sound(11)])),
        sound(3),
    ]);
    rig.audition_go(0);
    rig.ws.settings.audition = AuditionOutputs::default();
    let first = rig.tick(200);
    assert_eq!(auditioned(&first)[0].0, phones());
    let group = rig.audition_ended(300, 1);
    assert_eq!(voice_starts(&audition_voices(&group)), vec![(id(11), 300)]);
    assert!(auditioned(&group).iter().all(|(on, _)| *on == phones()));
    // A new one takes the new choice: said, and still told apart from the show's.
    let new = rig.audition(400, 3);
    house_untouched(&new);
    assert_eq!(auditioned(&new)[0].0, AuditionOutputs::default());
}

#[test]
fn an_auditions_messages_and_patch_fades_go_where_its_rows_say() {
    let midi = |n| MidiPatchId(uuid::Uuid::from_u128(n));
    let network = CueKind::Network {
        destination: net_id(1),
        address: "/lx/go".into(),
        args: vec![],
        send: Default::default(),
    };
    let message = CueKind::Midi {
        patch: Some(midi(1)),
        message: Box::default(),
    };
    let mut patch_fade = fade(1);
    if let CueKind::Fade {
        target_type,
        target_patch,
        patch_levels,
        ..
    } = &mut patch_fade
    {
        *target_type = TargetType::Patch;
        *target_patch = Some(patch_id(1));
        patch_levels.master_db = Some(-6.0);
    }
    let mut rig = stage_and_phones(vec![cue(1, network), cue(2, message), cue(3, patch_fade)]);
    // Chosen by no one, neither reaches the desk, though the same cues do in the show.
    let default = AuditionOutputs::default();
    assert_eq!(
        (default.network, default.midi, default.patch_cues),
        (
            AuditionOutput::None,
            AuditionOutput::None,
            AuditionPatchCues::None
        )
    );
    for n in [1, 2] {
        rig.ws.midi_patches.push(MidiPatch {
            id: midi(n),
            name: "Desk".into(),
            device: Some("Port".into()),
        });
    }
    let mut elsewhere = rig.ws.network_patches[0].clone();
    elsewhere.id = net_id(2);
    rig.ws.network_patches.push(elsewhere);
    let mut sent = |now, network, midi_to, patch_cues| {
        rig.ws.settings.audition = AuditionOutputs {
            network,
            midi: midi_to,
            patch_cues,
            ..phones()
        };
        let mut all = Vec::new();
        for n in 1..=3 {
            all.extend(rig.audition(now, n));
            let cue = id(n);
            if n < 3 {
                all.extend(rig.at(now, Input::AuditionPreview { cue }));
            }
        }
        rig.at(now + 1, Input::StopAll);
        let osc: Vec<_> = (all.iter())
            .filter_map(|a| match a {
                Action::SendNetwork { destination, .. } => Some(*destination),
                _ => None,
            })
            .collect();
        let notes: Vec<_> = (all.iter())
            .filter_map(|a| match a {
                Action::SendMidi { patch, .. } => Some(*patch),
                _ => None,
            })
            .collect();
        let ramps = (all.iter())
            .filter(|a| matches!(a, Action::PatchRamp { .. }))
            .count();
        (osc, notes, ramps)
    };
    assert_eq!(
        sent(
            0,
            AuditionOutput::None,
            AuditionOutput::None,
            AuditionPatchCues::None
        ),
        (vec![], vec![], 0)
    );
    assert_eq!(
        sent(
            10,
            AuditionOutput::Patch(net_id(2)),
            AuditionOutput::Patch(midi(2)),
            AuditionPatchCues::None
        ),
        (vec![net_id(2); 2], vec![midi(2); 2], 0)
    );
    assert_eq!(
        sent(
            20,
            AuditionOutput::Unchanged,
            AuditionOutput::Unchanged,
            AuditionPatchCues::Unchanged
        ),
        (vec![net_id(1); 2], vec![midi(1); 2], 1)
    );
    // A MIDI cue with no patch of its own says so instead of passing for sent.
    if let CueKind::Midi { patch, .. } = &mut rig.find_mut(2).kind {
        *patch = None;
    }
    rig.ws.settings.audition.midi = AuditionOutput::Patch(midi(2));
    let unset = EngineWarning::AuditionOutputUnusable {
        cue: id(2),
        problem: CueProblem::MidiPatchUnset,
    };
    assert_eq!(warnings(&rig.audition(30, 2)), vec![unset]);
}

#[test]
fn panic_stop_all_and_pause_all_take_the_auditions_with_the_show() {
    let playing = || {
        let mut rig = stage_and_phones(vec![sound(1), sound(2), sound(3)]);
        rig.start(0, 1);
        rig.audition(0, 2);
        rig.at(0, Input::AuditionPreview { cue: id(3) });
        rig
    };
    let mut rig = playing();
    let first = rig.at(100, Input::PANIC);
    let fades = Some(StopFade {
        frames: 1000,
        curve: PANIC_CURVE,
    });
    assert_eq!(voice_stops(&first), vec![(id(1), 100, fades)]);
    let tried = audition_voices(&first);
    assert_eq!(voice_stops(&tried), vec![(id(2), 100, fades)]);
    assert_eq!(stops(&tried)[0].3, fades);
    // Both fade as long, so both keep their marks as long.
    assert_eq!(rig.auditioning(), vec![id(2), id(3)]);
    let second = rig.at(200, Input::PANIC);
    assert_eq!(rig.auditioning(), vec![]);
    assert_eq!(voice_stops(&second), vec![(id(1), 200, None)]);
    let tried = audition_voices(&second);
    assert_eq!(voice_stops(&tried), vec![(id(2), 200, None)]);
    assert_eq!(stops(&tried)[0].3, None);
    assert_eq!(rig.engine.next_deadline(), None);
    // Left to fade, the preview's mark goes when its sound does, beside a run of its cue in the show.
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.start(0, 1);
    rig.at(0, Input::AuditionPreview { cue: id(1) });
    rig.at(100, Input::PANIC);
    rig.tick(1000);
    assert_eq!(rig.auditioning(), vec![id(1)]);
    let over = rig.tick(1100);
    assert_eq!(rig.auditioning(), vec![]);
    let (cue, at) = (id(1), 1100);
    assert!(over.contains(&Action::AuditionChanged {
        cue,
        active: false,
        at
    }));
    // The first press came before anything auditioned: the next is the second all the same.
    let mut rig = stage_and_phones(vec![sound(1), sound(2)]);
    rig.start(0, 1);
    rig.at(100, Input::PANIC);
    rig.audition(200, 2);
    let second = rig.at(300, Input::PANIC);
    assert_eq!(
        voice_stops(&audition_voices(&second)),
        vec![(id(2), 300, None)]
    );
    let mut rig = playing();
    let paused = audition_voices(&rig.at(100, Input::PauseAll));
    assert_eq!(paused.len(), 2);
    assert!(
        paused
            .iter()
            .all(|a| matches!(a, Action::PauseVoice { .. }))
    );
    let resumed = audition_voices(&rig.at(200, Input::ResumeAll));
    assert_eq!(resumed.len(), 2);
    let stopped = rig.at(300, Input::StopAll);
    assert_eq!(audition_voices(&stopped).len(), 2);
    assert!(rig.auditioning().is_empty() && !rig.engine.has_active_cues());
}

/// Its cues end, with what they would have started; the show and other auditions go on, and the
/// cue can be auditioned again.
#[test]
fn an_audition_ends_with_its_device_and_nothing_else_does() {
    let mut rig = stage_and_phones(vec![sound(1), timed(sound(2), 0.0, 1.0, AC), sound(3)]);
    rig.start(0, 1);
    rig.audition(0, 2);
    let (cue, run, reason) = (id(2), rig.audition_run(2), BrokenReason::DeviceLost);
    let lost = rig.at(500, Input::ActionFailed { cue, run, reason });
    house_untouched(&lost);
    assert_eq!(
        warnings(&lost),
        vec![EngineWarning::AuditionFailed { cue, reason }]
    );
    assert_eq!(rig.shown(2), CueState::Idle);
    assert!(rig.tick(3000).is_empty(), "nothing follows");
    assert_eq!(rig.state(1), CueState::Running);
    let again = rig.audition(3100, 2);
    assert_eq!(voice_starts(&audition_voices(&again)).len(), 1);
}

/// An audition the binary refuses, for its picture or because it has as many as it can, is skipped
/// and what follows it goes on; it can be auditioned again, and a run of the show is not ended so.
#[test]
fn an_audition_the_binary_refuses_says_why_and_leaves_the_show_alone() {
    let follow = |n| timed(sound(n), 0.0, 0.0, AF);
    let mut rig = stage_and_phones(vec![follow(1), follow(2), sound(4), sound(3)]);
    rig.start(0, 3);
    rig.audition(0, 1);
    for (n, why) in [(1, AuditionLimit::Window), (2, AuditionLimit::Room)] {
        let (cue, run) = (id(n), rig.audition_run(n));
        let out = rig.at(100, Input::AuditionRefused { cue, run, why });
        house_untouched(&out);
        let told = EngineWarning::AuditionRefused { cue, why };
        assert_eq!(warnings(&out), vec![told]);
        assert_eq!(voice_starts(&audition_voices(&out)).len(), 1);
    }
    assert_eq!(rig.shown(1), CueState::Idle);
    let run = rig.engine.run_of(id(3)).unwrap();
    let (cue, why) = (id(3), AuditionLimit::Room);
    assert!(
        rig.at(200, Input::AuditionRefused { cue, run, why })
            .is_empty()
    );
    assert_eq!(rig.state(3), CueState::Running);
}

/// An audition ended for the graphics card is over with all it would have started: a continue on
/// its way, a cue counting its pre-wait, a playlist's next child. No row runs on, the show does,
/// and it can be auditioned again.
#[test]
fn an_audition_ended_for_the_graphics_card_starts_nothing_more() {
    let why = AuditionLimit::Card;
    let playlist = GroupMode::Playlist {
        shuffle: false,
        loop_: true,
    };
    let lasting = |mut fade: Cue, seconds| {
        if let CueKind::Fade {
            levels, duration, ..
        } = &mut fade.kind
        {
            (levels.master_db, *duration) = (Some(-6.0), seconds);
        }
        fade
    };
    let list = |children| {
        cue(
            10,
            CueKind::Group {
                crossfade: Default::default(),
                mode: playlist,
                children,
            },
        )
    };
    let all = |children| cue(10, group(children));
    for (what, cues, tried, over) in [
        (
            "a continue",
            vec![timed(sound(1), 0.0, 1.0, AC), sound(2)],
            1,
            vec![1],
        ),
        (
            "a follow",
            vec![timed(sound(1), 0.0, 0.0, AF), sound(2)],
            1,
            vec![1],
        ),
        (
            "a pre-wait",
            vec![
                timed(sound(1), 0.0, 0.0, AC),
                timed(sound(2), 2.0, 0.0, AF),
                sound(3),
            ],
            1,
            vec![1, 2],
        ),
        (
            "a fade of it",
            vec![timed(sound(1), 0.0, 0.0, AC), lasting(cue(2, fade(1)), 9.0)],
            1,
            vec![1],
        ),
        (
            "a playlist",
            vec![list(vec![sound(1), sound(2)])],
            10,
            vec![1],
        ),
        (
            "a group",
            vec![all(vec![sound(1), timed(sound(2), 2.0, 0.0, AF)])],
            10,
            vec![1, 2],
        ),
    ] {
        let mut cues = cues;
        cues.push(sound(20));
        let mut rig = stage_and_phones(cues);
        rig.start(0, 20);
        rig.audition(0, tried);
        for n in over {
            let (cue, run) = (id(n), rig.audition_run(n));
            let out = rig.at(500, Input::AuditionRefused { cue, run, why });
            house_untouched(&out);
            let told = EngineWarning::AuditionRefused { cue, why };
            assert_eq!(warnings(&out), vec![told], "{what}");
        }
        assert_eq!(rig.auditioning(), vec![], "{what}");
        for at in [600, 1000, 2000, 5000] {
            assert_eq!(rig.tick(at), vec![], "{what}");
        }
        assert_eq!(rig.state(20), CueState::Running);
        rig.audition(6000, tried);
        assert!(rig.shown(tried).is_active(), "{what}");
    }
}

#[test]
fn a_cycle_of_auditions_costs_the_shows_go_nothing() {
    let start = |n, target| {
        let target = Some(id(target));
        cue(n, CueKind::Start { target })
    };
    let mut rig = stage_and_phones(vec![sound(1), start(2, 3), start(3, 2)]);
    let round = rig.audition(0, 2);
    house_untouched(&round);
    for _ in 0..200 {
        rig.audition(0, 2);
    }
    assert_eq!(voice_starts(&rig.go(0)), vec![(id(1), 0)]);
}

/// The operator's own hand on a cue reaches its audition, and a deleted cue takes it along.
#[test]
fn operations_and_edits_reach_an_auditioning_cue() {
    let mut rig = stage_and_phones(vec![sound(1), sound(2)]);
    rig.audition(0, 1);
    let seek = rig.at(
        100,
        Input::Seek {
            cue: id(1),
            position: 2.0,
        },
    );
    house_untouched(&seek);
    let (on, moved) = auditioned(&seek)[0].clone();
    assert!(on == phones() && matches!(moved, Action::SeekVoice { .. }));
    house_untouched(&rig.pause(200, 1));
    let resumed = rig.audition(300, 1);
    house_untouched(&resumed);
    assert!(matches!(
        audition_voices(&resumed)[..],
        [Action::ResumeVoice { .. }]
    ));
    house_untouched(&rig.stop(400, 1));
    assert!(rig.auditioning().is_empty());
    rig.audition(500, 1);
    rig.ws.cue_lists[0].cues.remove(0);
    let gone = rig.tick(600);
    house_untouched(&gone);
    assert_eq!(voice_stops(&audition_voices(&gone)).len(), 1);
    assert_eq!(marks(&gone), vec![(id(1), false)]);
}

/// The Fade ran in the show, then as an audition: Revert undoes the last run only, in the
/// headphones.
#[test]
fn revert_undoes_an_auditioned_fade_where_it_ran() {
    let mut half = cue(3, fade(10));
    if let CueKind::Fade {
        levels,
        stop_target_when_done,
        ..
    } = &mut half.kind
    {
        levels.master_db = Some(-6.0);
        *stop_target_when_done = false;
    }
    let mut rig = stage_and_phones(vec![cue(10, group(vec![sound(1), sound(2)])), half]);
    rig.start(0, 1);
    rig.audition(0, 2);
    rig.start(100, 3);
    rig.tick(6000);
    let revert = |now| (now, Input::RevertFade { cue: id(3) });
    rig.audition(6100, 3);
    rig.tick(12000);
    let (now, input) = revert(12100);
    let undone = rig.at(now, input);
    house_untouched(&undone);
    assert!(matches!(
        audition_voices(&undone)[..],
        [Action::Ramp { gain: 1.0, .. }]
    ));
    // Run in the show since, it is the show's to undo.
    rig.audition(12200, 3);
    rig.tick(18000);
    rig.start(18100, 3);
    rig.tick(24000);
    let (now, input) = revert(24100);
    let undone = rig.at(now, input);
    assert!(undone.iter().any(|a| matches!(a, Action::Ramp { .. })));
    assert!(auditioned(&undone).is_empty(), "{undone:?}");
}

/// A Fade the show has run at once, since it was auditioned, is the show's to revert; and a group
/// over as it starts in the show ends its audition as any start does.
#[test]
fn a_run_of_the_show_that_is_over_at_once_counts_too() {
    let mut half = cue(3, fade(10));
    if let CueKind::Fade {
        levels,
        duration,
        stop_target_when_done,
        ..
    } = &mut half.kind
    {
        levels.master_db = Some(-6.0);
        *duration = 0.0;
        *stop_target_when_done = false;
    }
    let mut rig = stage_and_phones(vec![cue(10, group(vec![sound(1), sound(2)])), half]);
    rig.start(0, 1);
    rig.audition(0, 2);
    rig.audition(100, 3);
    rig.start(200, 3);
    let undone = rig.at(300, Input::RevertFade { cue: id(3) });
    assert!(auditioned(&undone).is_empty(), "{undone:?}");
    assert!(matches!(undone[..], [Action::Ramp { cue, gain: 1.0, .. }] if cue == id(1)));
    rig.at(400, Input::StopAll);
    rig.audition(500, 10);
    rig.find_mut(10).armed = false;
    let over = rig.start(600, 10);
    assert_eq!(rig.state(10), CueState::Idle);
    assert_eq!(voice_stops(&audition_voices(&over)).len(), 2);
}

/// Its audition still fading out, the cue is moved in the show, where it plays.
#[test]
fn a_seek_reaches_the_show_while_the_audition_fades_out() {
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.audition(0, 1);
    rig.start(500, 1);
    let (cue, position) = (id(1), 2.0);
    let moved = rig.at(510, Input::Seek { cue, position });
    assert!(matches!(moved[..], [Action::SeekVoice { .. }]), "{moved:?}");
}

/// The binary ends a cue's picture and sound by the show's state: told on its sample, whatever the
/// cue's audition is doing then.
#[test]
fn the_shows_states_are_told_while_the_cue_auditions() {
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.audition(0, 1);
    let fade_out = Some(FadeSpec {
        duration: 10.0,
        curve: FadeCurve::Linear,
    });
    let cue = id(1);
    rig.at(100, Input::Stop { cue, fade_out });
    rig.start(200, 1);
    let ended = rig.ended(1200, 1, 1200);
    assert_eq!(changes(&ended, 1), vec![(CueState::Idle, 1200)]);
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.engine.cue_states().count(), 0);
    assert_eq!(rig.shown(1), CueState::Stopping);
}

/// A Stop that is not the operator's (incoming timecode's) leaves the audition be.
#[test]
fn an_input_for_the_show_alone_leaves_the_audition_be() {
    let mut rig = stage_and_phones(vec![sound(1)]);
    rig.audition(0, 1);
    let (cue, fade_out) = (id(1), None);
    for input in [Input::Pause { cue }, Input::Stop { cue, fade_out }] {
        let did = rig.at(100, Input::InShow(Box::new(input)));
        assert!(did.is_empty(), "{did:?}");
    }
    assert_eq!(rig.audition_state(1), CueState::Running);
}

/// An audition's GO onto a group does not bring back what an earlier run of the group in the show
/// fired: leaving it, the show stands on the cue right after.
#[test]
fn an_auditions_go_on_a_group_starts_a_new_visit_of_the_playhead() {
    let entered = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::StartFirstAndEnter,
        children: vec![memo(11), memo(12)],
    };
    let first = timed(cue(10, entered), 0.0, 0.0, AC);
    let mut rig = stage_and_phones(vec![first, memo(2), memo(3)]);
    rig.go(0);
    rig.set_playhead(100, 10);
    rig.audition_go(200);
    assert_eq!(rig.playhead(), Some(id(12)));
    rig.go(300);
    assert_eq!(rig.playhead(), Some(id(2)));
}

/// `Input::DeviceLost`, once no device plays any more, ends what waits in an audition too.
#[test]
fn nothing_of_an_audition_fires_after_the_last_device_is_lost() {
    let mut rig = stage_and_phones(vec![timed(wait(1, 1.0), 0.0, 0.0, AC), sound(2)]);
    rig.audition(0, 1);
    rig.at(500, Input::DeviceLost);
    assert!(rig.auditioning().is_empty());
    assert!(rig.tick(2000).is_empty());
}

/// Arm, Disarm and GoTo act on the list, for the show too (assumed).
#[test]
fn an_auditioned_disarm_and_goto_act_as_usual() {
    let target = Some(id(3));
    let mut rig = stage_and_phones(vec![
        cue(1, CueKind::Disarm { target }),
        cue(2, CueKind::GoTo { target }),
        sound(3),
    ]);
    let disarm = rig.audition(0, 1);
    assert!(disarm.contains(&Action::SetArmed {
        cue: id(3),
        armed: false
    }));
    let goto = rig.audition(10, 2);
    assert!(goto.iter().any(|a| {
        matches!(a, Action::PlayheadChanged { list: of, cue, .. } if (*of, *cue) == (list(), target))
    }));
    assert_eq!(rig.playhead(), target);
}

/// A cue marked for a continue nothing comes of auditions and previews as it plays: the mark is no
/// reason to skip it.
#[test]
fn a_cue_marked_for_its_continue_in_a_timeline_group_auditions_and_previews() {
    let child = timed(sound(10), 0.0, 0.0, AC);
    let mode = GroupMode::Timeline;
    let children = vec![child, sound(11)];
    let mut rig = stage_and_phones(vec![cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )]);
    assert_eq!(rig.state(10), CueState::Broken);
    let on = rig.audition(10, 1);
    assert!(warnings(&on).is_empty(), "{:?}", warnings(&on));
    assert_eq!(rig.audition_state(10), CueState::Running);
    assert_eq!(rig.engine.shown_state(id(10)), CueState::Running);
    rig.audition_ended(500, 10);
    rig.audition_ended(500, 11);
    assert_eq!(rig.engine.shown_state(id(10)), CueState::Broken);
    assert_eq!(rig.engine.shown_state(id(1)), CueState::Broken);
    let heard = rig.preview(600, 10);
    assert_eq!(preview_start(&heard).map(|(cue, ..)| cue), Some(id(10)));
}
