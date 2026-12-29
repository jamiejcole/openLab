// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Cues aimed at a cue list or cart, through the control loop with real media and the offline
//! device. Each test is named after its flow and covers what the engine does in it; what the apps
//! draw is theirs. The show: list "Main" (number M), list "Effects" (E) with cues 11, 12 and 13, and
//! cart "Spots" (S) with cues 21 to 24.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, DocId, Outcome, RequestId, RuntimeChange, ServerMessage,
};
use openlab_core::protocol::{TransportAction, Upsert, WireCueState, WireProblem};
use openlab_core::{
    AuditionOutput, AuditionOutputs, CartGrid, CartPosition, Command, ContinueMode, Cue, CueId,
    CueKind, CueList, CueListId, CueProblem, CueProperty, CueState, FadeCueCurve, FadeCurve,
    FadeLevels, FadeSpec, GroupMode, LevelParam, MAX_CART_LOADS, Position, SecondTrigger,
    Workspace, db_to_gain, load_show, save_show,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{Inbox, reply_channel};
use serde_json::json;
use uuid::Uuid;

use ContinueMode::{AutoContinue as AC, AutoFollow as AF};

/// Of each cue's sound: long, and each at a level of its own.
const LEVEL: f32 = 0.25;

fn effects() -> CueListId {
    CueListId(Uuid::from_u128(951))
}

fn spots() -> CueListId {
    CueListId(Uuid::from_u128(950))
}

fn long(n: u128) -> Cue {
    cue(n, CueKind::Wait { duration: 60.0 })
}

fn tone(level: f32) -> PathBuf {
    wav(&dc(80_000, level))
}

/// A control cue of `kind` aimed at `target`.
fn aimed(n: u128, kind: &str, target: CueId) -> Cue {
    let mut fields = json!({ "type": kind, "target": target });
    match kind {
        "load" => fields["load_to_time"] = json!(0.0),
        "devamp" => {
            fields["start_next_cue"] = json!(false);
            fields["stop_target_when_slice_ends"] = json!(false);
            fields["devamp_mode"] = json!("current_slice");
        }
        _ => {}
    }
    cue(n, serde_json::from_value(fields).unwrap())
}

fn at(n: u128, kind: &str, list: CueListId) -> Cue {
    aimed(n, kind, list.as_target())
}

fn then(mut c: Cue, mode: ContinueMode) -> Cue {
    c.continue_mode = mode;
    c
}

fn after(mut c: Cue, pre_wait: f64) -> Cue {
    c.pre_wait = pre_wait;
    c
}

/// A Fade of the main level by `db` over `duration` seconds.
fn fade(n: u128, target: CueId, db: f64, duration: f64, stop: bool) -> Cue {
    cue(
        n,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(target),
            duration,
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(db),
                output_db: vec![],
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
    )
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

fn new_list(id: CueListId, name: &str, number: &str, cues: Vec<Cue>) -> CueList {
    CueList {
        id,
        name: name.into(),
        number: Some(number.into()),
        cues,
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    }
}

/// The show with these cues in Main and in Effects.
fn with(main: Vec<Cue>, in_effects: Vec<Cue>) -> Workspace {
    let mut ws = workspace(main);
    ws.cue_lists[0].number = Some("M".into());
    ws.cue_lists
        .push(new_list(effects(), "Effects", "E", in_effects));
    let tiles = (1..=4u16).map(|column| {
        let mut c = audio(20 + u128::from(column), &tone(LEVEL), 1);
        c.cart_position = Some(CartPosition { row: 1, column });
        c
    });
    let mut cart = new_list(spots(), "Spots", "S", tiles.collect());
    cart.cart = Some(CartGrid::default());
    ws.cue_lists.push(cart);
    ws
}

/// Effects' three sounds, heard on the first output.
fn three() -> Vec<Cue> {
    [(11, 0.1), (12, 0.2), (13, 0.4)]
        .map(|(n, level)| audio(n, &tone(level), 0))
        .to_vec()
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

#[track_caller]
fn states(s: &OfflineShow, wanted: &[(u128, CueState)]) {
    for (n, state) in wanted {
        assert_eq!(s.control().engine().state(id(*n)), *state, "cue {n}");
    }
}

fn playhead(s: &OfflineShow, list: CueListId) -> Option<CueId> {
    s.control().engine().playhead(list)
}

fn go_on(s: &mut OfflineShow, list: CueListId) {
    s.transport(TransportAction::Go {
        list,
        audition: false,
    });
}

/// What the first two outputs play now.
fn heard(s: &mut OfflineShow) -> (f32, f32) {
    s.run(BLOCK * 4);
    (*s.channel(0).last().unwrap(), *s.channel(1).last().unwrap())
}

#[track_caller]
fn near(got: f32, want: f32) {
    assert!((got - want).abs() < 0.002, "{got}, not {want}");
}

fn logged(s: &OfflineShow, words: &str) -> usize {
    let log = s.control().show_log().tail(1000);
    log.iter().filter(|e| e.message.contains(words)).count()
}

fn send(s: &mut OfflineShow, command: Command) -> Vec<ServerMessage> {
    let id = s.request_id();
    s.send(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    })
}

#[track_caller]
fn ok(s: &mut OfflineShow, command: Command) {
    let replies = send(s, command);
    let refused = |m: &&ServerMessage| {
        matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )
    };
    assert_eq!(replies.iter().find(refused), None);
}

#[track_caller]
fn undo(s: &mut OfflineShow) {
    let id = s.request_id();
    s.send(ClientMessage::Undo { id });
}

fn problems(s: &OfflineShow, n: u128) -> Vec<CueProblem> {
    s.control().engine().problems(id(n)).to_vec()
}

const IDLE: CueState = CueState::Idle;
const RUNS: CueState = CueState::Running;
const PAUSED: CueState = CueState::Paused;
const LOADED: CueState = CueState::Loaded;

// ----- Setting the target, as far as the engine decides it -----

/// "Refused pairs": a Devamp and a Target cue cannot act on a list; the others can.
#[test]
fn refused_pairs() {
    let kinds = [
        "start", "stop", "pause", "load", "reset", "go_to", "arm", "disarm", "devamp", "target",
    ];
    let mut cues: Vec<Cue> = (kinds.iter().enumerate())
        .map(|(i, kind)| at(1 + i as u128, kind, effects()))
        .collect();
    cues.push(fade(30, effects().as_target(), -6.0, 1.0, false));
    let s = show(with(cues, three()));
    for (i, kind) in kinds.iter().enumerate() {
        let target = effects().as_target();
        let refused = matches!(*kind, "devamp" | "target");
        let found = problems(&s, 1 + i as u128);
        assert_eq!(
            found.contains(&CueProblem::TargetWrongKind { target }),
            refused,
            "{kind}: {found:?}"
        );
    }
    assert_eq!(problems(&s, 30), []);
}

/// "One number on a cue and a list": the cue is meant by the number; the list stays a target by
/// its id.
#[test]
fn one_number_on_a_cue_and_a_list() {
    let mut ws = with(vec![at(1, "start", effects()), long(10)], three());
    ws.cue_lists[1].number = Some("10".into());
    assert_eq!(ws.target_numbered("10").unwrap().id(), id(10));
    let named = ws.target(effects().as_target()).unwrap();
    assert_eq!(
        (named.id(), named.number()),
        (effects().as_target(), Some("10"))
    );
    let mut s = show(ws);
    go(&mut s);
    states(&s, &[(10, IDLE), (11, RUNS)]);
}

/// "Rename and renumber": the target is the list, whatever it is called.
#[test]
fn rename_and_renumber() {
    let mut s = show(with(vec![at(1, "start", effects())], three()));
    for command in [
        Command::RenameCueList {
            id: effects(),
            name: "Storm".into(),
        },
        Command::SetCueListNumber {
            id: effects(),
            number: Some("20".into()),
        },
        Command::SetCueListNumber {
            id: effects(),
            number: None,
        },
    ] {
        ok(&mut s, command);
        assert_eq!(problems(&s, 1), []);
    }
    go(&mut s);
    assert_eq!(state(&s, 11), RUNS);
}

/// "Reorder lists": the target, the sound and the playheads stay as they are.
#[test]
fn reorder_lists() {
    let mut s = show(with(vec![at(1, "start", effects()), long(2)], three()));
    go(&mut s);
    near(heard(&mut s).0, 0.1);
    ok(
        &mut s,
        Command::MoveCueList {
            id: effects(),
            index: 0,
        },
    );
    near(heard(&mut s).0, 0.1);
    assert_eq!(playhead(&s, list_id()), Some(id(2)));
    assert_eq!(playhead(&s, effects()), Some(id(12)));
    start(&mut s, 1);
    assert_eq!(state(&s, 12), RUNS);
}

/// The list GO is on is deleted, which gives GO to the main list: another list put before that one
/// leaves GO where it is.
#[test]
fn reorder_lists_once_the_list_go_was_on_is_gone() {
    let mut s = show(with(vec![long(1)], three()));
    let active = |s: &OfflineShow| {
        let doc = s.control().doc(openlab_engine::control::DocId(0));
        doc.unwrap().snapshot().active_list
    };
    let third = CueListId(Uuid::from_u128(952));
    let add = Command::AddCueList {
        index: 3,
        id: third,
        name: "Third".into(),
    };
    ok(&mut s, add);
    s.transport(TransportAction::SetPlayhead {
        list: effects(),
        cue: Some(id(12)),
    });
    assert_eq!(active(&s), Some(effects()));
    ok(&mut s, Command::RemoveCueList { id: effects() });
    let id = third;
    ok(&mut s, Command::MoveCueList { id, index: 0 });
    s.run(BLOCK);
    assert_eq!(active(&s), Some(list_id()));
}

/// "Delete the list, and Undo": its cue stops, the cues aimed at it are broken as their target is
/// gone and say so to the clients, and an undo puts it right.
#[test]
fn delete_the_list_and_undo() {
    let gone = effects().as_target();
    let mut s = show(with(
        vec![at(1, "start", effects()), fade(2, gone, -6.0, 1.0, false)],
        three(),
    ));
    go(&mut s);
    assert_eq!(state(&s, 11), RUNS);
    s.take_outbound();
    ok(&mut s, Command::RemoveCueList { id: effects() });
    let missing = |c: &RuntimeChange| {
        matches!(c, RuntimeChange::Problems { problems, .. }
            if matches!(problems[..], [WireProblem::TargetMissing { target }] if target == gone))
    };
    let told = changes(&s.take_outbound());
    assert_eq!(told.iter().filter(|c| missing(c)).count(), 2, "{told:?}");
    states(
        &s,
        &[(1, CueState::Broken), (2, CueState::Broken), (11, IDLE)],
    );
    undo(&mut s);
    states(&s, &[(1, IDLE), (2, IDLE)]);
    start(&mut s, 1);
    assert_eq!(state(&s, 11), RUNS);
}

// ----- Start -----

/// "Start is a GO on the list": what stands by there sounds, both playheads move on, and GO stays
/// on Main.
#[test]
fn start_is_a_go_on_the_list() {
    let mut s = show(with(vec![at(1, "start", effects()), long(2)], three()));
    s.take_outbound();
    go(&mut s);
    near(heard(&mut s).0, 0.1);
    assert_eq!(playhead(&s, effects()), Some(id(12)));
    assert_eq!(playhead(&s, list_id()), Some(id(2)));
    for change in changes(&s.take_outbound()) {
        if let RuntimeChange::Playhead { list, active, .. } = change {
            assert_eq!(active, list == list_id(), "GO stays on Main");
        }
    }
    assert_eq!(logged(&s, "GO on cue list \"Effects\""), 1);
    go(&mut s);
    states(&s, &[(2, RUNS), (12, IDLE)]);
}

/// "Again while E1 plays": the next cue starts beside it.
#[test]
fn again_while_the_first_plays() {
    let starts = vec![at(1, "start", effects()), at(2, "start", effects())];
    let mut s = show(with(starts, three()));
    go(&mut s);
    s.run(800);
    go(&mut s);
    near(heard(&mut s).0, 0.3);
    assert_eq!(playhead(&s, effects()), Some(id(13)));
}

/// "A sequence in the list": an auto-continue there is followed, and passed by the playhead.
#[test]
fn a_sequence_in_the_list() {
    let mut cues = three();
    cues[0].continue_mode = AC;
    let mut s = show(with(vec![at(1, "start", effects())], cues));
    let from = go(&mut s) as usize;
    near(heard(&mut s).0, 0.3);
    let first = first_nonzero(&s.channel(0)).unwrap();
    near(s.channel(0)[first + 100], 0.3);
    assert!(first >= from);
    assert_eq!(playhead(&s, effects()), Some(id(13)));
}

/// "Nothing standing by": nothing sounds, the Start's own continue runs, the log says so, and
/// nothing is broken.
#[test]
fn nothing_standing_by() {
    let main = vec![then(at(1, "start", effects()), AC), long(2)];
    let mut s = show(with(main, vec![]));
    s.take_outbound();
    go(&mut s);
    states(&s, &[(1, IDLE), (2, RUNS)]);
    assert_eq!(logged(&s, "nothing stands by in cue list \"Effects\""), 1);
    assert_eq!(warnings(&s.take_outbound()), []);
}

/// "Two Starts close together": double-GO protection is for a hand on GO, so both GO, and a GO by
/// hand straight after is taken.
#[test]
fn two_starts_close_together() {
    let main = vec![
        then(at(1, "start", effects()), AC),
        at(2, "start", effects()),
    ];
    let mut ws = with(main, three());
    ws.settings.min_go_interval = 1.0;
    let mut s = show(ws);
    // By a trigger, so that no GO by hand came before the one below.
    start(&mut s, 1);
    states(&s, &[(11, RUNS), (12, RUNS)]);
    go_on(&mut s, effects());
    assert_eq!(state(&s, 13), RUNS);
}

/// "The list's own options": its second trigger acts in place of a second GO; disarmed, it does
/// not start, and the log says so.
#[test]
fn the_lists_own_options() {
    let starts = vec![at(1, "start", effects()), at(2, "start", effects())];
    let mut ws = with(starts, three());
    ws.cue_lists[1].settings.second_trigger = SecondTrigger::Stop;
    let mut s = show(ws.clone());
    go(&mut s);
    s.run(800);
    assert_eq!(state(&s, 11), RUNS);
    go(&mut s);
    states(&s, &[(11, IDLE), (12, IDLE)]);
    assert_eq!(playhead(&s, effects()), Some(id(12)));

    ws.cue_lists[1].settings.armed = false;
    let mut s = show(ws);
    go(&mut s);
    s.run(800);
    assert_eq!(first_nonzero(&s.channel(0)), None);
    assert_eq!(logged(&s, "is disarmed; it does not start"), 1);
}

/// "Start aimed at its own list": the cue after it starts and the playhead goes on from there, at
/// once or when its pre-wait is over.
#[test]
fn start_aimed_at_its_own_list() {
    for wait in [0.0, 1.0] {
        let main = vec![
            after(at(1, "start", list_id()), wait),
            audio(2, &tone(0.1), 0),
            audio(3, &tone(0.2), 0),
        ];
        let mut s = show(with(main, vec![]));
        let from = go(&mut s);
        let due = from + (wait * f64::from(RATE)) as u64;
        s.run(due - from + 800);
        states(&s, &[(2, RUNS), (3, IDLE)]);
        assert_eq!(playhead(&s, list_id()), Some(id(3)));
        let first = first_nonzero(&s.channel(0)).unwrap() as u64;
        assert!(
            (due..due + 2 * BLOCK).contains(&first),
            "{first}, not {due}"
        );
    }
}

fn starting_each_other(wait: f64) -> Workspace {
    let round = |n, other, me| {
        vec![
            then(after(at(n, "start", other), wait), AC),
            aimed(n + 1, "go_to", id(me)),
        ]
    };
    let mut ws = with(round(1, effects(), 1), round(11, list_id(), 11));
    let id = CueListId(Uuid::from_u128(952));
    let playing = vec![audio(31, &wav(&dc(200_000, LEVEL)), 1)];
    ws.cue_lists.push(new_list(id, "Third", "T", playing));
    ws
}

/// [`starting_each_other`] with no end: each puts the other's playhead back first.
fn endless() -> Workspace {
    let mut endless = starting_each_other(0.0);
    for (list, other, first) in [(0, effects(), 11), (1, list_id(), 1)] {
        let cues = &mut endless.cue_lists[list].cues;
        let n = cues[0].id.0.as_u128();
        *cues = vec![
            then(aimed(n, "go_to", id(first)), AC),
            at(n + 1, "start", other),
        ];
    }
    endless
}

/// "Two lists that start each other": whether the round ends by itself or is cut (each puts the
/// other's playhead back first), the engine answers on and says that it cut it; a cue in a third
/// list sounds without a gap, Panic ends the rest, and after Reset All a GO works.
#[test]
fn two_lists_that_start_each_other() {
    for (ws, is_cut) in [(starting_each_other(0.0), false), (endless(), true)] {
        let mut s = show(ws);
        start(&mut s, 31);
        s.run(800);
        s.take_outbound();
        go(&mut s);
        s.run(BLOCK);
        let cut = |m: &[ServerMessage]| {
            let is = |w: &_| matches!(w, openlab_core::protocol::WireWarning::ChainLimit { .. });
            warnings(m).iter().any(is)
        };
        assert_eq!(cut(&s.take_outbound()), is_cut);
        s.run(8000);
        assert!(!cut(&s.take_outbound()), "cut, not put off");
        assert_level(&s.channel(1)[400..], LEVEL, 0.001, "the third list");
        s.transport(TransportAction::PANIC);
        s.run(2000);
        assert!(s.control().is_idle());
        s.transport(TransportAction::ResetAll);
        start(&mut s, 31);
        assert_eq!(state(&s, 31), RUNS);
    }
}

/// A GO on another list while that round goes on waits its turn: until then its playhead and what
/// stands by are as before, and it starts its cue as soon as the round is cut, with no sound asked for
/// late. A Stop All or a Panic instead takes the GO with it, and the round once that is cut; nothing of
/// either is heard.
#[test]
fn a_go_in_the_middle_of_a_round_waits_and_a_stop_does_not() {
    let third = CueListId(Uuid::from_u128(952));
    for stop in [
        None,
        Some(TransportAction::StopAll),
        Some(TransportAction::HardStopAll),
        Some(TransportAction::PANIC),
        Some(TransportAction::ResetAll),
    ] {
        let mut ws = endless();
        ws.settings.panic_duration = 0.0;
        let mut s = show(ws);
        go(&mut s);
        assert!(s.control().is_behind());
        assert_eq!(s.control().wait_hint(), std::time::Duration::ZERO);
        go_on(&mut s, third);
        assert!(s.control().is_behind());
        states(&s, &[(31, IDLE)]);
        assert_eq!(playhead(&s, third), Some(id(31)));
        assert_eq!(logged(&s, "GO, after what is still starting"), 1);
        let Some(stop) = stop else {
            // The next block has all of it.
            s.run(3 * BLOCK);
            assert!(!s.control().is_behind());
            states(&s, &[(31, RUNS)]);
            assert_eq!(playhead(&s, third), None);
            let first = first_nonzero(&s.channel(1)).unwrap() as u64;
            assert!(first <= 2 * BLOCK, "{first}");
            continue;
        };
        s.transport(stop.clone());
        s.run(3 * BLOCK);
        assert!(!s.control().is_behind(), "{stop:?}");
        assert_eq!(playhead(&s, third), Some(id(31)), "{stop:?}");
        assert!(s.control().is_idle(), "{stop:?}");
        assert_eq!(first_nonzero(&s.channel(1)), None, "{stop:?}");
        go_on(&mut s, third);
        states(&s, &[(31, RUNS)]);
    }
}

/// A cue is previewed, and in the middle of long work started in the show and its preview stopped: it is
/// heard in the show.
#[test]
fn a_start_that_waits_is_heard_though_the_cues_preview_is_stopped() {
    let mut ws = endless();
    ws.cue_lists[0].cues.push(audio(32, &tone(0.2), 1));
    let mut s = show(ws);
    let it = id(32);
    s.transport(TransportAction::Preview {
        cue: it,
        audition: false,
    });
    s.run(800);
    go(&mut s);
    assert!(s.control().is_behind());
    s.transport(TransportAction::Start {
        cue: it,
        audition: false,
    });
    assert!(s.control().is_behind());
    s.transport(TransportAction::StopPreview { cue: Some(it) });
    s.run(8_000);
    assert_eq!(state(&s, 32), RUNS);
    let out = s.channel(1);
    assert_level(&out[out.len() - 800..], 0.2, 0.001, "the cue in the show");
}

/// In the middle of long work: a Stop cue is started and then the group it is in stopped, which does not
/// call its stop off; and a cue paused is silent at once, and goes on with the resume.
#[test]
fn a_stop_asked_for_before_another_is_not_lost() {
    let endless_with_sound = || {
        let mut ws = endless();
        let stop = cue(
            41,
            CueKind::Stop {
                target: Some(id(32)),
            },
        );
        ws.cue_lists[0].cues.extend([
            audio(32, &wav(&dc(200_000, 0.2)), 1),
            group(40, GroupMode::Timeline, vec![stop]),
        ]);
        let mut s = show(ws);
        start(&mut s, 32);
        s.run(1600);
        go(&mut s);
        assert!(s.control().is_behind());
        s
    };
    let mut s = endless_with_sound();
    let begin = |cue| TransportAction::Start {
        cue,
        audition: false,
    };
    s.transport(begin(id(41)));
    s.transport(TransportAction::HardStop { cue: id(40) });
    s.run(8_000);
    assert_eq!(state(&s, 32), IDLE);
    let out = s.channel(1);
    assert!(out[out.len() - 4000..].iter().all(|v| *v == 0.0));

    let mut s = endless_with_sound();
    s.transport(TransportAction::Pause { cue: id(32) });
    let from = s.channel(1).len();
    s.run(8_000);
    assert_eq!(state(&s, 32), CueState::Paused);
    let out = s.channel(1);
    assert!(out[from + 2 * BLOCK as usize..].iter().all(|v| *v == 0.0));
    s.transport(TransportAction::Resume { cue: id(32) });
    s.run(8_000);
    assert_eq!(state(&s, 32), RUNS);
    let out = s.channel(1);
    assert_level(&out[out.len() - 800..], 0.2, 0.001, "goes on");
}

/// A GO whose cue starts another list is cut by a Panic in the middle of the work that follows: that list
/// has had its GO, once, and the next GO there starts the next cue.
#[test]
fn a_list_started_by_a_go_that_a_panic_cuts_has_moved_once() {
    let big = Some(id(900));
    for panics in [false, true] {
        let mut main = vec![then(at(1, "start", effects()), AC)];
        for n in 0..12 {
            main.push(then(cue(500 + 2 * n, CueKind::Pause { target: big }), AC));
            main.push(then(cue(501 + 2 * n, CueKind::Start { target: big }), AC));
        }
        let mut ws = with(main, vec![long(11), long(12), long(13)]);
        ws.settings.panic_duration = 0.0;
        let children = (0..5_000).map(|n| long(10_000 + n)).collect();
        let third = CueListId(Uuid::from_u128(952));
        let rest = vec![group(900, GroupMode::Timeline, children)];
        ws.cue_lists.push(new_list(third, "Third", "T", rest));
        let mut s = show(ws);
        start(&mut s, 900);
        s.run(1600);
        go(&mut s);
        s.render_only(BLOCK);
        s.control_mut().tick();
        assert!(s.control().is_behind());
        if panics {
            s.transport(TransportAction::PANIC);
        }
        s.run(1600);
        assert_eq!(playhead(&s, effects()), Some(id(12)), "{panics}");
        go_on(&mut s, effects());
        states(&s, &[(12, RUNS), (13, IDLE)]);
    }
}

/// The show for a GO that takes many calls: Main starts Effects, disarms its 14 and starts sound 2, does
/// long work, and starts sound 3. In Effects cue 11, a group of two sounds, follows on to 12. Sound 31, in
/// the third list, plays already on the first output, and all else on the second.
fn long_go(panic: f64) -> OfflineShow {
    let big = Some(id(900));
    let mut main = vec![
        then(at(1, "start", effects()), AC),
        then(aimed(4, "disarm", id(14)), AC),
        then(audio(2, &tone(0.1), 1), AC),
    ];
    for n in 0..12 {
        main.push(then(cue(500 + 2 * n, CueKind::Pause { target: big }), AC));
        main.push(then(cue(501 + 2 * n, CueKind::Start { target: big }), AC));
    }
    main.push(audio(3, &tone(0.2), 1));
    let sounds = vec![audio(111, &tone(0.05), 1), audio(112, &tone(0.05), 1)];
    let follows = then(group(11, GroupMode::Timeline, sounds), AF);
    let sound = |n| audio(n, &tone(0.2), 1);
    let mut ws = with(main, vec![follows, sound(12), sound(13), sound(14)]);
    ws.settings.panic_duration = panic;
    let children = (0..2_500).map(|n| long(10_000 + n)).collect();
    let third = CueListId(Uuid::from_u128(952));
    let rest = vec![
        group(900, GroupMode::Timeline, children),
        audio(31, &wav(&dc(200_000, LEVEL)), 0),
    ];
    ws.cue_lists.push(new_list(third, "Third", "T", rest));
    let mut s = show(ws);
    start(&mut s, 900);
    start(&mut s, 31);
    s.run(1600);
    s
}

/// What stops everything in the middle of a GO, at each of its calls: what sounds goes silent at once and
/// nothing the GO still starts is heard, and the show is then as if the GO had been done before the stop.
/// What starts after it is heard.
#[test]
fn a_stop_of_everything_in_the_middle_of_a_go_does_what_it_does_after_it() {
    let after = |s: &mut OfflineShow| {
        s.run(3_000);
        let engine = s.control().engine();
        assert!(!engine.has_active_cues());
        let mut cues: Vec<_> = engine.cue_states().collect();
        cues.sort_unstable_by_key(|c| c.0);
        let ws = s.control().workspace();
        let armed: Vec<bool> = ws.cues().map(|c| c.armed).collect();
        let heads: Vec<_> = (ws.cue_lists.iter()).map(|l| playhead(s, l.id)).collect();
        (cues, armed, heads, s.control().live_voices())
    };
    for (stop, panic) in [
        (TransportAction::StopAll, 0.0),
        (TransportAction::HardStopAll, 0.0),
        (TransportAction::ResetAll, 0.0),
        (TransportAction::PANIC, 0.1),
    ] {
        let mut plain = None;
        for calls in 0.. {
            let what = format!("{stop:?} of {panic} s after {calls} calls");
            let mut s = long_go(panic);
            go(&mut s);
            for _ in 0..calls {
                s.render_only(BLOCK);
                s.control_mut().tick();
            }
            let cut = s.control().is_behind();
            let before = s.channel(0).len();
            s.transport(stop.clone());
            let done = after(&mut s);
            if cut {
                assert_eq!(first_nonzero(&s.channel(1)), None, "{what}");
            }
            let silent = before + 2 * BLOCK as usize + (panic * 8_000.0) as usize;
            assert_eq!(first_nonzero(&s.channel(0)[silent..]), None, "{what}");
            go_on(&mut s, effects());
            let next = if stop == TransportAction::ResetAll {
                11
            } else {
                13
            };
            assert_eq!(state(&s, next), RUNS, "{what}");
            near(heard(&mut s).1, if next == 11 { 0.1 } else { 0.2 });
            if !cut {
                assert!(calls > 3, "{what}");
                plain = Some(done);
                break;
            }
            // The last is the one with nothing to cut.
            let same = plain.get_or_insert_with(|| {
                let mut s = long_go(panic);
                go(&mut s);
                while s.control().is_behind() {
                    s.render_only(BLOCK);
                    s.control_mut().tick();
                }
                s.transport(stop.clone());
                after(&mut s)
            });
            assert_eq!(done, *same, "{what}");
        }
        assert!(plain.is_some());
    }
}

/// A group that follows on, started by a GO that a Panic cuts, has not ended: its list stays on it while the
/// Panic fades, and the group stopped then leaves nothing sounding.
#[test]
fn a_group_in_a_go_that_a_panic_cuts_has_not_ended() {
    for stops in [false, true] {
        let mut s = long_go(1.0);
        go(&mut s);
        s.render_only(BLOCK);
        s.control_mut().tick();
        assert!(s.control().is_behind());
        s.transport(TransportAction::PANIC);
        s.run(8 * BLOCK);
        assert!(!s.control().is_behind());
        states(&s, &[(12, IDLE)]);
        assert_eq!(playhead(&s, effects()), Some(id(13)));
        if stops {
            s.transport(TransportAction::Stop {
                cue: id(11),
                fade_out: None,
            });
            s.run(BLOCK);
            states(&s, &[(11, IDLE), (111, IDLE), (112, IDLE)]);
        }
        s.run(16_000);
        states(&s, &[(11, IDLE), (12, IDLE)]);
        assert_eq!(first_nonzero(&s.channel(1)), None, "{stops}");
        assert_eq!(s.control().live_voices(), 0);
        go_on(&mut s, effects());
        near(heard(&mut s).1, 0.2);
    }
}

/// The third list of [`endless`] with sounds 32 and 33, sound 34 disarmed, and cues that disarm 32 (60) and
/// arm 34 (61).
fn armed_and_not() -> OfflineShow {
    let mut ws = endless();
    let third = CueListId(Uuid::from_u128(952));
    let list = ws.cue_lists.iter_mut().find(|l| l.id == third).unwrap();
    let mut silent = audio(34, &tone(0.1), 1);
    silent.armed = false;
    list.cues.extend([
        audio(32, &tone(0.2), 1),
        audio(33, &wav(&dc(200_000, LEVEL)), 0),
        silent,
        aimed(60, "disarm", id(32)),
        aimed(61, "arm", id(34)),
    ]);
    show(ws)
}

/// Behind long work, a cue armed or disarmed is so for the start pressed after it, also with a stop, a pause
/// or a stop with a fade of another cue behind them.
#[test]
fn what_is_armed_before_a_start_that_waits_counts_whatever_stop_comes_after() {
    let it = id(33);
    let fade = FadeSpec {
        duration: 0.1,
        curve: FadeCurve::Linear,
    };
    for last in [
        None,
        Some(TransportAction::HardStop { cue: it }),
        Some(TransportAction::Pause { cue: it }),
        Some(TransportAction::Stop {
            cue: it,
            fade_out: Some(fade),
        }),
    ] {
        let mut s = armed_and_not();
        start(&mut s, 33);
        s.run(8 * BLOCK);
        go(&mut s);
        assert!(s.control().is_behind());
        for n in [60, 32, 61, 34] {
            start(&mut s, n);
        }
        let from = s.channel(0).len();
        if let Some(last) = &last {
            s.transport(last.clone());
        }
        // A stop with a fade is heard at once too.
        if matches!(last, Some(TransportAction::Stop { .. })) {
            s.render_only(1_000);
            assert!(s.control().is_behind());
            let faded = &s.channel(0)[from + 800 + 2 * BLOCK as usize..];
            assert_eq!(first_nonzero(faded), None);
        }
        s.run(8 * BLOCK);
        states(&s, &[(32, IDLE), (34, RUNS)]);
        near(heard(&mut s).1, 0.1);
    }
}

/// Any messages behind long work do what they do one by one: starts, arming, GOs, stops, pauses.
#[test]
fn a_mix_behind_long_work_ends_as_one_by_one() {
    let third = CueListId(Uuid::from_u128(952));
    let mut seed = 7_u64;
    let mut next = |of: usize| {
        seed =
            (seed.wrapping_mul(6_364_136_223_846_793_005)).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % of
    };
    let fade = FadeSpec {
        duration: 0.05,
        curve: FadeCurve::Linear,
    };
    for case in 0..40 {
        let mix: Vec<TransportAction> = (0..8)
            .map(|_| {
                let sound = id([32, 33, 34][next(3)]);
                let start = |cue| TransportAction::Start {
                    cue,
                    audition: false,
                };
                match next(11) {
                    0 | 1 => start(sound),
                    2 => start(id(60)),
                    3 => start(id(61)),
                    4 => TransportAction::Go {
                        list: third,
                        audition: false,
                    },
                    5 => TransportAction::HardStop { cue: sound },
                    6 => TransportAction::Stop {
                        cue: sound,
                        fade_out: Some(fade),
                    },
                    7 => TransportAction::Pause { cue: sound },
                    8 => TransportAction::Resume { cue: sound },
                    9 => TransportAction::PlayheadNext { list: third },
                    _ => TransportAction::PanicCue { cue: sound },
                }
            })
            .collect();
        let ends = [false, true].map(|one_by_one| {
            let mut s = armed_and_not();
            go(&mut s);
            assert!(s.control().is_behind());
            for action in &mix {
                while one_by_one && s.control().is_behind() {
                    s.control_mut().tick();
                }
                s.transport(action.clone());
            }
            s.run(4_000);
            let all: Vec<_> = [31, 32, 33, 34].map(|n| state(&s, n)).to_vec();
            let armed: Vec<bool> = s.control().workspace().cues().map(|c| c.armed).collect();
            let (a, b) = heard(&mut s);
            let level = |v: f32| (v * 1000.0).round();
            (all, armed, playhead(&s, third), level(a), level(b))
        });
        assert_eq!(ends[0], ends[1], "{case}: {mix:?}");
    }
}

/// Quitting in the middle of a GO silences all at once, and no voice is left that no cue owns.
#[test]
fn quitting_in_the_middle_of_a_go_stops_it() {
    let mut s = long_go(1.0);
    go(&mut s);
    assert!(s.control().is_behind());
    let before = s.channel(0).len() + 2 * BLOCK as usize;
    s.control_mut().shutdown();
    s.run(16 * BLOCK);
    assert!(!s.control().engine().has_active_cues());
    assert_eq!(first_nonzero(&s.channel(0)[before..]), None);
    assert_eq!(first_nonzero(&s.channel(1)), None);
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(logged(&s, "engine fault"), 0);
}

/// Nothing leaves what starts unheard: however many stops of everything come one on another, with nothing
/// to stop, in the middle of a GO or with a cue's stop among them, what starts after them sounds.
#[test]
fn what_starts_after_any_stops_of_everything_is_heard() {
    use TransportAction::{HardStopAll, ResetAll, StopAll};
    const PANIC: TransportAction = TransportAction::PANIC;
    for goes in [false, true] {
        let mut s = long_go(0.2);
        for stops in [
            vec![PANIC],
            vec![StopAll, StopAll, StopAll, StopAll],
            vec![PANIC, HardStopAll, PANIC, PANIC, PANIC],
            vec![ResetAll, TransportAction::HardStop { cue: id(31) }, StopAll],
        ] {
            if goes {
                start(&mut s, 900);
                go(&mut s);
                assert!(s.control().is_behind());
            }
            for stop in &stops {
                s.transport(stop.clone());
            }
            // One that waits behind them is after them too.
            start(&mut s, 31);
            near(heard(&mut s).0, LEVEL);
            s.transport(HardStopAll);
            s.transport(ResetAll);
            s.run(4 * BLOCK);
        }
    }
}

/// A GO on a cue aimed at a list of thousands, then a stop, an edit of that list and a GO on it again,
/// come while the first GO is still worked out, or all together: the show ends as when each has had its
/// time, and so does what the apps were told of each cue and playhead on the way.
#[test]
fn a_stop_an_edit_and_a_go_behind_a_large_list_end_as_one_at_a_time() {
    const CUES: u128 = 8_000;
    let last = 10_000 + CUES;
    let the_show = || {
        let mut held: Vec<_> = (10_001..=last).map(long).collect();
        held[5].duck_others.enabled = true;
        let large = vec![
            then(audio(11, &tone(LEVEL), 1), AC),
            group(10_000, GroupMode::Timeline, held),
        ];
        let main = vec![
            at(1, "start", effects()),
            then(aimed(2, "go_to", id(11)), AC),
            at(3, "start", effects()),
            audio(4, &tone(LEVEL), 1),
        ];
        let mut ws = with(main, large);
        ws.settings.panic_duration = 0.0;
        let mut s = show(ws);
        s.take_outbound();
        s
    };
    // The apps' copy, as each keeps it.
    let told = |s: &mut OfflineShow| {
        let (mut cues, mut playheads) = (BTreeMap::new(), BTreeMap::new());
        for message in s.take_outbound() {
            let ServerMessage::Runtime { changes, .. } = message else {
                continue;
            };
            for change in changes {
                match change {
                    RuntimeChange::CueState { cue, state, .. } => {
                        cues.insert(cue, state);
                    }
                    RuntimeChange::Playhead { list, cue, .. } => {
                        playheads.insert(list, cue);
                    }
                    _ => {}
                }
            }
        }
        cues.retain(|_, state| *state != WireCueState::Idle);
        (cues, playheads)
    };
    let left = |s: &mut OfflineShow| {
        let engine = s.control().engine();
        assert!(engine.runs_match());
        let ids = s.control().workspace().cues().map(|c| c.id);
        let states: BTreeMap<_, _> = ids.map(|c| (c, engine.state(c))).collect();
        let heads = [list_id(), effects(), spots()].map(|l| engine.playhead(l));
        let told = told(s);
        let runs = |state: &&CueState| **state != CueState::Idle;
        assert_eq!(
            told.0.len(),
            states.values().filter(runs).count(),
            "the apps were told of all"
        );
        for (list, head) in &told.1 {
            assert_eq!(*head, playhead(s, *list));
        }
        (states, heads, told.0)
    };
    let go = TransportAction::Go {
        list: list_id(),
        audition: false,
    };
    for stop in [
        TransportAction::StopAll,
        TransportAction::PANIC,
        TransportAction::PauseAll,
        TransportAction::Stop {
            cue: id(10_001),
            fade_out: None,
        },
    ] {
        let transport = |action: &TransportAction| ClientMessage::Transport {
            id: RequestId(1),
            action: action.clone(),
        };
        // One of the cues is gone when the list is started again.
        let edit = ClientMessage::Command {
            id: RequestId(2),
            command: Box::new(Command::RemoveCue { id: id(10_002) }),
            coalesce: None,
        };
        let rest = [transport(&stop), edit, transport(&go)];
        let mut apart = the_show();
        apart.transport(go.clone());
        apart.tick();
        states(&apart, &[(last, CueState::Running)]);
        for message in rest.clone() {
            apart.send(message);
            apart.tick();
            assert!(!apart.control().is_behind());
        }
        let apart = left(&mut apart);
        let runs = apart.0.get(&id(last)) == Some(&CueState::Running);
        assert!(runs || stop == TransportAction::PauseAll, "{stop:?}");
        for ticks in 0..2 {
            let mut s = the_show();
            s.transport(go.clone());
            for _ in 0..ticks {
                s.control_mut().tick();
            }
            assert!(s.control().is_behind(), "after {ticks}");
            let doc = Some(s.control().doc_ids()[0]);
            let conn = |message| Inbox::Conn {
                doc,
                message,
                timing: None,
                reply: reply_channel().0,
            };
            s.arrive_together(rest.clone().map(conn).into());
            s.tick();
            assert!(!s.control().is_behind());
            assert!(left(&mut s) == apart, "{stop:?} after {ticks} ticks");
        }
    }
}

/// A stop of one cue in the middle of a GO is heard at once and has its turn after the GO: Stop, Hard Stop,
/// Reset, a panic of it. What the GO starts beside it is heard. One taken out of the group that was stopped
/// before the stop had its turn does not play on unheard.
#[test]
fn a_stop_of_a_cue_in_the_middle_of_a_go_is_heard_at_once() {
    let (it, fade_out) = (id(31), None);
    for stop in [
        TransportAction::Stop { cue: it, fade_out },
        TransportAction::HardStop { cue: it },
        TransportAction::Reset { cue: it },
        TransportAction::PanicCue { cue: it },
        TransportAction::Batch {
            actions: vec![TransportAction::HardStop { cue: it }],
        },
    ] {
        let mut s = long_go(0.0);
        go(&mut s);
        let before = s.channel(0).len();
        s.transport(stop.clone());
        s.render_only(4 * BLOCK);
        assert!(s.control().is_behind());
        let silent = before + 2 * BLOCK as usize;
        assert_eq!(first_nonzero(&s.channel(0)[silent..]), None, "{stop:?}");
        s.run(8 * BLOCK);
        states(&s, &[(31, IDLE), (2, RUNS), (3, RUNS)]);
        near(heard(&mut s).1, 0.4);
        start(&mut s, 31);
        near(heard(&mut s).0, LEVEL);
    }
    let mut s = long_go(0.0);
    let third = CueListId(Uuid::from_u128(952));
    let holds = group(40, GroupMode::Timeline, vec![audio(41, &tone(LEVEL), 0)]);
    let at = Position {
        list: third,
        parent: None,
        index: 0,
    };
    ok(
        &mut s,
        Command::AddCue {
            at: at.clone(),
            cue: holds,
            auto_number: false,
        },
    );
    start(&mut s, 41);
    s.run(8 * BLOCK);
    go(&mut s);
    s.transport(TransportAction::HardStop { cue: id(40) });
    ok(&mut s, Command::ReparentCue { id: id(41), to: at });
    s.run(16 * BLOCK);
    states(&s, &[(41, IDLE)]);
}

/// What one GO does falls on one sample though the work takes many calls while the device plays on: the
/// sounds it starts first and last start together, just where the one it pauses stops.
#[test]
fn a_go_worked_out_over_many_blocks_is_carried_out_on_one_sample() {
    let big = Some(id(900));
    let mut main = vec![
        then(aimed(1, "pause", id(31)), AC),
        then(audio(2, &tone(0.1), 1), AC),
    ];
    for n in 0..12 {
        main.push(then(cue(500 + 2 * n, CueKind::Pause { target: big }), AC));
        main.push(then(cue(501 + 2 * n, CueKind::Start { target: big }), AC));
    }
    main.push(audio(3, &tone(0.2), 1));
    let mut ws = with(main, vec![]);
    let children = (0..5_000).map(|n| long(10_000 + n)).collect();
    let mode = GroupMode::Timeline;
    let rest = vec![
        audio(31, &wav(&dc(200_000, LEVEL)), 0),
        cue(
            900,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        ),
    ];
    let third = CueListId(Uuid::from_u128(952));
    ws.cue_lists.push(new_list(third, "Third", "T", rest));
    let mut s = show(ws);
    start(&mut s, 31);
    start(&mut s, 900);
    s.run(1600);
    go(&mut s);
    let mut calls = 1;
    while s.control().is_behind() {
        s.render_only(BLOCK);
        s.control_mut().tick();
        calls += 1;
    }
    assert!(calls > 3, "{calls}");
    s.run(1600);
    let (before, after) = (s.channel(0), s.channel(1));
    let begins = first_nonzero(&after).unwrap();
    let sounding = after[begins + 1..].iter().all(|v| (v - 0.3).abs() < 0.001);
    assert!(sounding, "both from {begins}");
    let stops = before
        .iter()
        .rposition(|v| (v - LEVEL).abs() < 0.001)
        .unwrap();
    assert!(stops.abs_diff(begins) <= 1, "{stops} and {begins}");
}

/// "The same with waits": round and round at the pace of the waits, until Panic ends it and
/// nothing starts after.
#[test]
fn two_lists_that_start_each_other_with_waits() {
    let mut s = show(starting_each_other(0.5));
    go(&mut s);
    s.run(u64::from(RATE) * 5);
    let laps = logged(&s, "GO on cue list");
    assert!((9..=11).contains(&laps), "{laps} in 5 s");
    s.transport(TransportAction::PANIC);
    s.run(u64::from(RATE) * 2);
    assert!(s.control().is_idle());
    assert_eq!(logged(&s, "GO on cue list"), laps);
}

/// "Start aimed at a cart": its cues load, one that plays plays on, and with more of them than the
/// limit the rest stay idle, with a word in the log.
#[test]
fn start_aimed_at_a_cart() {
    let mut s = show(with(vec![at(1, "start", spots())], vec![]));
    start(&mut s, 22);
    go(&mut s);
    states(&s, &[(21, LOADED), (22, RUNS), (23, LOADED), (24, LOADED)]);

    let mut ws = with(
        vec![at(1, "start", spots()), at(2, "load", spots())],
        vec![],
    );
    ws.cue_lists[2].cart = Some(CartGrid {
        rows: 15,
        columns: 15,
    });
    ws.cue_lists[2].cues = (0..90u16)
        .map(|n| {
            let mut c = long(100 + u128::from(n));
            let (row, column) = (1 + n / 15, 1 + n % 15);
            c.cart_position = Some(CartPosition { row, column });
            c
        })
        .collect();
    let mut s = show(ws);
    // Again, and by a Load too: no more of them.
    for n in [1, 1, 2] {
        start(&mut s, n);
        assert_eq!(s.control().engine().loaded_count(), MAX_CART_LOADS);
    }
    assert!(logged(&s, "26 of its cues were not loaded") > 0);
}

/// "From a cart and from a Group": each Start is one GO.
#[test]
fn from_a_cart_and_from_a_group() {
    let inside = group(1, GroupMode::Timeline, vec![at(2, "start", effects())]);
    let mut ws = with(vec![inside], three());
    let mut tile = at(25, "start", effects());
    tile.cart_position = Some(CartPosition { row: 2, column: 1 });
    ws.cue_lists[2].cues.push(tile);
    let mut s = show(ws);
    start(&mut s, 25);
    states(&s, &[(11, RUNS), (12, IDLE)]);
    go(&mut s);
    states(&s, &[(12, RUNS), (13, IDLE)]);
}

/// "Paused cues in the list": they stay paused.
#[test]
fn paused_cues_in_the_list() {
    let mut s = show(with(vec![at(1, "start", effects())], three()));
    go_on(&mut s, effects());
    s.run(800);
    s.transport(TransportAction::Pause { cue: id(11) });
    go(&mut s);
    states(&s, &[(11, PAUSED), (12, RUNS)]);
}

/// "Auditioned": what stands by in the list is heard on the audition outputs only, and the show
/// plays on.
#[test]
fn auditioned() {
    let mut ws = with(
        vec![at(1, "start", effects()), audio(2, &tone(LEVEL), 1)],
        three(),
    );
    ws.settings.audition = AuditionOutputs {
        audio: AuditionOutput::None,
        ..AuditionOutputs::default()
    };
    let mut s = show(ws);
    start(&mut s, 2);
    s.run(800);
    s.transport(TransportAction::Go {
        list: list_id(),
        audition: true,
    });
    let (effects_out, main_out) = heard(&mut s);
    near(effects_out, 0.0);
    near(main_out, LEVEL);
    let engine = s.control().engine();
    assert_eq!(engine.audition_state(id(11)), RUNS);
    assert_eq!(engine.state(id(11)), IDLE);
    assert_eq!(playhead(&s, effects()), Some(id(12)));
}

// ----- Stop, Pause, Reset, Load, GoTo, Arm -----

/// "Stop": all that runs in the list stops at once, in a pre-wait and paused too, and no continue
/// of it fires; loaded cues, the other list and the playhead stay.
#[test]
fn stop() {
    let mut cues = three();
    cues[0].continue_mode = AF;
    let waiting = after(group(14, GroupMode::Timeline, vec![long(15)]), 5.0);
    cues.insert(2, then(waiting, AC));
    let main = vec![at(1, "stop", effects()), audio(2, &tone(LEVEL), 1)];
    let mut s = show(with(main, cues));
    for n in [11, 12, 14, 2] {
        start(&mut s, n);
    }
    s.run(800);
    s.transport(TransportAction::Pause { cue: id(12) });
    s.transport(TransportAction::Load {
        cue: id(13),
        at: 0.0,
    });
    states(
        &s,
        &[(12, PAUSED), (14, CueState::PreWaiting), (13, LOADED)],
    );
    go(&mut s);
    states(
        &s,
        &[(11, IDLE), (12, IDLE), (14, IDLE), (13, LOADED), (2, RUNS)],
    );
    let (effects_out, main_out) = heard(&mut s);
    near(effects_out, 0.0);
    near(main_out, LEVEL);
    s.run(u64::from(RATE) * 6);
    states(&s, &[(12, IDLE), (14, IDLE), (13, LOADED)]);
    assert_eq!(playhead(&s, effects()), Some(id(11)));
}

/// "Stop", the effects: what a cue of the list sounded last goes on in its echo, which then dies away.
#[test]
fn stop_lets_the_effects_of_the_list_ring_on() {
    let echoing = with_effects(audio(11, &tone(LEVEL), 0), &[echo(1, 1600, 50.0)]);
    let mut s = show(with(vec![at(1, "stop", effects())], vec![echoing]));
    start(&mut s, 11);
    s.run(8000);
    let from = go(&mut s) as usize;
    s.run(u64::from(RATE) * 4);
    assert_eq!(state(&s, 11), IDLE);
    let x = s.channel(0);
    let heard = |at: usize| {
        x[from + at..from + at + 400]
            .iter()
            .fold(0.0_f32, |a, v| a.max(v.abs()))
    };
    let (first, second) = (heard(800), heard(2400));
    assert!(first > 0.1 * LEVEL, "its echo is cut: {first}");
    assert!(
        second > 0.0 && second < 0.7 * first,
        "{second} after {first}"
    );
    assert!(heard(30_000) < 0.001, "it dies away");
}

/// "Cues the list started elsewhere" play on.
#[test]
fn cues_the_list_started_elsewhere() {
    let main = vec![at(1, "stop", effects()), long(2)];
    let mut s = show(with(main, vec![aimed(11, "start", id(2)), long(12)]));
    start(&mut s, 11);
    start(&mut s, 12);
    go(&mut s);
    states(&s, &[(2, RUNS), (12, IDLE)]);
}

/// "Stop aimed at its own list": the Stop spares itself, so its continue runs.
#[test]
fn stop_aimed_at_its_own_list() {
    let main = vec![
        long(1),
        long(2),
        then(at(3, "stop", list_id()), AC),
        long(4),
    ];
    let mut s = show(with(main, vec![]));
    for _ in 0..3 {
        go(&mut s);
    }
    states(&s, &[(1, IDLE), (2, IDLE), (4, RUNS)]);
}

/// "Pause, then resume": sound and waits hold, and go on from there.
#[test]
fn pause_then_resume() {
    let mut cues = three();
    cues[1].pre_wait = 1.0;
    let main = vec![at(1, "pause", effects()), audio(2, &tone(LEVEL), 1)];
    let mut s = show(with(main, cues));
    for n in [11, 12, 2] {
        start(&mut s, n);
    }
    s.run(4000);
    go(&mut s);
    states(&s, &[(11, PAUSED), (12, PAUSED), (2, RUNS)]);
    s.run(16_000);
    let (effects_out, main_out) = heard(&mut s);
    near(effects_out, 0.0);
    near(main_out, LEVEL);
    s.transport(TransportAction::ResumeAll);
    near(heard(&mut s).0, 0.1);
    assert_eq!(state(&s, 12), CueState::PreWaiting, "half its wait is left");
    s.run(4000);
    near(heard(&mut s).0, 0.3);
}

/// "Reset": everything in the list is idle and unloaded, starts at its own level and target again
/// and shows its first colour; the playhead stays.
#[test]
fn reset() {
    let mut cues = three();
    cues.truncate(1);
    cues.extend([aimed(12, "start", id(2)), long(13), long(14)]);
    let main = vec![
        at(1, "reset", effects()),
        long(2),
        long(3),
        fade(4, id(11), -20.0, 0.0, false),
        cue(
            5,
            CueKind::Target {
                target: Some(id(12)),
                new_target: Some(id(3)),
            },
        ),
    ];
    let mut s = show(with(main, cues));
    go_on(&mut s, effects());
    for n in [4, 5, 14] {
        start(&mut s, n);
    }
    s.transport(TransportAction::Load {
        cue: id(13),
        at: 0.0,
    });
    near(heard(&mut s).0, 0.1 * db_to_gain(-20.0));
    assert_eq!(s.control().engine().temp_target(id(12)), Some(id(3)));
    go(&mut s);
    states(&s, &[(11, IDLE), (13, IDLE), (14, IDLE)]);
    let engine = s.control().engine();
    assert_eq!(engine.temp_target(id(12)), None);
    let played: Vec<CueId> = engine.played().collect();
    assert!(!played.contains(&id(11)) && !played.contains(&id(14)));
    assert_eq!(playhead(&s, effects()), Some(id(12)));
    start(&mut s, 11);
    near(heard(&mut s).0, 0.1);
}

/// "Load": what stands by loads to the time and plays from there; of a cart, its idle cues.
#[test]
fn load() {
    let mut to_five = at(1, "load", effects());
    to_five.kind = CueKind::Load {
        target: Some(effects().as_target()),
        load_to_time: 5.0,
    };
    let mut cues = three();
    // Ends one second after the point.
    cues[0] = audio(11, &wav(&dc(48_000, 0.1)), 0);
    let mut s = show(with(vec![to_five, at(2, "load", spots())], cues));
    go(&mut s);
    states(&s, &[(11, LOADED), (12, IDLE), (13, IDLE)]);
    assert_eq!(playhead(&s, effects()), Some(id(11)));
    go_on(&mut s, effects());
    s.run(4000);
    assert_eq!(state(&s, 11), RUNS);
    s.run(6000);
    assert_eq!(state(&s, 11), IDLE);
    start(&mut s, 21);
    go(&mut s);
    states(&s, &[(21, RUNS), (22, LOADED), (23, LOADED), (24, LOADED)]);
}

/// "GoTo a list": GO acts on that list from now on, with nothing started and its playhead as it
/// was. A cart has none, so nothing changes.
#[test]
fn go_to_a_list() {
    let main = vec![at(1, "go_to", spots()), at(2, "go_to", effects())];
    let mut s = show(with(main, three()));
    s.transport(TransportAction::PlayheadNext { list: effects() });
    s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(1)),
    });
    let active = |s: &mut OfflineShow| {
        let changes = changes(&s.take_outbound());
        changes.into_iter().rev().find_map(|c| match c {
            RuntimeChange::Playhead {
                list,
                cue,
                active: true,
                ..
            } => Some((list, cue)),
            _ => None,
        })
    };
    go(&mut s);
    assert_eq!(active(&mut s), Some((list_id(), Some(id(2)))));
    go(&mut s);
    assert_eq!(active(&mut s), Some((effects(), Some(id(12)))));
    assert!(s.control().is_idle());
    // As a MIDI or OSC GO goes: to the list the engine calls active.
    assert_eq!(s.control().snapshot().active_list, Some(effects()));
}

