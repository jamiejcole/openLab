// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Level edits on a playing audio cue (AUD-06, AUD-08). Virtual sample clock at 1 kHz: the edit ramp is 10 samples.

use crate::common::*;
use openlab_core::*;

const EDIT: SampleTime = 10;
const M: LevelParam = LevelParam::Master;
const O0: LevelParam = LevelParam::Output(0);

fn fade_master(n: u128, target: u128, seconds: f64, db: f64) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: seconds,
            curve: FadeCueCurve::like(FadeCurve::Linear),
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
    )
}

impl Rig {
    /// Edits cue `n`'s levels (as `SetCueProperty Kind` does) and runs a call at `now`.
    fn edit(&mut self, now: SampleTime, n: u128, f: impl FnOnce(&mut CueLevels)) -> Vec<Action> {
        let cue = find_mut(&mut self.ws.cue_lists[0].cues, id(n)).unwrap();
        let CueKind::Audio { levels, .. } = &mut cue.kind else {
            panic!("not audio");
        };
        f(levels);
        self.tick(now)
    }
}

fn find_mut(cues: &mut [Cue], cue: CueId) -> Option<&mut Cue> {
    for c in cues {
        if c.id == cue {
            return Some(c);
        }
        if let CueKind::Group { children, .. } = &mut c.kind
            && let Some(found) = find_mut(children, cue)
        {
            return Some(found);
        }
    }
    None
}

#[derive(Debug, PartialEq)]
struct R {
    cue: CueId,
    at: SampleTime,
    param: LevelParam,
    gain: f32,
    frames: SampleTime,
}

fn ramps(actions: &[Action]) -> Vec<R> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Ramp {
                cue,
                at,
                param,
                gain,
                frames,
                curve,
                ..
            } => {
                assert_eq!(*curve, RampCurve::from(FadeCurve::Linear));
                Some(R {
                    cue: *cue,
                    at: *at,
                    param: *param,
                    gain: *gain,
                    frames: *frames,
                })
            }
            _ => None,
        })
        .collect()
}

fn edit(at: SampleTime, param: LevelParam, db: f64) -> R {
    R {
        cue: id(1),
        at,
        param,
        gain: db_to_gain(db),
        frames: EDIT,
    }
}

#[test]
fn master_output_crosspoint_and_mute_edits_ramp_the_playing_voice() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    let out = rig.edit(100, 1, |l| l.master_db = -6.0);
    assert_eq!(ramps(&out), vec![edit(100, M, -6.0)]);
    assert!(
        out.iter()
            .all(|a| !matches!(a, Action::Ramp { run: r, .. } if *r != run))
    );
    assert_eq!(
        ramps(&rig.edit(200, 1, |l| l.outputs[1].db = -3.0)),
        vec![edit(200, LevelParam::Output(1), -3.0)]
    );
    // An unlisted crosspoint is silent: listing it brings it up; delisting takes it down.
    let xp = LevelParam::Crosspoint {
        input: 1,
        output: 0,
    };
    let add = |l: &mut CueLevels| {
        l.crosspoints.push(Crosspoint {
            input: 1,
            output: 0,
            db: -10.0,
            mute: false,
        });
    };
    assert_eq!(ramps(&rig.edit(300, 1, add)), vec![edit(300, xp, -10.0)]);
    assert_eq!(
        ramps(&rig.edit(400, 1, |l| l.crosspoints[0].mute = true)),
        vec![edit(400, xp, SILENCE_DB)]
    );
    assert_eq!(
        ramps(&rig.edit(500, 1, |l| l.outputs[0].mute = true)),
        vec![edit(500, O0, SILENCE_DB)]
    );
    // Unmuting restores the kept level.
    assert_eq!(
        ramps(&rig.edit(600, 1, |l| l.outputs[0].mute = false)),
        vec![edit(600, O0, 0.0)]
    );
    assert_eq!(
        ramps(&rig.edit(700, 1, |l| l.crosspoints.clear())),
        vec![edit(700, xp, SILENCE_DB)]
    );
    // Ganging changes no gain; nothing else changed either.
    assert!(ramps(&rig.edit(800, 1, |l| l.gangs = vec![vec![0, 1]])).is_empty());
    assert!(ramps(&rig.tick(900)).is_empty());
    // An edit is not a fade: the cue stays running.
    assert_eq!(rig.engine.state(id(1)), CueState::Running);
}

#[test]
fn an_edit_to_an_idle_or_pre_waiting_cue_sends_nothing() {
    let mut waiting = sound(2);
    waiting.pre_wait = 10.0;
    let mut rig = Rig::new(vec![sound(1), waiting]);
    assert!(ramps(&rig.edit(10, 1, |l| l.master_db = -6.0)).is_empty());
    rig.start(20, 2);
    assert!(ramps(&rig.edit(30, 2, |l| l.master_db = -6.0)).is_empty());
    // It starts with the model's levels; the edit made before is not sent again.
    rig.start(40, 1);
    assert!(ramps(&rig.tick(50)).is_empty());
}

#[test]
fn an_edit_on_the_voices_start_sample_is_immediate() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(100, 1);
    let out = rig.edit(100, 1, |l| l.master_db = -6.0);
    assert_eq!(
        ramps(&out),
        vec![R {
            frames: 0,
            ..edit(100, M, -6.0)
        }]
    );
}

#[test]
fn a_drag_sends_one_ramp_per_call_however_many_edits_it_merged() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    // 100 edits over one second, one call each: one ramp each, retargeted by the next.
    for k in 1..=100u32 {
        let db = -f64::from(k) * 0.2;
        let out = rig.edit(u64::from(k) * 10, 1, |l| l.master_db = db);
        assert_eq!(ramps(&out), vec![edit(u64::from(k) * 10, M, db)]);
    }
    // Several edits between two calls are one ramp, to the last.
    for db in [-1.0, -2.0, -3.0] {
        let cue = find_mut(&mut rig.ws.cue_lists[0].cues, id(1)).unwrap();
        if let CueKind::Audio { levels, .. } = &mut cue.kind {
            levels.master_db = db;
        }
    }
    assert_eq!(ramps(&rig.tick(2000)), vec![edit(2000, M, -3.0)]);
}

