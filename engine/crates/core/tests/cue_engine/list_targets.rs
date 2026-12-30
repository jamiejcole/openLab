// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Cues aimed at a cue list (`cue_engine/list_target.rs`): the bound on lists that start each
//! other, what the acting cue leaves out, and auditions. What each kind of cue does to a list is
//! tested through the engine binary (`openlab-engine`, `tests/control/list_targets.rs`).

use crate::common::*;
use openlab_core::*;

use ContinueMode::AutoContinue as AC;

fn main_list() -> CueId {
    list().as_target()
}

fn two() -> CueListId {
    list_id(2)
}

fn start_at(n: u128, target: CueId) -> Cue {
    cue(
        n,
        CueKind::Start {
            target: Some(target),
        },
    )
}

fn go_to(n: u128, target: CueId) -> Cue {
    cue(
        n,
        CueKind::GoTo {
            target: Some(target),
        },
    )
}

fn go_on(mut c: Cue) -> Cue {
    c.continue_mode = AC;
    c
}

fn with_second(first: Vec<Cue>, second: Vec<Cue>) -> Workspace {
    let mut ws = workspace(first);
    ws.settings.panic_duration = 1.0;
    let mut list = ws.cue_lists[0].clone();
    (list.id, list.name, list.cues) = (two(), "Two".into(), second);
    ws.cue_lists.push(list);
    ws
}

fn rig(ws: Workspace) -> Rig {
    Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap())
}

/// Two lists that start each other for ever with no waits, each putting the other's playhead back
/// first, and each with `idle` more cues.
fn round(idle: u128) -> Workspace {
    let lap = |n: u128, other: (CueId, u128)| {
        let mut cues = vec![go_on(go_to(n, id(other.1))), start_at(n + 1, other.0)];
        cues.extend((0..idle).map(|i| memo(n * 100_000 + i)));
        cues
    };
    with_second(lap(10, (two().as_target(), 20)), lap(20, (main_list(), 10)))
}

fn gos(rig: &Rig) -> usize {
    let acts = rig.engine.list_acts().iter();
    acts.filter(|a| matches!(a.came, ListActCame::Go { .. }))
        .count()
}

/// `input` at `now`, then the calls the binary makes while something waits; the most work of one call
/// and of all.
fn calls(rig: &mut Rig, now: SampleTime, input: Input) -> (Vec<Action>, usize, usize) {
    let mut out = rig.engine.handle(&rig.ws, input, now);
    let (mut most, mut all) = (rig.engine.last_work(), rig.engine.last_work());
    while rig.engine.is_behind() {
        out.extend(rig.engine.handle(&rig.ws, Input::Tick, now));
        most = most.max(rig.engine.last_work());
        all += rig.engine.last_work();
    }
    (out, most, all)
}

fn cuts(out: &[Action]) -> usize {
    let cut = |w: &&EngineWarning| matches!(w, EngineWarning::ChainLimit { .. });
    warnings(out).iter().filter(cut).count()
}

/// Lists that start each other for ever are cut, in the show and auditioned, however long they are;
/// the next sample has a GO again.
#[test]
fn lists_that_start_each_other_are_cut() {
    for idle in [0, 5_000] {
        for input in [
            Input::Go { list: list() },
            Input::AuditionGo { list: list() },
        ] {
            let mut rig = rig(round(idle));
            rig.engine.set_edit_cross_check(false);
            let (out, most, all) = calls(&mut rig, 0, input);
            assert_eq!(cuts(&out), 1);
            assert!(most < 2 * CALL_WORK && all < 2 * CHAIN_WORK, "{most} {all}");
            assert!(rig.engine.auditioning().next().is_none());
            assert_eq!(rig.engine.next_deadline(), None);
            // Cut, not put off.
            assert!(rig.tick(0).is_empty() && rig.tick(1).is_empty());
            rig.at(2, Input::ResetAll);
            assert_eq!(rig.playhead(), Some(id(10)));
            rig.engine.handle(&rig.ws, Input::Go { list: list() }, 3);
            let mut again = gos(&rig);
            while rig.engine.is_behind() {
                rig.engine.handle(&rig.ws, Input::Tick, 3);
                again += gos(&rig);
            }
            assert!(again > 1);
        }
    }
}

/// A Start auditioned whose pre-wait ends in the very call that stops everything: its GO, which
/// waits for the end of the auditions' part of the call, is made, and what it starts is stopped with the
/// rest.
#[test]
fn an_auditioned_start_of_a_list_due_with_a_stop_of_everything_is_stopped_with_it() {
    let mut waiting = start_at(10, two().as_target());
    waiting.pre_wait = 1.0;
    let ws = with_second(vec![waiting], vec![wait(20, 9.0), wait(21, 9.0)]);
    for (input, stops) in [
        (Input::Tick, false),
        (Input::PANIC, true),
        (Input::StopAll, true),
        (Input::HardStopAll, true),
        (Input::ResetAll, true),
        (Input::DeviceLost, true),
    ] {
        let mut rig = rig(ws.clone());
        rig.at(0, Input::AuditionStart { cue: id(10) });
        rig.at(1000, input.clone());
        rig.tick(1000);
        let started = rig.engine.audition_state(id(20)) == CueState::Running;
        assert_eq!(started, !stops, "{input:?}");
        let stands = if input == Input::ResetAll { 20 } else { 21 };
        assert_eq!(rig.engine.playhead(two()), Some(id(stands)), "{input:?}");
        // Nor does it come later.
        rig.tick(1001);
        let started = rig.engine.audition_state(id(20)) == CueState::Running;
        assert_eq!(started, !stops, "{input:?}");
    }
}

/// The show's start in that call has been made, and is stopped with the rest.
#[test]
fn a_start_of_a_list_due_as_everything_is_stopped_leaves_nothing_running() {
    let mut waiting = start_at(10, two().as_target());
    waiting.pre_wait = 1.0;
    let ws = with_second(vec![waiting], vec![wait(20, 9.0)]);
    for input in [Input::PANIC, Input::StopAll, Input::ResetAll] {
        let mut rig = rig(ws.clone());
        rig.go(0);
        rig.at(1000, input.clone());
        assert!(!rig.engine.has_active_cues(), "{input:?}");
        rig.tick(5000);
        assert!(!rig.engine.has_active_cues(), "{input:?}");
    }
}

/// Inside the lookahead window the cue starts on the Start's own sample, not at the call.
#[test]
fn a_list_is_started_on_the_sample_of_the_starts_action() {
    let mut waiting = start_at(10, two().as_target());
    waiting.pre_wait = 0.1;
    let ws = with_second(vec![waiting], vec![sound(20)]);
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 50, 1).unwrap());
    rig.go(0);
    assert_eq!(voice_starts(&rig.tick(80)), [(id(20), 100)]);
}

/// The acting cue leaves itself out only on its own: in a group that runs it goes with the group,
/// as one stopped by hand does; in one that does not, it is on its own.
#[test]
fn a_cue_inside_a_group_of_the_list_it_stops_goes_with_the_group_if_that_runs() {
    let stop = |n| {
        go_on(cue(
            n,
            CueKind::Stop {
                target: Some(main_list()),
            },
        ))
    };
    let children = vec![stop(11), wait(12, 9.0)];
    let mode = GroupMode::StartFirstAndGoToNext;
    let ws = workspace(vec![
        wait(1, 9.0),
        cue(
            10,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        ),
    ]);
    let mut by_group = rig(ws.clone());
    by_group.start(0, 1);
    by_group.start(0, 10);
    assert!(!by_group.engine.has_active_cues());
    let mut alone = rig(ws);
    alone.start(0, 1);
    alone.start(0, 11);
    assert_eq!(alone.state(1), CueState::Idle);
    assert_eq!(alone.state(12), CueState::Running);
}