/// A GoTo cue whose target stands by already takes GO to the target's list, as one that moves the
/// playhead does.
#[test]
fn go_to_a_cue_that_stands_by_already() {
    let main = vec![
        aimed(1, "go_to", id(12)),
        aimed(2, "go_to", id(12)),
        long(3),
    ];
    let mut s = show(with(main, three()));
    let active = |s: &OfflineShow| s.control().snapshot().active_list;
    go(&mut s);
    assert_eq!(active(&s), Some(effects()), "the playhead moved");
    s.transport(TransportAction::PlayheadNext { list: list_id() });
    s.transport(TransportAction::PlayheadPrevious { list: list_id() });
    assert_eq!(active(&s), Some(list_id()));
    go(&mut s);
    assert_eq!(active(&s), Some(effects()), "it stood there");
    assert!(s.control().is_idle());
}

/// "Disarm and Arm": the list's own box, told to the clients as a change of the list; a GO on it
/// still works and what plays plays on.
#[test]
fn disarm_and_arm() {
    let main = vec![
        at(1, "disarm", effects()),
        at(2, "start", effects()),
        at(3, "arm", effects()),
    ];
    let mut s = show(with(main, three()));
    go_on(&mut s, effects());
    let armed = |s: &OfflineShow| s.control().workspace().cue_lists[1].settings.armed;
    s.take_outbound();
    go(&mut s);
    assert!(!armed(&s));
    let told = s.take_outbound().iter().any(|m| match m {
        ServerMessage::ModelChanged { upserts, .. } => {
            (upserts.iter()).any(|u| matches!(u, Upsert::CueList { id, .. } if *id == effects()))
        }
        _ => false,
    });
    assert!(told);
    go(&mut s);
    states(&s, &[(11, RUNS), (12, IDLE)]);
    assert_eq!(logged(&s, "is disarmed; it does not start"), 1);
    go_on(&mut s, effects());
    assert_eq!(state(&s, 12), RUNS);
    go(&mut s);
    assert!(armed(&s));
}