/// A linear 1 s Fade of cue 1's master to −20 dB and output 0 to −12 dB, auto-following into
/// memo 3.
fn two_level_fade(stop: bool) -> Vec<Cue> {
    let fade = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 1.0,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-20.0),
                output_db: vec![Some(-12.0)],
                crosspoints: vec![],
            },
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
    );
    vec![
        sound(1),
        timed(fade, 0.0, 0.0, ContinueMode::AutoFollow),
        memo(3),
    ]
}

/// QLab 5.5.3: an edit of a level a running Fade is moving wins and ends the Fade at once. Here
/// the Fade moves two levels and only the master is edited: the master takes the edit, output
/// 0 is held where the fade had got it, and the Fade completes (its auto-follow fires). An
/// edit of a level the Fade does not move leaves it running.
#[test]
fn an_edit_of_a_level_a_fade_is_moving_ends_the_fade_and_wins() {
    let mut rig = Rig::new(two_level_fade(false));
    rig.start(0, 1);
    rig.start(100, 2);
    // Output 1 is not the fade's: followed, and the fade goes on.
    let other = rig.edit(300, 1, |l| l.outputs[1].db = -3.0);
    assert_eq!(ramps(&other), vec![edit(300, LevelParam::Output(1), -3.0)]);
    assert!(changes(&other, 2).is_empty());
    assert_eq!(rig.engine.state(id(1)), CueState::Fading);

    rig.tick(599);
    let halfway = rig.engine.fade_level(id(1), O0, 600).unwrap();
    assert!(halfway < 1.0 && halfway > db_to_gain(-12.0), "{halfway}");
    let out = rig.edit(600, 1, |l| l.master_db = -6.0);
    assert_eq!(
        ramps(&out),
        vec![
            edit(600, M, -6.0),
            R {
                gain: halfway,
                frames: 0,
                ..edit(600, O0, 0.0)
            },
        ]
    );
    assert_eq!(changes(&out, 2), vec![(CueState::Idle, 600)]);
    assert_eq!(changes(&out, 3)[0], (CueState::PreWaiting, 600));
    assert_eq!(rig.engine.state(id(1)), CueState::Running);
    assert_eq!(rig.engine.fade_level(id(1), M, 600), None);
    // Nothing moves on the fade's old end.
    assert!(ramps(&rig.tick(1100)).is_empty());
    assert_eq!(rig.engine.fade_level(id(1), O0, 2000), Some(halfway));
    // The held output is the fade's value until it is edited too.
    assert_eq!(
        ramps(&rig.edit(1200, 1, |l| l.outputs[0].db = -8.0)),
        vec![edit(1200, O0, -8.0)]
    );
    assert_eq!(rig.engine.fade_level(id(1), O0, 1200), None);
}

/// A fade-out-and-stop whose master the operator edits mid-fade: the edit takes the cue over.
/// The Fade completes (its auto-follow fires) but its "stop target when done" does not apply:
/// the target plays on at the edited level, now and past the fade's old end. A mute is an edit
/// too and takes over the same way.
#[test]
fn an_edit_during_a_fade_out_and_stop_keeps_the_target_playing() {
    for mute in [false, true] {
        let mut rig = Rig::new(two_level_fade(true));
        rig.start(0, 1);
        rig.start(100, 2);
        let out = if mute {
            rig.edit(400, 1, |l| l.outputs[0].mute = true)
        } else {
            rig.edit(400, 1, |l| l.master_db = -6.0)
        };
        assert!(voice_stops(&out).is_empty(), "mute {mute}: {out:?}");
        if !mute {
            assert!(ramps(&out).contains(&edit(400, M, -6.0)));
            assert_eq!(rig.engine.fade_level(id(1), M, 400), None);
        }
        assert_eq!(changes(&out, 2), vec![(CueState::Idle, 400)], "mute {mute}");
        assert_eq!(
            changes(&out, 3)[0],
            (CueState::PreWaiting, 400),
            "mute {mute}"
        );
        assert_eq!(rig.engine.state(id(1)), CueState::Running, "mute {mute}");
        let later = rig.tick(2000);
        assert!(voice_stops(&later).is_empty(), "mute {mute}: {later:?}");
        assert_eq!(rig.engine.state(id(1)), CueState::Running, "mute {mute}");
    }
}

/// A group Fade-out-and-stop taken over by an edit of one child: no child is stopped.
#[test]
fn an_edit_during_a_group_fade_out_and_stop_stops_no_child() {
    let group = cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![sound(4), sound(5)],
        },
    );
    let fade = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 1.0,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-20.0),
                output_db: vec![],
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
    let mut rig = Rig::new(vec![group, fade]);
    rig.start(0, 1);
    rig.start(100, 2);
    let out = rig.edit(400, 4, |l| l.master_db = -6.0);
    assert!(voice_stops(&out).is_empty(), "{out:?}");
    assert_eq!(changes(&out, 2), vec![(CueState::Idle, 400)]);
    assert!(voice_stops(&rig.tick(2000)).is_empty());
    for n in [1, 4, 5] {
        assert_eq!(rig.engine.state(id(n)), CueState::Running, "cue {n}");
    }
}