/// The list's second trigger and its "stop others" leave the Start that caused them its continue, in
/// its own list and from another; the Start is no running cue of its own list.
#[test]
fn a_lists_options_leave_the_start_that_set_them_off_its_continue() {
    let options = |list: &mut CueList| {
        list.settings.second_trigger = SecondTrigger::Stop;
        list.settings.fade_and_stop_others.enabled = true;
        list.settings.fade_and_stop_others.duration = 0.0;
    };
    let mut start = go_on(start_at(10, two().as_target()));
    start.post_wait = 1.0;
    let first = vec![wait(1, 9.0), start, wait(11, 9.0)];
    let mut ws = with_second(first, vec![wait(20, 9.0)]);
    options(&mut ws.cue_lists[1]);
    let mut other = rig(ws);
    other.start(0, 1);
    other.start(0, 10);
    assert_eq!(other.state(1), CueState::Idle, "stopped");
    assert_eq!(other.state(20), CueState::Running);
    other.tick(1000);
    assert_eq!(other.state(11), CueState::Running);

    let mut own = workspace(vec![go_on(start_at(10, main_list())), wait(11, 9.0)]);
    options(&mut own.cue_lists[0]);
    let mut own = rig(own);
    // Nothing else runs: a GO.
    own.go(0);
    assert_eq!(own.state(11), CueState::Running);
}

/// An auditioned Stop or Fade of a list reaches the auditions in it, not what plays in the show, and
/// says so.
#[test]
fn an_auditioned_stop_or_fade_of_a_list_leaves_the_show_in_it_alone() {
    let mut down = fade(2);
    if let CueKind::Fade {
        target,
        stop_target_when_done,
        duration,
        ..
    } = &mut down
    {
        (*target, *stop_target_when_done) = (Some(two().as_target()), true);
        *duration = 1.0;
    }
    let stop = CueKind::Stop {
        target: Some(two().as_target()),
    };
    for kind in [stop, down] {
        let ws = with_second(vec![cue(10, kind)], vec![wait(20, 9.0), wait(21, 9.0)]);
        let mut rig = rig(ws);
        rig.start(0, 20);
        rig.at(0, Input::AuditionStart { cue: id(21) });
        let out = rig.at(100, Input::AuditionStart { cue: id(10) });
        let told = EngineWarning::AuditionInShow {
            cue: id(20),
            by: Some(id(10)),
        };
        assert!(warnings(&out).contains(&told), "{out:?}");
        rig.tick(2000);
        assert_eq!(rig.state(20), CueState::Running);
        assert_eq!(rig.engine.audition_state(id(21)), CueState::Idle);
    }
}

/// `n` cues that run in the second list, in a group there or not, and a cycle of `acts` with no
/// waits in the first.
fn cycle(acts: Vec<CueKind>, n: u128, grouped: bool) -> Rig {
    let mut cues: Vec<Cue> = (10..).zip(acts).map(|(i, k)| go_on(cue(i, k))).collect();
    cues.push(start_at(20, id(10)));
    let kids = (0..n).map(|i| sound(1000 + i)).collect();
    let second = if grouped {
        vec![cue(900, group(kids))]
    } else {
        kids
    };
    let mut rig = rig(with_second(cues, second));
    if grouped {
        rig.start(0, 900);
    } else {
        let start = |i| Input::Start { cue: id(1000 + i) };
        let inputs = (0..n).map(start).collect();
        rig.at(0, Input::Each { inputs });
    }
    rig
}

/// A cycle that acts on many cues ends once it has had its share of work and its cues have come round:
/// without that a Pause of 10,000 cues went on for half a minute. A stop by hand is carried out at that
/// very sample, and the next one starts cues again.
#[test]
fn a_cycle_that_acts_on_many_cues_is_cut_when_its_cues_come_round() {
    const N: u128 = 3000;
    for grouped in [false, true] {
        let target = Some(if grouped { id(900) } else { two().as_target() });
        let mut down = fade(2);
        down.set_target(target);
        if let CueKind::Fade { duration, .. } = &mut down {
            *duration = 0.0;
        }
        let pause = CueKind::Pause { target };
        let start = CueKind::Start { target };
        let load = CueKind::Load {
            target,
            load_to_time: 0.0,
        };
        let reset = CueKind::Reset {
            target,
            target_type: Default::default(),
            target_patch: None,
        };
        for acts in [
            vec![pause.clone()],
            vec![CueKind::Stop { target }],
            vec![reset],
            vec![load],
            vec![down],
            vec![pause, start],
        ] {
            let name = format!("{acts:?} grouped {grouped}");
            let mut rig = cycle(acts, N, grouped);
            rig.engine.set_edit_cross_check(false);
            let (out, most, all) = calls(&mut rig, 100, Input::Go { list: list() });
            assert_eq!(cuts(&out), 1, "{name}");
            // A call may end with one act begun within it.
            assert!(most < CALL_WORK + 4 * N as usize, "{name}: {most}");
            assert!(all < CHAIN_WORK + 40 * N as usize, "{name}: {all}");
            assert!(rig.tick(100).is_empty() && rig.tick(101).is_empty());
            rig.at(101, Input::StopAll);
            assert!(!rig.engine.has_active_cues(), "{name}");
            rig.at(101, Input::Start { cue: id(1000) });
            assert_eq!(rig.state(1000), CueState::Running, "{name}");
        }
    }
}

/// `groups` groups of `size` cues that run, and a cycle that pauses and starts each in turn.
fn groups_in_a_cycle(groups: u128, size: u128) -> Rig {
    let mut acts: Vec<Cue> = Vec::new();
    for g in 0..groups {
        let target = Some(id(100_000 + g));
        acts.push(go_on(cue(1000 + 2 * g, CueKind::Pause { target })));
        acts.push(go_on(cue(1001 + 2 * g, CueKind::Start { target })));
    }
    acts.push(start_at(5, id(1000)));
    let held = |g: u128| (0..size).map(move |i| wait(1_000_000 + g * 1000 + i, 9999.0));
    let held = (0..groups).map(|g| cue(100_000 + g, group(held(g).collect())));
    let mut rig = rig(with_second(acts, held.collect()));
    rig.engine.set_edit_cross_check(false);
    let inputs = (0..groups).map(|g| Input::Start {
        cue: id(100_000 + g),
    });
    let inputs = inputs.collect();
    rig.at(0, Input::Each { inputs });
    rig
}

/// Many groups in one cycle: no call does more than its share, and the cycle ends soon after its own.
#[test]
fn a_cycle_over_many_groups_is_bounded_in_each_call_and_in_all() {
    for (groups, size) in [(40, 48), (100, 100)] {
        let mut rig = groups_in_a_cycle(groups, size);
        let (out, most, all) = calls(&mut rig, 10, Input::Go { list: list() });
        assert!(cuts(&out) >= 1);
        assert!(most < CALL_WORK + 1000, "{most}");
        // Each cue has its first turns whatever they cost.
        let lap = (groups * size) as usize * 8;
        assert!(all < CHAIN_WORK + 5 * lap, "{all}");
    }
}

