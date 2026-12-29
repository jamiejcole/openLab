// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Static broken-cue detection (CUE-06, NFR-07).
//! Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

use ContinueMode::{AutoContinue as AC, AutoFollow as AF};

fn sound_of(n: u128, file: &str, patch: u128) -> Cue {
    let mut c = sound(n);
    if let CueKind::Audio {
        media, patch: p, ..
    } = &mut c.kind
    {
        *media = Some(MediaRef::new(file));
        *p = patch_id(patch);
    }
    c
}

fn start_cue(n: u128, target: Option<u128>) -> Cue {
    cue(
        n,
        CueKind::Start {
            target: target.map(id),
        },
    )
}

fn media() -> MediaRef {
    MediaRef::new("media/a.wav")
}

impl Rig {
    fn media(&mut self, now: SampleTime, file: &str, status: MediaStatus) -> Vec<Action> {
        self.at(
            now,
            Input::MediaStatus {
                media: MediaRef::new(file),
                status,
            },
        )
    }

    fn device(&mut self, now: SampleTime, patch: u128, resolution: PatchResolution) -> Vec<Action> {
        self.at(
            now,
            Input::PatchStatus {
                patch: patch_id(patch),
                resolution,
            },
        )
    }
}

fn problem_reports(actions: &[Action]) -> Vec<(CueId, Vec<CueProblem>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::ProblemsChanged { cue, problems } => Some((*cue, problems.clone())),
            _ => None,
        })
        .collect()
}

// ----- media -----

#[test]
fn missing_media_breaks_every_cue_using_it_until_it_is_available() {
    let mut rig = Rig::new(vec![sound(1), sound(2), sound_of(3, "media/b.wav", 1)]);
    let missing = rig.media(100, "media/a.wav", MediaStatus::Missing);
    let problem = vec![CueProblem::MediaMissing { media: media() }];
    assert_eq!(
        problem_reports(&missing),
        vec![(id(1), problem.clone()), (id(2), problem.clone())]
    );
    assert_eq!(changes(&missing, 1), vec![(CueState::Broken, 100)]);
    assert_eq!(changes(&missing, 2), vec![(CueState::Broken, 100)]);
    assert_eq!(rig.state(3), CueState::Idle);
    assert_eq!(rig.problems(1), problem);
    assert_eq!(problem[0].to_string(), "media file media/a.wav not found");

    let back = rig.media(200, "media/a.wav", MediaStatus::Available);
    assert_eq!(
        problem_reports(&back),
        vec![(id(1), vec![]), (id(2), vec![])]
    );
    assert_eq!(changes(&back, 1), vec![(CueState::Idle, 200)]);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(voice_starts(&rig.start(300, 1)), vec![(id(1), 300)]);
}

#[test]
fn unsupported_media_is_broken_with_its_reason() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.media(
        0,
        "media/a.wav",
        MediaStatus::Unsupported {
            reason: "unknown codec".into(),
        },
    );
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::MediaUnsupported {
            media: media(),
            reason: "unknown codec".into()
        }]
    );
    assert_eq!(rig.state(1), CueState::Broken);
    // Unknown forgets what was reported: the engine assumes the file plays.
    let forget = rig.media(10, "media/a.wav", MediaStatus::Unknown);
    assert_eq!(changes(&forget, 1), vec![(CueState::Idle, 10)]);
}

/// The binary reports an Audio cue every slice of which is skipped: the cue is broken before
/// any GO with a problem of its own, a start plays nothing, and a slice that plays again
/// (reported, or the edit alone) clears it.
#[test]
fn a_cue_whose_slices_are_all_skipped_is_broken_with_its_own_problem() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    let told = |problem: Option<SliceProblem>| Input::SliceProblems {
        cues: vec![(id(1), problem)],
    };
    let broken = rig.at(100, told(Some(SliceProblem::NothingPlays)));
    let problem = vec![CueProblem::NothingPlays];
    assert_eq!(problem_reports(&broken), vec![(id(1), problem.clone())]);
    assert_eq!(changes(&broken, 1), vec![(CueState::Broken, 100)]);
    assert_eq!(
        problem[0].to_string(),
        "every slice is skipped, so no part of its file plays"
    );
    assert!(voice_starts(&rig.start(120, 1)).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
    // A report of another kind replaces it; the first again brings it back.
    let other = SliceProblem::Unplayable {
        reason: "a looping slice is too short".into(),
    };
    rig.at(130, told(Some(other.clone())));
    assert_eq!(rig.problems(1), vec![other.problem()]);
    rig.at(140, told(Some(SliceProblem::NothingPlays)));
    assert_eq!(rig.problems(1), problem);
    // An edit of a play count drops the report at once: a GO in the same burst plays.
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut rig.find_mut(1).kind
    {
        *last_slice_play_count = PlayCount::Skip;
    }
    rig.tick(150);
    assert!(rig.problems(1).is_empty());
    rig.at(160, told(Some(SliceProblem::NothingPlays)));
    assert_eq!(rig.problems(1), problem);
    let fixed = rig.at(200, told(None));
    assert_eq!(problem_reports(&fixed), vec![(id(1), vec![])]);
    assert_eq!(voice_starts(&rig.start(300, 1)), vec![(id(1), 300)]);
}

/// The binary reports an Audio cue whose slices cannot be played with its probed file (a
/// looping slice too short): the cue is broken before any GO, a GO skips it, and it is fixed
/// when the binary says so. A media problem takes its place while the file cannot be played.
#[test]
fn unplayable_slices_break_the_cue_until_the_binary_clears_them() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    let slices = |cue: u128, reason: Option<&str>| Input::SliceProblems {
        cues: vec![(
            id(cue),
            reason.map(|reason| SliceProblem::Unplayable {
                reason: reason.to_owned(),
            }),
        )],
    };
    let broken = rig.at(100, slices(1, Some("a looping slice is too short")));
    let problem = vec![CueProblem::SlicesUnplayable {
        reason: "a looping slice is too short".into(),
    }];
    assert_eq!(problem_reports(&broken), vec![(id(1), problem.clone())]);
    assert_eq!(changes(&broken, 1), vec![(CueState::Broken, 100)]);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(
        problem[0].to_string(),
        "its slices cannot be played: a looping slice is too short"
    );
    assert_eq!(rig.engine.broken_cues(), vec![(id(1), problem.as_slice())]);
    // The same report again changes nothing.
    assert!(
        problem_reports(&rig.at(110, slices(1, Some("a looping slice is too short")))).is_empty()
    );
    // Started, it does not play.
    assert!(voice_starts(&rig.start(120, 1)).is_empty());

    // The file goes missing: that is the cue's problem now, not its slices.
    rig.media(150, "media/a.wav", MediaStatus::Missing);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::MediaMissing { media: media() }]
    );
    rig.media(160, "media/a.wav", MediaStatus::Available);
    assert_eq!(rig.problems(1), problem);

    let fixed = rig.at(200, slices(1, None));
    assert_eq!(problem_reports(&fixed), vec![(id(1), vec![])]);
    assert_eq!(changes(&fixed, 1), vec![(CueState::Idle, 200)]);
    assert_eq!(voice_starts(&rig.start(300, 1)), vec![(id(1), 300)]);
    // An edit of anything else keeps the report; an edit of the plan's inputs (here a marker)
    // drops it at once, before the binary has checked the new plan: a GO in the same burst as
    // the fix plays the cue.
    rig.at(400, slices(2, Some("a looping slice is too short")));
    rig.find_mut(2).name = "renamed".into();
    rig.tick(410);
    assert_eq!(rig.problems(2), problem);
    if let CueKind::Audio { slices, .. } = &mut rig.find_mut(2).kind {
        slices.push(SliceMarker {
            time: 0.5,
            play_count: 1.into(),
        });
    }
    assert_eq!(voice_starts(&rig.start(420, 2)), vec![(id(2), 420)]);
    assert!(rig.problems(2).is_empty());
    // Clearing a cue that has none, or one not in the workspace, does nothing.
    assert!(rig.at(430, slices(2, None)).is_empty());
    assert!(rig.at(440, slices(99, Some("too short"))).is_empty());
}

#[test]
fn damaged_but_playable_media_is_not_broken() {
    // The binary reports a file that probed with damage warnings as available.
    let mut rig = Rig::new(vec![sound(1)]);
    let report = rig.media(0, "media/a.wav", MediaStatus::Available);
    assert!(report.is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.engine.broken_cues().len(), 0);
}

#[test]
fn an_audio_cue_without_media_or_with_a_missing_patch_is_broken() {
    let mut none = sound(1);
    if let CueKind::Audio { media, .. } = &mut none.kind {
        *media = None;
    }
    let rig = Rig::new(vec![none, sound_of(2, "media/a.wav", 9)]);
    assert_eq!(rig.problems(1), vec![CueProblem::NoMedia]);
    assert_eq!(
        rig.problems(2),
        vec![CueProblem::PatchMissing { patch: patch_id(9) }]
    );
    assert_eq!(rig.state(1), CueState::Broken);
}

// ----- devices -----

#[test]
fn a_patch_without_its_device_breaks_the_cues_on_it() {
    let mut ws_cues = vec![sound(1), sound_of(2, "media/a.wav", 2), memo(3)];
    ws_cues.push(sound(4));
    let mut rig = Rig::new(ws_cues);
    rig.ws.patches.push(patch(2, 2));
    rig.tick(0);
    let missing = PatchResolution::DeviceMissing {
        device: "Interface".into(),
    };
    let lost = rig.device(100, 1, missing.clone());
    let problem = vec![CueProblem::DeviceUnavailable {
        patch: patch_id(1),
        resolution: missing,
    }];
    assert_eq!(
        problem_reports(&lost),
        vec![(id(1), problem.clone()), (id(4), problem)]
    );
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(3), CueState::Idle);
    // Every resolution but Mapped breaks them.
    for resolution in [
        PatchResolution::Unmapped,
        PatchResolution::ChannelsMissing {
            device: "Interface".into(),
            needed: 4,
            available: 2,
        },
        PatchResolution::OutputCountMismatch {
            mapped: 1,
            outputs: 2,
        },
    ] {
        rig.device(200, 1, resolution);
        assert_eq!(rig.state(1), CueState::Broken);
    }
    let back = rig.device(
        300,
        1,
        PatchResolution::Mapped {
            device: "Interface".into(),
            channels: vec![0, 1],
        },
    );
    assert_eq!(changes(&back, 1), vec![(CueState::Idle, 300)]);
    assert_eq!(changes(&back, 4), vec![(CueState::Idle, 300)]);
}

