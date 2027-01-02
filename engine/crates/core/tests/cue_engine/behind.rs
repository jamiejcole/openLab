// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! What comes in while the engine is behind ends as it would with an engine that is not: every order of
//! two and of three commands, over cues of every kind that acts on another.

use crate::common::*;
use openlab_core::*;

/// Its list holds the work the engine is behind with; the cues the commands are for are in `two`.
fn two() -> CueListId {
    list_id(2)
}

const SOUND: u128 = 20;
/// A second press stops it.
const HELD: u128 = 21;
/// A group of a sound and a Stop cue aimed at `SOUND`.
const GROUP: u128 = 22;
const IN_GROUP: u128 = 23;
/// A second press starts it afresh, and it stops the others in its list.
const AGAIN: u128 = 25;
/// Continues into a Stop cue aimed at `SOUND`.
const CHAIN: u128 = 40;
/// The key let go stops it.
const KEY: u128 = 45;
/// Sends a message.
const MESSAGE: u128 = 46;
/// The first of the cues that act on `SOUND`, in the order of `acts`.
const ACTS: u128 = 60;

fn acts() -> Vec<CueKind> {
    let target = Some(id(SOUND));
    let held = Some(id(HELD));
    let mut fade_out = fade(SOUND);
    if let CueKind::Fade {
        duration,
        stop_target_when_done,
        ..
    } = &mut fade_out
    {
        (*duration, *stop_target_when_done) = (0.1, true);
    }
    vec![
        CueKind::Stop { target },
        CueKind::Pause { target },
        fade_out,
        CueKind::Disarm { target },
        CueKind::Reset {
            target,
            target_patch: None,
            target_type: Default::default(),
        },
        CueKind::Stop {
            target: Some(id(GROUP)),
        },
        CueKind::Start { target: held },
        CueKind::GoTo { target: held },
        CueKind::Load {
            target: held,
            load_to_time: 1.0,
        },
        CueKind::Target {
            target: Some(id(ACTS)),
            new_target: held,
        },
        CueKind::Start {
            target: Some(id(ACTS + 3)),
        },
        CueKind::Stop {
            target: Some(two().as_target()),
        },
    ]
}

fn show(panic: f64) -> Workspace {
    let work = (1..12).map(|n| timed(memo(n), 0.0, 0.0, ContinueMode::AutoContinue));
    let mut ws = workspace(work.collect());
    ws.settings.panic_duration = panic;
    let mut held = sound(HELD);
    held.second_trigger = SecondTrigger::Stop;
    held.second_trigger_on_release = false;
    let mut again = sound(AGAIN);
    again.second_trigger = SecondTrigger::HardStopAndRestart;
    again.fade_and_stop_others.enabled = true;
    let stop = CueKind::Stop {
        target: Some(id(SOUND)),
    };
    let mut key = sound(KEY);
    (key.second_trigger, key.second_trigger_on_release) = (SecondTrigger::Stop, true);
    let chain = timed(memo(CHAIN), 0.0, 0.0, ContinueMode::AutoContinue);
    let mut cues = vec![
        sound(SOUND),
        held,
        cue(
            GROUP,
            group(vec![sound(IN_GROUP), cue(IN_GROUP + 1, stop.clone())]),
        ),
        again,
        chain,
        cue(CHAIN + 1, stop),
        key,
        cue(
            MESSAGE,
            CueKind::Network {
                destination: net_id(1),
                address: "/lx/go".into(),
                args: Vec::new(),
                send: Default::default(),
            },
        ),
    ];
    cues.extend((ACTS..).zip(acts()).map(|(n, kind)| cue(n, kind)));
    let mut list = ws.cue_lists[0].clone();
    (list.id, list.name, list.cues) = (two(), "Two".into(), cues);
    ws.cue_lists.push(list);
    ws
}