/// A paused Fade starts nothing: the edited level leaves it (the edit is heard) but the Fade
/// stays paused, and its resume moves only the levels it still has, on its shifted end.
#[test]
fn an_edit_of_a_level_a_paused_fade_holds_takes_it_without_ending_the_fade() {
    let mut rig = Rig::new(two_level_fade(false));
    rig.start(0, 1);
    rig.start(100, 2);
    rig.at(600, Input::Pause { cue: id(2) });
    let out = rig.edit(700, 1, |l| l.master_db = -6.0);
    assert_eq!(ramps(&out), vec![edit(700, M, -6.0)]);
    assert!(changes(&out, 3).is_empty());
    assert_eq!(rig.engine.state(id(2)), CueState::Paused);
    let resumed = rig.at(1000, Input::Resume { cue: id(2) });
    let moved: Vec<LevelParam> = resumed
        .iter()
        .filter_map(|a| match a {
            Action::Ramp { param, .. } => Some(*param),
            _ => None,
        })
        .collect();
    assert_eq!(moved, vec![O0]);
    assert!(changes(&rig.tick(1499), 3).is_empty());
    assert_eq!(changes(&rig.tick(1500), 3)[0], (CueState::PreWaiting, 1500));
}

/// An edit of a level a finished Fade set takes it back: the model rules it again.
#[test]
fn an_edit_after_a_fade_finished_replaces_the_level_it_set() {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(1100);
    assert_eq!(
        rig.engine.fade_level(id(1), M, 1100),
        Some(db_to_gain(-20.0))
    );
    assert_eq!(
        ramps(&rig.edit(1200, 1, |l| l.master_db = -8.0)),
        vec![edit(1200, M, -8.0)]
    );
    assert_eq!(rig.engine.fade_level(id(1), M, 1200), None);
}

#[test]
fn a_fade_after_an_edit_starts_from_the_edited_level() {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(0, 1);
    rig.edit(100, 1, |l| l.master_db = -6.0);
    rig.start(200, 2);
    assert_eq!(rig.engine.fade_level(id(1), M, 200), Some(db_to_gain(-6.0)));
}

#[test]
fn a_relative_group_fade_after_an_edit_moves_the_edited_level() {
    let group = cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![sound(4)],
        },
    );
    let mut rig = Rig::new(vec![group, fade_master(2, 1, 1.0, -10.0)]);
    rig.start(0, 1);
    let edited = rig.edit(100, 4, |l| l.master_db = -6.0);
    assert_eq!(
        ramps(&edited),
        vec![R {
            cue: id(4),
            ..edit(100, M, -6.0)
        }]
    );
    let go = rig.start(200, 2);
    let r = ramps_any_curve(&go);
    assert_eq!(r.len(), 1);
    // −6 dB moved by −10 dB: −16 dB.
    assert!((r[0] - db_to_gain(-16.0)).abs() < 1e-6, "{}", r[0]);
}

fn ramps_any_curve(actions: &[Action]) -> Vec<f32> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Ramp { gain, .. } => Some(*gain),
            _ => None,
        })
        .collect()
}

#[test]
fn an_edit_in_the_call_that_ends_the_fade_owning_the_level_is_heard() {
    // The fade ends on 1100; the first call after it carries the edit. The fade's
    // end is carried out in that call, so the edit is no longer the fade's and must be sent.
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(1000);
    assert_eq!(
        ramps(&rig.edit(1105, 1, |l| l.master_db = -6.0)),
        vec![edit(1105, M, -6.0)]
    );
    assert_eq!(rig.engine.fade_level(id(1), M, 1105), None);
}

#[test]
fn an_edit_of_a_paused_cue_is_sent_and_kept_through_the_resume() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.at(100, Input::Pause { cue: id(1) });
    let paused = rig.engine.run_of(id(1)).unwrap();
    let out = rig.edit(200, 1, |l| l.master_db = -6.0);
    // The paused voice gets it (the mixer advances no gain while paused, so it is heard over
    // the edit ramp once the voice resumes).
    assert!(
        out.iter()
            .any(|a| matches!(a, Action::Ramp { run, param: M, .. } if *run == paused))
    );
    let resumed = rig.at(300, Input::Resume { cue: id(1) });
    // The resume sends no level again; the next edit goes to the resumed run.
    assert!(ramps(&resumed).is_empty());
    let fresh = rig.engine.run_of(id(1)).unwrap();
    assert_ne!(fresh, paused);
    let out = rig.edit(400, 1, |l| l.master_db = -3.0);
    assert!(
        out.iter()
            .any(|a| matches!(a, Action::Ramp { run, param: M, .. } if *run == fresh))
    );
}

#[test]
fn a_restarted_cue_compares_with_the_levels_it_restarted_with() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    rig.edit(100, 1, |l| l.master_db = -6.0);
    rig.at(
        200,
        Input::Stop {
            cue: id(1),
            fade_out: None,
        },
    );
    rig.start(300, 1);
    assert!(ramps(&rig.tick(400)).is_empty());
    assert_eq!(
        ramps(&rig.edit(500, 1, |l| l.master_db = -6.0)),
        Vec::<R>::new()
    );
    assert_eq!(
        ramps(&rig.edit(600, 1, |l| l.master_db = 0.0)),
        vec![edit(600, M, 0.0)]
    );
}

fn fade_output0(n: u128, target: u128, db: f64) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(target)),
            duration: 1.0,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: None,
                output_db: vec![Some(db)],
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
    )
}