// ----- Fade -----

/// E1 at 0 dB, E2 at -6 dB in a Group, E3 standing by, and a cue in Main, all but E3 playing.
fn fading(cues: Vec<Cue>) -> OfflineShow {
    let mut quieter = audio(12, &tone(LEVEL), 0);
    if let CueKind::Audio { levels, .. } = &mut quieter.kind {
        levels.master_db = -6.0;
    }
    let in_effects = vec![
        audio(11, &tone(LEVEL), 0),
        group(14, GroupMode::Timeline, vec![quieter]),
        audio(13, &tone(LEVEL), 1),
    ];
    let mut main = vec![audio(1, &tone(LEVEL), 1)];
    main.extend(cues);
    let mut s = show(with(main, in_effects));
    go(&mut s);
    go_on(&mut s, effects());
    go_on(&mut s, effects());
    s.run(800);
    s
}

fn level(s: &OfflineShow, n: u128) -> f32 {
    let engine = s.control().engine();
    (engine.fade_level(id(n), LevelParam::Master, s.now())).unwrap()
}

/// "Fade a list down": each cue moves by the Fade's dB; other lists do not.
#[test]
fn fade_a_list_down() {
    let down = fade(2, effects().as_target(), -20.0, 2.0, false);
    let mut s = fading(vec![down]);
    go(&mut s);
    s.run(8000);
    states(
        &s,
        &[(11, CueState::Fading), (12, CueState::Fading), (1, RUNS)],
    );
    s.run(9000);
    states(&s, &[(11, RUNS), (12, RUNS)]);
    near(level(&s, 11), db_to_gain(-20.0));
    near(level(&s, 12), db_to_gain(-26.0));
    let (effects_out, main_out) = heard(&mut s);
    near(effects_out, LEVEL * (db_to_gain(-20.0) + db_to_gain(-26.0)));
    near(main_out, LEVEL);
}