#[test]
fn a_cue_can_have_several_problems() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.media(0, "media/a.wav", MediaStatus::Missing);
    let missing = PatchResolution::DeviceMissing {
        device: "Interface".into(),
    };
    let report = rig.device(10, 1, missing.clone());
    let both = vec![
        CueProblem::MediaMissing { media: media() },
        CueProblem::DeviceUnavailable {
            patch: patch_id(1),
            resolution: missing,
        },
    ];
    assert_eq!(problem_reports(&report), vec![(id(1), both.clone())]);
    // Already broken: no new state report.
    assert!(changes(&report, 1).is_empty());
    assert_eq!(rig.problems(1), both);
    assert_eq!(
        both[1].to_string(),
        format!(
            "audio device \"Interface\" of patch {} is not present",
            patch_id(1)
        )
    );
    // One fixed: still broken with the other.
    let fixed = rig.media(20, "media/a.wav", MediaStatus::Available);
    assert_eq!(
        problem_reports(&fixed),
        vec![(id(1), vec![both[1].clone()])]
    );
    assert_eq!(rig.state(1), CueState::Broken);
}

// ----- targets -----

#[test]
fn invalid_self_and_wrong_kind_targets_are_broken() {
    let rig = Rig::new(vec![
        memo(1),
        start_cue(2, None),
        start_cue(3, Some(99)),
        cue(
            4,
            CueKind::Stop {
                target: Some(id(4)),
            },
        ),
        cue(5, fade(1)),
        cue(
            6,
            CueKind::Devamp {
                target: Some(id(1)),
                start_next_cue: false,
                stop_target_when_slice_ends: false,
                devamp_mode: DevampMode::CurrentSlice,
            },
        ),
        cue(7, group(vec![sound(8)])),
        cue(9, fade(7)),
        start_cue(10, Some(8)),
        cue(
            11,
            CueKind::Network {
                destination: net_id(5),
                address: "/go".into(),
                args: vec![],
                send: Default::default(),
            },
        ),
    ]);
    assert_eq!(rig.problems(2), vec![CueProblem::NoTarget]);
    assert_eq!(
        rig.problems(3),
        vec![CueProblem::TargetMissing { target: id(99) }]
    );
    assert_eq!(rig.problems(4), vec![CueProblem::TargetSelf]);
    assert_eq!(
        rig.problems(5),
        vec![CueProblem::TargetWrongKind { target: id(1) }]
    );
    assert_eq!(
        rig.problems(6),
        vec![CueProblem::TargetWrongKind { target: id(1) }]
    );
    assert_eq!(
        rig.problems(11),
        vec![CueProblem::NetworkPatchMissing { patch: net_id(5) }]
    );
    // A Fade of a group and a Start of a cue inside a group are fine.
    assert!(rig.problems(9).is_empty());
    assert!(rig.problems(10).is_empty());
    let listed: Vec<CueId> = rig
        .engine
        .broken_cues()
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(listed, vec![id(2), id(3), id(4), id(5), id(6), id(11)]);
}

#[test]
fn model_edits_introduce_and_fix_breakage() {
    let mut rig = Rig::new(vec![memo(1), start_cue(2, Some(1)), memo(3)]);
    assert_eq!(rig.state(2), CueState::Idle);
    // Deleting the target breaks the Start cue at the next call.
    rig.ws.cue_lists[0].cues.remove(0);
    let edit = rig.tick(100);
    assert_eq!(
        problem_reports(&edit),
        vec![(id(2), vec![CueProblem::TargetMissing { target: id(1) }])]
    );
    assert_eq!(changes(&edit, 2), vec![(CueState::Broken, 100)]);
    // Retargeting fixes it.
    rig.find_mut(2).kind.set_target(Some(id(3)));
    let fix = rig.tick(200);
    assert_eq!(problem_reports(&fix), vec![(id(2), vec![])]);
    assert_eq!(changes(&fix, 2), vec![(CueState::Idle, 200)]);
    // Deleting a broken cue: it reports idle once, and no longer has problems.
    rig.find_mut(2).kind.set_target(None);
    rig.tick(300);
    rig.ws.cue_lists[0].cues.remove(0);
    let gone = rig.tick(400);
    assert_eq!(changes(&gone, 2), vec![(CueState::Idle, 400)]);
    assert!(problem_reports(&gone).is_empty());
    assert_eq!(rig.engine.broken_cues().len(), 0);
}

// ----- triggering a broken cue -----

#[test]
fn go_on_a_broken_cue_does_not_start_it_but_keeps_its_auto_continue() {
    let mut rig = Rig::new(vec![
        timed(start_cue(1, None), 1.0, 0.5, AC),
        sound(2),
        memo(3),
    ]);
    let go = rig.go(0);
    assert_eq!(warnings(&go), vec![EngineWarning::CueBroken { cue: id(1) }]);
    assert!(starts(&go).is_empty());
    // The playhead moves past its continue chain, as for any cue.
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(3)));
    assert_eq!(rig.state(1), CueState::Broken);
    // Pre-wait 1 s, then post-wait 0.5 s from the (skipped) action start.
    assert!(starts(&rig.tick(1499)).is_empty());
    let tick = rig.tick(1500);
    assert_eq!(starts(&tick), vec![(id(2), 1500)]);
    assert_eq!(voice_starts(&tick), vec![(id(2), 1500)]);
    assert!(changes(&tick, 1).is_empty(), "still broken");
    assert_eq!(
        rig.engine.cue_states().collect::<Vec<_>>(),
        vec![(id(1), CueState::Broken), (id(2), CueState::Running)]
    );
}

#[test]
fn a_cue_with_static_problems_auto_follows_like_a_disarmed_one() {
    // QLab check P5: it is skipped, and the cue it auto-follows into starts.
    let mut rig = Rig::new(vec![timed(start_cue(1, None), 0.0, 0.0, AF), memo(2)]);
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(2), 0)]);
    assert_eq!(rig.state(1), CueState::Broken);
    assert!(rig.engine.next_deadline().is_none());
}

#[test]
fn stop_of_a_broken_cue_cancels_its_pending_continue() {
    let mut rig = Rig::new(vec![timed(start_cue(1, None), 0.0, 1.0, AC), memo(2)]);
    rig.go(0);
    let stop = rig.at(
        100,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    assert!(changes(&stop, 1).is_empty());
    assert!(starts(&rig.tick(1000)).is_empty());
    assert!(rig.engine.next_deadline().is_none());
}

#[test]
fn load_and_reset_of_a_broken_cue() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.media(0, "media/a.wav", MediaStatus::Missing);
    let load = rig.at(
        10,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
    );
    assert_eq!(
        warnings(&load),
        vec![EngineWarning::CueBroken { cue: id(1) }]
    );
    assert!(load.iter().all(|a| !matches!(a, Action::LoadVoice { .. })));
    // Reset does not clear a static problem.
    assert!(rig.at(20, Input::Reset { cue: id(1) }).is_empty());
    assert_eq!(rig.state(1), CueState::Broken);
}

#[test]
fn a_loaded_cue_that_breaks_is_unloaded() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
    );
    let run = rig.engine.run_of(id(1)).unwrap();
    let missing = rig.media(10, "media/a.wav", MediaStatus::Missing);
    assert!(missing.contains(&Action::UnloadVoice { cue: id(1), run }));
    assert_eq!(changes(&missing, 1), vec![(CueState::Broken, 10)]);
    assert_eq!(rig.engine.run_of(id(1)), None);
}

#[test]
fn a_running_cue_that_breaks_plays_on_and_is_broken_when_it_ends() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let missing = rig.media(10, "media/a.wav", MediaStatus::Missing);
    assert!(changes(&missing, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Running);
    let run = rig.engine.run_of(id(1)).unwrap();
    let end = rig.at(
        500,
        Input::ActionEnded {
            cue: id(1),
            run,
            at: 490,
        },
    );
    assert_eq!(changes(&end, 1), vec![(CueState::Broken, 490)]);
}

#[test]
fn a_cue_that_breaks_during_its_pre_wait_skips_its_action() {
    let mut rig = Rig::new(vec![timed(sound(1), 1.0, 0.5, AC), memo(2)]);
    rig.go(0);
    rig.media(100, "media/a.wav", MediaStatus::Missing);
    assert_eq!(rig.state(1), CueState::PreWaiting);
    let tick = rig.tick(1000);
    assert!(voice_starts(&tick).is_empty());
    assert_eq!(changes(&tick, 1), vec![(CueState::Broken, 1000)]);
    // Fixed before its continue: it stays a skipped run, and the continue still fires. While
    // it reports broken it has a reason to show.
    let fixed = rig.media(1200, "media/a.wav", MediaStatus::Available);
    assert_eq!(rig.state(1), CueState::Broken);
    assert_eq!(rig.problems(1), vec![CueProblem::StartedBroken]);
    assert_eq!(
        problem_reports(&fixed),
        vec![(id(1), vec![CueProblem::StartedBroken])]
    );
    assert_eq!(rig.engine.broken_cues().len(), 1);
    let next = rig.tick(1500);
    assert_eq!(starts(&next), vec![(id(2), 1500)]);
    assert_eq!(changes(&next, 1), vec![(CueState::Idle, 1500)]);
    assert_eq!(problem_reports(&next), vec![(id(1), vec![])]);
    assert!(rig.problems(1).is_empty());
    // Broken again while that run is pending: its real problems are shown.
    rig.media(2000, "media/a.wav", MediaStatus::Missing);
    rig.start(2010, 1);
    rig.media(2100, "media/a.wav", MediaStatus::Available);
    assert_eq!(rig.problems(1), vec![CueProblem::StartedBroken]);
    let again = rig.media(2200, "media/a.wav", MediaStatus::Missing);
    assert_eq!(
        problem_reports(&again),
        vec![(id(1), vec![CueProblem::MediaMissing { media: media() }])]
    );
}

#[test]
fn a_group_with_a_broken_child_shows_broken_runs_and_follows() {
    let mut rig = Rig::new(vec![
        timed(
            cue(1, group(vec![sound(2), start_cue(3, None)])),
            0.0,
            0.0,
            AF,
        ),
        memo(4),
    ]);
    // QLab check G6: it shows as broken, with no problem of its own, and can be GOed.
    assert!(rig.problems(1).is_empty());
    assert_eq!(rig.state(1), CueState::Broken);
    assert!(rig.engine.has_broken_descendant(id(1)));
    let go = rig.go(0);
    assert_eq!(warnings(&go), vec![EngineWarning::CueBroken { cue: id(3) }]);
    assert_eq!(voice_starts(&go), vec![(id(2), 0)]);
    let run = rig.engine.run_of(id(2)).unwrap();
    let end = rig.at(
        1000,
        Input::ActionEnded {
            cue: id(2),
            run,
            at: 1000,
        },
    );
    // The group completes and auto-follows: its broken child was skipped (QLab check G2), not
    // broken while it ran. It shows as broken again.
    assert_eq!(changes(&end, 1), vec![(CueState::Broken, 1000)]);
    assert_eq!(starts(&end), vec![(id(4), 1000)]);
}