#[test]
fn a_mute_taken_from_a_paused_fade_stays_muted_through_the_resume() {
    // The mute takes output 0 from the fade; resuming the fade must not ramp it back up.
    let mut rig = Rig::new(vec![sound(1), fade_output0(2, 1, 6.0)]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.at(300, Input::Pause { cue: id(2) });
    assert!(rig.engine.fade_level(id(1), O0, 300).is_some());
    assert_eq!(
        ramps(&rig.edit(400, 1, |l| l.outputs[0].mute = true)),
        vec![edit(400, O0, SILENCE_DB)]
    );
    assert_eq!(rig.engine.fade_level(id(1), O0, 400), None);
    let resumed = rig.at(500, Input::Resume { cue: id(2) });
    assert!(
        ramps(&resumed).iter().all(|r| r.param != O0),
        "resume ramped the muted output: {resumed:?}"
    );
    // Nor does the fade's end touch it.
    let end = rig.tick(1600);
    assert!(ramps(&end).iter().all(|r| r.param != O0), "{end:?}");
    assert_eq!(rig.engine.fade_level(id(1), O0, 1600), None);
}

#[test]
fn an_edit_after_a_stopped_fade_is_heard() {
    // A stopped fade holds its level with no owner; the next edit of that level rules it.
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(0, 1);
    rig.start(100, 2);
    rig.at(
        600,
        Input::Stop {
            cue: id(2),
            fade_out: None,
        },
    );
    assert!(rig.engine.fade_level(id(1), M, 600).is_some());
    assert_eq!(
        ramps(&rig.edit(700, 1, |l| l.master_db = -6.0)),
        vec![edit(700, M, -6.0)]
    );
    assert_eq!(rig.engine.fade_level(id(1), M, 700), None);
}

// Live fade preview: an edit of a Fade cue is heard on its playing target.

impl Rig {
    /// Edits Fade cue `n`'s levels and runs a call at `now`.
    fn edit_fade(
        &mut self,
        now: SampleTime,
        n: u128,
        f: impl FnOnce(&mut FadeLevels),
    ) -> Vec<Action> {
        let cue = find_mut(&mut self.ws.cue_lists[0].cues, id(n)).unwrap();
        let CueKind::Fade { levels, .. } = &mut cue.kind else {
            panic!("not a fade");
        };
        f(levels);
        self.tick(now)
    }
}

fn preview_rig() -> Rig {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    rig.tick(1);
    rig
}

#[test]
fn preview_on_a_fade_level_edit_moves_the_playing_target_at_once() {
    let mut rig = preview_rig();
    rig.start(10, 1);
    let out = rig.edit_fade(100, 2, |l| l.master_db = Some(-12.0));
    assert_eq!(ramps(&out), vec![edit(100, M, -12.0)]);
    // The engine's own tracking of what is heard is the edit ramp's end.
    let heard = rig.engine.fade_level(id(1), M, 100 + EDIT).unwrap();
    assert!((heard - db_to_gain(-12.0)).abs() < 1e-6);
    // An output level the Fade lists too.
    let out = rig.edit_fade(200, 2, |l| l.output_db = vec![Some(-6.0)]);
    assert!(ramps(&out).contains(&edit(200, O0, -6.0)), "{out:?}");
    // Nothing starts or stops.
    assert_eq!(rig.engine.state(id(1)), CueState::Running);
    assert_eq!(rig.engine.state(id(2)), CueState::Idle);
}

/// The edit comes before the engine's next call after the switch (the control loop has not ticked
/// since the request): it is still an edit made with the preview on.
#[test]
fn preview_edit_made_before_the_next_call_after_switching_on_is_previewed() {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(10, 1);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    let out = rig.edit_fade(100, 2, |l| l.master_db = Some(-12.0));
    assert_eq!(ramps(&out), vec![edit(100, M, -12.0)]);
}

/// A level-limit change clamps a Fade's levels, and its undo puts them back: neither is an edit
/// of the Fade, so the playing target does not move.
#[test]
fn preview_ignores_the_clamps_of_a_level_limit_change_and_its_undo() {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, 6.0)]);
    rig.edit(1, 1, |l| l.master_db = -10.0);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    rig.start(10, 1);
    // The limit change: the maximum drops to 0 and the Fade's +6 is clamped with it.
    rig.ws.settings.output_max_db = 0.0;
    let cue = find_mut(&mut rig.ws.cue_lists[0].cues, id(2)).unwrap();
    let CueKind::Fade { levels, .. } = &mut cue.kind else {
        panic!()
    };
    levels.master_db = Some(0.0);
    let out = rig.tick(100);
    assert!(ramps(&out).iter().all(|r| r.param != M), "{out:?}");
    // Its undo.
    rig.ws.settings.output_max_db = 12.0;
    let cue = find_mut(&mut rig.ws.cue_lists[0].cues, id(2)).unwrap();
    let CueKind::Fade { levels, .. } = &mut cue.kind else {
        panic!()
    };
    levels.master_db = Some(6.0);
    let out = rig.tick(200);
    assert!(ramps(&out).iter().all(|r| r.param != M), "{out:?}");
    // A real edit of the Fade afterwards is still previewed.
    let out = rig.edit_fade(300, 2, |l| l.master_db = Some(-3.0));
    assert_eq!(ramps(&out), vec![edit(300, M, -3.0)]);
}

/// A Fade switched to aim at a patch keeps its cue only for switching back: with preview on, an
/// edit of it moves nothing on that cue while it plays.
#[test]
fn preview_on_a_fade_aimed_at_a_patch_moves_nothing_on_the_cue_it_kept() {
    let mut rig = preview_rig();
    rig.start(10, 1);
    let cue = find_mut(&mut rig.ws.cue_lists[0].cues, id(2)).unwrap();
    let CueKind::Fade { target_type, .. } = &mut cue.kind else {
        panic!()
    };
    *target_type = TargetType::Patch;
    let out = rig.tick(100);
    assert!(ramps(&out).is_empty(), "{out:?}");
    let out = rig.edit_fade(200, 2, |l| l.master_db = Some(-30.0));
    assert!(ramps(&out).is_empty(), "{out:?}");
}

/// An undo of a Fade edit is itself an edit of the Fade (Q1234): it is previewed.
#[test]
fn preview_follows_an_undo_of_a_fade_edit_like_any_edit() {
    let mut rig = preview_rig();
    rig.start(10, 1);
    rig.edit_fade(100, 2, |l| l.master_db = Some(-40.0));
    let out = rig.edit_fade(200, 2, |l| l.master_db = Some(-20.0));
    assert_eq!(ramps(&out), vec![edit(200, M, -20.0)]);
}