/// "A cue started later" is not faded.
#[test]
fn a_cue_started_later() {
    let mut s = fading(vec![fade(2, effects().as_target(), -20.0, 2.0, false)]);
    go(&mut s);
    s.run(8000);
    go_on(&mut s, effects());
    s.run(9000);
    near(heard(&mut s).1, 2.0 * LEVEL);
}

/// "Stop when done": at the end all that runs in the list stops, a paused cue and a cue started
/// meanwhile too (as a Group's Fade does), the playhead stays and the follow is on time.
#[test]
fn stop_when_done() {
    let down = then(
        fade(
            2,
            effects().as_target(),
            openlab_core::SILENCE_DB,
            2.0,
            true,
        ),
        AF,
    );
    let mut s = fading(vec![down, audio(3, &tone(0.1), 0)]);
    s.transport(TransportAction::Pause { cue: id(11) });
    let from = go(&mut s);
    s.run(8000);
    go_on(&mut s, effects());
    near(heard(&mut s).1, 2.0 * LEVEL);
    s.run_until(from + 15_800);
    states(&s, &[(11, PAUSED), (12, CueState::Fading), (13, RUNS)]);
    s.run_until(from + 16_200);
    states(
        &s,
        &[(11, IDLE), (12, IDLE), (13, IDLE), (14, IDLE), (3, RUNS)],
    );
    near(heard(&mut s).0, 0.1);
    assert_eq!(playhead(&s, effects()), None);
}