/// Of one cue, or of everything.
fn commands() -> Vec<Input> {
    let mut all = Vec::new();
    for n in [SOUND, HELD, GROUP, IN_GROUP, AGAIN, CHAIN, KEY, MESSAGE] {
        all.push(Input::Start { cue: id(n) });
    }
    all.extend(
        (ACTS..)
            .zip(acts())
            .map(|(n, _)| Input::Start { cue: id(n) }),
    );
    for n in [SOUND, HELD, GROUP] {
        let cue = id(n);
        all.extend([
            Input::Stop {
                cue,
                fade_out: None,
            },
            Input::Stop {
                cue,
                fade_out: Some(FadeSpec {
                    duration: 0.3,
                    ..no_fade()
                }),
            },
            Input::HardStop { cue },
            Input::Pause { cue },
            Input::Resume { cue },
            Input::Reset { cue },
            Input::PanicCue { cue },
        ]);
    }
    let cue = id(SOUND);
    all.extend([
        Input::Load { cue, time: 1.0 },
        Input::Seek { cue, position: 1.0 },
        Input::Preview { cue },
        Input::StopPreview { cue: Some(cue) },
        Input::StopPreview { cue: None },
        Input::AuditionStart { cue },
        Input::TriggerReleased { cue: id(KEY) },
        Input::Stop {
            cue: id(KEY),
            fade_out: None,
        },
        Input::InShow(Box::new(Input::Pause { cue })),
        Input::InShow(Box::new(Input::Start { cue: id(HELD) })),
        Input::Go { list: two() },
        Input::PlayheadNext { list: two() },
        Input::GoToList { list: two() },
        Input::StopAll,
        Input::HardStopAll,
        Input::PANIC,
        Input::Panic { over: Some(0.4) },
        Input::PauseAll,
        Input::ResumeAll,
        Input::ResetAll,
        Input::DeviceLost,
    ]);
    all
}

/// An engine and its workspace, which Arm and Disarm cues change.
#[derive(Clone)]
struct Side {
    ws: Workspace,
    engine: CueEngine,
    /// The messages sent.
    sent: usize,
}

impl Side {
    fn call(&mut self, input: Input, now: SampleTime) {
        let actions = self.engine.handle(&self.ws, input, now);
        self.take(actions);
    }

    /// Does what the binary does with `actions`.
    fn take(&mut self, actions: Vec<Action>) {
        for action in actions {
            self.sent += usize::from(matches!(action, Action::SendNetwork { .. }));
            if let Action::SetArmed { cue, armed } = action {
                for list in &mut self.ws.cue_lists {
                    let named = |c: &&mut Cue| c.id == cue;
                    list.cues
                        .iter_mut()
                        .filter(named)
                        .for_each(|c| c.armed = armed);
                }
                self.engine.model_changed();
            }
        }
    }

    fn catch_up(&mut self, now: SampleTime) {
        while self.engine.is_behind() {
            self.call(Input::Tick, now);
        }
    }

    /// What the show looks like: each cue's state in the show, auditioned and previewed, whether it is
    /// armed, what it acts on, and the playhead.
    fn looks(&self) -> (Vec<(CueId, String)>, Option<CueId>) {
        let of = |c: &Cue| {
            let e = &self.engine;
            let state = (e.state(c.id), e.audition_state(c.id), e.is_previewing(c.id));
            (c.id, format!("{state:?} {} {:?}", c.armed, e.acts_on(c)))
        };
        let cues = self.ws.cue_lists[1].cues.iter();
        let children = cues.clone().flat_map(|c| c.children());
        (
            cues.clone().chain(children).map(of).collect(),
            self.engine.playhead(two()),
        )
    }
}

/// One that has done all it was given, and one that is behind, with `playing` started.
fn sides(playing: &[u128], panic: f64) -> (Side, Side) {
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    engine.set_edit_cross_check(false);
    let mut done = Side {
        ws: show(panic),
        sent: 0,
        engine,
    };
    done.call(Input::Tick, 0);
    for n in playing {
        done.call(Input::Start { cue: id(*n) }, 1);
    }
    let mut behind = done.clone();
    done.call(Input::Go { list: list() }, 10);
    done.catch_up(10);
    behind.engine.set_call_work(1);
    behind.call(Input::Go { list: list() }, 10);
    (done, behind)
}