/// Main list: work for several calls, then `then`; the second list as given.
fn long_work(then: Vec<Cue>, second: Vec<Cue>) -> Rig {
    let big = Some(id(900));
    let mut acts = Vec::new();
    for n in 0..12 {
        acts.push(go_on(cue(500 + 2 * n, CueKind::Pause { target: big })));
        acts.push(go_on(start_at(501 + 2 * n, id(900))));
    }
    acts.extend(then);
    let mut ws = with_second(acts, second);
    let mut held = ws.cue_lists[0].clone();
    let many = (0..5000).map(|i| wait(10_000 + i, 9999.0)).collect();
    (held.id, held.cues) = (list_id(3), vec![cue(900, group(many))]);
    ws.cue_lists.push(held);
    let mut rig = rig(ws);
    rig.engine.set_edit_cross_check(false);
    rig.start(0, 900);
    rig
}

/// The GO that begins the long work, then `inputs` one call each while it goes on.
fn in_the_middle(rig: &mut Rig, inputs: Vec<Input>) {
    rig.engine.handle(&rig.ws, Input::Go { list: list() }, 10);
    for (now, input) in (11..).zip(inputs) {
        assert!(rig.engine.is_behind());
        rig.engine.handle(&rig.ws, input, now);
    }
}

/// GO on the second list.
fn go_two() -> Input {
    Input::Go { list: two() }
}

/// A GO given while a GoTo is still due starts the GoTo's target, as if all had been done at once;
/// until its turn the playhead and what stands by are as before.
#[test]
fn a_go_behind_a_go_to_that_is_due_starts_its_target() {
    let mut rig = long_work(vec![go_to(1, id(21))], vec![wait(20, 9.0), wait(21, 9.0)]);
    in_the_middle(&mut rig, vec![go_two()]);
    assert!(rig.engine.is_behind());
    assert_eq!(rig.engine.playhead(two()), Some(id(20)));
    assert_eq!(
        (rig.state(20), rig.state(21)),
        (CueState::Idle, CueState::Idle)
    );
    rig.tick(12);
    assert_eq!(
        (rig.state(20), rig.state(21)),
        (CueState::Idle, CueState::Running)
    );
}

/// What falls due after a press never comes before it, however long the press waits: the result is that
/// of doing each on its own sample.
#[test]
fn what_falls_due_after_a_press_never_overtakes_it() {
    let at_15 = |mut c: Cue| {
        c.pre_wait = 0.025;
        c
    };
    let stop = |n: u128| CueKind::Stop {
        target: Some(id(n)),
    };
    // Due at 25; the work of 10 is done long after.
    for (late, press, want) in [
        (
            cue(2, stop(20)),
            Input::Start { cue: id(20) },
            [false, false],
        ),
        (
            start_at(2, id(20)),
            Input::Stop {
                cue: id(20),
                fade_out: None,
            },
            [true, false],
        ),
        (go_to(2, id(21)), go_two(), [true, false]),
    ] {
        let mut rig = long_work(vec![memo(1)], vec![wait(20, 9.0), wait(21, 9.0)]);
        rig.ws.cue_lists[0].cues.push(at_15(late));
        rig.engine.model_changed();
        rig.start(0, 2);
        rig.engine.handle(&rig.ws, Input::Go { list: list() }, 1);
        rig.engine.handle(&rig.ws, press.clone(), 10);
        let mut now = 10;
        while rig.engine.is_behind() {
            now += 10;
            rig.engine.handle(&rig.ws, Input::Tick, now);
        }
        assert!(now > 40, "{now}");
        rig.tick(now + 100);
        let runs = [20, 21].map(|n| rig.state(n).is_active());
        assert_eq!(runs, want, "{press:?}");
    }
}

/// What stops or pauses a sound has its turn right after work for many calls that falls due with it, and
/// the engine says that it waits until then.
#[test]
fn a_stop_has_its_turn_right_after_what_falls_due_with_it() {
    let (cue_, fade_out) = (id(1000), None);
    for input in [
        Input::StopAll,
        Input::HardStopAll,
        Input::PANIC,
        Input::PauseAll,
        Input::ResetAll,
        Input::DeviceLost,
        Input::Stop {
            cue: cue_,
            fade_out,
        },
        Input::HardStop { cue: cue_ },
        Input::Pause { cue: cue_ },
        Input::PanicCue { cue: cue_ },
        Input::Reset { cue: cue_ },
        Input::Each {
            inputs: vec![Input::Stop {
                cue: cue_,
                fade_out,
            }],
        },
    ] {
        let mut rig = long_work(vec![memo(1)], vec![sound(1000)]);
        rig.ws.cue_lists[0].cues[0].pre_wait = 1.0;
        rig.engine.model_changed();
        rig.start(0, 1000);
        rig.engine.handle(&rig.ws, Input::Go { list: list() }, 0);
        // The work falls due on 1000.
        let silent = |a: &Action| matches!(a, Action::StopVoice { cue, .. } | Action::PauseVoice { cue, .. } if *cue == cue_);
        let mut out = rig.engine.handle(&rig.ws, input.clone(), 1005);
        while !out.iter().any(silent) && rig.engine.is_behind() {
            assert!(
                rig.engine.stops().0 > rig.engine.stops().1,
                "{input:?} {}",
                out.len()
            );
            out = rig.engine.handle(&rig.ws, Input::Tick, 1006);
        }
        assert!(out.iter().any(silent), "{input:?}");
        assert_eq!(rig.engine.stops_of_all(), 0, "{input:?}");
    }
}

/// A cue deleted at any point of work that takes many calls sounds no more once it is done.
#[test]
fn a_cue_deleted_while_something_waits_never_goes_on_sounding() {
    for at in 0..60 {
        let acts = (1..8).map(|n| go_on(memo(n))).collect();
        let mut rig = rig(with_second(acts, vec![sound(1000)]));
        rig.engine.set_call_work(2);
        rig.start(0, 1000);
        rig.engine.handle(&rig.ws, Input::Go { list: list() }, 10);
        for _ in 0..at {
            rig.engine.handle(&rig.ws, Input::Tick, 20);
        }
        rig.ws.cue_lists[1].cues.clear();
        rig.engine.model_changed();
        let mut out = rig.engine.handle(&rig.ws, Input::Tick, 20);
        while rig.engine.is_behind() {
            out.extend(rig.engine.handle(&rig.ws, Input::Tick, 20));
        }
        let stops = |a: &Action| matches!(a, Action::StopVoice { cue, .. } if *cue == id(1000));
        assert!(out.iter().any(stops), "deleted after {at} calls");
    }
}

/// A timed loop that asks for more than the computer does falls behind no further than a quarter of a
/// second: a GO beside it has its turn, and its cue starts.
#[test]
fn a_timed_loop_that_costs_too_much_holds_no_go_for_long() {
    let big = Some(id(900));
    let mut again = start_at(10, id(8));
    again.pre_wait = 0.001;
    let lap = vec![
        go_on(cue(8, CueKind::Pause { target: big })),
        go_on(start_at(9, id(900))),
        again,
    ];
    let mut rig = long_work(lap, vec![wait(20, 9.0)]);
    rig.engine.handle(&rig.ws, Input::Go { list: list() }, 10);
    // Each call takes 20 ms, and a lap more than one.
    let mut now = 10;
    for _ in 0..60 {
        now += 20;
        rig.engine.handle(&rig.ws, Input::Tick, now);
    }
    rig.engine.handle(&rig.ws, go_two(), now);
    let pressed = now;
    while !rig.state(20).is_active() {
        now += 20;
        rig.engine.handle(&rig.ws, Input::Tick, now);
        assert!(now - pressed < 1000, "still waiting");
    }
}

