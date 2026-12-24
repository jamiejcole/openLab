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
        Input::StopAll,
        Input::HardStopAll,
        Input::Panic,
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
        for action in self.engine.handle(&self.ws, input, now) {
            self.sent += usize::from(matches!(action, Action::SendOsc { .. }));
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
            Input::StopAll | Input::HardStopAll | Input::Panic | Input::ResetAll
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
            if *panic > 0.0 && script[..last].contains(&&Input::Panic) {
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