/// "Fade aimed at its own list": the Fade spares itself, so its follow runs when the rest stops.
#[test]
fn fade_aimed_at_its_own_list() {
    let sounds = [1, 2].map(|n| audio(n, &tone(LEVEL), 0));
    let mut main = sounds.to_vec();
    main.push(then(fade(3, list_id().as_target(), -60.0, 1.0, true), AF));
    main.push(long(4));
    let mut s = show(with(main, vec![]));
    for _ in 0..3 {
        go(&mut s);
    }
    s.run(4000);
    states(
        &s,
        &[(1, CueState::Fading), (2, CueState::Fading), (4, IDLE)],
    );
    s.run(4200);
    states(&s, &[(1, IDLE), (2, IDLE), (3, IDLE), (4, RUNS)]);
}

/// "Pause, stop and revert": the levels hold with the Fade, stay where it is stopped, and come
/// back with a revert; nothing stops.
#[test]
fn pause_stop_and_revert() {
    let mut s = fading(vec![fade(2, effects().as_target(), -20.0, 2.0, true)]);
    go(&mut s);
    s.run(8000);
    s.transport(TransportAction::Pause { cue: id(2) });
    let held = level(&s, 11);
    s.run(8000);
    near(level(&s, 11), held);
    s.transport(TransportAction::Resume { cue: id(2) });
    s.run(4000);
    s.transport(TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    });
    let stopped = level(&s, 11);
    assert!(stopped < held && stopped > db_to_gain(-20.0));
    s.run(8000);
    near(level(&s, 11), stopped);
    states(&s, &[(11, RUNS), (12, RUNS)]);
    s.transport(TransportAction::RevertFade { cue: id(2) });
    s.run(800);
    near(level(&s, 11), 1.0);
    near(level(&s, 12), db_to_gain(-6.0));
}