/// All that one GO starts starts on one sample, and every other sound ducks at once, though the work
/// takes many calls while the clock goes on; and working out ducks costs no more than the rest.
#[test]
fn what_one_go_starts_shares_a_sample_however_many_calls_it_takes() {
    for count in [64, 150, 1_000] {
        let sounds = (0..count).map(|i| {
            let mut c = sound(100 + i);
            c.duck_others.enabled = true;
            c
        });
        let mut rig = rig(with_second(
            vec![cue(1, group(sounds.collect()))],
            vec![wait(20, 9.0)],
        ));
        rig.engine.set_call_work(200);
        let mut out = rig.engine.handle(&rig.ws, Input::Go { list: list() }, 1000);
        let (mut calls, mut work) = (1, rig.engine.last_work());
        while rig.engine.is_behind() {
            let now = 1000 + 10 * calls;
            out.extend(rig.engine.handle(&rig.ws, Input::Tick, now));
            calls += 1;
            work += rig.engine.last_work();
        }
        let at: Vec<_> = (out.iter())
            .filter_map(|a| match a {
                Action::StartVoice { at, .. } | Action::DuckVoice { at, .. } => Some(*at),
                _ => None,
            })
            .collect();
        assert!(at.len() as u128 >= 2 * count - 1 && at.iter().all(|at| *at == 1000));
        assert!(
            calls > 1 && work < CALL_WORK,
            "{count}: {calls} calls, {work}"
        );
    }
}

/// An older Stop that is still due does not take what a later GO starts.
#[test]
fn a_go_behind_an_older_stop_that_is_due_plays() {
    let stop = CueKind::Stop {
        target: Some(two().as_target()),
    };
    let mut rig = long_work(vec![cue(1, stop)], vec![wait(20, 9.0), wait(21, 9.0)]);
    in_the_middle(&mut rig, vec![go_two()]);
    rig.tick(12);
    assert_eq!(rig.state(20), CueState::Running);
}

/// A GO by a person at another computer is theirs when its turn comes too.
#[test]
fn a_go_of_a_guest_that_waited_moves_the_playhead_as_theirs() {
    for (guest, by) in [(false, PlayheadMove::Operator), (true, PlayheadMove::Guest)] {
        let mut rig = long_work(vec![memo(1)], vec![wait(20, 9.0), wait(21, 9.0)]);
        in_the_middle(&mut rig, vec![]);
        rig.engine.set_guest(guest);
        rig.engine.handle(&rig.ws, go_two(), 11);
        rig.engine.set_guest(false);
        let mut moved = None;
        while rig.engine.is_behind() {
            rig.engine.handle(&rig.ws, Input::Tick, 12);
            moved = moved.or(rig.engine.playhead_move(two()));
        }
        assert_eq!(moved, Some(by));
    }
}

/// Two presses are two GOs, in order, and double-GO protection goes by when they were made.
#[test]
fn two_gos_that_wait_are_two_by_the_time_they_were_pressed() {
    for (interval, second) in [(0.0, CueState::Running), (0.5, CueState::Idle)] {
        let mut rig = long_work(vec![memo(1)], vec![wait(20, 9.0), wait(21, 9.0)]);
        in_the_middle(&mut rig, vec![]);
        rig.ws.settings.min_go_interval = interval;
        rig.engine.model_changed();
        rig.engine.handle(&rig.ws, go_two(), 1000);
        rig.engine.handle(&rig.ws, go_two(), 1400);
        assert!(rig.engine.is_behind());
        rig.tick(3000);
        assert_eq!((rig.state(20), rig.state(21)), (CueState::Running, second));
    }
}

/// What stops everything has its turn as soon as a cycle is cut: nothing of it is left, nor of a start
/// given before; one given after plays.
#[test]
fn stopping_everything_in_the_middle_of_a_cycle_leaves_nothing_queued() {
    for input in [
        Input::StopAll,
        Input::HardStopAll,
        Input::PANIC,
        Input::ResetAll,
        Input::DeviceLost,
    ] {
        let mut rig = groups_in_a_cycle(100, 100);
        rig.ws.settings.panic_duration = 0.0;
        rig.engine.model_changed();
        in_the_middle(
            &mut rig,
            vec![Input::Tick, Input::Start { cue: id(5) }, input.clone()],
        );
        // It has its turn once the cycle is cut.
        rig.tick(20);
        assert!(
            !rig.engine.is_behind() && !rig.engine.has_active_cues(),
            "{input:?}"
        );
        assert!(starts(&rig.tick(20)).is_empty(), "{input:?}");
        rig.at(21, Input::Start { cue: id(1_000_000) });
        assert_eq!(rig.state(1_000_000), CueState::Running, "{input:?}");
    }
}

/// Pause All loses nothing asked for before it: what a GO starts stands paused, and Resume All goes on
/// with it.
#[test]
fn pause_all_holds_what_is_due_and_resume_all_goes_on() {
    let mut rig = long_work(vec![wait(1, 9.0)], vec![wait(20, 9.0)]);
    in_the_middle(&mut rig, vec![go_two(), Input::PauseAll]);
    rig.tick(1000);
    assert_eq!(
        (rig.state(1), rig.state(20)),
        (CueState::Paused, CueState::Paused)
    );
    rig.at(2000, Input::ResumeAll);
    assert_eq!(
        (rig.state(1), rig.state(20)),
        (CueState::Running, CueState::Running)
    );
}

/// A stop of one cue stops what was asked for before it and what an older GO starts, and leaves a start
/// asked for after it.
#[test]
fn a_stop_of_a_cue_takes_what_was_asked_for_before_it_and_not_after() {
    let start = |n| Input::Start { cue: id(n) };
    let stop = |n| Input::Stop {
        cue: id(n),
        fade_out: None,
    };
    let second = || vec![wait(20, 9.0), wait(21, 9.0), wait(22, 9.0)];
    let mut rig = long_work(vec![memo(1)], second());
    rig.start(5, 22);
    in_the_middle(
        &mut rig,
        vec![start(21), go_two(), stop(21), stop(20), stop(22)],
    );
    rig.tick(30);
    for n in [20, 21, 22] {
        assert_eq!(rig.state(n), CueState::Idle, "{n}");
    }
    let mut rig = long_work(vec![memo(1)], second());
    in_the_middle(&mut rig, vec![stop(21), start(21)]);
    rig.tick(30);
    assert_eq!(rig.state(21), CueState::Running);
}

/// A show that is only big is never cut: four thousand cues in one GO all start.
#[test]
fn four_thousand_cues_in_one_go_all_start() {
    let cues = (0..4000).map(|n| wait(1000 + n, 9.0)).collect();
    let mut rig = rig(workspace(vec![cue(1, group(cues))]));
    rig.engine.set_edit_cross_check(false);
    let (out, most, _) = calls(&mut rig, 0, Input::Go { list: list() });
    assert_eq!(warnings(&out), []);
    assert_eq!(starts(&out).len(), 4001);
    assert!(most < 2 * CALL_WORK);
}