fn group_warnings(actions: &[Action]) -> Vec<(CueId, bool)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::GroupWarningChanged { group, warning } => Some((*group, *warning)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_group_shows_a_warning_while_a_descendant_is_broken() {
    // 1 { 2 { 3 (audio a.wav), 4 (audio b.wav) }, 5 }, 6 { 7 }
    let inner = cue(2, group(vec![sound(3), sound_of(4, "media/b.wav", 1)]));
    let mut rig = Rig::new(vec![
        cue(1, group(vec![inner, memo(5)])),
        cue(6, group(vec![memo(7)])),
    ]);
    let warned = |rig: &Rig| [1, 2, 6].map(|g| rig.engine.has_broken_descendant(id(g)));
    assert_eq!(warned(&rig), [false; 3]);
    // The first broken descendant puts a warning on every group around it, each reported once.
    let missing = rig.media(10, "media/a.wav", MediaStatus::Missing);
    assert_eq!(group_warnings(&missing), vec![(id(2), true), (id(1), true)]);
    assert_eq!(warned(&rig), [true, true, false]);
    // The groups show as broken (QLab check G6), with no problems of their own.
    assert!(rig.problems(1).is_empty() && rig.problems(2).is_empty());
    assert_eq!(rig.state(1), CueState::Broken);
    assert_eq!(changes(&missing, 1), vec![(CueState::Broken, 10)]);
    assert_eq!(rig.state(6), CueState::Idle);
    assert_eq!(
        rig.engine.broken_cues(),
        vec![(id(3), &[CueProblem::MediaMissing { media: media() }][..])]
    );
    // A second one changes nothing shown; fixing one of two leaves the warning.
    let second = rig.media(20, "media/b.wav", MediaStatus::Missing);
    assert!(group_warnings(&second).is_empty());
    let one_fixed = rig.media(30, "media/a.wav", MediaStatus::Available);
    assert!(group_warnings(&one_fixed).is_empty());
    assert_eq!(warned(&rig), [true, true, false]);
    let all_fixed = rig.media(40, "media/b.wav", MediaStatus::Available);
    assert_eq!(
        group_warnings(&all_fixed),
        vec![(id(2), false), (id(1), false)]
    );
    assert_eq!(warned(&rig), [false; 3]);
    assert_eq!(changes(&all_fixed, 1), vec![(CueState::Idle, 40)]);
    assert_eq!(rig.state(2), CueState::Idle);
    // Not a group, or not a cue: no warning.
    assert!(!rig.engine.has_broken_descendant(id(3)));
    assert!(!rig.engine.has_broken_descendant(id(99)));
}

#[test]
fn a_group_warning_follows_model_edits() {
    let mut rig = Rig::new(vec![
        cue(1, group(vec![start_cue(2, None), memo(3)])),
        cue(4, group(vec![memo(5)])),
    ]);
    assert!(rig.engine.has_broken_descendant(id(1)));
    // The broken cue moves to the other group.
    let moved = {
        let CueKind::Group { children, .. } = &mut rig.find_mut(1).kind else {
            panic!("not a group")
        };
        children.remove(0)
    };
    let CueKind::Group { children, .. } = &mut rig.find_mut(4).kind else {
        panic!("not a group")
    };
    children.push(moved);
    let edit = rig.tick(10);
    assert_eq!(group_warnings(&edit), vec![(id(1), false), (id(4), true)]);
    // Fixed by an edit (a target set).
    if let CueKind::Start { target } = &mut rig.find_mut(2).kind {
        *target = Some(id(3));
    }
    let fixed = rig.tick(20);
    assert_eq!(group_warnings(&fixed), vec![(id(4), false)]);
    // Broken again, then its group deleted: the warning is reported gone once.
    if let CueKind::Start { target } = &mut rig.find_mut(2).kind {
        *target = None;
    }
    assert_eq!(group_warnings(&rig.tick(30)), vec![(id(4), true)]);
    rig.ws.cue_lists[0].cues.retain(|c| c.id != id(4));
    assert_eq!(group_warnings(&rig.tick(40)), vec![(id(4), false)]);
    assert!(!rig.engine.has_broken_descendant(id(4)));
    assert!(group_warnings(&rig.tick(50)).is_empty());
}

#[test]
fn a_group_warning_lasts_while_a_child_shows_started_broken() {
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::StartFirstAndGoToNext,
        children: vec![timed(sound(2), 1.0, 0.5, AC), memo(3)],
    };
    let mut rig = Rig::new(vec![cue(1, kind)]);
    rig.media(0, "media/a.wav", MediaStatus::Missing);
    rig.start(10, 2);
    // Fixed while its skipped run is pending: it still shows started_broken, so the warning stays.
    let fixed = rig.media(100, "media/a.wav", MediaStatus::Available);
    assert!(group_warnings(&fixed).is_empty());
    assert!(rig.engine.has_broken_descendant(id(1)));
    // The run ends (pre-wait 1 s, post-wait 0.5 s): nothing left to show.
    let end = rig.tick(1510);
    assert_eq!(problem_reports(&end), vec![(id(2), vec![])]);
    assert_eq!(group_warnings(&end), vec![(id(1), false)]);
    assert!(!rig.engine.has_broken_descendant(id(1)));
}

#[test]
fn a_status_input_updates_group_warnings_without_a_rebuild() {
    // A deep tree: a status input still costs only the cues on that file.
    let mut nested = sound(1000);
    for g in (1..=50).rev() {
        nested = cue(g, group(vec![nested, memo(500 + g)]));
    }
    let mut rig = Rig::new(vec![nested]);
    let before = rig.engine.problem_checks();
    let missing = rig.media(10, "media/a.wav", MediaStatus::Missing);
    assert_eq!(rig.engine.problem_checks(), before + 1);
    assert_eq!(group_warnings(&missing).len(), 50);
    assert!((1..=50).all(|g| rig.engine.has_broken_descendant(id(g))));
    rig.media(20, "media/a.wav", MediaStatus::Available);
    assert!((1..=50).all(|g| !rig.engine.has_broken_descendant(id(g))));
}

#[test]
fn a_disarmed_broken_cue_is_still_broken() {
    let mut c = start_cue(1, None);
    c.armed = false;
    let rig = Rig::new(vec![c]);
    assert_eq!(rig.state(1), CueState::Broken);
}

#[test]
fn the_first_call_reports_every_broken_cue() {
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    let ws = workspace(vec![memo(1), start_cue(2, None)]);
    let first = engine.handle(&ws, Input::Tick, 0);
    assert_eq!(
        problem_reports(&first),
        vec![(id(2), vec![CueProblem::NoTarget])]
    );
    assert_eq!(changes(&first, 2), vec![(CueState::Broken, 0)]);
    // Nothing changed: nothing reported again.
    assert!(problem_reports(&engine.handle(&ws, Input::Tick, 10)).is_empty());
}

#[test]
fn the_pre_show_query_lists_every_broken_cue_with_its_reasons() {
    let mut rig = Rig::new(vec![
        sound(1),
        start_cue(2, None),
        cue(3, group(vec![sound_of(4, "media/b.wav", 1)])),
    ]);
    rig.media(0, "media/b.wav", MediaStatus::Missing);
    let listed: Vec<(CueId, Vec<CueProblem>)> = rig
        .engine
        .broken_cues()
        .into_iter()
        .map(|(c, p)| (c, p.to_vec()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (id(2), vec![CueProblem::NoTarget]),
            (
                id(4),
                vec![CueProblem::MediaMissing {
                    media: MediaRef::new("media/b.wav")
                }]
            ),
        ]
    );
    // A runtime break is not static: it is in `broken_reason`, not the pre-show list.
    rig.start(10, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.at(
        20,
        Input::ActionFailed {
            cue: id(1),
            run,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(
        rig.engine.broken_reason(id(1)),
        Some(BrokenReason::StreamFailed)
    );
    assert_eq!(rig.engine.broken_cues().len(), 2);
}

#[test]
fn a_broken_devamp_cue_uses_its_own_continue_like_a_disarmed_one() {
    // Its "start next cue" can never fire (it sends no devamp), so GO must not skip the next
    // cue for it, and its own auto-continue applies.
    let mut devamp = cue(
        1,
        CueKind::Devamp {
            target: Some(id(3)),
            start_next_cue: true,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    devamp.continue_mode = AC;
    let mut rig = Rig::new(vec![devamp, memo(2), memo(3), memo(4)]);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::TargetWrongKind { target: id(3) }]
    );
    let go = rig.go(0);
    assert_eq!(starts(&go), vec![(id(2), 0)]);
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(3)));
    // Without its own continue, GO stops right after it.
    let mut devamp = cue(
        1,
        CueKind::Devamp {
            target: Some(id(3)),
            start_next_cue: true,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::CurrentSlice,
        },
    );
    devamp.continue_mode = ContinueMode::DoNotContinue;
    let mut rig = Rig::new(vec![devamp, memo(2), memo(3)]);
    assert!(starts(&rig.go(0)).is_empty());
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(2)));
}

// ----- cost -----

fn many(n: u128) -> Workspace {
    workspace(
        (0..n)
            .map(|i| sound_of(10 + i, &format!("media/f{i}.wav"), 1))
            .collect(),
    )
}

#[test]
fn problem_work_is_proportional_to_what_changed() {
    // Regression: every call, and every status input, recomputed every cue.
    let ws = many(2000);
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 5, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    assert_eq!(
        engine.problem_checks(),
        2000,
        "the first call builds them once"
    );
    for t in 1..=100 {
        engine.handle(&ws, Input::Tick, t);
    }
    assert_eq!(engine.problem_checks(), 2000, "idle ticks cost nothing");
    engine.handle(
        &ws,
        Input::MediaStatus {
            media: MediaRef::new("media/f7.wav"),
            status: MediaStatus::Missing,
        },
        200,
    );
    assert_eq!(engine.problem_checks(), 2001, "one status: its cue only");
    assert_eq!(engine.state(id(17)), CueState::Broken);
    // A drive goes away: one batch, each cue once.
    let gone = (0..2000)
        .map(|i| {
            (
                MediaRef::new(format!("media/f{i}.wav")),
                MediaStatus::Missing,
            )
        })
        .collect();
    let batch = engine.handle(
        &ws,
        Input::Availability {
            media: gone,
            patches: vec![],
        },
        300,
    );
    assert_eq!(engine.problem_checks(), 4000, "cue 17 was missing already");
    assert_eq!(problem_reports(&batch).len(), 1999);
    assert_eq!(engine.broken_cues().len(), 2000);
    for t in 301..=400 {
        engine.handle(&ws, Input::Tick, t);
    }
    assert_eq!(
        engine.problem_checks(),
        4000,
        "idle ticks with every cue broken"
    );
    // The device of patch 1 goes away: the cues on patch 1.
    engine.handle(
        &ws,
        Input::PatchStatus {
            patch: patch_id(1),
            resolution: PatchResolution::Unmapped,
        },
        500,
    );
    assert_eq!(engine.problem_checks(), 6000);
    // A repeated, unchanged report costs nothing.
    engine.handle(
        &ws,
        Input::PatchStatus {
            patch: patch_id(1),
            resolution: PatchResolution::Unmapped,
        },
        510,
    );
    assert_eq!(engine.problem_checks(), 6000);
    // A model change: one rebuild on the next call.
    engine.model_changed();
    engine.handle(&ws, Input::Tick, 600);
    engine.handle(&ws, Input::Tick, 601);
    assert_eq!(engine.problem_checks(), 8000);
    assert_eq!(engine.unsignalled_model_changes(), 0);
}