#[test]
fn preview_off_a_fade_level_edit_leaves_the_target_and_running_applies_it() {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(10, 1);
    let out = rig.edit_fade(100, 2, |l| l.master_db = Some(-12.0));
    assert!(ramps(&out).is_empty(), "{out:?}");
    let out = rig.start(200, 2);
    let fade_ramp = ramps(&out).into_iter().find(|r| r.param == M).unwrap();
    assert_eq!(fade_ramp.gain, db_to_gain(-12.0));
    assert_eq!(fade_ramp.frames, 1000);
}

#[test]
fn preview_on_an_edit_for_a_target_that_is_not_playing_is_only_stored() {
    let mut rig = preview_rig();
    let out = rig.edit_fade(100, 2, |l| l.master_db = Some(-12.0));
    assert!(ramps(&out).is_empty(), "{out:?}");
    assert_eq!(rig.engine.state(id(1)), CueState::Idle);
    // The target starts at its own levels, not the Fade's.
    let out = rig.start(200, 1);
    assert!(ramps(&out).is_empty(), "{out:?}");
}

#[test]
fn preview_switched_on_changes_nothing_until_a_fade_is_edited() {
    let mut rig = Rig::new(vec![sound(1), fade_master(2, 1, 1.0, -20.0)]);
    rig.start(10, 1);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    assert!(rig.engine.live_fade_preview());
    assert!(ramps(&rig.tick(50)).is_empty());
    rig.engine.set_live_fade_preview(&rig.ws, false);
    assert!(!rig.engine.live_fade_preview());
    let out = rig.edit_fade(100, 2, |l| l.master_db = Some(-12.0));
    assert!(ramps(&out).is_empty());
}

#[test]
fn preview_on_editing_the_running_fade_does_not_jump_the_target() {
    let mut rig = preview_rig();
    rig.start(10, 1);
    rig.start(100, 2);
    let before = rig.engine.fade_level(id(1), M, 600).unwrap();
    let out = rig.edit_fade(600, 2, |l| l.master_db = Some(-40.0));
    assert!(ramps(&out).is_empty(), "{out:?}");
    // The running Fade goes on along the ramp it started with.
    let after = rig.engine.fade_level(id(1), M, 600).unwrap();
    assert_eq!(before, after);
    assert_eq!(rig.engine.state(id(2)), CueState::Running);
}

#[test]
fn preview_then_an_edit_of_the_targets_own_level_takes_it_back() {
    let mut rig = preview_rig();
    rig.start(10, 1);
    rig.edit_fade(100, 2, |l| l.master_db = Some(-12.0));
    let out = rig.edit(300, 1, |l| l.master_db = -3.0);
    assert_eq!(ramps(&out), vec![edit(300, M, -3.0)]);
    assert_eq!(rig.engine.fade_level(id(1), M, 300), None);
}

#[test]
fn preview_on_a_video_fade_edit_moves_the_playing_picture_at_once() {
    let mut fade = fade_master(2, 1, 1.0, 0.0);
    if let CueKind::Fade {
        geometry, levels, ..
    } = &mut fade.kind
    {
        levels.master_db = None;
        geometry.fade_opacity = true;
        geometry.opacity = 1.0;
    }
    let mut ws = workspace(vec![cue(1, video()), fade]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    rig.engine.set_live_fade_preview(&rig.ws, true);
    rig.tick(1);
    rig.start(10, 1);
    let cue = find_mut(&mut rig.ws.cue_lists[0].cues, id(2)).unwrap();
    if let CueKind::Fade { geometry, .. } = &mut cue.kind {
        geometry.opacity = 0.25;
    }
    let out = rig.tick(100);
    let opacity = out.iter().find_map(|a| match a {
        Action::Ramp {
            cue,
            param: LevelParam::Picture(PictureParam::Opacity),
            gain,
            at,
            ..
        } if *cue == id(1) => Some((*gain, *at)),
        _ => None,
    });
    assert_eq!(opacity, Some((0.25, 100)), "{out:?}");
}

/// Flows 2 and 3: an edit of a playing cue's effects is heard at once, a value as a short ramp, a
/// tick as a switch, the order and what is in it as the new list. The cue plays on.
#[test]
fn an_edit_of_a_playing_cues_effects_reaches_its_voice() {
    let time = LevelParam::Effect {
        effect: effect_id(1),
        kind: EffectKind::Delay,
        param: "time",
    };
    let mut rig = Rig::new(vec![echoing(1), sound(2)]);
    rig.start(0, 1);
    let run = rig.run(1);
    let set = |rig: &mut Rig, now, n, list: serde_json::Value| {
        set_effects(&mut rig.find_mut(n).kind, effects(list));
        rig.tick(now)
    };
    let a = set(&mut rig, 100, 1, serde_json::json!([delay(1, 200.0)]));
    let sent = R {
        cue: id(1),
        at: 100,
        param: time,
        gain: 200.0,
        frames: EDIT,
    };
    assert_eq!((a.len(), ramps(&a)), (1, vec![sent]));
    let mut off = delay(1, 200.0);
    off["on"] = false.into();
    let a = set(&mut rig, 200, 1, serde_json::json!([off]));
    let effect = effect_id(1);
    assert_eq!(
        a,
        vec![Action::SwitchEffect {
            cue: id(1),
            run,
            at: 200,
            effect,
            kind: EffectKind::Delay,
            on: false,
        }]
    );
    let list = serde_json::json!([delay(2, 90.0), delay(1, 200.0)]);
    let a = set(&mut rig, 300, 1, list.clone());
    assert_eq!(
        a,
        vec![Action::SetEffects {
            cue: id(1),
            run,
            at: 300,
            list: Medium::Sound,
            effects: effects(list),
        }]
    );
    assert_eq!(rig.state(1), CueState::Running);
    // The last one taken away just as the file ends: what it still sounds is not forgotten.
    set(&mut rig, 400, 1, serde_json::json!([]));
    rig.ended(400, 1, 399);
    assert!(rig.engine.lets_ring(run));
    // A cue that plays without any is given one; one that does not play is only edited.
    rig.start(500, 2);
    let a = set(&mut rig, 600, 2, serde_json::json!([delay(1, 90.0)]));
    assert!(matches!(a[..], [Action::SetEffects { at: 600, .. }]));
    assert!(set(&mut rig, 700, 1, serde_json::json!([delay(1, 90.0)])).is_empty());
    let second = rig.run(2);
    rig.ended(800, 2, 800);
    assert!(rig.engine.lets_ring(second));
}

#[test]
fn an_edit_of_an_effect_a_fade_moves_takes_it_over_and_ends_the_fade() {
    let time = LevelParam::Effect {
        effect: effect_id(1),
        kind: EffectKind::Delay,
        param: "time",
    };
    let mut fade = fade_master(2, 1, 1.0, -20.0);
    set_effects(
        &mut fade.kind,
        effects(serde_json::json!([delay(1, 1350.0)])),
    );
    let mut rig = Rig::new(vec![echoing(1), fade]);
    rig.start(0, 1);
    rig.start(0, 2);
    set_effects(
        &mut rig.find_mut(1).kind,
        effects(serde_json::json!([delay(1, 200.0)])),
    );
    let a = rig.tick(500);
    let sent: Vec<_> = ramps(&a).iter().map(|r| (r.param, r.frames)).collect();
    // The edited value goes to the cue's own; the level the Fade also moved stays where it was.
    assert_eq!(sent, vec![(time, EDIT), (M, 0)]);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, time, 600), None);
}