fn same_after(sides: &(Side, Side), script: &[&Input]) -> Result<(), String> {
    // A stop of everything takes a start or GO that waits along: what never ran has nothing to fade out,
    // and all is as if there had been no GO.
    let all = |i: &Input| {
        matches!(
            i,
            Input::StopAll | Input::HardStopAll | Input::Panic { .. } | Input::ResetAll
        )
    };
    let stopped = script.iter().rposition(|i| all(i));
    let (mut done, mut behind) = sides.clone();
    // A stop of everything may leave nothing to be behind with.
    assert!(behind.engine.is_behind());
    for (n, input) in script.iter().enumerate() {
        let stands = behind.engine.playhead(two());
        behind.call((*input).clone(), 11);
        let waits = behind.engine.playhead(two()) == stands;
        let is_go = matches!(input, Input::Go { .. });
        if !(is_go && waits && stopped.is_some_and(|stop| n < stop)) {
            done.call((*input).clone(), 11);
            done.catch_up(11);
        }
    }
    let over = |state: &str| match stopped {
        Some(_) => state.replace("Stopping", "Idle").replace("Fading", "Idle"),
        None => state.to_owned(),
    };
    let differ = |a: &Side, b: &Side, when: &str| {
        let sent = (a.sent, b.sent);
        let ((a, at), (b, bt)) = (a.looks(), b.looks());
        let cues: Vec<_> = (a.iter().zip(&b))
            .filter(|(a, b)| over(&a.1) != over(&b.1))
            .collect();
        if cues.is_empty() && at == bt && sent.0 == sent.1 {
            return Ok(());
        }
        Err(format!("{when}: {cues:?} {at:?} {bt:?} {sent:?}"))
    };
    behind.catch_up(12);
    done.call(Input::Tick, 12);
    differ(&done, &behind, "at once")?;
    // What was paused goes on, and what fades has faded.
    for side in [&mut done, &mut behind] {
        side.engine.set_call_work(CALL_WORK);
        side.call(Input::Tick, 2000);
        side.call(Input::ResumeAll, 2000);
        side.call(Input::Tick, 4000);
    }
    differ(&done, &behind, "later")
}

fn all_the_same(scripts: impl Iterator<Item = Vec<usize>>) {
    let commands = commands();
    let shows = [&[][..], &[SOUND, HELD], &[GROUP, AGAIN, KEY]];
    let starts: Vec<_> = (shows.iter())
        .flat_map(|playing| [0.0, 0.5].map(|panic| (panic, sides(playing, panic))))
        .collect();
    let mut wrong = Vec::new();
    let mut count = 0;
    for script in scripts {
        let script: Vec<&Input> = script.into_iter().map(|i| &commands[i]).collect();
        for (n, (panic, sides)) in starts.iter().enumerate() {
            // What a GO after one that was taken along starts is another cue.
            let gos = script.iter().filter(|i| matches!(i, Input::Go { .. }));
            if gos.count() > 1 {
                continue;
            }
            // What comes while a Panic fades finds other cues fading out.
            let last = script.len() - 1;
            let fades = |i: &&&Input| match i {
                Input::Panic { over } => over.unwrap_or(*panic) > 0.0,
                _ => false,
            };
            if script[..last].iter().any(|i| fades(&i)) {
                continue;
            }
            count += 1;
            if let Err(why) = same_after(sides, &script) {
                wrong.push(format!("{n} {script:?}: {why}"));
            }
        }
    }
    let some: Vec<_> = wrong.iter().take(12).collect();
    assert!(wrong.is_empty(), "{} of {count}: {some:#?}", wrong.len());
}

#[test]
fn two_commands_end_as_they_do_with_nothing_waiting() {
    let n = commands().len();
    all_the_same((0..n * n).map(|i| vec![i / n, i % n]));
}

/// Of three, a share of all orders each time: the whole of it with `OPENLAB_PROP_CASES` over 100,000.
#[test]
fn three_commands_end_as_they_do_with_nothing_waiting() {
    let n = commands().len();
    let step = (n * n * n / prop_cases(1500) as usize).max(1);
    // Another share from one stretch to the next.
    let at = |i: usize| i * step + (i * 7919) % step;
    let scripts = (0..n * n * n / step).map(at);
    all_the_same(scripts.map(|i| vec![i / n / n, i / n % n, i % n]));
}