#[test]
fn a_mapped_patch_report_recomputes_no_cue_on_it() {
    // A 2,000-cue doc opening reports its patch mapped for the first time: nothing its cues
    // show changes, so none is recomputed (it once cost most of the open's control wake).
    let ws = many(2000);
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 5, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    assert_eq!(engine.problem_checks(), 2000);
    let status = |resolution| Input::PatchStatus {
        patch: patch_id(1),
        resolution,
    };
    let other = PatchResolution::Mapped {
        device: "Other".into(),
        channels: vec![2, 3],
    };
    engine.handle(&ws, status(mapped()), 10);
    engine.handle(&ws, status(other), 20);
    assert_eq!(
        engine.problem_checks(),
        2000,
        "mapped, then mapped elsewhere"
    );
    let missing = PatchResolution::DeviceMissing {
        device: "Interface".into(),
    };
    engine.handle(&ws, status(missing.clone()), 30);
    assert_eq!(
        engine.problem_checks(),
        4000,
        "its cues show the missing device"
    );
    assert_eq!(engine.broken_cues().len(), 2000);
    engine.handle(&ws, status(PatchResolution::Unmapped), 40);
    assert_eq!(engine.problem_checks(), 6000, "another reason shown");
    engine.handle(&ws, status(mapped()), 50);
    assert_eq!(engine.problem_checks(), 8000, "mapped again: none broken");
    assert!(engine.broken_cues().is_empty());
}

#[test]
fn a_cue_its_lost_device_broke_comes_back_on_the_first_mapped_report() {
    // No status was reported before the loss: the first one, mapped, is the device back.
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.at(5, Input::Pause { cue: id(1) });
    lose_device(&mut rig, 10, 1);
    rig.tick(100);
    assert_eq!(rig.state(1), CueState::Broken);
    let back = rig.device(1000, 1, mapped());
    assert_eq!(changes(&back, 1), vec![(CueState::Idle, 1000)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_batch_reports_media_and_patches_together() {
    let mut rig = Rig::new(vec![sound(1), sound_of(2, "media/b.wav", 1)]);
    let missing = PatchResolution::DeviceMissing { device: "X".into() };
    let batch = rig.at(
        10,
        Input::Availability {
            media: vec![
                (media(), MediaStatus::Missing),
                (MediaRef::new("media/b.wav"), MediaStatus::Available),
            ],
            patches: vec![(patch_id(1), missing.clone())],
        },
    );
    assert_eq!(
        problem_reports(&batch),
        vec![
            (
                id(1),
                vec![
                    CueProblem::MediaMissing { media: media() },
                    CueProblem::DeviceUnavailable {
                        patch: patch_id(1),
                        resolution: missing.clone()
                    }
                ]
            ),
            (
                id(2),
                vec![CueProblem::DeviceUnavailable {
                    patch: patch_id(1),
                    resolution: missing
                }]
            ),
        ]
    );
}

#[test]
fn model_changes_count_from_the_signal() {
    let mut ws = workspace(vec![memo(1), start_cue(2, Some(1))]);
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    ws.cue_lists[0].cues.remove(0);
    engine.model_changed();
    let edit = engine.handle(&ws, Input::Tick, 10);
    assert_eq!(changes(&edit, 2), vec![(CueState::Broken, 10)]);
    assert_eq!(engine.unsignalled_model_changes(), 0);
}

/// Edits nobody signalled inside a group (the outline is unchanged): a running cue deleted, a
/// cue newly broken, cues added and the playhead's cue replaced. An engine
/// with the edit cross-check (debug builds) acts exactly as one without it (release builds) on
/// every call, before and after the next signal: the check only counts.
#[test]
fn an_unsignalled_edit_inside_a_group_is_followed_alike_with_or_without_the_cross_check() {
    let ws = workspace(vec![
        cue(1, group(vec![wait(2, 100.0), start_cue(3, Some(4))])),
        memo(4),
        memo(5),
    ]);
    let config = EngineConfig::new(RATE, 0, 1).unwrap();
    let mut checked = CueEngine::new(config);
    checked.set_edit_cross_check(true);
    let mut plain = CueEngine::new(config);
    plain.set_edit_cross_check(false);
    let mut both = |ws: &Workspace, input: Input, now: SampleTime| {
        let a = checked.handle(ws, input.clone(), now);
        let b = plain.handle(ws, input, now);
        assert_eq!(a, b, "the same actions at {now}");
        assert_eq!(
            checked.cue_states().collect::<Vec<_>>(),
            plain.cue_states().collect::<Vec<_>>()
        );
        assert_eq!(checked.broken_cues(), plain.broken_cues());
        assert_eq!(checked.playhead(list()), plain.playhead(list()));
        (a, checked.unsignalled_model_changes())
    };
    both(&ws, Input::Tick, 0);
    both(&ws, Input::Start { cue: id(1) }, 10);
    both(
        &ws,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(5)),
        },
        20,
    );
    let mut edited = ws.clone();
    edited.cue_lists[0].cues[0].kind = group(vec![start_cue(3, Some(99)), memo(7), memo(8)]);
    edited.cue_lists[0].cues[2] = memo(6);
    let (_, counted) = both(&edited, Input::Tick, 1000);
    assert_eq!(counted, 1, "the cross-check counted the edit");
    both(&edited, Input::Go { list: list() }, 2000);
    both(&edited, Input::Start { cue: id(1) }, 3000);
    both(&edited, Input::Tick, 4000);
    // The next signal brings both up to date alike.
    checked.model_changed();
    plain.model_changed();
    let mut both_after = |input: Input, now: SampleTime| {
        let a = checked.handle(&edited, input.clone(), now);
        assert_eq!(a, plain.handle(&edited, input, now));
        a
    };
    let caught_up = both_after(Input::Tick, 5000);
    assert_eq!(changes(&caught_up, 2), vec![(CueState::Idle, 5000)]);
    assert_eq!(
        checked.problems(id(3)),
        [CueProblem::TargetMissing { target: id(99) }]
    );
}

/// The edit cross-check compares the workspace itself, not only the problems: an unsignalled
/// level change or rename (no cue's problems change, the outline stays) is counted once, not
/// again on the calls after it.
#[test]
fn the_cross_check_counts_an_unsignalled_level_change_or_rename_once() {
    let mut ws = workspace(vec![sound(1), memo(2)]);
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    engine.set_edit_cross_check(true);
    for now in [0, 10, 20] {
        engine.handle(&ws, Input::Tick, now);
    }
    assert_eq!(engine.unsignalled_model_changes(), 0);
    if let CueKind::Audio { levels, .. } = &mut ws.cue_lists[0].cues[0].kind {
        levels.master_db = -6.0;
    }
    for now in [30, 40, 50] {
        assert_eq!(engine.handle(&ws, Input::Tick, now), vec![]);
    }
    assert_eq!(engine.unsignalled_model_changes(), 1, "level change");
    ws.cue_lists[0].cues[1].name = "Renamed".into();
    for now in [60, 70, 80] {
        assert_eq!(engine.handle(&ws, Input::Tick, now), vec![]);
    }
    assert_eq!(engine.unsignalled_model_changes(), 2, "rename");
}

/// A NaN a hostile workspace holds is not equal to itself under `==`; the cross-check still
/// sees an unchanged workspace as unchanged and never counts it.
#[test]
fn the_cross_check_does_not_count_an_unchanged_workspace_holding_a_nan() {
    let mut ws = workspace(vec![memo(1), memo(2)]);
    ws.patches[0].master_db = f64::NAN;
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    engine.set_edit_cross_check(true);
    engine.handle(&ws, Input::Tick, 0);
    for now in [10, 20, 30] {
        assert_eq!(engine.handle(&ws, Input::Tick, now), vec![], "{now}");
    }
    assert_eq!(engine.unsignalled_model_changes(), 0);
}

#[test]
fn the_pre_show_list_is_in_workspace_order() {
    // Lists in order, cues depth-first, not id order.
    let mut rig = Rig::new(vec![
        start_cue(9, None),
        cue(5, group(vec![start_cue(7, None), memo(1)])),
        start_cue(3, None),
    ]);
    rig.ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "Two".into(),
        cues: vec![start_cue(2, None)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    rig.tick(10);
    let listed: Vec<CueId> = rig
        .engine
        .broken_cues()
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(listed, vec![id(9), id(7), id(3), id(2)]);
}

#[test]
fn go_on_a_broken_auto_follow_cue_starts_the_cue_it_follows_into_and_moves_past_it() {
    // QLab check P5: the broken cue's auto-follow fires (it is skipped), so the cue it
    // follows into starts and the playhead moves past it.
    let mut rig = Rig::new(vec![
        timed(sound(1), 0.0, 0.0, AF),
        sound_of(2, "media/b.wav", 1),
        memo(3),
    ]);
    rig.media(0, "media/a.wav", MediaStatus::Missing);
    let go = rig.go(10);
    assert_eq!(warnings(&go), vec![EngineWarning::CueBroken { cue: id(1) }]);
    assert_eq!(voice_starts(&go), vec![(id(2), 10)]);
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(3)));
    // Inside a chain: an auto-continue into the broken auto-follow cue goes on through it.
    let mut rig = Rig::new(vec![
        timed(memo(1), 0.0, 0.0, AC),
        timed(sound(2), 0.0, 0.0, AF),
        memo(3),
        memo(4),
    ]);
    rig.media(0, "media/a.wav", MediaStatus::Missing);
    let go = rig.go(10);
    assert_eq!(starts(&go), vec![(id(1), 10), (id(3), 10)]);
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(4)));
    // A broken auto-continue cue's continue fires, so it is still skipped over.
    let mut rig = Rig::new(vec![timed(sound(1), 0.0, 0.0, AC), memo(2), memo(3)]);
    rig.media(0, "media/a.wav", MediaStatus::Missing);
    let go = rig.go(10);
    assert_eq!(starts(&go), vec![(id(2), 10)]);
    assert_eq!(rig.engine.playhead(list_id(1)), Some(id(3)));
}

