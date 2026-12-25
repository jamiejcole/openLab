// SPDX-License-Identifier: GPL-3.0-or-later

//! Paths only reachable with out-of-date static problems (a model change the binary did not
//! signal). The outline check at the start of `handle` follows some such changes, so these tests
//! carry out the deadlines directly on the edited workspace.

use uuid::Uuid;

use super::*;
use crate::cue::{ContinueMode, CueColor, FadeCurve, FadeLevels, SecondTrigger, Triggers};
use crate::model::{CueList, WorkspaceId, WorkspaceSettings};

fn id(n: u128) -> CueId {
    CueId(Uuid::from_u128(n))
}

fn cue(n: u128, kind: CueKind, pre_wait: f64) -> Cue {
    Cue {
        id: id(n),
        number: None,
        name: String::new(),
        notes: String::new(),
        notes_runs: Vec::new(),
        color: CueColor::None,
        second_color: CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait,
        post_wait: 0.0,
        continue_mode: ContinueMode::DoNotContinue,
        triggers: Triggers {
            midi: Default::default(),
            hotkey: None,
            hotkey_enabled: true,
            wall_clock: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: crate::cue::FadeAndStopOthers::default(),
        duck_others: crate::cue::DuckOthers::default(),
        cart_position: None,
        kind,
    }
}

fn workspace(cues: Vec<Cue>) -> Workspace {
    Workspace {
        midi_patches: Vec::new(),
        input_patches: Vec::new(),
        id: WorkspaceId(Uuid::from_u128(1)),
        name: String::new(),
        settings: WorkspaceSettings {
            midi_controls: Default::default(),
            log_midi_in: false,
            log_midi_out: false,
            audition: crate::AuditionOutputs::default(),
            min_go_interval: 0.0,
            panic_duration: 1.0,
            osc_access: crate::OscAccess::default(),
            output_max_db: 12.0,
            output_min_db: -60.0,
            hotkeys: crate::model::TransportHotkeys::default(),
            osc_controls: Default::default(),
            auto_number_increment: 1.0,
            new_cues_auto_load: false,
            auto_number_new_cues: true,
            lock_playhead: true,
            go_needs_key_up: false,
            autosave: true,
            backup_automatically: true,
            backup_before_saving: true,
            rotate_backups: true,
            osc_port: 53000,
            osc_text_port: 53535,
            active_cues_newest_top: false,
            osc_enabled: true,
            copy_media_on_add: true,
            log_osc_in: false,
            log_osc_out: false,
            cue_list_row_size: Default::default(),
            cart_tile_size: Default::default(),
            toolbox_order: Vec::new(),
            open_cue: None,
            open_cue_on: false,
            close_cue: None,
            close_cue_on: false,
            cue_templates: Default::default(),
        },
        patches: vec![],
        network_patches: vec![],
        routes: Vec::new(),
        stages: Vec::new(),
        show_mode: false,
        cue_lists: vec![CueList {
            number: None,
            id: CueListId(Uuid::from_u128(1)),
            name: String::new(),
            cues,
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        }],
    }
}

/// Starts cue 1 (pre-wait 1 s) on `ws`, then carries out its action on `stale` without the start
/// of a call (so the static problems still describe `ws`). Returns the warnings.
fn act_on_stale(ws: &Workspace, stale: &Workspace) -> Vec<EngineWarning> {
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    engine.handle(ws, Input::Start { cue: id(1) }, 0);
    let limit = CueEngine::chain_limit(stale);
    let mut cx = Ctx {
        ws: stale,
        now: 1000,
        horizon: 1000,
        budget: limit,
        limit,
        limit_verified: true,
        out: Vec::new(),
        vacated: Vec::new(),
    };
    engine.advance(&mut cx);
    cx.out
        .into_iter()
        .filter_map(|a| match a {
            Action::Warning(w) => Some(w),
            _ => None,
        })
        .collect()
}

#[test]
fn a_control_cue_whose_target_went_away_unsignalled_only_warns() {
    let ws = workspace(vec![
        cue(
            1,
            CueKind::Start {
                target: Some(id(2)),
            },
            1.0,
        ),
        cue(2, CueKind::Memo, 0.0),
    ]);
    let mut gone = ws.clone();
    gone.cue_lists[0].cues.truncate(1);
    assert_eq!(
        act_on_stale(&ws, &gone),
        vec![EngineWarning::TargetMissing {
            cue: id(1),
            target: id(2)
        }]
    );
    let mut unset = ws.clone();
    unset.cue_lists[0].cues[0].kind.set_target(None);
    assert_eq!(
        act_on_stale(&ws, &unset),
        vec![EngineWarning::NoTarget { cue: id(1) }]
    );
}

#[test]
fn a_fade_cue_whose_target_changed_unsignalled_only_warns() {
    let fade = CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(id(2)),
        duration: 1.0,
        curve: crate::FadeCueCurve::like(FadeCurve::Linear),
        levels: FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: Some(0.0),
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
    };
    let ws = workspace(vec![
        cue(1, fade, 1.0),
        cue(
            2,
            CueKind::Group {
                mode: crate::cue::GroupMode::Timeline,
                children: vec![],
            },
            0.0,
        ),
    ]);
    let mut memo = ws.clone();
    memo.cue_lists[0].cues[1].kind = CueKind::Memo;
    assert_eq!(
        act_on_stale(&ws, &memo),
        vec![EngineWarning::TargetWrongKind {
            cue: id(1),
            target: id(2)
        }]
    );
    let mut gone = ws.clone();
    gone.cue_lists[0].cues.truncate(1);
    assert_eq!(
        act_on_stale(&ws, &gone),
        vec![EngineWarning::TargetMissing {
            cue: id(1),
            target: id(2)
        }]
    );
}