/// "Nothing playing": the Fade runs its time with no warning, and its continue works.
#[test]
fn nothing_playing() {
    let down = then(fade(1, effects().as_target(), -20.0, 1.0, false), AF);
    let mut s = show(with(vec![down, long(2)], three()));
    s.take_outbound();
    go(&mut s);
    s.run(4000);
    states(&s, &[(1, RUNS), (2, IDLE)]);
    s.run(4200);
    states(&s, &[(1, IDLE), (2, RUNS)]);
    assert_eq!(warnings(&s.take_outbound()), []);
}

// ----- Copies, files -----

/// "Copy and paste": in the same show the copy keeps the list; in another show it has no target,
/// though a list there has the number.
#[test]
fn copy_and_paste() {
    let original = at(1, "start", effects());
    let paste = |s: &mut OfflineShow| {
        ok(
            s,
            Command::PasteClipboard {
                at: Position {
                    list: list_id(),
                    parent: None,
                    index: 0,
                },
                cues: vec![original.clone()],
                source_dir: None,
            },
        );
        let pasted = s.control().workspace().cue_lists[0].cues[0].clone();
        (pasted.kind.target(), s.control().engine().state(pasted.id))
    };
    let mut same = show(with(vec![original.clone()], three()));
    assert_eq!(paste(&mut same), (Some(effects().as_target()), IDLE));
    let mut other = with(vec![], three());
    other.cue_lists[1].id = CueListId(Uuid::from_u128(990));
    let mut other = show(other);
    assert_eq!(paste(&mut other), (None, CueState::Broken));
}