/// A Fade of cue 1 whose levels are `levels`.
fn fade_with(n: u128, levels: FadeLevels, stop: bool) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 1.0,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels,
            stop_target_when_done: stop,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    )
}

fn no_levels() -> FadeLevels {
    FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: None,
        output_db: vec![None, None],
        crosspoints: vec![],
    }
}

/// A rate alone is something to fade, of a target that plays a file (an Audio or a Video cue,
/// QLab 5 manual p. 203); a Group has no rate.
#[test]
fn a_fade_of_a_rate_alone_works_on_a_cue_with_a_file_only() {
    let rating = |n, target| {
        let mut f = fade_with(n, no_levels(), false);
        if let CueKind::Fade {
            rate, target: t, ..
        } = &mut f.kind
        {
            **rate = openlab_core::FadeRate { on: true, to: 2.0 };
            *t = Some(id(target));
        }
        f
    };
    let group = cue(4, group(vec![sound(5)]));
    let film = cue(6, video());
    let cues = vec![
        sound(1),
        rating(2, 1),
        rating(3, 4),
        group,
        film,
        rating(7, 6),
    ];
    let mut ws = workspace(cues);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    assert_eq!(rig.problems(2), vec![]);
    assert_eq!(rig.problems(3), vec![CueProblem::NothingToFade]);
    assert_eq!(rig.problems(7), vec![]);
    let rate = |a: &Action| match a {
        Action::Ramp {
            cue, param, gain, ..
        } => Some((*cue, *param, *gain)),
        _ => None,
    };
    rig.go(0);
    let go = rig.go(100);
    let ramps: Vec<_> = go.iter().filter_map(rate).collect();
    assert_eq!(ramps, [(id(1), LevelParam::Rate, 2.0)]);
    rig.set_playhead(150, 6);
    rig.go(200);
    let go = rig.go(300);
    let ramps: Vec<_> = go.iter().filter_map(rate).collect();
    assert_eq!(ramps, [(id(6), LevelParam::Rate, 2.0)]);
}

#[test]
fn a_fade_that_sets_no_level_is_broken_and_go_skips_it_even_with_stop_target() {
    // QLab check F4: "No parameters set to fade". An all-`None` output list and no
    // crosspoints count as nothing too.
    let mut rig = Rig::new(vec![
        sound(1),
        timed(fade_with(2, no_levels(), true), 0.5, 0.25, AC),
        sound_of(3, "media/b.wav", 1),
    ]);
    assert_eq!(rig.problems(2), vec![CueProblem::NothingToFade]);
    assert_eq!(rig.state(2), CueState::Broken);
    assert_eq!(
        CueProblem::NothingToFade.to_string(),
        "no levels, rate, effects or picture values set to fade"
    );
    // Cue 1 plays; GO on the broken Fade does not stop it, even with "stop target when done".
    rig.go(0);
    assert_eq!(rig.state(1), CueState::Running);
    let go = rig.go(100);
    assert_eq!(warnings(&go), vec![EngineWarning::CueBroken { cue: id(2) }]);
    assert!(
        !go.iter().any(|a| matches!(a, Action::StopVoice { .. })),
        "{go:?}"
    );
    assert_eq!(rig.state(1), CueState::Running);
    // Its timing runs as for any broken cue: pre-wait 0.5 s, then post-wait 0.25 s from the
    // skipped action, then the auto-continue starts the next cue.
    assert!(starts(&rig.tick(849)).is_empty());
    assert_eq!(starts(&rig.tick(850)), vec![(id(3), 850)]);
    assert_eq!(rig.state(2), CueState::Broken);
}

#[test]
fn a_fade_is_not_broken_once_it_sets_any_one_level() {
    let one_output = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        output_db: vec![None, Some(-6.0)],
        ..no_levels()
    };
    let one_crosspoint = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        crosspoints: vec![FadeCrosspoint {
            input: 0,
            output: 0,
            db: -3.0,
        }],
        ..no_levels()
    };
    let master = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: Some(-9.0),
        ..no_levels()
    };
    for levels in [one_output, one_crosspoint, master] {
        let rig = Rig::new(vec![sound(1), fade_with(2, levels, false)]);
        assert_eq!(rig.problems(2), vec![], "{:?}", rig.problems(2));
        assert_eq!(rig.state(2), CueState::Idle);
    }
}

#[test]
fn editing_a_fades_levels_breaks_and_repairs_it() {
    let mut rig = Rig::new(vec![sound(1), fade_with(2, no_levels(), false)]);
    assert_eq!(rig.problems(2), vec![CueProblem::NothingToFade]);
    let CueKind::Fade { levels, .. } = &mut rig.find_mut(2).kind else {
        panic!("a fade")
    };
    levels.master_db = Some(-12.0);
    let fixed = rig.tick(100);
    assert_eq!(problem_reports(&fixed), vec![(id(2), vec![])]);
    assert_eq!(rig.state(2), CueState::Idle);
    let CueKind::Fade { levels, .. } = &mut rig.find_mut(2).kind else {
        panic!("a fade")
    };
    levels.master_db = None;
    let broken = rig.tick(200);
    assert_eq!(
        problem_reports(&broken),
        vec![(id(2), vec![CueProblem::NothingToFade])]
    );
    assert_eq!(changes(&broken, 2), vec![(CueState::Broken, 200)]);
}

#[test]
fn a_fade_with_no_target_and_no_levels_has_both_problems_target_first() {
    let mut fade = fade_with(2, no_levels(), false);
    if let CueKind::Fade { target, .. } = &mut fade.kind {
        *target = None;
    }
    let rig = Rig::new(vec![sound(1), fade]);
    assert_eq!(
        rig.problems(2),
        vec![CueProblem::NoTarget, CueProblem::NothingToFade]
    );
}

fn mapped() -> PatchResolution {
    PatchResolution::Mapped {
        device: "Interface".into(),
        channels: vec![0, 1],
    }
}

fn lose_device(rig: &mut Rig, now: SampleTime, n: u128) -> Vec<Action> {
    let run = rig.engine.run_of(id(n)).unwrap();
    rig.at(
        now,
        Input::ActionFailed {
            cue: id(n),
            run,
            reason: BrokenReason::DeviceLost,
        },
    )
}

/// The frozen timer a cue shows, as `(timer, elapsed, remaining)`.
fn frozen(rig: &Rig, n: u128, at: SampleTime) -> Vec<(Timer, SampleTime, Option<SampleTime>)> {
    rig.engine
        .timers(at)
        .filter(|t| t.cue == id(n))
        .map(|t| (t.timer, t.elapsed, t.remaining))
        .collect()
}