/// Carries out `input` on `ws` without the start of a call, as `handle` does after a model
/// change the binary did not signal inside a cue or group.
fn input_unsignalled(
    engine: &mut CueEngine,
    ws: &Workspace,
    input: Input,
    now: SampleTime,
) -> Vec<Action> {
    let limit = CueEngine::chain_limit(ws);
    let mut cx = Ctx {
        ws,
        now,
        horizon: now,
        budget: limit,
        limit,
        limit_verified: true,
        out: Vec::new(),
        vacated: Vec::new(),
    };
    engine.apply(input, &mut cx);
    engine.drain(&mut cx);
    engine.advance(&mut cx);
    cx.out
}

#[test]
fn a_cue_fixed_by_an_unsignalled_edit_is_not_refused() {
    // Regression (re-review M1'): the binary missed `model_changed` after retargeting a broken
    // Start cue; GO then refused it for its old problem, with nothing showing why.
    let ws = workspace(vec![
        cue(
            1,
            CueKind::Start {
                target: Some(id(99)),
            },
            0.0,
        ),
        cue(2, CueKind::Memo, 0.0),
    ]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    assert_eq!(engine.state(id(1)), CueState::Broken);
    let mut fixed = ws.clone();
    fixed.cue_lists[0].cues[0].kind.set_target(Some(id(2)));
    let go = input_unsignalled(
        &mut engine,
        &fixed,
        Input::Go {
            list: CueListId(Uuid::from_u128(1)),
        },
        10,
    );
    assert!(go.contains(&Action::ProblemsChanged {
        cue: id(1),
        problems: vec![]
    }));
    assert!(
        !go.iter()
            .any(|a| matches!(a, Action::Warning(EngineWarning::CueBroken { .. })))
    );
    // It ran: its action started its target.
    assert!(go.contains(&Action::StateChanged {
        cue: id(2),
        state: CueState::PreWaiting,
        at: 10
    }));
    assert_eq!(engine.unsignalled_model_changes(), 1);
    assert!(engine.problems(id(1)).is_empty());
}

#[test]
fn a_cue_still_broken_after_an_unsignalled_edit_is_still_refused() {
    let ws = workspace(vec![
        cue(
            1,
            CueKind::Start {
                target: Some(id(99)),
            },
            0.0,
        ),
        cue(2, CueKind::Memo, 0.0),
    ]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    let mut renamed = ws.clone();
    renamed.cue_lists[0].cues[1].name = "Renamed".into();
    let start = input_unsignalled(&mut engine, &renamed, Input::Start { cue: id(1) }, 10);
    assert!(start.contains(&Action::Warning(EngineWarning::CueBroken { cue: id(1) })));
    assert_eq!(engine.unsignalled_model_changes(), 0);
    // Retargeted to another missing cue: still refused, with the new reason.
    let mut other = ws.clone();
    other.cue_lists[0].cues[0].kind.set_target(Some(id(98)));
    let load = input_unsignalled(
        &mut engine,
        &other,
        Input::Load {
            cue: id(1),
            time: 0.0,
        },
        20,
    );
    assert!(load.contains(&Action::Warning(EngineWarning::CueBroken { cue: id(1) })));
    assert_eq!(
        engine.problems(id(1)),
        &[CueProblem::TargetMissing { target: id(98) }]
    );
    assert_eq!(engine.unsignalled_model_changes(), 1);
}

/// A call as `handle` makes it when nothing was signalled: the chain limit and the playheads are
/// those of the last pass, not recounted.
fn stale_cx(ws: &Workspace, now: SampleTime, limit: usize) -> Ctx<'_> {
    Ctx {
        ws,
        now,
        horizon: now,
        budget: limit,
        limit,
        limit_verified: false,
        out: Vec::new(),
        vacated: Vec::new(),
    }
}

#[test]
fn a_stale_chain_limit_is_recounted_instead_of_dropping_a_start() {
    // The limit is cached between `model_changed` calls. If cues were added without
    // the signal, a call that legitimately starts more cues than the old limit must not lose
    // starts: the spent budget is recounted once.
    let small = workspace(vec![cue(1, CueKind::Memo, 0.0)]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    engine.handle(&small, Input::Tick, 0);
    let children: Vec<Cue> = (10..210).map(|n| cue(n, CueKind::Memo, 0.0)).collect();
    let big = workspace(vec![cue(
        2,
        CueKind::Group {
            mode: crate::cue::GroupMode::Timeline,
            children,
        },
        0.0,
    )]);
    let stale = CueEngine::chain_limit(&small);
    assert!(CueEngine::chain_limit(&big) > stale + 100);
    let mut cx = stale_cx(&big, 0, stale);
    engine.apply(Input::Start { cue: id(2) }, &mut cx);
    engine.drain(&mut cx);
    engine.advance(&mut cx);
    let started = cx
        .out
        .iter()
        .filter(|a| {
            matches!(
                a,
                Action::StateChanged {
                    state: CueState::PreWaiting,
                    ..
                }
            )
        })
        .count();
    assert_eq!(started, 201, "the group and all 200 children");
    assert!(
        !cx.out
            .iter()
            .any(|a| matches!(a, Action::Warning(EngineWarning::ChainLimit { .. })))
    );
    assert_eq!(engine.unsignalled_model_changes(), 1);
}

#[test]
fn a_genuine_cycle_is_still_cut_with_a_stale_limit() {
    let ws = workspace(vec![
        cue(
            1,
            CueKind::Start {
                target: Some(id(2)),
            },
            0.0,
        ),
        cue(
            2,
            CueKind::Start {
                target: Some(id(1)),
            },
            0.0,
        ),
    ]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    let limit = CueEngine::chain_limit(&ws);
    let mut cx = stale_cx(&ws, 0, limit);
    engine.apply(Input::Start { cue: id(1) }, &mut cx);
    engine.drain(&mut cx);
    engine.advance(&mut cx);
    assert!(
        cx.out
            .iter()
            .any(|a| matches!(a, Action::Warning(EngineWarning::ChainLimit { .. })))
    );
    assert_eq!(engine.unsignalled_model_changes(), 0, "the recount agreed");
    assert!(engine.next_deadline().is_none());
}

#[test]
fn a_go_whose_playhead_cue_was_deleted_unsignalled_follows_the_edit() {
    // Edits are not followed on a call nothing was signalled for; a GO must not be
    // ignored because the playhead still names the deleted cue.
    let ws = workspace(vec![cue(1, CueKind::Memo, 0.0), cue(2, CueKind::Memo, 0.0)]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    assert_eq!(engine.playhead(CueListId(Uuid::from_u128(1))), Some(id(1)));
    let mut edited = ws.clone();
    edited.cue_lists[0].cues.remove(0);
    let go = input_unsignalled(
        &mut engine,
        &edited,
        Input::Go {
            list: CueListId(Uuid::from_u128(1)),
        },
        10,
    );
    assert!(go.contains(&Action::StateChanged {
        cue: id(2),
        state: CueState::PreWaiting,
        at: 10
    }));
    assert!(!go.iter().any(|a| matches!(a, Action::GoIgnored { .. })));
    assert_eq!(engine.unsignalled_model_changes(), 1);
}

/// A cue deleted without `model_changed` is noticed by the outline check, counted once and
/// followed, with or without the edit cross-check (which does not count it again).
#[test]
fn a_top_level_cue_deleted_unsignalled_is_counted_and_followed() {
    for cross_check in [false, true] {
        let ws = workspace(vec![cue(1, CueKind::Memo, 0.0), cue(2, CueKind::Memo, 0.0)]);
        let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
        engine.set_edit_cross_check(cross_check);
        engine.handle(&ws, Input::Tick, 0);
        assert_eq!(engine.handle(&ws, Input::Tick, 1), vec![]);
        let mut gone = ws.clone();
        gone.cue_lists[0].cues.remove(0);
        let out = engine.handle(&gone, Input::Tick, 2);
        assert_eq!(engine.unsignalled_model_changes(), 1, "{cross_check}");
        assert!(
            out.contains(&Action::PlayheadChanged {
                list: CueListId(Uuid::from_u128(1)),
                cue: Some(id(2)),
                rev: 2,
            }),
            "{out:?}"
        );
        // Recorded: the next call finds nothing new.
        assert_eq!(engine.handle(&gone, Input::Tick, 3), vec![]);
        assert_eq!(engine.unsignalled_model_changes(), 1, "{cross_check}");
    }
}

/// Every start and end moves the runtimes beside it in their map, some of them at each of the
/// thousands a stop of the whole show ends.
#[test]
fn a_runtime_is_small_to_move() {
    assert!(size_of::<run::Slot>() <= 64, "{}", size_of::<run::Slot>());
}