/// Nothing holds back a stop by hand at the sample a cycle was cut.
#[test]
fn a_stop_by_hand_is_carried_out_at_the_sample_a_cycle_was_cut() {
    let target = Some(two().as_target());
    for input in [
        Input::StopAll,
        Input::PANIC,
        Input::Stop {
            cue: id(900),
            fade_out: None,
        },
    ] {
        let mut rig = cycle(
            vec![CueKind::Pause { target }, CueKind::Start { target }],
            3000,
            true,
        );
        rig.go(100);
        rig.at(100, input.clone());
        assert_ne!(rig.state(900), CueState::Running, "{input:?}");
        // Paused when the cycle was cut, so a panic has nothing to fade.
        assert_eq!(rig.state(1000), CueState::Idle, "{input:?}");
    }
}

/// `lists` more lists of `each` sounds, all running, and `acts` in the main list.
fn sounding(acts: Vec<Cue>, lists: u128, each: u128) -> Rig {
    let mut ws = workspace(acts);
    for l in 0..lists {
        let mut list = ws.cue_lists[0].clone();
        list.id = list_id(100 + l);
        list.cues = (0..each).map(|i| sound(100_000 * (l + 1) + i)).collect();
        ws.cue_lists.push(list);
    }
    let all = |l: &CueList| l.cues.iter().map(|c| c.id).collect::<Vec<_>>();
    let cues: Vec<CueId> = ws.cue_lists.iter().skip(1).flat_map(all).collect();
    let mut rig = rig(ws);
    let inputs = cues.into_iter().map(|cue| Input::Start { cue }).collect();
    rig.at(0, Input::Each { inputs });
    rig
}

fn stop_of(n: u128, list: u128) -> Cue {
    let target = Some(list_id(100 + list).as_target());
    cue(n, CueKind::Stop { target })
}

/// Nothing comes round, so nothing is cut however much one GO does: 300 Stops at once, each of a list
/// of its own.
#[test]
fn three_hundred_stops_at_one_sample_leave_nothing_sounding() {
    let stops = (0..300).map(|n| stop_of(1000 + n, n)).collect();
    let mut rig = sounding(vec![cue(1, group(stops))], 300, 1);
    let out = rig.go(10);
    assert_eq!(warnings(&out), []);
    assert_eq!(voice_stops(&out).len(), 300);
    assert!(!rig.engine.has_active_cues());
}

/// A big stop takes nothing from the next one, nor from the cue after them.
#[test]
fn two_stops_of_big_lists_are_both_made_and_the_next_cue_starts() {
    for each in [3000, 5000] {
        let acts = vec![go_on(stop_of(1, 0)), go_on(stop_of(2, 1)), wait(3, 9.0)];
        let mut rig = sounding(acts, 2, each);
        let out = rig.go(10);
        assert_eq!(warnings(&out), []);
        assert_eq!(voice_stops(&out).len(), 2 * each as usize);
        assert_eq!(rig.state(3), CueState::Running);
    }
}

/// Nor is a GO on a list by a cue that has not had its turns, however many others there were: a
/// hundred Starts of one list start a hundred of its cues.
#[test]
fn a_hundred_starts_of_one_list_are_a_hundred_gos() {
    let starts = (0..100).map(|n| start_at(1000 + n, two().as_target()));
    let main = vec![cue(1, group(starts.collect()))];
    let mut rig = rig(with_second(
        main,
        (0..150).map(|n| wait(2000 + n, 9.0)).collect(),
    ));
    let out = rig.go(0);
    assert_eq!(warnings(&out), []);
    assert_eq!(gos(&rig), 100);
    assert_eq!(rig.state(2099), CueState::Running);
    assert_eq!(rig.engine.playhead(two()), Some(id(2100)));
}

/// A cue that changes, is acted on and changes again is seen by the next act too.
#[test]
fn a_second_act_sees_a_change_right_after_the_first() {
    let mut rig = rig(workspace(vec![cue(1, group(vec![sound(2)]))]));
    let load = Input::Load {
        cue: id(2),
        time: 0.0,
    };
    let reset = Input::Reset { cue: id(1) };
    let inputs = vec![reset.clone(), load.clone(), reset.clone(), load, reset];
    rig.at(0, Input::Each { inputs });
    assert_eq!(rig.state(2), CueState::Idle);
}

/// An act on a group once more, after more has changed in other groups than there are cues in it,
/// reaches what began again inside since, and that alone, groups before their cues.
#[test]
fn an_act_on_a_group_again_after_acts_on_many_others_finds_what_began_in_it() {
    let nested = cue(3, group(vec![sound(4), sound(5)]));
    let mut cues = vec![cue(1, group(vec![sound(2), nested, sound(6)]))];
    cues.extend((1..=20).map(|g| {
        let inside = (1..=5).map(|i| sound(100 * g + i)).collect();
        cue(100 * g, group(inside))
    }));
    let all: Vec<CueId> = (workspace(cues.clone()).cues())
        .filter(|c| c.children().is_empty())
        .map(|c| c.id)
        .collect();
    let mut rig = rig(workspace(cues));
    let inputs = all.iter().map(|cue| Input::Start { cue: *cue }).collect();
    rig.at(0, Input::Each { inputs });
    let pause = |n| Input::Pause { cue: id(n) };
    let resume = |n| Input::Resume { cue: id(n) };
    let mut inputs = vec![pause(1)];
    inputs.extend((1..=20).map(|g| pause(100 * g)));
    inputs.push(resume(3));
    inputs.extend((1..=20).map(|g| resume(100 * g)));
    inputs.push(pause(1));
    let out = rig.at(10, Input::Each { inputs });
    let paused: Vec<CueId> = (out.iter())
        .filter_map(|a| match a {
            Action::PauseVoice { cue, .. } => Some(*cue),
            _ => None,
        })
        .collect();
    assert_eq!(paused[..4], [id(2), id(4), id(5), id(6)]);
    assert_eq!(
        paused[104..],
        [id(4), id(5)],
        "the second pause of the group"
    );
    for cue in &all {
        let inside = cue.0.as_u128() < 100;
        assert_eq!(rig.engine.is_paused(*cue), inside, "{cue}");
    }
}

/// What changed in one call is not counted in the next: a second pause of a group there reaches the cue
/// that went on between the two, however much more the call before it changed in another group.
#[test]
fn an_act_on_a_group_again_goes_by_the_changes_of_its_own_call() {
    let groups = vec![cue(1, group(vec![sound(2)])), cue(3, group(vec![sound(4)]))];
    let mut rig = rig(workspace(groups));
    rig.start(0, 2);
    rig.start(0, 4);
    let pause = |n| Input::Pause { cue: id(n) };
    let resume = |n| Input::Resume { cue: id(n) };
    let inputs = (0..20).flat_map(|_| [pause(1), resume(1)]).collect();
    rig.at(10, Input::Each { inputs });
    let inputs = vec![pause(3), resume(3), pause(3)];
    rig.at(20, Input::Each { inputs });
    assert!(rig.engine.is_paused(id(4)));
    assert!(!rig.engine.is_paused(id(2)));
}