/// A GO that does one thing after another that outlasts a stop, with sounds and acts on others between.
fn show_of_acts(shape: usize, panic: f64) -> Workspace {
    let on = |c: Cue| timed(c, 0.0, 0.0, ContinueMode::AutoContinue);
    let target = Some(id(SOUND));
    let message = || CueKind::Network {
        destination: net_id(1),
        address: "/lx/go".into(),
        args: Vec::new(),
        send: Default::default(),
    };
    let start_list = || CueKind::Start {
        target: Some(two().as_target()),
    };
    let acts = vec![
        sound(100),
        cue(101, message()),
        cue(102, start_list()),
        cue(103, CueKind::Pause { target }),
        cue(104, CueKind::Disarm { target }),
        sound(105),
        cue(
            106,
            CueKind::Target {
                target: Some(id(ACTS)),
                new_target: Some(id(HELD)),
            },
        ),
        cue(107, start_list()),
        memo(108),
        cue(109, message()),
        sound(110),
    ];
    let mut ws = show(panic);
    ws.cue_lists[1].cues.insert(0, memo(150));
    ws.cue_lists[1].cues.insert(1, sound(151));
    let first = match shape {
        // One after another in the list.
        0 => acts.into_iter().map(on).collect(),
        // In a group, together.
        1 => vec![on(cue(99, group(acts))), cue(98, message())],
        // In a playlist: each after the one before.
        2 => {
            let mode = GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            };
            let silent = |c: &Cue| !matches!(c.kind, CueKind::Audio { .. });
            let children = acts.into_iter().filter(silent).collect();
            vec![cue(
                99,
                CueKind::Group {
                    crossfade: Default::default(),
                    mode,
                    children,
                },
            )]
        }
        // A group of sounds that follows into them: it has not ended.
        3 => {
            let group = cue(99, group(vec![sound(120), sound(121)]));
            let mut all = vec![timed(group, 0.0, 0.0, ContinueMode::AutoFollow)];
            all.extend(acts.into_iter().map(on));
            all
        }
        // Through a Start of the first of them, each a group's pre-wait and a sound's continue away.
        _ => {
            let mut all: Vec<Cue> = acts.into_iter().map(on).collect();
            all.insert(
                0,
                cue(
                    99,
                    CueKind::Start {
                        target: Some(id(100)),
                    },
                ),
            );
            all
        }
    };
    ws.cue_lists[0].cues = first;
    ws
}