/// "Save, close, open": every allowed pair comes back as it was, with no warning.
#[test]
fn save_close_open() {
    let kinds = [
        "start", "stop", "pause", "load", "reset", "go_to", "arm", "disarm",
    ];
    let mut cues = Vec::new();
    for (i, list) in [effects(), spots(), list_id()].into_iter().enumerate() {
        let first = 100 * (i as u128 + 1);
        for (kind, n) in kinds.iter().zip(first..) {
            cues.push(at(n, kind, list));
        }
        // Relative: not held to the level limits.
        cues.push(fade(first + 20, list.as_target(), -80.0, 1.0, false));
    }
    let mut ws = with(cues, three());
    for list in &mut ws.cue_lists[1..] {
        list.cues.clear();
    }
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.warnings, []);
    assert_eq!(loaded.workspace, ws);
    let s = show(loaded.workspace);
    assert_eq!(s.control().engine().broken_cues(), []);
}

/// "Target cue": it gives a Start a list as its target until a reset; not a Devamp.
#[test]
fn target_cue() {
    let retarget = |n, target| {
        cue(
            n,
            CueKind::Target {
                target: Some(id(target)),
                new_target: Some(effects().as_target()),
            },
        )
    };
    let main = vec![
        retarget(1, 3),
        retarget(2, 4),
        aimed(3, "start", id(5)),
        aimed(4, "devamp", id(6)),
        long(5),
        audio(6, &tone(LEVEL), 1),
    ];
    let mut s = show(with(main, three()));
    let new = effects().as_target();
    assert_eq!(
        problems(&s, 2),
        [CueProblem::NewTargetWrongKind { target: new }]
    );
    start(&mut s, 1);
    start(&mut s, 3);
    states(&s, &[(5, IDLE), (11, RUNS)]);
    let stored = s.control().workspace().find_cue(id(3)).unwrap();
    assert_eq!(stored.kind.target(), Some(id(5)));
    s.transport(TransportAction::Reset { cue: id(3) });
    start(&mut s, 3);
    states(&s, &[(5, RUNS), (12, IDLE)]);
    // Only a list with a number can be handed on.
    ok(
        &mut s,
        Command::SetCueListNumber {
            id: effects(),
            number: None,
        },
    );
    assert_eq!(
        problems(&s, 1),
        [CueProblem::NewTargetUnnumbered { target: new }]
    );
}