#[test]
fn a_cue_playing_when_its_device_is_lost_shows_paused_until_cleared() {
    // QLab 5 (measured): the cue stops, shows paused with its time standing still, stays so
    // when the device returns, and GO then plays it from its start.
    let mut rig = Rig::new(vec![sound(1), sound_of(2, "media/a.wav", 2)]);
    rig.ws.patches.push(patch(2, 2));
    rig.tick(0);
    rig.device(0, 1, mapped());
    rig.device(0, 2, mapped());
    rig.at(
        0,
        Input::CueLengths {
            lengths: vec![(id(1), Some(1000))],
        },
    );
    rig.start(10, 1);
    rig.start(10, 2);
    rig.device(20, 1, missing());
    let failed = lose_device(&mut rig, 30, 1);
    assert_eq!(changes(&failed, 1), vec![(CueState::Paused, 30)]);
    assert_eq!(
        rig.engine.state_reason(id(1), CueState::Paused),
        Some(BrokenReason::DeviceLost)
    );
    assert!(rig.engine.is_lost(id(1)));
    assert_eq!(rig.engine.broken_reason(id(1)), None);
    assert_eq!(rig.engine.run_of(id(1)), None, "no run, no voice");
    // Its voice is released at once.
    assert!(
        failed
            .iter()
            .any(|a| matches!(a, Action::StopVoice { cue, fade: None, .. } if *cue == id(1)))
    );
    // Its time stands where the loss left it.
    assert_eq!(frozen(&rig, 1, 30), vec![(Timer::Action, 20, Some(980))]);
    assert_eq!(frozen(&rig, 1, 5000), vec![(Timer::Action, 20, Some(980))]);
    // Another reason's break on another patch is not cleared by anything but a reset.
    let run2 = rig.engine.run_of(id(2)).unwrap();
    rig.at(
        30,
        Input::ActionFailed {
            cue: id(2),
            run: run2,
            reason: BrokenReason::StreamFailed,
        },
    );
    assert_eq!(rig.engine.next_deadline(), None);
    // Still missing: a start is refused and the mark stays.
    assert_eq!(
        warnings(&rig.start(40, 1)),
        vec![EngineWarning::CueBroken { cue: id(1) }]
    );
    assert_eq!(rig.state(1), CueState::Paused);
    // Back: the mark stays, nothing starts by itself.
    let back = rig.device(50, 1, mapped());
    assert!(changes(&back, 1).is_empty(), "{back:?}");
    assert!(voice_starts(&rig.tick(100_000)).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    // GO plays it from its start.
    let go = rig.start(100_010, 1);
    assert_eq!(voice_starts(&go), vec![(id(1), 100_010)]);
    assert!(
        go.iter()
            .any(|a| matches!(a, Action::StartVoice { cue, offset: 0, .. } if *cue == id(1)))
    );
    assert!(changes(&rig.device(100_020, 2, mapped()), 2).is_empty());
    assert_eq!(rig.state(2), CueState::Broken);
}

#[test]
fn resume_clears_a_paused_mark_left_by_a_lost_device_to_idle() {
    // QLab 5 (measured): Resume All only clears the mark; nothing plays on.
    for all in [false, true] {
        let resume = || {
            if all {
                Input::ResumeAll
            } else {
                Input::Resume { cue: id(1) }
            }
        };
        let mut rig = Rig::new(vec![sound(1)]);
        rig.device(0, 1, mapped());
        rig.start(0, 1);
        rig.device(10, 1, missing());
        lose_device(&mut rig, 10, 1);
        // While the device is away, the cleared cue shows broken.
        let cleared = rig.at(20, resume());
        assert_eq!(
            changes(&cleared, 1),
            vec![(CueState::Broken, 20)],
            "all {all}"
        );
        assert!(voice_starts(&cleared).is_empty());
        rig.device(30, 1, mapped());
        assert_eq!(rig.state(1), CueState::Idle);
        // With the device back, a resume clears it to idle and plays nothing.
        rig.start(40, 1);
        rig.device(50, 1, missing());
        lose_device(&mut rig, 50, 1);
        rig.device(60, 1, mapped());
        let cleared = rig.at(70, resume());
        assert_eq!(
            changes(&cleared, 1),
            vec![(CueState::Idle, 70)],
            "all {all}"
        );
        assert!(voice_starts(&cleared).is_empty());
        assert!(starts(&rig.tick(100_000)).is_empty());
        assert!(voice_starts(&rig.tick(100_001)).is_empty());
    }
}

#[test]
fn stop_panic_and_reset_clear_a_paused_mark_left_by_a_lost_device() {
    for input in [
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
        Input::StopAll,
        Input::PANIC,
        Input::ResetAll,
        Input::Reset { cue: id(1) },
        Input::PanicCue { cue: id(1) },
    ] {
        let mut rig = Rig::new(vec![sound(1)]);
        rig.device(0, 1, mapped());
        rig.start(0, 1);
        rig.device(10, 1, missing());
        lose_device(&mut rig, 10, 1);
        rig.device(20, 1, mapped());
        let cleared = rig.at(30, input.clone());
        assert_eq!(
            changes(&cleared, 1),
            vec![(CueState::Idle, 30)],
            "{input:?}"
        );
        assert!(voice_starts(&cleared).is_empty());
    }
}

#[test]
fn a_cue_paused_by_the_operator_when_its_device_is_lost_shows_broken() {
    // QLab 5 (measured): broken, not paused; playable again once the device is back.
    let mut rig = Rig::new(vec![sound(1)]);
    rig.device(0, 1, mapped());
    rig.start(0, 1);
    rig.at(5, Input::Pause { cue: id(1) });
    rig.device(10, 1, missing());
    let failed = lose_device(&mut rig, 10, 1);
    assert_eq!(changes(&failed, 1), vec![(CueState::Broken, 10)]);
    assert_eq!(
        rig.engine.broken_reason(id(1)),
        Some(BrokenReason::DeviceLost)
    );
    let back = rig.device(40, 1, mapped());
    assert_eq!(changes(&back, 1), vec![(CueState::Idle, 40)]);
    assert_eq!(voice_starts(&rig.start(50, 1)), vec![(id(1), 50)]);
}

#[test]
fn a_waiting_cue_whose_device_is_lost_shows_paused_and_clears_on_return() {
    // QLab 5 (measured for a pre-wait; a post-wait assumed the same): paused with its countdown
    // frozen; idle again by itself when the device returns; nothing it scheduled fires. The
    // playing cue's auto-continue is cancelled too.
    let mut rig = Rig::new(vec![
        timed(sound(1), 0.0, 3.0, AC),
        memo(2),
        timed(
            sound_of(3, "media/a.wav", 1),
            5.0,
            0.0,
            ContinueMode::DoNotContinue,
        ),
        timed(sound(4), 0.0, 2.0, AC),
        memo(5),
    ]);
    rig.device(0, 1, mapped());
    rig.go(0);
    rig.start(0, 3);
    rig.start(0, 4);
    // Cue 4's action ends; its post-wait counts on.
    let run4 = rig.engine.run_of(id(4)).unwrap();
    rig.at(
        100,
        Input::ActionEnded {
            cue: id(4),
            run: run4,
            at: 100,
        },
    );
    assert_eq!(rig.state(3), CueState::PreWaiting);
    assert_eq!(rig.state(4), CueState::PostWaiting);
    rig.device(1000, 1, missing());
    lose_device(&mut rig, 1000, 1);
    lose_device(&mut rig, 1000, 3);
    lose_device(&mut rig, 1000, 4);
    for n in [1, 3, 4] {
        assert_eq!(rig.state(n), CueState::Paused, "cue {n}");
        assert_eq!(rig.engine.run_of(id(n)), None, "cue {n}");
    }
    assert_eq!(
        frozen(&rig, 3, 50_000),
        vec![(Timer::PreWait, 1000, Some(4000))]
    );
    assert_eq!(
        frozen(&rig, 4, 50_000),
        vec![(Timer::PostWait, 1000, Some(1000))]
    );
    assert!(starts(&rig.tick(10_000)).is_empty());
    // Back: the waits clear by themselves, the playing cue keeps its mark.
    let back = rig.device(20_000, 1, mapped());
    assert_eq!(changes(&back, 3), vec![(CueState::Idle, 20_000)]);
    assert_eq!(changes(&back, 4), vec![(CueState::Idle, 20_000)]);
    assert!(changes(&back, 1).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    let later = rig.tick(100_000);
    assert!(starts(&later).is_empty(), "{later:?}");
    assert!(voice_starts(&later).is_empty());
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(5), CueState::Idle);
}

#[test]
fn device_lost_stops_every_other_active_run_and_cancels_what_it_scheduled() {
    // A memo with an auto-continue and a pre-waiting cue are not audio runs the binary
    // can fail; `DeviceLost` stops them, so neither fires after the device returns.
    let mut rig = Rig::new(vec![
        timed(memo(1), 0.0, 1.0, AC),
        memo(2),
        timed(memo(3), 5.0, 0.0, ContinueMode::DoNotContinue),
    ]);
    rig.start(0, 1);
    rig.start(0, 3);
    assert_eq!(rig.state(1), CueState::PostWaiting);
    assert_eq!(rig.state(3), CueState::PreWaiting);
    let stopped = rig.at(100, Input::DeviceLost);
    assert_eq!(changes(&stopped, 1), vec![(CueState::Idle, 100)]);
    assert_eq!(changes(&stopped, 3), vec![(CueState::Idle, 100)]);
    let later = rig.tick(1_000_000);
    assert!(starts(&later).is_empty(), "{later:?}");
    assert_eq!(rig.state(2), CueState::Idle);
}

#[test]
fn a_device_lost_break_without_any_patch_status_stays_until_reset() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.start(0, 1);
    rig.start(0, 2);
    rig.at(5, Input::Pause { cue: id(2) });
    lose_device(&mut rig, 10, 1);
    lose_device(&mut rig, 10, 2);
    rig.tick(10_000);
    assert_eq!(rig.state(1), CueState::Paused);
    assert_eq!(rig.state(2), CueState::Broken);
    rig.at(10_010, Input::Reset { cue: id(1) });
    rig.at(10_010, Input::Reset { cue: id(2) });
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(1), CueState::Idle);
}

// ----- a lost device moves nothing on -----

fn disarm_cue(n: u128, target: u128) -> Cue {
    cue(
        n,
        CueKind::Disarm {
            target: Some(id(target)),
        },
    )
}

fn playlist_of(n: u128, loop_: bool, children: Vec<Cue>) -> Cue {
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Playlist {
                loop_,
                shuffle: false,
            },
            children,
        },
    )
}

fn missing() -> PatchResolution {
    PatchResolution::DeviceMissing {
        device: "Interface".into(),
    }
}

fn set_armed(actions: &[Action]) -> Vec<(CueId, bool)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::SetArmed { cue, armed } => Some((*cue, *armed)),
            _ => None,
        })
        .collect()
}

/// The binary marks the patch missing, then fails each run that played on it, then sends
/// `DeviceLost` (control/device_events.rs). Between the failure and `DeviceLost` the playlist
/// must not move on: its next audio child would be refused as broken, but a control cue would
/// act (a Disarm is saved with the show), and a looping playlist of such children spun it until
/// it was cut.
#[test]
fn a_device_lost_failure_does_not_move_a_playlist_on() {
    for (loop_, on_its_own) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut rig = Rig::new(vec![
            playlist_of(1, loop_, vec![sound(2), disarm_cue(3, 9), sound(4)]),
            sound(9),
        ]);
        rig.device(0, 1, mapped());
        rig.start(0, if on_its_own { 2 } else { 1 });
        rig.device(100, 1, missing());
        let failed = lose_device(&mut rig, 100, 2);
        let case = format!("loop {loop_}, on its own {on_its_own}: {failed:?}");
        assert!(starts(&failed).is_empty(), "{case}");
        assert!(voice_starts(&failed).is_empty(), "{case}");
        assert!(set_armed(&failed).is_empty(), "{case}");
        assert!(warnings(&failed).is_empty(), "{case}");
        assert_eq!(rig.state(2), CueState::Paused);
        assert_eq!(rig.state(3), CueState::Idle);
        // The group's run ended: started, it shows paused with its child (a mark only),
        // started on its own the child leaves it idle; nothing it held is pending.
        if on_its_own {
            assert!(!rig.state(1).is_active(), "{case}");
        } else {
            assert_eq!(rig.state(1), CueState::Paused, "{case}");
            assert!(rig.engine.is_lost(id(1)), "{case}");
        }
        assert_eq!(rig.engine.next_deadline(), None, "{case}");
        let stopped = rig.at(100, Input::DeviceLost);
        assert!(starts(&stopped).is_empty(), "{case}");
        let later = rig.tick(100_000);
        assert!(starts(&later).is_empty(), "{case}");
        assert!(set_armed(&later).is_empty(), "{case}");
    }
}

/// The same for the cue after a plain cue: a lost device's failure fires neither its auto-follow
/// (also when it had not played yet, `StartFailed`) nor its auto-continue.
#[test]
fn a_device_lost_failure_fires_no_continue_of_a_plain_cue() {
    for (mode, unplayed) in [(AF, false), (AF, true), (AC, false), (AC, true)] {
        let mut rig = Rig::new(vec![
            timed(sound(1), 0.0, 0.5, mode),
            disarm_cue(2, 9),
            sound(9),
        ]);
        rig.device(0, 1, mapped());
        rig.start(0, 1);
        rig.device(100, 1, missing());
        let run = rig.engine.run_of(id(1)).unwrap();
        let (cue, reason) = (id(1), BrokenReason::DeviceLost);
        let failed = rig.at(
            100,
            if unplayed {
                Input::StartFailed { cue, run, reason }
            } else {
                Input::ActionFailed { cue, run, reason }
            },
        );
        let later = rig.tick(100_000);
        for actions in [&failed, &later] {
            assert!(
                starts(actions).is_empty(),
                "{mode:?} {unplayed}: {actions:?}"
            );
            assert!(
                set_armed(actions).is_empty(),
                "{mode:?} {unplayed}: {actions:?}"
            );
        }
        // A voice that never played is broken; one that played shows paused.
        let shown = if unplayed {
            CueState::Broken
        } else {
            CueState::Paused
        };
        assert_eq!(rig.state(1), shown);
        assert_eq!(rig.state(2), CueState::Idle);
    }
}