/// The speeds sent, less their run: when, to what rate (`None`: only the pitch switched) and
/// whether the pitch is kept.
type Sent = (CueId, SampleTime, Option<f64>, bool);

fn speeds(actions: &[Action]) -> Vec<Sent> {
    (actions.iter())
        .filter_map(|a| match a {
            Action::SetSpeed {
                cue,
                at,
                rate,
                keep_pitch,
                ..
            } => Some((*cue, *at, *rate, *keep_pitch)),
            _ => None,
        })
        .collect()
}

/// The rate and the pitch switch of cue 1 edited, and what is sent.
fn set_speed(rig: &mut Rig, now: SampleTime, to: f64, keep: bool) -> Vec<Sent> {
    let CueKind::Audio {
        rate,
        preserve_pitch,
        ..
    } = &mut rig.find_mut(1).kind
    else {
        panic!("not audio");
    };
    (*rate, *preserve_pitch) = (to, keep);
    speeds(&rig.tick(now))
}

#[test]
fn a_rate_or_pitch_edit_is_sent_once_to_the_cue_that_plays() {
    let set = set_speed;
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    assert!(set(&mut rig, 0, 1.5, false).is_empty(), "nothing plays");
    rig.start(10, 1);
    rig.start(10, 2);
    assert!(speeds(&rig.tick(20)).is_empty(), "it started at it");
    let sent = set(&mut rig, 100, 2.0, false);
    assert_eq!(sent, vec![(id(1), 100, Some(2.0), false)]);
    assert!(speeds(&rig.tick(110)).is_empty(), "once");
    let sent = set(&mut rig, 200, 2.0, true);
    assert_eq!(sent, vec![(id(1), 200, None, true)], "the pitch alone");
}

// Live values: levels set for the run alone.

impl Rig {
    fn live(&mut self, now: SampleTime, n: u128, values: &[(LevelParam, f64)]) -> Vec<Action> {
        let (cue, values) = (id(n), values.to_vec());
        self.at(now, Input::SetLive { cue, values })
    }

    /// What a remote reads of `param` in linear gain; `None`: the model's.
    fn live_now(&self, now: SampleTime, n: u128, param: LevelParam) -> Option<f32> {
        let values = self.engine.live_values(id(n), now);
        values.iter().find(|(p, _)| *p == param).map(|(_, v)| *v)
    }
}

/// On the sample the voice starts: nothing is heard to move.
fn at_once(at: SampleTime, param: LevelParam, db: f64) -> R {
    R {
        frames: 0,
        ..edit(at, param, db)
    }
}

/// It goes over the edit ramp, holds through a pause (one set while paused too), counts as there at once
/// for a step, and ends with the run.
#[test]
fn a_live_level_holds_until_the_run_ends() {
    let mut rig = Rig::new(vec![sound(1)]);
    rig.start(0, 1);
    let out = rig.live(100, 1, &[(M, -20.0)]);
    assert_eq!(ramps(&out), vec![edit(100, M, -20.0)]);
    assert_eq!(rig.live_now(100, 1, M), Some(db_to_gain(-20.0)));
    rig.pause(200, 1);
    assert_eq!(ramps(&rig.live(300, 1, &[(O0, -6.0)])).len(), 1);
    rig.resume(400, 1);
    assert_eq!(rig.level(1, M, 500), Some(db_to_gain(-20.0)));
    assert_eq!(rig.level(1, O0, 500), Some(db_to_gain(-6.0)));
    rig.stop(600, 1);
    assert_eq!(ramps(&rig.live(700, 1, &[(M, -20.0)])), vec![], "at rest");
    assert_eq!(rig.live_now(700, 1, M), None);
    assert_eq!(ramps(&rig.start(800, 1)), vec![]);
    assert_eq!(rig.level(1, M, 900), None);
}