/// A stop that does nothing, disarmed or broken, does not keep a cycle going: it is no stop to be made.
#[test]
fn a_disarmed_or_broken_stop_does_not_hold_a_cycle_open() {
    for broken in [false, true] {
        let mut stop = go_on(cue(
            11,
            CueKind::Stop {
                target: Some(two().as_target()),
            },
        ));
        stop.armed = broken;
        let mut others = go_on(cue(12, CueKind::Stop { target: None }));
        others.armed = broken;
        others.fade_and_stop_others.enabled = true;
        let close = start_at(13, id(11));
        let mut rig = rig(with_second(vec![stop, others, close], vec![sound(30)]));
        rig.start(0, 30);
        let out = rig.start(10, 11);
        // The armed one stops the sound; either way the cycle is over with the call.
        assert_eq!(rig.state(30) == CueState::Idle, broken);
        assert!(out.len() < 2 * CHAIN_WORK);
        assert!(!rig.engine.is_due(10));
        assert_ne!(warnings(&out), []);
    }
}

/// Cues that several others share have all the turns they are given where a turn costs little: `n`
/// Starts in a chain, each of one relative Fade of no length, or of one Stop whose GO follows it.
#[test]
fn a_cue_shared_by_a_long_chain_of_starts_has_every_turn() {
    for n in [8u128, 100, 250] {
        let chain = |target| (0..n).map(move |i| go_on(start_at(1000 + i, id(target))));
        let mut down = fade(2);
        down.set_target(Some(two().as_target()));
        if let CueKind::Fade {
            duration,
            stop_target_when_done,
            levels,
            ..
        } = &mut down
        {
            (*duration, *stop_target_when_done) = (0.0, false);
            levels.master_db = Some(-0.1);
        }
        let main = chain(1).chain([memo(2), cue(1, down)]).collect();
        let mut faded = rig(with_second(main, vec![sound(30), sound(31)]));
        faded.start(0, 30);
        let out = faded.go(10);
        assert_eq!(warnings(&out), [], "{n}");
        let ramps = out.iter().filter(|a| matches!(a, Action::Ramp { .. }));
        assert_eq!(ramps.count() as u128, n);

        let stop = go_on(cue(
            1,
            CueKind::Stop {
                target: Some(two().as_target()),
            },
        ));
        let then = [memo(2), stop, start_at(3, two().as_target())];
        let sounds = (0..n + 1).map(|i| sound(3000 + i)).collect();
        let mut gone = rig(with_second(chain(1).chain(then).collect(), sounds));
        let out = gone.go(10);
        assert_eq!(warnings(&out), [], "{n}");
        assert_eq!(
            starts(&out).iter().filter(|(c, _)| *c >= id(3000)).count() as u128,
            n
        );
        assert_eq!(gone.engine.playhead(two()), Some(id(3000 + n)));
    }
}

/// Acts of several kinds at one sample are all carried out: 40 lists stopped and 40 groups
/// paused by one GO, 200 cues running.
#[test]
fn many_acts_at_one_sample_are_all_carried_out() {
    let lists: Vec<CueListId> = (100..140).map(list_id).collect();
    let mut acts: Vec<Cue> = Vec::new();
    for (i, list) in (0u128..).zip(&lists) {
        let stop = CueKind::Stop {
            target: Some(list.as_target()),
        };
        let pause = CueKind::Pause {
            target: Some(id(3000 + i)),
        };
        acts.extend([go_on(cue(100 + i, stop)), go_on(cue(200 + i, pause))]);
    }
    acts.push(memo(99));
    let groups = (0..40u128).map(|i| cue(3000 + i, group(vec![wait(4000 + i, 9.0)])));
    let mut ws = with_second(acts, groups.collect());
    for (i, list) in (0u128..).zip(&lists) {
        let mut l = ws.cue_lists[1].clone();
        let cues = (0..4).map(|k| wait(5000 + i * 10 + k, 9.0)).collect();
        (l.id, l.cues) = (*list, cues);
        ws.cue_lists.push(l);
    }
    let mut rig = rig(ws);
    let running: Vec<CueId> = (rig.ws.cue_lists.iter().skip(1))
        .flat_map(|l| l.cues.iter().map(|c| c.id))
        .collect();
    let start = |cue| Input::Start { cue };
    let inputs = running.iter().copied().map(start).collect();
    rig.at(0, Input::Each { inputs });
    let out = rig.go(10);
    assert_eq!(warnings(&out), []);
    for i in 0..40 {
        assert_eq!(rig.state(4000 + i), CueState::Paused);
        assert_eq!(rig.state(5000 + i * 10), CueState::Idle);
    }
}

/// A cycle is cut where it starts something, never where it still stops something: whatever it
/// started last is stopped, however it is laid out.
#[test]
fn a_cycle_is_never_cut_with_what_it_stops_still_playing() {
    let whole = || Some(two().as_target());
    let sounds = || (0..3).map(|i| sound(30 + i)).collect::<Vec<_>>();
    let again = || go_on(start_at(10, id(30)));
    let mut others = go_on(memo(11));
    others.fade_and_stop_others.enabled = true;
    others.fade_and_stop_others.scope = OthersScope::All;
    others.fade_and_stop_others.duration = 0.0;
    let mut down = fade(2);
    down.set_target(whole());
    if let CueKind::Fade {
        duration,
        stop_target_when_done,
        ..
    } = &mut down
    {
        (*duration, *stop_target_when_done) = (0.0, true);
    }
    let mut down = cue(11, down);
    down.continue_mode = ContinueMode::AutoFollow;
    let stop = go_on(cue(11, CueKind::Stop { target: whole() }));
    for silence in [stop, down, others] {
        let name = silence.display_name().to_string();
        // The start of the sound first, and the stop first.
        for (first, then) in [(again(), silence.clone()), (silence.clone(), again())] {
            let close = start_at(12, first.id);
            let mut rig = rig(with_second(vec![first, then, close], sounds()));
            let out = rig.go(0);
            assert_eq!(rig.state(30), CueState::Idle, "{name}: {out:?}");
            assert_ne!(warnings(&out), [], "{name}");
        }
    }
}

/// A cue started by several others at one moment has all its turns, and one that acts for the first
/// time beside a cycle is not cut with it.
#[test]
fn only_what_comes_round_is_cut() {
    let whole = Some(two().as_target());
    let pause = go_on(cue(10, CueKind::Pause { target: whole }));
    let cycle = cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::StartFirstAndGoToNext,
            children: vec![pause, start_at(11, id(10))],
        },
    );
    let reset = CueKind::Reset {
        target: whole,
        target_type: Default::default(),
        target_patch: None,
    };
    let after = cue(20, reset);
    let both = cue(2, group(vec![cycle, after, wait(21, 9.0)]));
    let mut rig = rig(with_second(vec![both], vec![sound(30), sound(31)]));
    rig.start(0, 30);
    rig.start(0, 31);
    let out = rig.go(10);
    assert_eq!(warnings(&out).len(), 1, "the cycle: {out:?}");
    assert_eq!(
        (rig.state(30), rig.state(31)),
        (CueState::Idle, CueState::Idle)
    );
    assert_eq!(rig.state(21), CueState::Running);
}