#[test]
fn a_device_lost_in_the_last_samples_of_a_sound_ended_ahead_finds_no_voice_to_stop() {
    // With lookahead the engine carries out a known end up to the window ahead: the cue is in
    // its post-wait while its sound's last samples still play. A device lost then leaves the
    // cue paused with its post-wait standing still and cancelled; the engine owns no voice by
    // then, so it sends no stop (a command for the voice would come after its end was
    // committed) and the binary stops what still sounds.
    let mut rig = Rig::with_lookahead(vec![timed(sound(1), 0.0, 1.0, AC), sound(2)], 301);
    rig.device(0, 1, mapped());
    rig.start(0, 1);
    let run = rig.run(1);
    let (cue, frames) = (id(1), 300);
    let told = rig.at(0, Input::ActionLength { cue, run, frames });
    assert_eq!(changes(&told, 1), vec![(CueState::PostWaiting, 300)]);
    rig.device(5, 1, missing());
    let failed = lose_device(&mut rig, 5, 1);
    assert_eq!(changes(&failed, 1), vec![(CueState::Paused, 5)]);
    assert!(rig.engine.is_lost(id(1)));
    assert_eq!(rig.engine.run_of(id(1)), None);
    assert!(voice_stops(&failed).is_empty(), "{failed:?}");
    assert_eq!(
        frozen(&rig, 1, 5),
        vec![(Timer::PostWait, 5, Some(995))],
        "its post-wait stands still"
    );
    // Nothing it scheduled comes after the loss, and the mixer's end report is stale.
    let ended = rig.at(300, Input::ActionEnded { cue, run, at: 300 });
    let later = rig.tick(5_000);
    assert!(starts(&ended).is_empty() && starts(&later).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
}

#[test]
fn a_group_whose_playing_children_its_device_lost_shows_paused_with_them() {
    // Assumed (QLab 5 measured for cues only): a running group whose playing children the
    // loss left paused reads paused too, its time standing still, and keeps the mark after the
    // return until Resume All clears it; GO then plays it from its start. An idle group with a
    // child on the lost device shows broken, as for any broken child.
    let mut rig = Rig::new(vec![
        cue(1, group(vec![sound(2), sound(3)])),
        cue(4, group(vec![sound(5)])),
    ]);
    rig.tick(0);
    rig.device(0, 1, mapped());
    rig.at(
        0,
        Input::CueLengths {
            lengths: vec![(id(2), Some(1000)), (id(3), Some(2000))],
        },
    );
    rig.start(10, 1);
    rig.device(20, 1, missing());
    lose_device(&mut rig, 30, 2);
    // One child still plays: the group plays on.
    assert_eq!(rig.state(1), CueState::Running);
    let last = lose_device(&mut rig, 30, 3);
    assert_eq!(changes(&last, 1), vec![(CueState::Paused, 30)]);
    assert!(rig.engine.is_lost(id(1)));
    assert_eq!(
        rig.engine.state_reason(id(1), CueState::Paused),
        Some(BrokenReason::DeviceLost)
    );
    // Its time stands where the loss left it: 20 samples into its action.
    assert_eq!(frozen(&rig, 1, 30), vec![(Timer::Action, 20, None)]);
    assert_eq!(frozen(&rig, 1, 5000), frozen(&rig, 1, 30));
    // The idle group is broken by its child's missing device.
    assert_eq!(rig.state(4), CueState::Broken);
    // Back: the marks stay; nothing plays.
    rig.device(50, 1, mapped());
    assert!(voice_starts(&rig.tick(100_000)).is_empty());
    assert_eq!(rig.state(1), CueState::Paused);
    assert_eq!(rig.state(4), CueState::Idle);
    // Resume All clears the group and its children.
    rig.at(100_010, Input::ResumeAll);
    for n in [1, 2, 3] {
        assert_eq!(rig.state(n), CueState::Idle, "{n}");
    }
}

#[test]
fn go_on_a_group_its_lost_device_left_paused_plays_it_from_its_start() {
    let mut rig = Rig::new(vec![cue(1, group(vec![sound(2)]))]);
    rig.tick(0);
    rig.device(0, 1, mapped());
    rig.start(10, 1);
    rig.device(20, 1, missing());
    lose_device(&mut rig, 30, 2);
    assert_eq!(rig.state(1), CueState::Paused);
    rig.device(50, 1, mapped());
    let go = rig.start(100, 1);
    assert_eq!(voice_starts(&go), vec![(id(2), 100)]);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(2), CueState::Running);
}

/// A running group {1: playing, 2: counting its pre-wait}, both on the lost device, their
/// failures fed in `order`.
fn group_lost_in_order(order: [u128; 2]) -> Rig {
    let mut rig = Rig::new(vec![cue(
        10,
        group(vec![
            sound(1),
            timed(sound(2), 5.0, 0.0, ContinueMode::DoNotContinue),
        ]),
    )]);
    rig.tick(0);
    rig.device(0, 1, mapped());
    rig.start(10, 10);
    rig.device(20, 1, missing());
    for n in order {
        lose_device(&mut rig, 30, n);
    }
    rig
}

#[test]
fn a_running_group_shows_paused_for_the_loss_whichever_child_fails_last() {
    for order in [[1, 2], [2, 1]] {
        let rig = group_lost_in_order(order);
        assert_eq!(rig.state(10), CueState::Paused, "{order:?}");
        assert!(rig.engine.is_lost(id(10)), "{order:?}");
        assert_eq!(rig.state(1), CueState::Paused, "{order:?}");
        assert_eq!(rig.state(2), CueState::Paused, "{order:?}");
    }
}

#[test]
fn a_running_group_with_a_wait_child_shows_paused_when_the_last_device_goes() {
    let mut rig = Rig::new(vec![cue(10, group(vec![sound(1), wait(2, 100.0)]))]);
    rig.tick(0);
    rig.device(0, 1, mapped());
    rig.start(10, 10);
    rig.device(20, 1, missing());
    lose_device(&mut rig, 30, 1);
    assert_eq!(rig.state(10), CueState::Running, "the Wait still runs");
    rig.at(30, Input::DeviceLost);
    assert_eq!(rig.state(10), CueState::Paused);
    assert!(rig.engine.is_lost(id(10)));
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.engine.next_deadline(), None);
}

#[test]
fn a_group_paused_by_the_operator_is_not_marked_when_a_child_resumed_alone_is_lost() {
    let mut rig = Rig::new(vec![cue(10, group(vec![sound(1)]))]);
    rig.tick(0);
    rig.device(0, 1, mapped());
    rig.start(10, 10);
    rig.at(20, Input::Pause { cue: id(10) });
    rig.at(30, Input::Resume { cue: id(1) });
    rig.device(40, 1, missing());
    lose_device(&mut rig, 40, 1);
    assert_eq!(rig.state(1), CueState::Paused);
    rig.at(50, Input::Resume { cue: id(10) });
    assert!(!rig.engine.is_lost(id(10)));
    assert_ne!(rig.state(10), CueState::Paused);
}

/// The cue list's mark on a playlist whose children a lost device left paused: once the device
/// is back, a start clears them and plays the first, so the mark is on the first child again.
#[test]
fn a_playlists_mark_after_its_device_returns_is_the_child_its_start_plays() {
    let mut rig = Rig::new(vec![playlist_of(1, false, vec![sound(2), sound(3)])]);
    rig.device(0, 1, mapped());
    rig.at(
        0,
        Input::CueLengths {
            lengths: vec![(id(2), Some(100_000)), (id(3), Some(100_000))],
        },
    );
    rig.start(10, 1);
    rig.device(20, 1, missing());
    lose_device(&mut rig, 30, 2);
    assert!(rig.engine.is_lost(id(2)));
    rig.device(50, 1, mapped());
    assert_eq!(rig.engine.next_in_playlist(id(1)), Some(id(2)));
    let go = rig.start(100, 1);
    let started: Vec<CueId> = go
        .iter()
        .filter_map(|a| match a {
            Action::StartVoice { cue, .. } => Some(*cue),
            _ => None,
        })
        .collect();
    assert_eq!(
        started,
        vec![id(2)],
        "the marked child is the one the start plays"
    );
}

#[test]
fn a_timecode_cue_is_broken_until_it_has_an_output_its_patch_has() {
    let mut rig = Rig::new(vec![
        cue(1, timecode(0)),
        cue(2, timecode(3)),
        cue(3, timecode(2)),
    ]);
    rig.check_cache = true;
    assert_eq!(rig.problems(1), vec![CueProblem::NoChannel]);
    assert_eq!(
        rig.problems(2),
        vec![CueProblem::ChannelMissing {
            patch: patch_id(1),
            channel: 3
        }]
    );
    assert!(rig.problems(3).is_empty());
    assert_eq!(rig.state(1), CueState::Broken);
    // Output 1 chosen: the mark clears and GO starts its voice.
    if let CueKind::Timecode { channel, .. } = &mut rig.find_mut(1).kind {
        *channel = 1;
    }
    rig.engine.model_changed();
    rig.tick(5);
    assert!(rig.problems(1).is_empty());
    rig.set_playhead(6, 1);
    assert_eq!(voice_starts(&rig.go(7)), vec![(id(1), 7)]);
    // A patch that gains a third output mends cue 2; one with no such patch is broken by it.
    rig.ws.patches[0].outputs.push(patch_output());
    rig.engine.model_changed();
    rig.tick(8);
    assert!(rig.problems(2).is_empty());
    if let CueKind::Timecode { patch, .. } = &mut rig.find_mut(3).kind {
        *patch = patch_id(9);
    }
    rig.engine.model_changed();
    rig.tick(9);
    assert_eq!(
        rig.problems(3),
        vec![CueProblem::PatchMissing { patch: patch_id(9) }]
    );
}