/// A Fade that moves the level is taken over as by an edit: it ends (its auto-follow fires), its other
/// level stays where it was and it stops no target. A paused one only loses the level.
#[test]
fn a_live_level_ends_the_fade_that_moves_it() {
    let mut rig = Rig::new(two_level_fade(true));
    rig.start(0, 1);
    rig.start(100, 2);
    rig.tick(599);
    let halfway = rig.level(1, O0, 600).unwrap();
    let out = rig.live(600, 1, &[(M, -3.0)]);
    let held = R {
        gain: halfway,
        ..at_once(600, O0, 0.0)
    };
    assert_eq!(ramps(&out), vec![edit(600, M, -3.0), held]);
    assert_eq!(changes(&out, 2), vec![(CueState::Idle, 600)]);
    assert_eq!(changes(&out, 3)[0], (CueState::PreWaiting, 600));
    let later = rig.tick(2000);
    assert!(voice_stops(&later).is_empty(), "{later:?}");
    assert_eq!(rig.level(1, M, 2000), Some(db_to_gain(-3.0)));
    let edited = rig.edit(2100, 1, |l| l.master_db = -9.0);
    assert_eq!(ramps(&edited), vec![edit(2100, M, -9.0)]);

    let mut rig = Rig::new(two_level_fade(true));
    rig.start(0, 1);
    rig.start(100, 2);
    rig.pause(600, 2);
    rig.live(700, 1, &[(M, -3.0)]);
    assert_eq!(rig.state(2), CueState::Paused);
    let moved = ramps(&rig.resume(800, 2));
    assert!(moved.iter().all(|r| r.param == O0), "{moved:?}");
}

/// One that is loaded, loaded again to another time or in its pre-wait starts at its live level with its
/// first sample; an edit of that level takes it over, one of another leaves it.
#[test]
fn a_cue_that_waits_starts_at_its_live_level() {
    let wait = timed(sound(2), 0.5, 0.0, ContinueMode::DoNotContinue);
    let mut rig = Rig::new(vec![sound(1), wait, sound(3)]);
    let load = |n, time| Input::Load { cue: id(n), time };
    rig.at(0, load(1, 0.0));
    rig.at(0, load(3, 0.0));
    rig.start(0, 2);
    for n in 1..=3 {
        assert_eq!(ramps(&rig.live(100, n, &[(M, -20.0), (O0, -6.0)])), vec![]);
        assert_eq!(rig.live_now(100, n, M), Some(db_to_gain(-20.0)));
    }
    rig.at(200, load(1, 1.0));
    rig.edit(300, 1, |l| l.outputs[0].db = -8.0);
    // Edited and put back is edited.
    rig.edit(300, 3, |l| l.master_db = -1.0);
    rig.edit(310, 3, |l| l.master_db = 0.0);
    let one = rig.start(400, 1);
    let start = |a: &Action| matches!(a, Action::StartVoice { .. });
    let ramp = |a: &Action| matches!(a, Action::Ramp { .. });
    assert!(one.iter().position(start) < one.iter().position(ramp));
    assert_eq!(ramps(&one), vec![at_once(400, M, -20.0)]);
    let two = ramps(&rig.tick(500));
    assert_eq!(two.len(), 2);
    assert!(two.iter().all(|r| r.at == 500 && r.frames == 0), "{two:?}");
    let three = ramps(&rig.start(600, 3));
    assert!(three.len() == 1 && three[0].param == O0, "{three:?}");
    // Unloaded, it is at rest again.
    rig.stop(700, 1);
    rig.at(800, load(1, 0.0));
    rig.live(810, 1, &[(M, -20.0)]);
    rig.at(820, Input::Reset { cue: id(1) });
    assert_eq!(ramps(&rig.start(900, 1)), vec![]);
}

/// Levels go no further than the workspace's limits, also those narrowed while the cue waits; a mute
/// stays, and what the cue has not, or is no number, does nothing.
#[test]
fn a_live_level_keeps_to_the_limits_and_mutes() {
    let mut rig = Rig::new(vec![sound(1), sound(2)]);
    rig.at(
        0,
        Input::Load {
            cue: id(2),
            time: 0.0,
        },
    );
    rig.live(0, 2, &[(M, 0.0)]);
    rig.start(0, 1);
    rig.ws.settings.output_max_db = -2.0;
    rig.ws.settings.output_min_db = -50.0;
    for n in [1, 2] {
        let CueKind::Audio { levels, .. } = &mut rig.find_mut(n).kind else {
            panic!("not audio");
        };
        levels.master_db = -2.0;
        levels.outputs[1].mute = true;
    }
    rig.tick(50);
    assert_eq!(
        ramps(&rig.live(100, 1, &[(M, 40.0)])),
        vec![edit(100, M, -2.0)]
    );
    let silent = ramps(&rig.live(200, 1, &[(M, -55.0)]));
    assert_eq!(silent[0].gain, 0.0);
    let nothing = [
        (LevelParam::Output(1), -6.0),
        (LevelParam::Output(9), -6.0),
        (
            LevelParam::Crosspoint {
                input: 0,
                output: 9,
            },
            -6.0,
        ),
        (LevelParam::Trim, -6.0),
        (M, f64::NAN),
    ];
    assert_eq!(ramps(&rig.live(300, 1, &nothing)), vec![]);
    let two = R {
        cue: id(2),
        ..at_once(400, M, -2.0)
    };
    assert_eq!(ramps(&rig.start(400, 2)), vec![two]);
}

const RATE_OF: LevelParam = LevelParam::Rate;