/// Pause All in the call an auditioned Start falls due pauses what it starts, by way of a list as well
/// as named; Resume All goes on with it.
#[test]
fn pause_all_reaches_what_an_auditioned_start_of_a_list_starts_in_that_call() {
    for target in [id(20), two().as_target()] {
        let mut waiting = start_at(10, target);
        waiting.pre_wait = 1.0;
        let mut rig = rig(with_second(
            vec![waiting],
            vec![cue(20, group(vec![wait(22, 9.0)]))],
        ));
        rig.at(0, Input::AuditionStart { cue: id(10) });
        rig.at(1000, Input::PauseAll);
        for n in [20, 22] {
            assert_eq!(
                rig.engine.audition_state(id(n)),
                CueState::Paused,
                "{target:?}"
            );
        }
        rig.tick(2000);
        assert_eq!(rig.engine.audition_state(id(20)), CueState::Paused);
        rig.at(3000, Input::ResumeAll);
        assert_eq!(rig.engine.audition_state(id(20)), CueState::Running);
        rig.tick(12_000);
        assert!(!rig.engine.has_active_cues(), "{target:?}");
    }
}

/// A GO that finds a skipped cue at the playhead moves on from it and starts nothing, and is told as
/// that, in the show and auditioned.
#[test]
fn a_start_of_a_list_that_stands_on_a_skipped_cue_is_told_as_no_go() {
    let mut skipped = wait(20, 9.0);
    (skipped.armed, skipped.skip_if_disarmed) = (false, true);
    let ws = with_second(
        vec![start_at(10, two().as_target())],
        vec![skipped, wait(21, 9.0)],
    );
    for (input, audition) in [
        (Input::Start { cue: id(10) }, false),
        (Input::AuditionStart { cue: id(10) }, true),
    ] {
        let mut rig = rig(ws.clone());
        rig.at(0, input);
        let came: Vec<_> = rig.engine.list_acts().iter().map(|a| a.came).collect();
        assert_eq!(
            came,
            [ListActCame::Skipped {
                cue: id(20),
                audition
            }]
        );
        assert!(!rig.engine.has_active_cues());
        assert_eq!(rig.engine.playhead(two()), Some(id(21)));
    }
}

/// A GO on the main list worked out over many calls, and in the middle of it sounds 1000 and 1001 and
/// group 1002 of 1003 and 1004, all at rest but `playing`.
fn busy_beside(playing: Option<u128>) -> Rig {
    let acts = (1..100).map(|n| go_on(memo(n))).collect();
    let sounds = vec![
        sound(1000),
        sound(1001),
        cue(1002, group(vec![sound(1003), sound(1004)])),
    ];
    let mut rig = rig(with_second(acts, sounds));
    rig.ws.settings.panic_duration = 0.0;
    rig.engine.model_changed();
    if let Some(n) = playing {
        rig.start(0, n);
    }
    rig.engine.set_call_work(2);
    in_the_middle(&mut rig, vec![]);
    rig
}

fn busy_with_sounds() -> Rig {
    busy_beside(None)
}

/// Hands over `inputs`, one call each, and then all that waits; what was done.
fn all_of(rig: &mut Rig, inputs: &[Input]) -> Vec<Action> {
    let mut out = Vec::new();
    for input in inputs {
        assert!(rig.engine.is_behind(), "{input:?} would not wait");
        out.extend(rig.engine.handle(&rig.ws, input.clone(), 11));
    }
    while rig.engine.is_behind() {
        out.extend(rig.engine.handle(&rig.ws, Input::Tick, 12));
    }
    out
}

fn is_told_to_begin(out: &[Action], n: u128) -> bool {
    out.iter().any(|a| match a {
        Action::Audition { action, .. } => is_told_to_begin(std::slice::from_ref(action), n),
        Action::StartVoice { cue, .. }
        | Action::ResumeVoice { cue, .. }
        | Action::PreviewStart { cue, .. } => *cue == id(n),
        _ => false,
    })
}

/// Whether a voice of `n` begins in `out` and is not stopped or paused in it: what is handed out together
/// is carried out on one sample.
fn is_heard(out: &[Action], n: u128) -> bool {
    let plain = |a: &Action| match a {
        Action::Audition { action, .. } => (**action).clone(),
        a => a.clone(),
    };
    let out: Vec<Action> = out.iter().map(plain).collect();
    let ends = |of: RunId| {
        out.iter().any(|a| match a {
            Action::StopVoice { run, .. }
            | Action::PauseVoice { run, .. }
            | Action::PreviewStop { run, .. } => *run == of,
            _ => false,
        })
    };
    out.iter().any(|a| match *a {
        Action::StartVoice { cue, run, .. }
        | Action::ResumeVoice { cue, run, .. }
        | Action::PreviewStart { cue, run, .. } => cue == id(n) && !ends(run),
        _ => false,
    })
}

/// The inputs that stop cue `n`.
fn stops_of(n: u128) -> [Input; 6] {
    let cue = id(n);
    let fade_out = None;
    [
        Input::Stop { cue, fade_out },
        Input::Stop {
            cue,
            fade_out: Some(no_fade()),
        },
        Input::HardStop { cue },
        Input::PanicCue { cue },
        Input::PanicCueInBatch { cue },
        Input::Reset { cue },
    ]
}

/// What is asked for before a stop of a preview and is no preview has its turn: the cue plays in the
/// show, though it was previewed and that is stopped. The preview asked for before it does not begin.
#[test]
fn a_stop_of_a_preview_takes_no_start_of_the_show_with_it() {
    let (it, other) = (id(1000), id(1001));
    for stopped in [Some(it), None] {
        let stop = Input::StopPreview { cue: stopped };
        let mut rig = busy_with_sounds();
        let out = all_of(&mut rig, &[Input::Start { cue: it }, stop.clone()]);
        assert!(is_told_to_begin(&out, 1000), "{stop:?}");
        assert_eq!(rig.state(1000), CueState::Running, "{stop:?}");

        let mut rig = busy_with_sounds();
        all_of(&mut rig, &[Input::AuditionStart { cue: it }, stop.clone()]);
        assert!(rig.engine.is_auditioning(it), "{stop:?}");

        for preview in [
            Input::Preview { cue: it },
            Input::AuditionPreview { cue: it },
        ] {
            let mut rig = busy_with_sounds();
            let out = all_of(&mut rig, &[preview.clone(), stop.clone()]);
            assert!(!is_heard(&out, 1000), "{preview:?} {stop:?}");
            // Another cue's goes on.
            let mut rig = busy_with_sounds();
            let out = all_of(&mut rig, &[Input::Preview { cue: other }, stop.clone()]);
            assert_eq!(is_heard(&out, 1001), stopped.is_some());
            // And one asked for after it.
            let mut rig = busy_with_sounds();
            let out = all_of(&mut rig, &[stop.clone(), preview]);
            assert!(is_told_to_begin(&out, 1000));
        }
    }
}

/// A cue stopped out of a group's preview that waits is stopped, and the rest of it plays.
#[test]
fn a_stop_of_one_cue_of_a_previewed_group_that_waits_stops_that_one() {
    let mut rig = busy_with_sounds();
    let stop = Input::StopPreview {
        cue: Some(id(1003)),
    };
    all_of(&mut rig, &[Input::Preview { cue: id(1002) }, stop]);
    let previewed = [1003, 1004].map(|n| rig.engine.is_previewing(id(n)));
    assert_eq!(previewed, [false, true]);
}

