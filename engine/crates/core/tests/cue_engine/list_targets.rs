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

/// The lists one sample starts are few however many cues the show has: with the cue limit alone, a
/// show of 10,000 cues would read its lists 10,000 times over. The next sample has a GO again.
#[test]
fn lists_that_start_each_other_are_cut_after_a_number_of_starts_that_no_show_size_raises() {
    for idle in [0, 5_000] {
        let mut rig = rig(round(idle));
        let out = rig.go(0);
        // A small show's own limit on cues comes first.
        let most = LIST_MARGIN + 2;
        assert!(gos(&rig) <= most && (idle == 0 || gos(&rig) == most));
        let cut = warnings(&out);
        assert!(
            cut.iter()
                .any(|w| matches!(w, EngineWarning::ChainLimit { .. })),
            "{cut:?}"
        );
        assert_eq!(rig.engine.next_deadline(), None);
        // Cut, not put off.
        assert!(rig.tick(0).is_empty() && rig.tick(1).is_empty());
        rig.at(2, Input::ResetAll);
        assert_eq!(rig.playhead(), Some(id(10)));
        rig.go(3);
        assert!(gos(&rig) > 1, "the next sample has a share of its own");
    }
}

/// The same auditioned, where each GO asks the show for its playhead.
#[test]
fn auditioned_lists_that_start_each_other_are_cut_as_the_shows_are() {
    let mut rig = rig(round(5_000));
    rig.at(0, Input::AuditionGo { list: list() });
    assert_eq!(gos(&rig), LIST_MARGIN + 2);
    assert!(rig.engine.auditioning().next().is_none());
    // The show's own share of the sample is untouched.
    rig.set_playhead(0, 10);
    rig.at(0, Input::Go { list: list() });
    assert_eq!(gos(&rig), LIST_MARGIN + 2);
}

/// A Start auditioned whose pre-wait ends in the very call that stops everything: its GO, which
/// waits for the end of the auditions' part of the call, is dropped.
#[test]
fn an_auditioned_start_of_a_list_that_waits_its_turn_is_dropped_by_whatever_stops_everything() {
    let mut waiting = start_at(10, two().as_target());
    waiting.pre_wait = 1.0;
    let ws = with_second(vec![waiting], vec![wait(20, 9.0), wait(21, 9.0)]);
    for (input, stops) in [
        (Input::Tick, false),
        (Input::Panic, true),
        (Input::StopAll, true),
        (Input::HardStopAll, true),
        (Input::ResetAll, true),
        (Input::DeviceLost, true),
    ] {
        let mut rig = rig(ws.clone());
        rig.at(0, Input::AuditionStart { cue: id(10) });
        rig.at(1000, input.clone());
        let started = rig.engine.audition_state(id(20)) == CueState::Running;
        assert_eq!(started, !stops, "{input:?}");
        let stands = if stops { 20 } else { 21 };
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
    for input in [Input::Panic, Input::StopAll, Input::ResetAll] {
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
        cue(10, CueKind::Group { mode, children }),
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

/// A cycle that acts on many cues ends once its cues have come round a few times: the cue limit alone
/// let a Pause of 10,000 cues run half a minute. It is told once, a stop by hand is carried out at that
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
            let out = rig.go(100);
            let cuts = |out: &[Action]| {
                let cut = |w: &&EngineWarning| matches!(w, EngineWarning::ChainLimit { .. });
                warnings(out).iter().filter(cut).count()
            };
            assert_eq!(cuts(&out), 1, "{name}");
            // The Start that closes the cycle has had its turns and no more.
            let laps = (starts(&out).iter())
                .filter(|(cue, _)| *cue == id(20))
                .count();
            // Three thousand cues touched: four turns.
            let most = 4;
            assert!((most - 1..=most).contains(&laps), "{name}: {laps}");
            assert!(rig.tick(100).is_empty() && rig.tick(101).is_empty());
            rig.at(101, Input::StopAll);
            assert!(!rig.engine.has_active_cues(), "{name}");
            rig.at(101, Input::Start { cue: id(1000) });
            assert_eq!(rig.state(1000), CueState::Running, "{name}");
        }
    }
}

/// Nothing holds back a stop by hand at the sample a cycle was cut.
#[test]
fn a_stop_by_hand_is_carried_out_at_the_sample_a_cycle_was_cut() {
    let target = Some(two().as_target());
    for input in [
        Input::StopAll,
        Input::Panic,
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
        assert!(out.len() < 10 * CHAIN_MARGIN);
        assert!(!rig.engine.is_due(10));
        assert_ne!(warnings(&out), []);
    }
}

/// Cues that several others share have all the turns they are given where a turn costs little: `n`
/// Starts in a chain, each of one relative Fade of no length, or of one Stop whose GO follows it.
#[test]
fn a_cue_shared_by_a_long_chain_of_starts_has_every_turn() {
    for n in [8u128, 100] {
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
        assert_eq!(gos(&gone) as u128, n);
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
            assert_eq!(warnings(&out).len(), 1, "{name}");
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
    for input in [
        Input::Start { cue: id(10) },
        Input::AuditionStart { cue: id(10) },
    ] {
        let mut rig = rig(ws.clone());
        rig.at(0, input);
        let came: Vec<_> = rig.engine.list_acts().iter().map(|a| a.came).collect();
        assert_eq!(came, [ListActCame::Skipped { cue: id(20) }]);
        assert!(!rig.engine.has_active_cues());
        assert_eq!(rig.engine.playhead(two()), Some(id(21)));
    }
}