/// "A damaged file": a target that is nothing in the show opens with a warning and a broken cue.
#[test]
fn a_damaged_file() {
    let ws = with(vec![aimed(1, "start", id(777))], three());
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    let s = show(loaded.workspace);
    assert_eq!(state(&s, 1), CueState::Broken);
}

/// A property only a cue has is still not a list's: the target is the cue's field alone.
#[test]
fn a_cue_is_aimed_at_a_list_by_the_target_property() {
    let mut s = show(with(vec![aimed(1, "start", id(777))], three()));
    let target = Some(effects().as_target());
    ok(
        &mut s,
        Command::SetCueProperty {
            id: id(1),
            property: CueProperty::Target { value: target },
        },
    );
    assert_eq!(problems(&s, 1), []);
    undo(&mut s);
    assert_eq!(state(&s, 1), CueState::Broken);
}

/// A list armed or disarmed by a cue changes no cue, so what the engine knows of the cues' problems
/// is not worked out anew: in a big show that held up the next GO.
#[test]
fn arming_a_list_by_a_cue_rebuilds_nothing() {
    let main = vec![at(1, "disarm", effects()), at(2, "arm", effects())];
    let mut s = show(with(main, three()));
    s.run(BLOCK * 4);
    let checks = s.control().engine().problem_checks();
    for (n, armed) in [(1, false), (2, true)] {
        start(&mut s, n);
        s.run(BLOCK * 4);
        let list = (s.control().workspace().cue_lists.iter()).find(|l| l.id == effects());
        assert_eq!(list.unwrap().settings.armed, armed);
    }
    assert_eq!(s.control().engine().problem_checks(), checks);
}

/// A Start of a list whose playhead stands on a skipped cue starts nothing, and the log says no GO.
#[test]
fn a_start_that_meets_a_skipped_cue_is_not_logged_as_a_go() {
    let mut cues = three();
    (cues[0].armed, cues[0].skip_if_disarmed) = (false, true);
    let mut s = show(with(vec![at(1, "start", effects())], cues));
    s.run(BLOCK * 4);
    start(&mut s, 1);
    s.run(BLOCK * 4);
    assert_eq!(playhead(&s, effects()), Some(id(12)));
    assert_eq!(logged(&s, "GO on cue list"), 0);
    assert_eq!(
        logged(&s, "which is disarmed and skipped; nothing starts"),
        1
    );
}

/// `/{address}` over OSC with a list's id, or nothing, for the show as it is in the message's turn.
fn osc(address: &str, list: Option<CueListId>) -> Inbox {
    let (reply, _) = reply_channel();
    let id = |list: CueListId| rosc::OscType::String(list.0.to_string().to_uppercase());
    let here = openlab_engine::osc::Here {
        address: openlab_engine::osc::parse_address(address).unwrap().address,
        args: list.map(id).into_iter().collect(),
    };
    Inbox::OscHere {
        doc: DocId(0),
        id: RequestId(77),
        here: Box::new(here),
        input: openlab_engine::osc::OverrideSwitch::NetworkExternalInput,
        source: "a test".into(),
        answer: Default::default(),
        reply,
    }
}

fn active(s: &OfflineShow) -> Option<CueListId> {
    s.control().doc(DocId(0)).unwrap().snapshot().active_list
}

/// `/currentCueListID` right behind a GO that is still being worked out: the list it names stays the
/// active one, and the next GO is there. A panic between leaves it so too.
#[test]
fn a_list_made_current_behind_a_go_stays_so() {
    for panic in [false, true] {
        let children = (0..3_000).map(|k| long(10_000 + k)).collect();
        let main = vec![group(1, GroupMode::Timeline, children), long(2)];
        let mut ws = with(main, vec![long(11), long(12)]);
        ws.settings.panic_duration = 0.0;
        let mut s = show(ws);
        s.control_mut().handle(osc("/go", None));
        assert!(s.control().is_behind());
        s.control_mut()
            .handle(osc("/currentCueListID", Some(effects())));
        let before_its_turn = active(&s);
        if panic {
            s.transport(TransportAction::PANIC);
        }
        s.run(40 * BLOCK);
        assert_eq!(active(&s), Some(effects()), "panic: {panic}");
        assert_eq!(before_its_turn, Some(list_id()));
        s.control_mut().handle(osc("/go", None));
        s.run(4 * BLOCK);
        let first = if panic { IDLE } else { RUNS };
        states(&s, &[(1, first), (2, IDLE), (11, RUNS)]);
    }
}

/// The same while a round of starts that a wait began is worked out: nobody asked for that just now, so
/// the message is not held in line for it.
#[test]
fn a_list_made_current_in_a_round_of_starts_stays_so() {
    let third = CueListId(Uuid::from_u128(952));
    for current in [effects(), list_id()] {
        let mut ws = endless();
        let begins = after(at(5, "start", list_id()), 0.5);
        ws.cue_lists.last_mut().unwrap().cues = vec![begins];
        let mut s = show(ws);
        go_on(&mut s, third);
        assert!(!s.control().is_behind());
        // One call of the cue engine at a time, so the round is found half done.
        for _ in 0..1_000 {
            s.control_mut().tick();
            if s.control().is_behind() {
                break;
            }
            s.render_only(BLOCK);
        }
        assert!(s.control().is_behind(), "the round never came");
        s.arrive_together(vec![osc("/currentCueListID", Some(current))]);
        s.run(4 * BLOCK);
        assert!(!s.control().is_behind());
        assert_eq!(active(&s), Some(current));
    }
}