/// A stop of a cue, which leaves its preview alone, leaves one that waits alone too.
#[test]
fn a_stop_of_a_cue_takes_no_preview_with_it() {
    for stop in stops_of(1000)
        .into_iter()
        .chain([Input::Pause { cue: id(1000) }])
    {
        let mut rig = busy_with_sounds();
        all_of(&mut rig, &[Input::Preview { cue: id(1000) }, stop.clone()]);
        assert!(rig.engine.is_previewing(id(1000)), "{stop:?}");
    }
}

/// A start of a cue, or of one inside it, that waits as the cue is stopped is never heard, whoever
/// asked for it; one asked for after the stop is, and so is that of a cue beside it or around it.
#[test]
fn a_stop_of_a_cue_takes_the_starts_that_wait_of_it_and_what_is_in_it() {
    let start = |n| Input::Start { cue: id(n) };
    let for_the_show = |n| Input::InShow(Box::new(start(n)));
    let audition = |n| Input::AuditionStart { cue: id(n) };
    for of in [1000, 1002] {
        let sounds: &[u128] = if of == 1000 { &[1000] } else { &[1003, 1004] };
        for stop in stops_of(of) {
            for begin in [&start as &dyn Fn(u128) -> Input, &for_the_show, &audition] {
                for asked in sounds.iter().copied().chain([of]) {
                    let what = format!("{:?} {stop:?}", begin(asked));
                    let mut rig = busy_with_sounds();
                    let out = all_of(&mut rig, &[begin(asked), stop.clone()]);
                    for n in sounds {
                        assert!(!is_heard(&out, *n), "{what}: {n} is heard");
                        assert!(!rig.state(*n).is_active(), "{what}");
                    }
                    let mut rig = busy_with_sounds();
                    let out = all_of(&mut rig, &[stop.clone(), begin(asked)]);
                    let heard = sounds.iter().any(|n| is_told_to_begin(&out, *n));
                    assert!(heard, "{what}: asked for after the stop");
                }
                let mut rig = busy_with_sounds();
                let out = all_of(&mut rig, &[begin(1001), stop.clone()]);
                assert!(is_told_to_begin(&out, 1001), "{stop:?}: a cue beside it");
            }
        }
    }
    // The group plays on without the child that was stopped.
    for stop in stops_of(1003) {
        let mut rig = busy_with_sounds();
        all_of(&mut rig, &[start(1002), stop.clone()]);
        let runs = [1003, 1004].map(|n| rig.state(n).is_active());
        assert_eq!(runs, [false, true], "{stop:?}");
    }
}

/// A stop of the show alone, as incoming timecode gives, leaves an audition's start.
#[test]
fn a_stop_in_the_show_takes_no_start_of_an_audition_with_it() {
    let audition = Input::AuditionStart { cue: id(1000) };
    for stop in stops_of(1000).into_iter().chain([
        Input::Pause { cue: id(1000) },
        Input::StopAll,
        Input::PANIC,
    ]) {
        let stop = Input::InShow(Box::new(stop));
        let mut rig = busy_with_sounds();
        all_of(&mut rig, &[audition.clone(), stop.clone()]);
        assert!(rig.engine.is_auditioning(id(1000)), "{stop:?}");
    }
}

/// Nothing asked for before a pause is lost: a start stands paused, unheard, a load stands, and the
/// release of a key held to play a cue stops it.
#[test]
fn a_pause_loses_nothing_asked_for_before_it() {
    let it = id(1000);
    for pause in [Input::Pause { cue: it }, Input::PauseAll] {
        let mut rig = busy_with_sounds();
        all_of(
            &mut rig,
            &[Input::Load { cue: it, time: 1.0 }, pause.clone()],
        );
        assert_eq!(rig.state(1000), CueState::Loaded, "{pause:?}");

        let mut rig = busy_with_sounds();
        let out = all_of(&mut rig, &[Input::Start { cue: it }, pause.clone()]);
        assert!(!is_heard(&out, 1000), "{pause:?}");
        assert_eq!(rig.state(1000), CueState::Paused, "{pause:?}");

        let mut rig = busy_beside(Some(1000));
        let held = &mut rig.ws.cue_lists[1].cues[0];
        (held.second_trigger, held.second_trigger_on_release) = (SecondTrigger::HardStop, true);
        rig.engine.model_changed();
        all_of(
            &mut rig,
            &[Input::TriggerReleased { cue: it }, pause.clone()],
        );
        assert_eq!(rig.state(1000), CueState::Idle, "{pause:?}");
    }
    // Resumed and paused again before the resume had its turn: not heard in between.
    let mut rig = busy_beside(Some(1000));
    rig.engine.handle(&rig.ws, Input::Pause { cue: it }, 11);
    let pause = Input::Pause { cue: it };
    let out = all_of(&mut rig, &[Input::Resume { cue: it }, pause]);
    assert!(!is_heard(&out, 1000));
    assert_eq!(rig.state(1000), CueState::Paused);
}

/// A cue stopped dead in a batch with a Panic is cut, though the others fade out.
#[test]
fn a_stop_in_a_batch_with_a_panic_is_heard_as_a_stop() {
    let mut rig = busy_beside(Some(1000));
    rig.ws.settings.panic_duration = 1.0;
    rig.engine.model_changed();
    let stop = Input::HardStop { cue: id(1000) };
    let inputs = vec![stop, Input::PANIC];
    let out = all_of(&mut rig, &[Input::Each { inputs }]);
    let fade = voice_stops(&out).iter().map(|s| (s.0, s.2)).next();
    assert_eq!(fade, Some((id(1000), None)));
}

/// A sound that one GO starts and, by its next cue, fades out at the same moment is heard, also while a stop
/// of another cue waits.
#[test]
fn a_sound_started_and_faded_out_by_one_go_is_heard() {
    let first = go_on(sound(1000));
    let mut next = sound(1001);
    next.fade_and_stop_others.enabled = true;
    let work = (1..100).map(|n| go_on(memo(n))).collect();
    let ws = with_second(work, vec![first, next, sound(1002)]);
    let heard = |out: &[Action]| {
        assert!(is_told_to_begin(out, 1000));
        let fades = voice_stops(out)
            .iter()
            .any(|s| s.0 == id(1000) && s.2.is_some());
        assert!(fades, "it fades out");
    };
    let mut alone = rig(ws.clone());
    alone.tick(10);
    heard(&alone.engine.handle(&alone.ws, go_two(), 11));

    let mut behind = rig(ws);
    behind.engine.set_call_work(2);
    in_the_middle(&mut behind, vec![]);
    let stop = Input::HardStop { cue: id(1002) };
    heard(&all_of(&mut behind, &[go_two(), stop]));
}

/// Reset All between the two ends of one event leaves none open: a cue it had started starts again.
#[test]
fn a_reset_of_everything_in_the_middle_of_an_event_leaves_no_event_open() {
    let start = Input::Start { cue: id(1000) };
    let mut rig = busy_with_sounds();
    let event = [
        Input::EventBegins,
        start.clone(),
        Input::Go { list: list() },
    ];
    for input in event {
        rig.engine.handle(&rig.ws, input, 11);
    }
    // The start is carried out, the end of the event waits.
    while !rig.state(1000).is_active() {
        rig.engine.handle(&rig.ws, Input::Tick, 12);
    }
    all_of(&mut rig, &[Input::EventEnds, Input::ResetAll]);
    rig.engine.handle(&rig.ws, Input::Go { list: list() }, 1013);
    all_of(&mut rig, &[start]);
    assert_eq!(rig.state(1000), CueState::Running);
}