/// Flow 8: a Fade of effects is broken with nothing ticked, or with one ticked its target does not
/// have, and says which; taking the effect away or giving it back shows at once.
#[test]
fn a_fade_of_effects_its_target_lacks_is_broken_and_says_so() {
    let nothing = || vec![CueProblem::NothingToFade];
    let missing = |n| {
        vec![CueProblem::EffectMissing {
            list: Medium::Sound,
            effect: effect_id(n),
        }]
    };
    let fade_of = |list| {
        let mut c = fade_with_no_levels(2, 1);
        set_effects(&mut c.kind, effects(list));
        c
    };
    let set = |rig: &mut Rig, now, n, list| {
        set_effects(&mut rig.find_mut(n).kind, effects(list));
        rig.tick(now)
    };
    let mut rig = Rig::checked(vec![
        echoing(1),
        fade_of(serde_json::json!([delay(1, 700.0)])),
    ]);
    assert!(rig.problems(2).is_empty());
    let mut unticked = delay(1, 700.0);
    unticked["on"] = false.into();
    set(&mut rig, 1, 2, serde_json::json!([unticked]));
    assert_eq!(rig.problems(2), nothing());
    set(&mut rig, 2, 2, serde_json::json!([delay(1, 700.0)]));
    assert!(rig.problems(2).is_empty());
    let a = set(&mut rig, 3, 1, serde_json::json!([]));
    assert_eq!(rig.problems(2), missing(1));
    assert!(a.contains(&Action::StateChanged {
        cue: id(2),
        state: CueState::Broken,
        at: 3
    }));
    // Another kind under the same id is another effect; and a level ticked too mends nothing.
    set(
        &mut rig,
        4,
        1,
        serde_json::json!([{ "id": effect_id(1), "kind": "eq" }]),
    );
    if let CueKind::Fade { levels, .. } = &mut rig.find_mut(2).kind {
        levels.master_db = Some(-6.0);
    }
    rig.tick(5);
    assert_eq!(rig.problems(2), missing(1));
    set(&mut rig, 6, 1, serde_json::json!([delay(1, 350.0)]));
    assert!(rig.problems(2).is_empty());
    // A Group has no effects: the ticks count for nothing.
    if let CueKind::Fade { levels, target, .. } = &mut rig.find_mut(2).kind {
        levels.master_db = None;
        *target = Some(id(3));
    }
    rig.cues_mut().push(cue(3, group(vec![])));
    rig.tick(7);
    assert_eq!(rig.problems(2), nothing());
}

fn fade_with_no_levels(n: u128, target: u128) -> Cue {
    let mut c = cue(n, fade(target));
    if let CueKind::Fade { levels, .. } = &mut c.kind {
        levels.master_db = None;
    }
    c
}

// ----- a playlist's crossfade and children too short for it -----

/// A playlist with a crossfade of `seconds`.
fn blending(n: u128, seconds: f64, children: Vec<Cue>) -> Cue {
    let crossfade = PlaylistCrossfade {
        on: true,
        duration: seconds,
        ..PlaylistCrossfade::default()
    };
    cue(
        n,
        CueKind::Group {
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            crossfade: Box::new(crossfade),
            children,
        },
    )
}

fn crossfade_of(c: &mut Cue) -> &mut PlaylistCrossfade {
    match &mut c.kind {
        CueKind::Group { crossfade, .. } => crossfade,
        _ => panic!("not a group"),
    }
}

/// The binary's report of cues' lengths, in seconds.
fn lengths(rig: &mut Rig, now: SampleTime, told: &[(u128, Option<f64>)]) -> Vec<Action> {
    let lengths = (told.iter())
        .map(|(n, s)| (id(*n), s.map(|s| (s * f64::from(RATE)) as SampleTime)))
        .collect();
    rig.at(now, Input::CueLengths { lengths })
}

fn too_short(rig: &Rig) -> Vec<CueId> {
    (rig.engine.broken_cues().into_iter())
        .filter(|(_, p)| p.contains(&CueProblem::ShorterThanCrossfade))
        .map(|(cue, _)| cue)
        .collect()
}

#[test]
fn a_playlist_child_known_to_be_shorter_than_the_crossfade_is_broken() {
    let timeline = |n, children| cue(n, group(children));
    let video_held = {
        let mut c = cue(17, video());
        if let CueKind::Video { timing, .. } = &mut c.kind {
            timing.hold_at_end = true;
        }
        c
    };
    let looping = cue(
        18,
        CueKind::Group {
            mode: GroupMode::Playlist {
                loop_: true,
                shuffle: false,
            },
            crossfade: Box::default(),
            children: vec![wait(181, 1.0)],
        },
    );
    let chain = cue(
        19,
        CueKind::Group {
            mode: GroupMode::StartFirstAndEnter,
            crossfade: Box::default(),
            children: vec![timed(wait(191, 1.0), 0.0, 0.0, AF), wait(192, 4.0)],
        },
    );
    let mut disarmed = wait(20, 8.0);
    disarmed.armed = false;
    let children = vec![
        sound(2),
        sound(3),
        memo(4),
        wait(5, 1.0),
        wait(6, 3.0),
        // Its own pre-wait is not part of what fades.
        timed(wait(7, 2.999), 10.0, 0.0, ContinueMode::DoNotContinue),
        sound(8),
        cue(9, text()),
        timeline(10, vec![wait(101, 1.0), wait(102, 2.0)]),
        timeline(
            11,
            vec![timed(wait(111, 2.0), 1.0, 0.0, ContinueMode::DoNotContinue)],
        ),
        timeline(12, vec![memo(121), sound(122)]),
        timeline(13, vec![]),
        video_held,
        looping,
        chain,
        disarmed,
    ];
    let mut rig = Rig::checked(vec![blending(1, 3.0, children), memo(30)]);
    // Sounds and a held movie have no length until one is told.
    assert_eq!(
        too_short(&rig),
        [4, 5, 7, 10, 13].map(id).to_vec(),
        "lengths the show file holds"
    );
    let told = lengths(
        &mut rig,
        10,
        &[(2, Some(10.0)), (3, Some(2.0)), (17, Some(1.0))],
    );
    assert_eq!(
        problem_reports(&told),
        vec![(id(3), vec![CueProblem::ShorterThanCrossfade])]
    );
    assert_eq!(too_short(&rig), [3, 4, 5, 7, 10, 13].map(id).to_vec());
    assert!(rig.engine.has_broken_descendant(id(1)));
    assert!(rig.engine.cannot_play(id(3)));
    // Outside a playlist's crossfade nothing is held to a length.
    assert!(rig.engine.problems(id(30)).is_empty());
    assert_eq!(
        CueProblem::ShorterThanCrossfade.to_string(),
        "it is shorter than its playlist's crossfade"
    );
    // A length that goes unknown again is no fault.
    lengths(&mut rig, 20, &[(3, None)]);
    assert!(rig.engine.problems(id(3)).is_empty());
}

#[test]
fn the_crossfade_problem_follows_edits_of_the_playlist_the_cue_and_its_place() {
    let inner = cue(5, group(vec![wait(51, 1.0)]));
    let mut rig = Rig::checked(vec![
        blending(1, 3.0, vec![wait(2, 10.0), wait(3, 2.0), inner]),
        wait(4, 1.0),
    ]);
    assert_eq!(too_short(&rig), [3, 5].map(id).to_vec());
    // A shorter crossfade heals at once.
    crossfade_of(&mut rig.ws.cue_lists[0].cues[0]).duration = 2.0;
    assert_eq!(
        problem_reports(&rig.tick(10)),
        vec![(id(3), vec![])],
        "equal is long enough"
    );
    crossfade_of(&mut rig.ws.cue_lists[0].cues[0]).duration = 3.0;
    rig.tick(20);
    // A cue inside a group child changes what the group lasts.
    if let CueKind::Wait { duration } = &mut rig.find_mut(51).kind {
        *duration = 5.0;
    }
    rig.tick(30);
    assert_eq!(too_short(&rig), [3].map(id).to_vec());
    // Taken out of the group, the group lasts nothing; put back, it lasts again.
    let held = match &mut rig.find_mut(5).kind {
        CueKind::Group { children, .. } => children.remove(0),
        _ => panic!("not a group"),
    };
    rig.tick(40);
    assert_eq!(too_short(&rig), [3, 5].map(id).to_vec());
    if let CueKind::Group { children, .. } = &mut rig.find_mut(5).kind {
        children.push(held);
    }
    rig.tick(50);
    assert_eq!(too_short(&rig), [3].map(id).to_vec());
    // Off, and another mode: nothing is held to a length. Back on, it is again.
    crossfade_of(&mut rig.ws.cue_lists[0].cues[0]).on = false;
    rig.tick(60);
    assert_eq!(too_short(&rig), Vec::<CueId>::new());
    crossfade_of(&mut rig.ws.cue_lists[0].cues[0]).on = true;
    rig.tick(70);
    assert_eq!(too_short(&rig), [3].map(id).to_vec());
    let set_mode = |rig: &mut Rig, to: GroupMode| {
        if let CueKind::Group { mode, .. } = &mut rig.ws.cue_lists[0].cues[0].kind {
            *mode = to;
        }
    };
    set_mode(&mut rig, GroupMode::Timeline);
    rig.tick(80);
    assert_eq!(too_short(&rig), Vec::<CueId>::new());
    set_mode(
        &mut rig,
        GroupMode::Playlist {
            loop_: false,
            shuffle: false,
        },
    );
    rig.tick(90);
    assert_eq!(too_short(&rig), [3].map(id).to_vec());
    // Moved out it is whole again, and one moved in is judged.
    let cues = &mut rig.ws.cue_lists[0].cues;
    let CueKind::Group { children, .. } = &mut cues[0].kind else {
        panic!("not a group");
    };
    let out = children.remove(1);
    let into = cues.remove(1);
    if let CueKind::Group { children, .. } = &mut cues[0].kind {
        children.push(into);
    }
    cues.push(out);
    rig.tick(100);
    assert_eq!(too_short(&rig), [4].map(id).to_vec());
}

#[test]
fn a_cue_the_crossfade_breaks_while_it_plays_plays_on() {
    let playlist = blending(1, 1.0, vec![sound(2), sound(3), sound(4)]);
    let mut rig = Rig::checked(vec![playlist]);
    lengths(
        &mut rig,
        0,
        &[(2, Some(10.0)), (3, Some(5.0)), (4, Some(30.0))],
    );
    rig.start(10, 1);
    rig.ended(10_010, 2, 10_010);
    assert_eq!(rig.state(3), CueState::Running);
    // Its own crossfade time goes past the child that plays: shown, and nothing is stopped.
    crossfade_of(&mut rig.ws.cue_lists[0].cues[0]).duration = 8.0;
    let raised = rig.tick(11_000);
    assert_eq!(
        problem_reports(&raised),
        vec![(id(3), vec![CueProblem::ShorterThanCrossfade])]
    );
    assert!(voice_stops(&raised).is_empty());
    assert_eq!(rig.state(3), CueState::Running);
    assert_eq!(rig.state(1), CueState::Running);
    // It plays to its end, and the playlist goes on.
    let ended = rig.ended(15_010, 3, 15_010);
    assert_eq!(voice_starts(&ended), vec![(id(4), 15_010)]);
    assert_eq!(rig.state(3), CueState::Broken);
    // Started again, the playlist passes it over.
    rig.at(16_000, Input::HardStopAll);
    rig.start(17_000, 1);
    let after_first = rig.ended(27_000, 2, 27_000);
    assert_eq!(voice_starts(&after_first), vec![(id(4), 27_000)]);
}