/// Stop All, Hard Stop All, Panic and Reset All, which act there and then, at every slice of the moment
/// they cut: what it had done stands and is done once, what is to last and it had not come to is done
/// once, and nothing sounds.
#[test]
fn a_moment_cut_anywhere_has_done_all_that_lasts_once() {
    let heads = |s: &Side| [list(), two()].map(|l| s.engine.playhead(l));
    let mut cuts = 0;
    let stops = [
        (Input::StopAll, 0.0),
        (Input::HardStopAll, 0.0),
        (Input::PANIC, 0.0),
        (Input::PANIC, 0.5),
        (Input::Panic { over: Some(0.2) }, 0.5),
        (Input::ResetAll, 0.0),
    ];
    let (go, audition) = (
        Input::Go { list: list() },
        Input::AuditionGo { list: list() },
    );
    for n in 0..20 {
        let (shape, go) = (n % 5, if n % 10 < 5 { &go } else { &audition });
        let lookahead = if n < 10 { 0 } else { 20 };
        for (stop, panic) in &stops {
            let ws = show_of_acts(shape, *panic);
            let mut engine = CueEngine::new(EngineConfig::new(RATE, lookahead, 1).unwrap());
            engine.set_edit_cross_check(false);
            let mut done = Side {
                ws,
                engine,
                sent: 0,
            };
            done.call(Input::Tick, 0);
            done.call(Input::Start { cue: id(SOUND) }, 1);
            let mut cut = done.clone();
            done.call(go.clone(), 10);
            done.catch_up(10);
            let sent = done.sent;
            done.call(stop.clone(), 11);
            done.catch_up(11);
            // Past the fade of a panic.
            done.call(Input::Tick, 2000);
            cut.engine.set_call_work(1);
            cut.call(go.clone(), 10);
            // Every slice.
            while cut.engine.is_behind() {
                cuts += 1;
                let mut it = cut.clone();
                let told = it.engine.handle(&it.ws, stop.clone(), 11);
                it.take(told);
                while it.engine.is_behind() {
                    // What begins until the stop is over, the binary keeps silent.
                    let over = it.engine.stops_of_all() == 0;
                    let out = it.engine.handle(&it.ws, Input::Tick, 11);
                    let starts = voices(&out);
                    assert!(
                        !over || starts.is_empty(),
                        "{shape} {stop:?} slice {cuts}: {starts:?}"
                    );
                    it.take(out);
                }
                let what = format!("{shape} {go:?} {stop:?} slice {cuts}");
                it.call(Input::Tick, 2000);
                it.catch_up(2000);
                assert_eq!(it.looks(), done.looks(), "{what}");
                assert_eq!(heads(&it), heads(&done), "{what}");
                assert_eq!(it.sent, sent, "{what}: messages");
                let left: Vec<_> = (it.engine.cue_states())
                    .filter(|(_, state)| state.is_active())
                    .collect();
                assert!(!it.engine.has_active_cues(), "{what}: {left:?}");
                cut.call(Input::Tick, 10);
            }
        }
    }
    assert!(cuts > 100, "{cuts}");
}

/// The runs whose voices begin in `out`.
fn voices(out: &[Action]) -> Vec<RunId> {
    let run = |a: &Action| match a {
        Action::StartVoice { run, .. } => Some(*run),
        _ => None,
    };
    (out.iter())
        .filter_map(|a| match a {
            Action::Audition { action, .. } => run(action),
            a => run(a),
        })
        .collect()
}

/// Panics that wait are two at most, whatever time each asks for: the second cuts.
#[test]
fn a_flood_of_panics_of_all_times_waits_as_two() {
    let (_, mut behind) = sides(&[SOUND], 0.0);
    for n in 0..100 {
        behind.call(
            Input::Panic {
                over: Some(f64::from(60 - n % 7)),
            },
            11,
        );
        assert!(behind.engine.stops_of_all() <= 2);
    }
    behind.catch_up(11);
    assert_eq!(behind.engine.panic_end(), None);
    assert!(!behind.engine.has_active_cues());
}

/// Starts that failed are answered in the order they are told, ahead of all else that waits, whether told
/// together or one call after another: what follows from each comes in that order.
#[test]
fn failed_starts_told_while_behind_are_answered_in_their_order() {
    let sounds = [SOUND, HELD, KEY, IN_GROUP];
    let (_, mut behind) = sides(&sounds, 0.0);
    let failed = |n: u128| Input::StartFailed {
        cue: id(n),
        run: behind.engine.run_of(id(n)).unwrap(),
        reason: BrokenReason::StreamFailed,
    };
    let told = sounds.map(failed);
    let later = Input::Start { cue: id(CHAIN) };
    let mut said = behind.engine.handle(&behind.ws, later, 11);
    let [a, b, c, d] = told;
    for inputs in [vec![a, b], vec![c, d]] {
        let input = Input::Each { inputs };
        said.extend(behind.engine.handle(&behind.ws, input, 11));
    }
    assert!(behind.engine.is_behind());
    while behind.engine.is_behind() {
        said.extend(behind.engine.handle(&behind.ws, Input::Tick, 11));
    }
    let news = |a: &Action| match a {
        Action::StateChanged { cue, .. } => Some(*cue),
        _ => None,
    };
    let mut order: Vec<_> = (said.iter().filter_map(news))
        .filter(|cue| sounds.map(id).contains(cue) || *cue == id(CHAIN))
        .collect();
    order.dedup();
    assert_eq!(order, [SOUND, HELD, KEY, IN_GROUP, CHAIN].map(id));
}