/// A live rate goes as an edit of the saved one does, not as a ramp, within the limits of a saved one. A pause
/// and an edit of the pitch leave it, an edit of the saved rate takes it over; the next start has none.
#[test]
fn a_live_rate_holds_until_the_saved_one_is_edited() {
    let mut rig = Rig::new(vec![sound(1)]);
    let run = |rig: &Rig| rig.engine.run_of(id(1)).unwrap();
    rig.start(0, 1);
    let first = run(&rig);
    assert_eq!(rig.engine.live_rate(id(1), first), None);
    let sent = |now, rate| vec![(id(1), now, Some(rate), false)];
    for (now, set, to) in [(100, 1.1, 1.1), (110, 1000.0, 33.0), (120, 1e-9, 0.03)] {
        let out = rig.live(now, 1, &[(RATE_OF, set)]);
        assert_eq!(speeds(&out), sent(now, to));
        assert_eq!(ramps(&out), vec![]);
        assert_eq!(rig.live_now(now, 1, RATE_OF), Some(to as f32));
        assert_eq!(rig.engine.live_rate(id(1), first), Some(to));
    }
    for none in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(speeds(&rig.live(130, 1, &[(RATE_OF, none)])), vec![]);
    }
    rig.pause(200, 1);
    assert_eq!(speeds(&rig.live(210, 1, &[(RATE_OF, 1.5)])), sent(210, 1.5));
    rig.resume(300, 1);
    let pitch = set_speed(&mut rig, 310, 1.0, true);
    assert_eq!(pitch, vec![(id(1), 310, None, true)]);
    assert_eq!(rig.live_now(310, 1, RATE_OF), Some(1.5));
    let out = rig.live(320, 1, &[(RATE_OF, 1.75)]);
    assert_eq!(speeds(&out), vec![(id(1), 320, Some(1.75), true)]);
    let edited = set_speed(&mut rig, 400, 2.0, true);
    assert_eq!(edited, vec![(id(1), 400, Some(2.0), true)]);
    assert_eq!(rig.live_now(400, 1, RATE_OF), None);
    rig.live(500, 1, &[(RATE_OF, 3.0)]);
    rig.stop(600, 1);
    assert_eq!(speeds(&rig.live(700, 1, &[(RATE_OF, 3.0)])), vec![]);
    assert_eq!(speeds(&rig.start(800, 1)), vec![]);
    assert_eq!(rig.engine.live_rate(id(1), run(&rig)), None);
}

/// A Fade that moves the rate ends as for a level. One that starts later goes on from the live rate, and what
/// it leaves is no live one.
#[test]
fn a_live_rate_ends_the_fade_that_moves_it() {
    let mut fade = fade_master(2, 1, 1.0, 0.0);
    if let CueKind::Fade { levels, rate, .. } = &mut fade.kind {
        levels.master_db = None;
        **rate = FadeRate { on: true, to: 3.0 };
    }
    let mut rig = Rig::new(vec![sound(1), fade]);
    rig.start(0, 1);
    let run = rig.engine.run_of(id(1)).unwrap();
    rig.start(100, 2);
    let out = rig.live(600, 1, &[(RATE_OF, 0.5)]);
    assert_eq!(speeds(&out), vec![(id(1), 600, Some(0.5), false)]);
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.level(1, RATE_OF, 1100), Some(0.5));
    rig.start(2000, 2);
    assert_eq!(rig.level(1, RATE_OF, 2500), Some(1.75));
    assert_eq!(rig.engine.live_rate(id(1), run), None);
    rig.tick(3100);
    assert_eq!(rig.level(1, RATE_OF, 3100), Some(3.0));
    assert_eq!(rig.engine.live_rate(id(1), run), None);
}

/// One that waits has a voice to make ready: it is told of before the start, one in its pre-wait loaded for
/// it, once. It is sent after the start, for the voice that could not be made in time.
#[test]
fn a_live_rate_waits_for_the_start_with_a_voice_loaded() {
    let wait = |n| timed(sound(n), 0.5, 0.0, ContinueMode::DoNotContinue);
    let mut disarmed = wait(4);
    disarmed.armed = false;
    let mut rig = Rig::new(vec![sound(1), wait(2), wait(3), disarmed]);
    let load = |n, time| Input::Load { cue: id(n), time };
    let loads = |out: &[Action]| {
        let load = |a: &&Action| matches!(a, Action::LoadVoice { .. });
        out.iter().filter(load).cloned().collect::<Vec<_>>()
    };
    rig.at(0, load(1, 0.0));
    for n in 2..=4 {
        rig.start(0, n);
    }
    let run = |rig: &Rig, n| rig.engine.run_of(id(n)).unwrap();
    assert_eq!(loads(&rig.live(100, 1, &[(RATE_OF, 2.0)])), vec![]);
    assert_eq!(rig.engine.live_rate(id(1), run(&rig, 1)), Some(2.0));
    let two = Action::LoadVoice {
        cue: id(2),
        run: run(&rig, 2),
        offset: 0,
    };
    assert_eq!(loads(&rig.live(100, 2, &[(RATE_OF, 1.5)])), vec![two]);
    assert_eq!(loads(&rig.live(110, 2, &[(RATE_OF, 2.0)])), vec![]);
    assert_eq!(loads(&rig.live(110, 3, &[(M, -20.0)])), vec![], "no rate");
    assert_eq!(loads(&rig.live(110, 4, &[(RATE_OF, 2.0)])), vec![]);
    let started = rig.start(200, 1);
    assert_eq!(speeds(&started), vec![(id(1), 200, Some(2.0), false)]);
    assert_eq!(speeds(&rig.tick(499)), vec![]);
    let out = rig.tick(500);
    assert_eq!(speeds(&out), vec![(id(2), 500, Some(2.0), false)]);
    let start = |a: &Action| matches!(a, Action::StartVoice { .. });
    let speed = |a: &Action| matches!(a, Action::SetSpeed { .. });
    assert!(out.iter().position(start) < out.iter().position(speed));
    assert_eq!(rig.engine.live_rate(id(2), run(&rig, 2)), Some(2.0));

    // Loaded again it keeps it; an edit of the saved rate takes it over; stopped in its pre-wait, the voice
    // made ready goes.
    rig.stop(600, 1);
    rig.at(700, load(1, 0.0));
    rig.live(700, 1, &[(RATE_OF, 2.0)]);
    rig.at(710, load(1, 0.0));
    assert_eq!(rig.engine.live_rate(id(1), run(&rig, 1)), Some(2.0));
    set_speed(&mut rig, 720, 1.25, false);
    assert_eq!(rig.engine.live_rate(id(1), run(&rig, 1)), None);
    assert_eq!(speeds(&rig.start(730, 1)), vec![]);
    rig.stop(800, 3);
    rig.start(900, 3);
    rig.live(910, 3, &[(RATE_OF, 2.0)]);
    let stopped = rig.stop(920, 3);
    let unload = |a: &Action| matches!(a, Action::UnloadVoice { .. });
    assert!(stopped.iter().any(unload), "{stopped:?}");
}
