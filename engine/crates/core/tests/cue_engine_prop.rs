// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stderr
)]

//! Property tests for the cue engine (QA-01, QA-02): random workspaces and random input
//! sequences against a simulated mixer, checked against the cue engine's rules.
//!
//! **Generator.** Lists with nested groups of every mode, control and Fade cues with random
//! targets (so Start/GoTo cycles, self-targets and missing targets, and the list itself; several
//! lists aimed at each other have a property of their own), duplicate ids (more
//! cycles), and random input sequences: every operation, model edits (deletes, moves out of
//! groups, reorders, mode and timing changes), Arm/Disarm changes applied to the model as the
//! binary does, Panic, Stop All, a cue's own panic (alone and as a batch's later item), Reset
//! All, Pause All / Resume All, random media and device availability one by one and in batches,
//! media sound, slice problems, nominal and pass lengths (static broken cues, Load cues counting
//! back from an end), device loss, previews, and faults of the simulated mixer (a voice that
//! ends early or fails). Video cues come plain, held on their last frame, looping until
//! devamped, or with an end time and counted loops, and as the target of Fade, Devamp, Stop and
//! the other control cues; their end time is edited while they play.
//!
//! **Simulated mixer.** [`Sim`] answers the engine's voice actions like the real mixer would,
//! on virtual time: a voice ends after its length (end reports are delivered late, at the next
//! call, with the true end sample), a looping voice plays until it is devamped or stopped, a
//! devamp is answered with the sample the loop is left on, one kind of voice fails part-way,
//! stops (with or without a fade) end the voice and are reported, paused voices stay put; a
//! picture held at its end has no end (nor length) until a devamp with stop gives it one, and a
//! movie whose end time is edited while it plays is told its new length. It
//! A voice with effects sounds on after its end (or a stop that lets it) and says when that begins
//! and is over; for some voices those reports are lost, and some never fall silent by themselves. It
//! also checks the actions against what a mixer needs: commands name voices it knows, pause and
//! resume carry the position the voice has really reached, a voice is started once.
//!
//! **Invariants**:
//! - Exactly one state per cue, the one last reported; every runtime is reachable from the
//!   reported state and the other way round (States; `cue_states`), but for a playlist child
//!   that failed while paused, which shows `paused` with no voice until the resume (A failure
//!   while paused); run ids are unique, and a
//!   deadline always belongs to a visible cue.
//! - The playhead is past the end or on a position of its list (Playhead).
//! - Stepping (`PlayheadNext`/`PlayheadPrevious`) enters only "start first and enter" groups and
//!   groups the playhead was already inside (Playhead, "Stepping").
//! - A group shows a warning exactly while a descendant is shown with problems, and its
//!   `GroupWarningChanged` reports agree, never repeating a value; with no runtime it then
//!   reports `broken` (Broken cues, QLab check G6). A `broken` cue always has a reason
//!   to show: problems, a run-time break, or such a descendant.
//! - Nothing reaches `running` but from pre-waiting, paused or fading: a start always reports
//!   pre-waiting first, and a child started on its own no longer makes its group run (Groups,
//!   "A child started on its own"; QLab check G4).
//! - A running group has a busy child (Groups, "Its action").
//! - Chain bound: the calls at one `now` do at most so much between them (Chains
//!   and the chain bound).
//! - Commands for one voice never go backwards in time, and none is dated outside the call's
//!   window `now ..= now + lookahead - 1` (Deadlines, lookahead and late ticks).
//! - Everything due has been done after each call (`is_due`): no deadline at or before `now`,
//!   nor inside the window the call committed; no call gives more than 5000 actions.
//! - After Stop All nothing is active, loaded or pending, there is no panic window or preview,
//!   and every show voice has its stop on its way (Stop All).
//! - A cue's own panic leaves the cue and everything in it stopping or stopped, starts no voice
//!   of theirs unless one is started again, and once its fade is over none of them is active
//!   (Stop All and a cue's own panic).
//! - Whatever effects still sound after a voice's end is known to the engine until it is over,
//!   heard of or not; Panic, Hard Stop All and Reset leave none, and the cues shown as tailing are
//!   those the reports name (Tails).
//! - A picture held at its end keeps its cue active, with that run, until it is stopped.
//! - A second trigger on an active cue does what its option says (Second trigger): `nothing`
//!   never restarts it (rule 1 / GO and double-GO), stop leaves it inactive, panic fades it out,
//!   restart starts it again (or is cut as a cycle), devamp and play next/previous do
//!   not restart it, and play next on a playlist that does not loop never goes round to an
//!   earlier child; a release that is not a second trigger does nothing at all. A cue fading
//!   out in a panic is not active for the rule.
//! - After a panic has ended, nothing is active, loaded or pending, and no voice is left in the
//!   mixer (Panic, "After it").
//! - No voice leaks: every voice the mixer holds belongs to the run the engine reports, and
//!   every running audio cue has its voice (Feedback; Operations).
//! - Liveness: once inputs stop and time advances, either something is still scheduled (a timed
//!   loop is legitimate) or every cue is idle, loaded, broken, paused, an audio cue whose voice
//!   loops until stopped, or a group around one — never stuck pre-waiting, post-waiting,
//!   stopping or running on nothing (Timing and continue modes; Devamp). And stopping every cue
//!   ends everything, resetting every cue clears everything but static problems.
//! - What the engine keeps of its runs together (their deadlines in order, the runs of each group)
//!   is what a look at each of them gives, after every call; `the_deadlines_kept_in_order_are_those_of_a_plain_look`
//!   holds it on shows edited, undone and redone while they run.
//! - Previews are invisible to the show: the same run without them gives the same show actions
//!   (Preview), and a preview and its mixer voice exist together.
//! - Determinism: the same case twice gives identical actions (Shape).
//! - Auditions are invisible to the show's voices and playheads, and no voice of one is ever
//!   the show's (`auditions_never_change_what_the_show_plays`, in lockstep without the mixer).
//!
//! `random_groups_play_round_robin` checks random groups against a reference round-robin (Groups,
//! "Random"): within a cycle no child repeats, and a cycle never opens with the last pick.
//! `cues_broken_at_run_time_never_auto_follow` covers the auto-follow rule (rule 2) on lists
//! where every start but the first can only come from a continue: a cue that broke at run time
//! never auto-follows, while one skipped for static problems does (QLab check P5). Undo and redo of commands are
//! property-tested in `commands_prop.rs`.
//!
//! The case count is CI-friendly (256); set `OPENLAB_PROP_CASES` to run more, e.g.
//! `OPENLAB_PROP_CASES=100000 cargo test --release -p openlab-core --test cue_engine_prop`.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use openlab_core::*;
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

type Check = Result<(), TestCaseError>;

// ----- generator -----

#[derive(Clone, Debug)]
struct Spec {
    kind: u8,
    pre: u8,
    post: u8,
    mode: u8,
    armed: bool,
    /// Reuse the previous cue's id.
    dup: bool,
    /// Nesting level wanted (clamped to the groups open at this point).
    level: u8,
    /// Group mode, for groups.
    group_mode: u8,
    /// Control and Fade cues: which cue they target (by position; past the end = missing).
    target: u8,
    flag: bool,
    /// Its second-trigger option (see `second_trigger`) and "on release".
    second: u8,
    release: bool,
}

#[derive(Clone, Debug)]
struct Step {
    dt: u64,
    op: u8,
    a: u8,
    b: u8,
}

#[derive(Clone, Debug)]
struct Case {
    specs: Vec<Spec>,
    steps: Vec<Step>,
    lookahead: u64,
    min_go: u8,
    panic: u8,
}

fn spec() -> impl Strategy<Value = Spec> {
    (
        (0u8..41, 0u8..3, 0u8..3, 0u8..3, any::<bool>()),
        (
            prop::bool::weighted(0.04),
            0u8..4,
            0u8..7,
            any::<u8>(),
            any::<bool>(),
        ),
        (0u8..16, prop::bool::weighted(0.3)),
    )
        .prop_map(
            |(
                (kind, pre, post, mode, armed),
                (dup, level, group_mode, target, flag),
                (second, release),
            )| Spec {
                kind,
                pre,
                post,
                mode,
                armed,
                dup,
                level,
                group_mode,
                target,
                flag,
                second,
                release,
            },
        )
}

/// The operations a step can be, with repeats for the ones that matter most: most of the show is
/// GO and Start, with stops, pauses and resumes in between.
const OPS: [u8; 84] = [
    1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 3, 3, 3, 4, 4, 4, 5, 5, 5, 6, 7, 8, 9, 10, 11, 12, 12,
    13, 14, 15, 16, 17, 18, 19, 20, 21, 21, 22, 22, 23, 24, 25, 25, 26, 27, 28, 20, 4, 5, 29, 29,
    30, 31, 31, 31, 31, 31, 33, 32, 32, 32, 34, 34, 35, 35, 35, 36, 36, 36, 37, 38, 39, 40, 31, 31,
    36, 36, 41, 41, 41, 41,
];

fn step() -> impl Strategy<Value = Step> {
    // Mostly close together, so inputs land inside waits, fades and each other.
    let dt = prop_oneof![3 => 0u64..20, 2 => 0u64..1500, 1 => 0u64..4000];
    (dt, 0..OPS.len(), any::<u8>(), any::<u8>()).prop_map(|(dt, op, a, b)| Step {
        dt,
        op: OPS[op],
        a,
        b,
    })
}

fn case() -> impl Strategy<Value = Case> {
    (
        prop::collection::vec(spec(), 0..12),
        prop::collection::vec(step(), 1..40),
        // The lookahead commits deadlines inside its window; a long one (up to 0.4 s) puts
        // several commands for one voice there at once.
        prop_oneof![2 => 0u64..32, 1 => 0u64..400],
        0u8..3,
        0u8..3,
    )
        .prop_map(|(specs, steps, lookahead, min_go, panic)| Case {
            specs,
            steps,
            lookahead,
            min_go,
            panic,
        })
}

fn mode(n: u8) -> ContinueMode {
    match n % 3 {
        0 => ContinueMode::DoNotContinue,
        1 => ContinueMode::AutoContinue,
        _ => ContinueMode::AutoFollow,
    }
}

/// Half the cues keep the default; the rest get every option (restart twice as often: it is the
/// one that starts cues).
fn second_trigger(n: u8) -> SecondTrigger {
    match n % 16 {
        0..=7 => SecondTrigger::Nothing,
        8 => SecondTrigger::Panic,
        9 => SecondTrigger::Stop,
        10 => SecondTrigger::HardStop,
        11 | 12 => SecondTrigger::HardStopAndRestart,
        13 => SecondTrigger::Devamp,
        14 => SecondTrigger::PlayNext,
        _ => SecondTrigger::PlayPrevious,
    }
}

fn group_mode(n: u8) -> GroupMode {
    match n % 7 {
        0 => GroupMode::Timeline,
        1 => GroupMode::StartFirstAndEnter,
        2 => GroupMode::StartFirstAndGoToNext,
        3 => GroupMode::StartRandom,
        4 => GroupMode::Playlist {
            loop_: false,
            shuffle: false,
        },
        5 => GroupMode::Playlist {
            loop_: true,
            shuffle: false,
        },
        _ => GroupMode::Playlist {
            loop_: true,
            shuffle: true,
        },
    }
}

/// A group's crossfade: 0 s to 1 s, its sides whole or in part.
fn crossfade(on: bool, n: u8) -> Box<PlaylistCrossfade> {
    let side = |part: bool| CrossfadeSide {
        start: if part { 0.25 } else { 0.0 },
        end: if part { 0.75 } else { 1.0 },
        ..Default::default()
    };
    Box::new(PlaylistCrossfade {
        on,
        duration: f64::from(n % 6) * 0.2,
        fade_out: side(n % 5 == 1),
        fade_in: side(n % 5 == 2),
    })
}

fn attach(stack: &mut [Cue], top: &mut Vec<Cue>, c: Cue) {
    match stack.last_mut().map(|g| &mut g.kind) {
        Some(CueKind::Group { children, .. }) => children.push(c),
        _ => top.push(c),
    }
}

fn build(specs: &[Spec]) -> Vec<Cue> {
    let mut top: Vec<Cue> = Vec::new();
    // Groups still open, outermost first.
    let mut open: Vec<Cue> = Vec::new();
    let mut last_id: Option<u128> = None;
    for (i, s) in specs.iter().enumerate() {
        let n = match last_id {
            Some(last) if s.dup => last,
            _ => i as u128 + 1,
        };
        last_id = Some(n);
        // Targets name cues by position, so cycles and self-targets come up; past the end is a
        // missing target. Most of them name an audio cue, or a group, which is what control and
        // Fade cues act on.
        let of_kind = |kinds: &[u8]| -> Vec<u128> {
            specs
                .iter()
                .enumerate()
                .filter(|(_, o)| kinds.contains(&o.kind))
                .map(|(j, _)| j as u128 + 1)
                .collect()
        };
        // (Video cues too: a Fade, Devamp or Stop acts on a picture as on a sound.)
        let audio_specs = of_kind(&[2, 3, 14, 15, 16, 17, 19, 20, 21, 32, 34, 35, 36]);
        let group_specs = of_kind(&[4, 18, 22]);
        let t = usize::from(s.target);
        let picked = match t % 4 {
            0 | 1 => audio_specs.get(t / 4 % audio_specs.len().max(1)).copied(),
            2 => group_specs.get(t / 4 % group_specs.len().max(1)).copied(),
            // The cue just before: [sound, Devamp / Fade / Stop] with a continue between.
            _ => (i > 0).then_some(i as u128),
        };
        let named = picked.unwrap_or(u128::from(s.target) % (specs.len() as u128 + 2) + 1);
        // One past the end is missing, the next is the list itself.
        let target = Some(if named == specs.len() as u128 + 2 {
            list_id(1).as_target()
        } else {
            cue_id(named)
        });
        let kind = match s.kind {
            0 => CueKind::Memo,
            1 => CueKind::Wait {
                duration: f64::from(s.post) * 0.7,
            },
            2 | 3 | 14..=17 | 19..=21 => audio(),
            // A picture: a voice to the cue engine, played by the stage host.
            32 => video(),
            // Pictures with timing of their own (VID-07): held on their last frame until
            // stopped, looping until devamped, or with an end time and counted loops.
            34 => timed_video(VideoShape::Held, true, s.flag),
            35 => timed_video(VideoShape::Loops, s.flag, s.armed),
            36 => timed_video(VideoShape::Counted, s.flag && s.armed, s.armed),
            // A Load cue counting back from its target's end (one pass of a loop).
            37 => CueKind::Load {
                target,
                load_to_time: -(f64::from(s.post) * 0.4 + 0.1),
            },
            // Static problems of its own (no media file), for the auto-follow rule below.
            31 => {
                let mut k = audio();
                if let CueKind::Audio { media, .. } = &mut k {
                    *media = None;
                }
                k
            }
            4 => CueKind::Group {
                crossfade: crossfade(s.flag, s.target),
                mode: group_mode(s.group_mode),
                children: vec![],
            },
            5 => CueKind::Start { target },
            6 => CueKind::Stop { target },
            7 => CueKind::Pause { target },
            8 => CueKind::Load {
                target,
                load_to_time: f64::from(s.post) * 0.4,
            },
            9 => CueKind::Reset {
                target,
                target_patch: None,
                target_type: Default::default(),
            },
            10 | 23 | 24 => CueKind::Devamp {
                target,
                start_next_cue: s.flag,
                stop_target_when_slice_ends: s.armed,
                devamp_mode: DevampMode::CurrentSlice,
            },
            11 => CueKind::GoTo { target },
            12 if s.flag => CueKind::Arm { target },
            12 => CueKind::Disarm { target },
            // A Target cue: its new target picked as the target is (CT-18).
            33 => CueKind::Target {
                target,
                new_target: Some(cue_id(u128::from(s.second) % (specs.len() as u128 + 2) + 1)),
            },
            13 | 25 | 26 => CueKind::Fade {
                picture_effects: Default::default(),
                target,
                duration: f64::from(s.post) * 0.6,
                curve: FadeCueCurve::like(FadeCurve::SCurve),
                levels: FadeLevels {
                    gangs: Box::default(),
                    input_db: Box::default(),
                    master_db: Some(f64::from(s.group_mode) * -10.0),
                    output_db: vec![Some(-3.0), None, Some(-6.0)],
                    crosspoints: vec![FadeCrosspoint {
                        input: u32::from(s.level),
                        output: u32::from(s.pre),
                        db: -12.0,
                    }],
                },
                stop_target_when_done: s.flag,
                mode: Default::default(),
                // A Video target's picture is faded too (VID-05).
                geometry: Box::new(FadeGeometry {
                    fade_opacity: s.armed,
                    opacity: 0.0,
                    fade_translation: s.level % 2 == 0,
                    translation: Pair { x: 40.0, y: -40.0 },
                    fade_rotation: s.flag,
                    rotation: 90.0,
                    ..FadeGeometry::default()
                }),
                path: Default::default(),
                patch_levels: Default::default(),
                rate: Default::default(),
                target_patch: None,
                target_type: Default::default(),
                effects: Default::default(),
            },
            _ => CueKind::Group {
                crossfade: crossfade(s.flag, s.target),
                mode: group_mode(s.group_mode),
                children: vec![],
            },
        };
        // Kinds 27..=30 are a looping sound followed by a cue that acts on it, the way shows use
        // them (devamp the loop, fade it out, stop it with a fade, pause it): the sound
        // continues into that cue after a short post-wait. Kinds 38..=40 are the same with a
        // looping movie (held on its last frame or not) for the sound.
        let pair = matches!(s.kind, 27..=30 | 38..=40).then(|| {
            let sound = 2000 + 6 * i as u128;
            let acts = match s.kind {
                27 | 38 => CueKind::Devamp {
                    target: Some(cue_id(sound)),
                    start_next_cue: s.flag,
                    stop_target_when_slice_ends: s.armed,
                    devamp_mode: DevampMode::CurrentSlice,
                },
                28 | 39 => CueKind::Fade {
                    picture_effects: Default::default(),
                    target: Some(cue_id(sound)),
                    duration: f64::from(s.post) * 0.3,
                    curve: FadeCueCurve::like(FadeCurve::EqualPower),
                    levels: FadeLevels {
                        gangs: Box::default(),
                        input_db: Box::default(),
                        master_db: Some(-20.0),
                        output_db: vec![],
                        crosspoints: vec![],
                    },
                    stop_target_when_done: s.flag,
                    mode: Default::default(),
                    geometry: Default::default(),
                    path: Default::default(),
                    patch_levels: Default::default(),
                    rate: Default::default(),
                    target_patch: None,
                    target_type: Default::default(),
                    effects: Default::default(),
                },
                29 | 40 => CueKind::Stop {
                    target: Some(cue_id(sound)),
                },
                _ => CueKind::Pause {
                    target: Some(cue_id(sound)),
                },
            };
            (sound, cue(sound + 1, acts))
        });
        let mut c = match &pair {
            Some((sound, _)) if s.kind >= 38 => {
                cue(*sound, timed_video(VideoShape::Loops, s.flag, true))
            }
            Some((sound, _)) => cue(*sound, audio()),
            None => cue(n, kind),
        };
        c.number = Some(format!("{i}"));
        c.pre_wait = f64::from(s.pre) * 0.5;
        c.post_wait = f64::from(s.post) * 0.5;
        c.continue_mode = mode(s.mode);
        // Some auto-continue sounds wait long, so a failure while they play (or a device
        // loss) often finds the continue still pending.
        if c.continue_mode == ContinueMode::AutoContinue
            && matches!(c.kind, CueKind::Audio { .. })
            && s.flag
        {
            c.post_wait += 3.0;
        }
        c.armed = s.armed;
        // Drawn from bits the other fields leave free, so the cases already found keep their
        // shape: a third of the cues pass over when disarmed, a fifth auto-load.
        c.skip_if_disarmed = s.target % 3 == 0;
        c.auto_load = s.second % 5 == 1;
        if s.target % 11 == 4 {
            c.duck_others = DuckOthers {
                enabled: true,
                db: [-12.0, -120.0, 6.0][usize::from(s.mode % 3)],
                duration: f64::from(s.pre) * 0.25,
            };
        }
        if s.target % 7 == 2 {
            c.fade_and_stop_others = FadeAndStopOthers {
                enabled: true,
                scope: [OthersScope::Peers, OthersScope::List, OthersScope::All]
                    [usize::from(s.pre % 3)],
                duration: f64::from(s.post) * 0.25,
            };
        }
        c.second_trigger = second_trigger(s.second);
        c.second_trigger_on_release = s.release;
        if pair.is_some() {
            c.post_wait = 0.1 + f64::from(s.post) * 0.1;
            c.continue_mode = ContinueMode::AutoContinue;
            c.armed = true;
        }
        let level = usize::from(s.level).min(open.len());
        while open.len() > level {
            let g = open.pop().unwrap();
            attach(&mut open, &mut top, g);
        }
        if matches!(c.kind, CueKind::Group { .. }) {
            open.push(c);
        } else {
            attach(&mut open, &mut top, c);
        }
        if let Some((_, acts)) = pair {
            attach(&mut open, &mut top, acts);
        }
    }
    while let Some(g) = open.pop() {
        attach(&mut open, &mut top, g);
    }
    give_effects(&mut top);
    top
}

/// Half the sounds and movies go through a delay, those movies' pictures through a colour effect
/// under the same id, and a Fade of one of those moves both. By their ids, so the cases already
/// found keep their shape.
fn give_effects(cues: &mut [Cue]) {
    let has = |id: CueId| (id.0.as_u128() / 3).is_multiple_of(2);
    let mut holds = BTreeSet::new();
    each(cues, &mut |c| {
        if has(c.id) && matches!(c.kind, CueKind::Audio { .. } | CueKind::Video { .. }) {
            holds.insert(c.id);
        }
    });
    for id in cues.iter().map(|c| c.id).collect::<Vec<_>>() {
        fn give(c: &mut Cue, holds: &BTreeSet<CueId>) {
            let own = holds.contains(&c.id);
            match &mut c.kind {
                CueKind::Fade {
                    target: Some(target),
                    effects,
                    picture_effects,
                    ..
                } if holds.contains(target) => {
                    **effects = delays(&[(1, 900.0)]);
                    // (Passed over where the target turns out to be a sound.)
                    **picture_effects = colours(&[(1, 1.0)], &["brightness"]);
                }
                CueKind::Group { children, .. } => {
                    children.iter_mut().for_each(|c| give(c, holds));
                }
                kind @ (CueKind::Audio { .. } | CueKind::Video { .. }) if own => {
                    set_effects(kind, delays(&[(1, 200.0)]));
                    if matches!(kind, CueKind::Video { .. }) {
                        set_picture_effects(kind, colours(&[(1, -0.5)], &[]));
                    }
                }
                _ => {}
            }
        }
        if let Some(c) = cues.iter_mut().find(|c| c.id == id) {
            give(c, &holds);
        }
    }
}

/// Delays with these ids and times.
fn delays(list: &[(u128, f64)]) -> Effects {
    effects(list.iter().map(|(n, time)| delay(*n, *time)).collect())
}

/// Colour effects with these ids and brightnesses, in a Fade cue moving the numbers `ticks`.
fn colours(list: &[(u128, f64)], ticks: &[&str]) -> Effects {
    let colour = |(n, brightness): &(u128, f64)| {
        let params = serde_json::json!({ "brightness": brightness });
        picture_effect(*n, "colour", params, ticks)
    };
    effects(list.iter().map(colour).collect())
}

/// The timing a generated Video cue has besides holding at its end.
#[derive(Clone, Copy)]
enum VideoShape {
    Held,
    /// Its last slice loops until devamped.
    Loops,
    /// An end time, and a slice played three times.
    Counted,
}

/// A Video cue with timing of its own, and its sound on patch 1 (`patched`) or on none (it
/// then breaks when the binary says its file has sound).
fn timed_video(shape: VideoShape, hold: bool, patched: bool) -> CueKind {
    let mut kind = video();
    if let CueKind::Video { timing, sound, .. } = &mut kind {
        timing.hold_at_end = hold || matches!(shape, VideoShape::Held);
        match shape {
            VideoShape::Held => {}
            VideoShape::Loops => {
                timing.slices = vec![SliceMarker {
                    time: 1.0,
                    play_count: 2.into(),
                }];
                timing.last_slice_play_count = PlayCount::Endless;
            }
            VideoShape::Counted => {
                timing.end_time = Some(3.0);
                timing.slices = vec![SliceMarker {
                    time: 1.0,
                    play_count: 3.into(),
                }];
            }
        }
        if patched {
            sound.patch = Some(patch_id(1));
        }
    }
    kind
}

fn each(cues: &[Cue], f: &mut impl FnMut(&Cue)) {
    for c in cues {
        f(c);
        each(c.children(), f);
    }
}

/// Every cue, depth-first.
fn flatten(cues: &[Cue], out: &mut Vec<CueId>) {
    for c in cues {
        out.push(c.id);
        flatten(c.children(), out);
    }
}

/// The ids of the groups around `id` (outermost first); empty if it is not in `cues`.
fn groups_around(cues: &[Cue], id: CueId) -> Vec<CueId> {
    for c in cues {
        if c.id == id {
            return Vec::new();
        }
        let inner = groups_around(c.children(), id);
        if !inner.is_empty() || c.children().iter().any(|k| k.id == id) {
            return std::iter::once(c.id).chain(inner).collect();
        }
    }
    Vec::new()
}

/// Adds to `out` every group (on `path`, or below) with a descendant in `broken`.
fn groups_above(
    cues: &[Cue],
    broken: &BTreeSet<CueId>,
    path: &mut Vec<CueId>,
    out: &mut BTreeSet<CueId>,
) {
    for c in cues {
        if broken.contains(&c.id) {
            out.extend(path.iter().copied());
        }
        path.push(c.id);
        groups_above(c.children(), broken, path, out);
        path.pop();
    }
}

fn all_ids(ws: &Workspace) -> Vec<CueId> {
    let mut out = Vec::new();
    flatten(&ws.cue_lists[0].cues, &mut out);
    out
}

/// Removes the first cue with this id, anywhere.
fn take(cues: &mut Vec<Cue>, id: CueId) -> Option<Cue> {
    if let Some(i) = cues.iter().position(|c| c.id == id) {
        return Some(cues.remove(i));
    }
    cues.iter_mut().find_map(|c| match &mut c.kind {
        CueKind::Group { children, .. } => take(children, id),
        _ => None,
    })
}

fn find_mut(cues: &mut [Cue], id: CueId) -> Option<&mut Cue> {
    for c in cues {
        if c.id == id {
            return Some(c);
        }
        if let CueKind::Group { children, .. } = &mut c.kind
            && let Some(found) = find_mut(children, id)
        {
            return Some(found);
        }
    }
    None
}

/// A probe's answer, mostly playable: a show that is broken from the start covers little.
fn media_status(n: u8) -> MediaStatus {
    match n % 8 {
        0 => MediaStatus::Unknown,
        1 => MediaStatus::Missing,
        2 => MediaStatus::Unsupported {
            reason: "codec".into(),
        },
        3 => MediaStatus::ByKind {
            audio: Box::new(media_status(n / 8 % 3)),
            video: Box::new(media_status(n / 24 % 3)),
        },
        _ => MediaStatus::Available,
    }
}

fn pick(ws: &Workspace, a: u8) -> CueId {
    let ids = all_ids(ws);
    if ids.is_empty() || a == u8::MAX {
        cue_id(999)
    } else {
        ids[usize::from(a) % ids.len()]
    }
}

// ----- simulated mixer -----

/// What a voice does, from its cue's id: a loop that plays until devamped or stopped, voices
/// of fixed lengths (some shorter than a Wait, some outliving most scenarios), one that fails
/// part-way, and one whose stream fails to open (before it plays anything: `StartFailed`).
#[derive(Clone, Copy, Debug)]
enum Flavor {
    Loop,
    Finite(u64),
    FailsAfter { len: u64, after: u64 },
    FailsAtOpen,
}

fn flavor(cue: CueId) -> Flavor {
    match cue.0.as_u128() % 6 {
        0 | 2 | 4 => Flavor::Loop,
        1 => Flavor::Finite(300),
        3 => Flavor::Finite(2500),
        _ if cue.0.as_u128() % 12 == 11 => Flavor::FailsAtOpen,
        _ => Flavor::FailsAfter {
            len: 1400,
            after: 500,
        },
    }
}

#[derive(Clone, Copy, Debug)]
enum Cmd {
    Start {
        offset: u64,
    },
    /// `ring`: its effects sound on.
    Stop {
        frames: u64,
        ring: bool,
    },
    Pause {
        offset: u64,
    },
    Resume {
        run: RunId,
        offset: u64,
    },
    Devamp {
        stop: bool,
    },
    /// A seek: the voice plays on as `run` from the start of its moved action (an Audio cue's:
    /// its length counted from the move), or `into` samples into its action (a Video cue's: the
    /// binary plays its plan on from that point and tells its length from the action's top), as
    /// every cue moved to a time of its action.
    Seek {
        run: RunId,
        into: Option<u64>,
    },
    /// A move to another device: the voice plays on in step as `run` (its length, counted from
    /// the action's start, told again).
    Relocate {
        run: RunId,
    },
    /// Fault injection: the voice ends early / fails.
    ForceEnd,
    ForceFail(BrokenReason),
}

#[derive(Clone, Debug)]
struct Voice {
    cue: CueId,
    run: RunId,
    preview: bool,
    flavor: Flavor,
    started: bool,
    playing: bool,
    /// Position (samples into the action) at sample `since`, while playing.
    pos: u64,
    since: SampleTime,
    /// Where a devamped loop is left, and where the voice ends.
    leave: Option<u64>,
    end_pos: Option<u64>,
    fail_pos: Option<u64>,
    stop_end: Option<SampleTime>,
    cmds: Vec<(SampleTime, u64, Cmd)>,
    dead: bool,
    /// The engine was told the action's length (`ActionLength`).
    told: bool,
    /// A Video cue held on its last frame: it has no end of its own (nor a length to tell)
    /// until a devamp with stop gives it one.
    hold: bool,
    /// Its sound goes through effects that can sound on after it.
    fx: bool,
    /// Once it has ended with its effects still sounding: from when, and until when a fade-out
    /// under way lets them.
    rang: Option<(SampleTime, Option<SampleTime>)>,
}

/// How long effects sound on after their voice's end, in the simulation.
const RING: u64 = 700;

/// A voice that has played all its own sound and whose effects still sound.
#[derive(Clone, Copy, Debug)]
struct Ring {
    cue: CueId,
    preview: bool,
    /// Silent from here on (`None`: never by itself, as one the mixer has lost track of).
    ends: Option<SampleTime>,
    /// A stop sent for it: it is silent then.
    stopped: Option<SampleTime>,
}

impl Ring {
    fn over(&self) -> Option<SampleTime> {
        [self.ends, self.stopped].into_iter().flatten().min()
    }
}

/// Which reports of a tail get lost, by the voice: its beginning, its end, both or none.
fn reports(run: RunId) -> (bool, bool) {
    let n = run.0 % 7;
    (n != 1 && n != 3, n != 2 && n != 3)
}

/// What the binary plays a Video cue's picture as, from its model at the start.
#[derive(Clone, Copy, Debug, Default)]
struct Picture {
    hold: bool,
    /// A slice that loops until devamped.
    loops: bool,
}

impl Voice {
    fn new(cue: CueId, run: RunId, preview: bool, picture: Option<Picture>) -> Self {
        // A movie loops only where its slices say so; any other one ends, some only after
        // many steps, so an edit of its end time can find it playing.
        let flavor = match (picture, flavor(cue)) {
            (Some(p), _) if p.loops => Flavor::Loop,
            (Some(_), Flavor::Loop) => Flavor::Finite(20_000),
            (_, f) => f,
        };
        Self {
            cue,
            run,
            preview,
            flavor,
            started: false,
            playing: false,
            pos: 0,
            since: 0,
            leave: None,
            end_pos: None,
            fail_pos: None,
            stop_end: None,
            cmds: Vec::new(),
            dead: false,
            told: false,
            hold: picture.is_some_and(|p| p.hold),
            fx: false,
            rang: None,
        }
    }

    /// Its own sound is over on `at`; a fade-out under way goes on over its effects.
    fn end(&mut self, at: SampleTime) {
        self.dead = true;
        if self.fx && self.stop_end.is_none_or(|s| at < s) {
            self.rang = Some((at, self.stop_end));
        }
    }

    /// Whether this voice tells the engine its length: decided by its first id, so a resume
    /// (a fresh id) does not change it.
    fn announces(&self) -> bool {
        self.told || (!self.preview && self.run.0.is_multiple_of(2))
    }

    fn has_pending_stop(&self) -> bool {
        self.cmds
            .iter()
            .any(|(_, _, c)| matches!(c, Cmd::Stop { .. }))
    }

    /// The next thing that happens by itself while playing: `(sample, end?, fail reason)`.
    fn natural(&self) -> Option<(SampleTime, Nat)> {
        if !self.started || !self.playing {
            return None;
        }
        let mut best: Option<(SampleTime, Nat)> = None;
        let mut offer = |t: SampleTime, n: Nat| {
            if best.is_none_or(|(b, _)| t < b) {
                best = Some((t, n));
            }
        };
        if let Some(e) = self.end_pos {
            offer(self.since + e.saturating_sub(self.pos), Nat::End);
        }
        if let Some(f) = self.fail_pos {
            offer(self.since + f.saturating_sub(self.pos), Nat::Fail);
        }
        if let Some(s) = self.stop_end {
            offer(s, Nat::End);
        }
        best
    }

    /// Whether the voice is over by sample `t` with what is already on its way carried out: a
    /// resume committed in the window plays a paused voice on to its end, which the engine
    /// planned from the resume when it knew the length (Feedback, known lengths: a length sent
    /// while paused counts from the resume).
    fn over_by(&self, t: SampleTime) -> bool {
        let mut ahead = self.clone();
        ahead.advance(t, &mut Vec::new(), &mut Vec::new());
        ahead.dead
    }

    fn next_time(&self) -> Option<SampleTime> {
        if self.dead {
            return None;
        }
        let cmd = self.cmds.first().map(|c| c.0);
        let nat = self.natural().map(|n| n.0);
        match (cmd, nat) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// When a voice that has ended next reports its end again (see [`Self::drain_dead`]).
    fn owed_report(&self) -> Option<SampleTime> {
        self.cmds
            .iter()
            .find(|(_, _, c)| {
                matches!(
                    c,
                    Cmd::Resume { .. } | Cmd::Seek { .. } | Cmd::Relocate { .. }
                )
            })
            .map(|c| c.0)
    }

    /// A voice that has ended: of what is still on its way, only a resume, seek or move does
    /// anything, and it reports the end again, with the fresh id.
    fn drain_dead(&mut self, t: SampleTime, events: &mut Vec<(SampleTime, Input)>) {
        while self.cmds.first().is_some_and(|c| c.0 <= t) {
            let (at, _, cmd) = self.cmds.remove(0);
            if let Cmd::Resume { run, .. } | Cmd::Seek { run, .. } | Cmd::Relocate { run } = cmd {
                self.run = run;
                events.push((
                    at,
                    Input::ActionEnded {
                        cue: self.cue,
                        run,
                        at,
                    },
                ));
            }
        }
    }

    fn advance(
        &mut self,
        t: SampleTime,
        events: &mut Vec<(SampleTime, Input)>,
        errors: &mut Vec<String>,
    ) {
        loop {
            if self.dead {
                return;
            }
            let cmd_t = self.cmds.first().map(|c| c.0);
            let nat = self.natural();
            // Commands win ties: a pause on the sample the voice would end keeps it.
            let take_cmd = match (cmd_t, nat) {
                (Some(c), Some((n, _))) => c <= t && c <= n,
                (Some(c), None) => c <= t,
                (None, _) => false,
            };
            if take_cmd {
                let (at, _, cmd) = self.cmds.remove(0);
                self.command(at, cmd, events, errors);
                continue;
            }
            match nat {
                Some((n, Nat::End)) if n <= t => {
                    events.push((
                        n,
                        Input::ActionEnded {
                            cue: self.cue,
                            run: self.run,
                            at: n,
                        },
                    ));
                    self.end(n);
                }
                Some((n, Nat::Fail)) if n <= t => {
                    // The disk stream failed; the voice itself plays on (a failed stream still
                    // plays out its ring) until the engine stops it.
                    events.push((
                        n,
                        Input::ActionFailed {
                            cue: self.cue,
                            run: self.run,
                            reason: BrokenReason::StreamFailed,
                        },
                    ));
                    self.fail_pos = None;
                }
                _ => return,
            }
        }
    }

    fn command(
        &mut self,
        at: SampleTime,
        cmd: Cmd,
        events: &mut Vec<(SampleTime, Input)>,
        errors: &mut Vec<String>,
    ) {
        if self.playing {
            self.pos += at.saturating_sub(self.since);
            self.since = self.since.max(at);
        }
        match cmd {
            Cmd::Start { offset } => {
                self.started = true;
                self.playing = true;
                self.pos = offset;
                self.since = at;
                match self.flavor {
                    Flavor::Loop => {}
                    Flavor::Finite(len) => self.end_pos = Some(len),
                    Flavor::FailsAfter { len, after } => {
                        self.end_pos = Some(len);
                        self.fail_pos = Some(after);
                    }
                    Flavor::FailsAtOpen => {
                        events.push((
                            at,
                            Input::StartFailed {
                                cue: self.cue,
                                run: self.run,
                                reason: BrokenReason::StreamFailed,
                            },
                        ));
                        self.dead = true;
                        return;
                    }
                }
                if self.hold {
                    self.end_pos = None;
                }
                // Half the voices tell the engine their length ahead (`ActionLength`, as the
                // binary does for a finite table), half leave the end to the voice's report.
                if let Some(frames) = self.end_pos
                    && self.announces()
                {
                    self.told = true;
                    events.push((
                        at,
                        Input::ActionLength {
                            cue: self.cue,
                            run: self.run,
                            frames,
                        },
                    ));
                }
            }
            Cmd::Pause { offset } => {
                if self.started && self.playing {
                    if offset != self.pos {
                        errors.push(format!(
                            "{:?}: paused at {at} at position {} but the action says {offset}",
                            self.run, self.pos
                        ));
                    }
                    self.playing = false;
                }
            }
            Cmd::Resume { run, offset } => {
                if self.started && !self.playing {
                    if offset != self.pos {
                        errors.push(format!(
                            "{:?}: resumed at {at} from position {} but the action says {offset}",
                            self.run, self.pos
                        ));
                    }
                    self.playing = true;
                    self.since = at;
                    self.run = run;
                }
            }
            Cmd::Stop { frames, ring } => {
                if frames == 0 || !self.playing {
                    // A paused voice is silent already: any stop ends it at once.
                    events.push((
                        at,
                        Input::ActionEnded {
                            cue: self.cue,
                            run: self.run,
                            at,
                        },
                    ));
                    self.fx &= ring;
                    self.end(at);
                } else {
                    self.stop_end = Some(at + frames);
                }
            }
            Cmd::Relocate { run } => {
                // The same sound on another device: position, end and a scheduled leave of its
                // loop stay (the binary gives the moved voice the old one's devamp).
                self.run = run;
                if !self.started {
                    return;
                }
                if self.playing {
                    self.pos += at.saturating_sub(self.since);
                    self.since = at;
                }
                if self.told
                    && let Some(frames) = self.end_pos
                {
                    events.push((
                        at,
                        Input::ActionLength {
                            cue: self.cue,
                            run,
                            frames,
                        },
                    ));
                }
            }
            Cmd::Seek { run, into } => {
                // The moved voice: its action counts from 0 on the move (paused, it stays
                // paused there), its whole length to come; a Video cue's from the point in its
                // action, the rest of it to come.
                self.run = run;
                if !self.started {
                    return;
                }
                self.pos = into.unwrap_or(0);
                self.since = at;
                self.leave = None;
                self.fail_pos = None;
                self.end_pos = match self.flavor {
                    Flavor::Loop => None,
                    Flavor::Finite(len) | Flavor::FailsAfter { len, .. } => Some(len),
                    Flavor::FailsAtOpen => self.end_pos,
                };
                if self.hold {
                    self.end_pos = None;
                }
                if let Some(frames) = self.end_pos
                    && self.announces()
                {
                    self.told = true;
                    events.push((
                        at,
                        Input::ActionLength {
                            cue: self.cue,
                            run,
                            frames,
                        },
                    ));
                }
            }
            Cmd::Devamp { stop } => {
                let pos = self.pos;
                let answer = match (self.flavor, self.leave) {
                    (Flavor::Loop, None) if self.started => {
                        let leave = pos + 100;
                        self.leave = Some(leave);
                        // A held picture leaves its loop for its last frame and stays there,
                        // unless the devamp stops it.
                        self.end_pos =
                            (stop || !self.hold).then_some(leave + if stop { 0 } else { 200 });
                        Some(leave)
                    }
                    (Flavor::Loop, Some(leave)) if pos < leave => Some(leave),
                    _ => None,
                };
                events.push((
                    at,
                    match answer {
                        Some(leave) => Input::DevampScheduled {
                            cue: self.cue,
                            run: self.run,
                            at: at + (leave - pos),
                        },
                        None => Input::DevampIgnored {
                            cue: self.cue,
                            run: self.run,
                        },
                    },
                ));
                if answer.is_some()
                    && let Some(frames) = self.end_pos
                    && self.announces()
                {
                    self.told = true;
                    events.push((
                        at,
                        Input::ActionLength {
                            cue: self.cue,
                            run: self.run,
                            frames,
                        },
                    ));
                }
            }
            // A paused voice cannot end by itself.
            Cmd::ForceEnd if !self.playing => {}
            Cmd::ForceEnd => {
                events.push((
                    at,
                    Input::ActionEnded {
                        cue: self.cue,
                        run: self.run,
                        at,
                    },
                ));
                self.end(at);
            }
            Cmd::ForceFail(reason) if !self.started => {
                // It fails before it played anything (its stream could not open, the mixer
                // refused its first start): the binary reports that apart (`StartFailed`),
                // and the voice never existed.
                events.push((
                    at,
                    Input::StartFailed {
                        cue: self.cue,
                        run: self.run,
                        reason,
                    },
                ));
                self.dead = true;
            }
            Cmd::ForceFail(reason) => {
                events.push((
                    at,
                    Input::ActionFailed {
                        cue: self.cue,
                        run: self.run,
                        reason,
                    },
                ));
                // A rejected voice never existed, a lost device took its voices; a failed
                // stream leaves the voice playing.
                if reason != BrokenReason::StreamFailed {
                    self.dead = true;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Nat {
    End,
    Fail,
}

/// An effect value under way in a voice.
#[derive(Clone, Debug)]
struct Glide {
    from: f32,
    to: f32,
    at: SampleTime,
    frames: SampleTime,
    curve: RampCurve,
}

impl Glide {
    fn value(&self, at: SampleTime) -> f32 {
        let pos = at.saturating_sub(self.at);
        if pos >= self.frames {
            return self.to;
        }
        self.curve.gain(self.from, self.to, pos, self.frames)
    }
}

/// The mixer as the engine binary sees it.
#[derive(Default)]
struct Sim {
    /// Routed by the id the engine addresses now (a resume re-keys it at once).
    voices: BTreeMap<RunId, Voice>,
    loaded: BTreeMap<RunId, CueId>,
    /// Every run the mixer has ever been told about.
    known: BTreeSet<RunId>,
    /// Voices that have ended but still have commands on their way (a pause and a resume
    /// committed in the same window). The end of a voice that the engine thought paused was
    /// dated on the pause sample, which the engine takes for the pause being carried out, so
    /// the binary reports it again when the voice is resumed, with the fresh id (Feedback).
    dead: BTreeMap<RunId, Voice>,
    /// Voices that have ended and have nothing left on their way, for a resume that comes
    /// later still.
    ended: BTreeMap<RunId, CueId>,
    late: Vec<(SampleTime, Input)>,
    seq: u64,
    errors: Vec<String>,
    /// The cues the engine finds as Video cues (the first cue of a duplicated id, as the
    /// workspace stands now), with how their pictures play: a seek's position is a point in
    /// their action, not of their file.
    videos: BTreeMap<CueId, Picture>,
    /// The cues with effects, as the workspace stands now.
    effects: BTreeSet<CueId>,
    /// By the id the engine addresses, as `voices`.
    rings: BTreeMap<RunId, Ring>,
    /// The effect values a voice or its picture was sent, as they move there from the ramps alone.
    values: BTreeMap<(RunId, LevelParam), Glide>,
}

impl Sim {
    /// What comes next for the voice of `from` is addressed to `run`.
    fn rekey_ring(&mut self, from: RunId, run: RunId) {
        if let Some(ring) = self.rings.remove(&from) {
            self.rings.insert(run, ring);
        }
        for ((of, param), glide) in std::mem::take(&mut self.values) {
            let of = if of == from { run } else { of };
            self.values.insert((of, param), glide);
        }
    }

    fn queue(&mut self, run: RunId, at: SampleTime, cmd: Cmd) {
        self.seq += 1;
        let seq = self.seq;
        match self
            .voices
            .get_mut(&run)
            .or_else(|| self.dead.get_mut(&run))
        {
            Some(v) => {
                let i = v
                    .cmds
                    .iter()
                    .position(|(t, s, _)| (*t, *s) > (at, seq))
                    .unwrap_or(v.cmds.len());
                v.cmds.insert(i, (at, seq, cmd));
            }
            // A command for a voice that already ended is a no-op, as in the mixer.
            None => {
                if !self.known.contains(&run) {
                    self.errors
                        .push(format!("{cmd:?} for unknown voice {run:?}"));
                }
            }
        }
    }

    /// Takes the engine's voice actions.
    fn apply(&mut self, actions: &[Action]) {
        for action in actions {
            match action {
                Action::LoadVoice { cue, run, .. } | Action::LoadVoiceAt { cue, run, .. } => {
                    self.known.insert(*run);
                    self.loaded.insert(*run, *cue);
                }
                Action::RelocateVoice { run, from, at, .. } => {
                    self.known.insert(*run);
                    self.queue(*from, *at, Cmd::Relocate { run: *run });
                    self.rekey_ring(*from, *run);
                    if let Some(v) = self.voices.remove(from) {
                        self.voices.insert(*run, v);
                    } else if let Some(v) = self.dead.remove(from) {
                        self.dead.insert(*run, v);
                    } else if let Some(cue) = self.ended.remove(from) {
                        // It ended before the move (its end on its way): nothing to move.
                        self.ended.insert(*run, cue);
                        self.late.push((
                            *at,
                            Input::ActionEnded {
                                cue,
                                run: *run,
                                at: *at,
                            },
                        ));
                    } else {
                        self.errors
                            .push(format!("relocation of unknown voice {from:?}"));
                    }
                }
                Action::SeekVoice {
                    cue,
                    run,
                    from,
                    at,
                    position,
                    of,
                } => {
                    self.known.insert(*run);
                    let into =
                        (self.videos.contains_key(cue) || *of != SeekOf::File).then_some(*position);
                    self.queue(*from, *at, Cmd::Seek { run: *run, into });
                    self.rekey_ring(*from, *run);
                    // What comes next for the fresh id goes to the same voice (as a resume).
                    if let Some(v) = self.voices.remove(from) {
                        self.voices.insert(*run, v);
                    } else if let Some(v) = self.dead.remove(from) {
                        self.dead.insert(*run, v);
                    } else if let Some(cue) = self.ended.remove(from) {
                        // It ended before the move: this simulation reports the end under the new run (the real engine instead starts the moved voice from the seek point and plays on; the cue engine handles both).
                        self.ended.insert(*run, cue);
                        self.late.push((
                            *at,
                            Input::ActionEnded {
                                cue,
                                run: *run,
                                at: *at,
                            },
                        ));
                    } else {
                        self.errors.push(format!("seek of unknown voice {from:?}"));
                    }
                }
                Action::UnloadVoice { run, .. } => {
                    // One it was never told of is a start taken back before it was given out.
                    if self.loaded.remove(run).is_none() && self.known.contains(run) {
                        self.errors
                            .push(format!("unload of {run:?} which is not loaded"));
                    }
                }
                Action::StartVoice {
                    cue,
                    run,
                    at,
                    offset,
                } => {
                    self.loaded.remove(run);
                    self.start(*cue, *run, *at, *offset, false);
                }
                Action::PreviewStart { cue, run, at } => self.start(*cue, *run, *at, 0, true),
                Action::StopVoice { run, at, fade, .. }
                | Action::PreviewStop { run, at, fade, .. } => {
                    let frames = fade.map_or(0, |f| f.frames);
                    let ring = matches!(action, Action::StopVoice { ring: true, .. });
                    if ring && fade.is_some() {
                        self.errors.push(format!("{run:?} rings after a fade"));
                    }
                    if let Some(r) = self.rings.get_mut(run) {
                        let end = *at + frames;
                        r.stopped = Some(r.stopped.map_or(end, |s| s.min(end)));
                    }
                    self.queue(*run, *at, Cmd::Stop { frames, ring });
                }
                Action::PauseVoice {
                    run, at, offset, ..
                } => self.queue(*run, *at, Cmd::Pause { offset: *offset }),
                Action::ResumeVoice {
                    run,
                    paused,
                    at,
                    offset,
                    ..
                } => {
                    self.known.insert(*run);
                    self.queue(
                        *paused,
                        *at,
                        Cmd::Resume {
                            run: *run,
                            offset: *offset,
                        },
                    );
                    self.rekey_ring(*paused, *run);
                    // Route what comes next for the fresh id to the same voice.
                    if let Some(v) = self.voices.remove(paused) {
                        self.voices.insert(*run, v);
                    } else if let Some(v) = self.dead.remove(paused) {
                        self.dead.insert(*run, v);
                    } else if let Some(cue) = self.ended.remove(paused) {
                        self.ended.insert(*run, cue);
                        self.late.push((
                            *at,
                            Input::ActionEnded {
                                cue,
                                run: *run,
                                at: *at,
                            },
                        ));
                    }
                }
                Action::DevampVoice { run, at, stop, .. } => {
                    self.queue(*run, *at, Cmd::Devamp { stop: *stop });
                }
                Action::Ramp {
                    run,
                    at,
                    param:
                        param @ LevelParam::Effect {
                            kind, param: name, ..
                        },
                    gain,
                    frames,
                    curve,
                    ..
                } => {
                    let spec = kind.params().iter().find(|s| s.key == *name);
                    let sent = ParamValue::Number(f64::from(*gain));
                    if spec.is_none_or(|s| s.nearest(sent) != sent) {
                        (self.errors).push(format!("{param:?} of {run:?} sent to {gain}"));
                    }
                    let key = (*run, *param);
                    // (The first starts where the cue has it, which the simulation is not told.)
                    let from = self.values.get(&key).map_or(f32::NAN, |g| g.value(*at));
                    let glide = Glide {
                        from,
                        to: *gain,
                        at: *at,
                        frames: *frames,
                        curve: curve.clone(),
                    };
                    self.values.insert(key, glide);
                }
                Action::SetEffects {
                    run, list, effects, ..
                } => {
                    // The list has every value; what a Fade has hold of is sent after it.
                    self.values.retain(|(of, param), _| {
                        of != run
                            || !matches!(param, LevelParam::Effect { kind, .. }
                                if kind.medium() == *list)
                    });
                    if let Some(v) = self.voices.get_mut(run)
                        && *list == Medium::Sound
                    {
                        v.fx = !effects.is_empty();
                    }
                }
                _ => {}
            }
        }
    }

    fn start(&mut self, cue: CueId, run: RunId, at: SampleTime, offset: u64, preview: bool) {
        if self.voices.contains_key(&run) {
            self.errors.push(format!("{run:?} started twice"));
            return;
        }
        self.known.insert(run);
        let picture = self.videos.get(&cue).copied();
        let mut voice = Voice::new(cue, run, preview, picture);
        voice.fx = self.effects.contains(&cue);
        self.voices.insert(run, voice);
        self.queue(run, at, Cmd::Start { offset });
    }

    /// Runs every voice up to sample `t`; returns what the engine is told, earliest first.
    fn step_to(&mut self, t: SampleTime) -> Vec<Input> {
        let mut events = Vec::new();
        for v in self.voices.values_mut() {
            v.advance(t, &mut events, &mut self.errors);
        }
        let died: Vec<RunId> = self
            .voices
            .iter()
            .filter(|(_, v)| v.dead)
            .map(|(k, _)| *k)
            .collect();
        for key in died {
            if let Some(v) = self.voices.remove(&key) {
                if let Some((from, fade)) = v.rang {
                    // A stop on its way as it ended is carried out on what still sounds.
                    let stopped = (v.cmds.iter()).find_map(|(at, _, c)| match c {
                        Cmd::Stop {
                            frames,
                            ring: false,
                        } => Some(*at + frames),
                        _ => None,
                    });
                    self.rings.insert(
                        key,
                        Ring {
                            cue: v.cue,
                            preview: v.preview,
                            ends: (v.run.0 % 11 != 5).then_some(from + RING),
                            stopped: [stopped, fade].into_iter().flatten().min(),
                        },
                    );
                    if reports(v.run).0 {
                        let (cue, run) = (v.cue, v.run);
                        events.push((from, Input::TailBegan { cue, run, at: from }));
                    }
                }
                self.dead.insert(key, v);
            }
        }
        let quiet: Vec<(RunId, SampleTime)> = (self.rings.iter())
            .filter_map(|(run, r)| Some((*run, r.over().filter(|e| *e <= t)?)))
            .collect();
        for (run, at) in quiet {
            if let Some(Ring { cue, .. }) = self.rings.remove(&run)
                && reports(run).1
            {
                events.push((at, Input::TailEnded { cue, run, at }));
            }
        }
        for v in self.dead.values_mut() {
            v.drain_dead(t, &mut events);
        }
        let done: Vec<RunId> = self
            .dead
            .iter()
            .filter(|(_, v)| v.cmds.is_empty())
            .map(|(k, _)| *k)
            .collect();
        for key in done {
            if let Some(v) = self.dead.remove(&key) {
                self.ended.insert(key, v.cue);
            }
        }
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.late)
            .into_iter()
            .partition(|(at, _)| *at <= t);
        self.late = later;
        events.extend(due);
        events.sort_by_key(|(at, _)| *at);
        events.into_iter().map(|(_, e)| e).collect()
    }

    /// When the show next hears from the mixer. Previews are not the show's: they must not
    /// move the clock, or a run with previews and one without would not share a timeline.
    fn next_event_time(&self) -> Option<SampleTime> {
        // Reports already on their way (the end of a resumed voice that had ended) count too.
        let late = self.late.iter().filter(
            |(_, e)| !matches!(e, Input::ActionEnded { run, .. } if run.0 >= PREVIEW_RUN_BASE),
        );
        // So does the end an ended voice owes a resume, seek or move still on its way: the
        // engine waits for it under the fresh id.
        let owed = self
            .dead
            .values()
            .filter(|v| !v.preview)
            .filter_map(Voice::owed_report);
        self.voices
            .values()
            .filter(|v| !v.preview)
            .filter_map(Voice::next_time)
            .chain(late.map(|(at, _)| *at))
            .chain(owed)
            .chain(
                (self.rings.values())
                    .filter(|r| !r.preview)
                    .filter_map(Ring::over),
            )
            .min()
    }
}

// ----- the run -----

/// What the call was, for the rules that depend on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// An operator input; `trigger` if it may start cues.
    Operator { trigger: bool },
    /// Mixer feedback about a show voice.
    Feedback,
    /// Preview input, or feedback about a preview voice: invisible to the show.
    PreviewSide,
    /// The tick on the sample a panic fade ends on.
    PanicEnd,
}

struct Outcome {
    /// Every action, in order.
    raw: Vec<Action>,
    /// What the show can notice: no preview actions, no warnings of preview calls.
    shown: Vec<Action>,
    /// What each `DeviceLost` of the run found: a running group, a paused run, a broken run
    /// with its continue pending.
    lost: Vec<&'static str>,
    /// What else the run got to (`Run::reached`).
    reached: BTreeSet<&'static str>,
}

struct Run {
    /// Where a crossfade last sent the rise and the fall of each run's voice.
    crossed: BTreeMap<RunId, (Option<CrossTo>, Option<CrossTo>)>,
    ws: Workspace,
    engine: CueEngine,
    last: Option<Workspace>,
    sim: Sim,
    previews: bool,
    dup: bool,
    /// `cues_broken_at_run_time_never_auto_follow`: the cues that broke at run time so far, and
    /// the rule being checked.
    follow_rule: bool,
    tainted: BTreeSet<CueId>,
    lookahead: u64,
    list: CueListId,
    now: SampleTime,
    /// A panic fade under way: its end, and whether no operator trigger came during it.
    watch: Option<(SampleTime, bool)>,
    /// The last sample the panic's call committed deadlines on.
    panic_horizon: SampleTime,
    /// The state of every cue as the reported changes tell it.
    reported: BTreeMap<CueId, CueState>,
    /// Those of them reported broken for a failure of their run.
    failed: BTreeSet<CueId>,
    seen: BTreeSet<CueId>,
    /// The latest sample a command was sent for, per voice (run id), across calls.
    last_at: BTreeMap<RunId, SampleTime>,
    /// The latest sample a Fade that was scrubbed goes on from: its levels step to the new point
    /// over 10 ms, and what follows for those voices comes after that, whatever the window.
    stepped: SampleTime,
    /// Cue starts at one `now` so far, across calls, and the most there may be:
    /// `(now, starts, limit)`.
    starts_at: (SampleTime, usize, usize),
    input: Input,
    held: Vec<Input>,
    raw: Vec<Action>,
    shown: Vec<Action>,
    lost: Vec<&'static str>,
    /// The cues whose effects sound on after them, as the reports tell it.
    tailing: BTreeSet<CueId>,
    /// Cues shown as previewing, as the engine told.
    previewing: BTreeSet<CueId>,
    /// Those told to be fading out in a panic.
    fading: BTreeSet<CueId>,
    /// The last `GroupWarningChanged` of each group (absent: none reported, so no warning).
    group_warnings: BTreeMap<CueId, bool>,
    /// The playhead of `list` as the reports tell it.
    ph: Option<CueId>,
    /// Groups that have been active (or were when the playhead entered them) since the playhead
    /// last entered them other than by the GO on the group itself: only such a group can have
    /// fired a continue the playhead may skip when it leaves the group.
    since_entry: BTreeSet<CueId>,
    /// The groups around the playhead when last looked at (after each move and each call).
    ph_around: Vec<CueId>,
    /// Playlist children that failed while paused, as of the failure (a later move or mode
    /// change does not undo it): they show `paused` with no voice until they leave `paused`.
    held_in_playlist: BTreeSet<CueId>,
    /// Cues moved out of a group by a model edit, with that group: a group goes on waiting on a
    /// run that started in it wherever the cue is moved, so it can run with none of its own
    /// children busy while such a cue is. Dropped when that run ends, or when the group ends,
    /// is stopped or starts a new run (it lets go of them then).
    moved_out_of: Vec<(CueId, CueId)>,
    /// Playlists whose mode was edited from shuffled: a pass begun shuffled keeps its order to
    /// its end, so list order does not tell which child comes next.
    edited_from_shuffled: BTreeSet<CueId>,
    /// Groups whose children were put in another order: a child on its way out may now come after the
    /// one its playlist went to, so play next goes to it again, as the mark says.
    reordered: BTreeSet<CueId>,
    /// Cues' own panics under way (`PanicCue`): when their fade ends, the cues they fade out (the
    /// cue and those inside it), and which of those have been started again since.
    cue_panics: Vec<CuePanic>,
    /// A cue's own panic has been pressed in this run, so a stopping cue may be fading in one.
    own_panics: bool,
    /// What the run got to that the coverage test asks for (beside `lost`).
    reached: BTreeSet<&'static str>,
    /// A Video cue started for its end time to be edited at the next step, and that time.
    end_edit: Option<(CueId, Option<f64>)>,
}

struct CuePanic {
    start: SampleTime,
    end: SampleTime,
    tree: BTreeSet<CueId>,
    restarted: BTreeSet<CueId>,
}

fn preview_action(a: &Action) -> bool {
    match a {
        Action::PreviewStart { .. }
        | Action::PreviewStop { .. }
        | Action::PreviewChanged { .. }
        | Action::PreviewFading { .. } => true,
        // Pause All / Resume All pause and resume previews too (QLab check V4).
        // A seek moves a preview with the show cue.
        Action::PauseVoice { run, .. }
        | Action::ResumeVoice { run, .. }
        | Action::SeekVoice { run, .. } => run.0 >= PREVIEW_RUN_BASE,
        _ => false,
    }
}

impl Run {
    fn new(case: &Case, previews: bool) -> Self {
        let mut ws = workspace(build(&case.specs));
        ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
        ws.settings.min_go_interval = f64::from(case.min_go) * 0.3;
        ws.settings.panic_duration = [0.0, 0.01, 0.4][usize::from(case.panic)];
        let ids = all_ids(&ws);
        let seen: BTreeSet<CueId> = ids.iter().copied().collect();
        let dup = seen.len() != ids.len();
        Self {
            crossed: BTreeMap::new(),
            ws,
            engine: CueEngine::new(EngineConfig::new(1000, case.lookahead, 7).unwrap()),
            last: None,
            sim: Sim::default(),
            previews,
            dup,
            follow_rule: false,
            tainted: BTreeSet::new(),
            lookahead: case.lookahead,
            list: list_id(1),
            now: 0,
            watch: None,
            panic_horizon: 0,
            reported: BTreeMap::new(),
            failed: BTreeSet::new(),
            seen,
            last_at: BTreeMap::new(),
            stepped: 0,
            starts_at: (0, 0, 0),
            input: Input::Tick,
            held: Vec::new(),
            raw: Vec::new(),
            shown: Vec::new(),
            lost: Vec::new(),
            tailing: BTreeSet::new(),
            previewing: BTreeSet::new(),
            fading: BTreeSet::new(),
            group_warnings: BTreeMap::new(),
            ph: None,
            since_entry: BTreeSet::new(),
            ph_around: Vec::new(),
            held_in_playlist: BTreeSet::new(),
            moved_out_of: Vec::new(),
            edited_from_shuffled: BTreeSet::new(),
            reordered: BTreeSet::new(),
            cue_panics: Vec::new(),
            own_panics: false,
            reached: BTreeSet::new(),
            end_edit: None,
        }
    }

    /// The playhead is now inside the groups `around` (outermost first), having come from
    /// `from`: each group it was not in before has been entered and starts a new visit, unless
    /// it was entered from the group itself or was active (now, or in this call).
    fn enter(&mut self, around: Vec<CueId>, from: Option<CueId>, active_now: &BTreeSet<CueId>) {
        let before = std::mem::replace(&mut self.ph_around, around);
        for &g in &self.ph_around {
            if before.contains(&g) || from == Some(g) {
                continue;
            }
            let active = active_now.contains(&g)
                || self.reported.get(&g).is_some_and(|s| {
                    !matches!(s, CueState::Idle | CueState::Broken | CueState::Loaded)
                });
            if active {
                self.since_entry.insert(g);
            } else {
                self.since_entry.remove(&g);
            }
        }
    }

    fn horizon(&self) -> SampleTime {
        self.now + self.lookahead.saturating_sub(1)
    }

    /// Whether a voice that has ended is let ring, of the show (`false`) or a preview.
    fn lets_ring(&self, preview: bool) -> bool {
        (self.sim.known.iter())
            .any(|r| (r.0 >= PREVIEW_RUN_BASE) == preview && self.engine.lets_ring(*r))
    }

    /// The next deadline that is not of what a preview still sounds: that one must not move the
    /// clock (as [`Sim::next_event_time`]).
    fn show_deadline(&self) -> Option<SampleTime> {
        if !self.lets_ring(true) {
            return self.engine.next_deadline();
        }
        let mut engine = self.engine.clone();
        for (run, ring) in self.sim.rings.iter().filter(|(_, r)| r.preview) {
            let (cue, run, at) = (ring.cue, *run, self.now);
            handle_all(&mut engine, &self.ws, Input::TailEnded { cue, run, at }, at);
        }
        for (run, cue) in &self.sim.ended {
            if run.0 >= PREVIEW_RUN_BASE && engine.lets_ring(*run) {
                let (cue, run, at) = (*cue, *run, self.now);
                handle_all(&mut engine, &self.ws, Input::TailEnded { cue, run, at }, at);
            }
        }
        engine.next_deadline()
    }

    /// Whether some cue has this second-trigger option.
    fn any_option(&self, option: SecondTrigger) -> bool {
        let mut found = false;
        for list in &self.ws.cue_lists {
            each(&list.cues, &mut |c| found |= c.second_trigger == option);
        }
        found
    }

    /// Whether every id has named one cue all along. A duplicate id shares one runtime between
    /// cues (of kinds that can differ, once the first of them is deleted), so the rules about
    /// what a cue's runtime holds do not apply to such a workspace; duplicates are there to make
    /// trigger cycles.
    fn unique_ids(&self) -> bool {
        !self.dup
    }

    /// Keeps `crossed` up with `actions`: only a voice that was started is crossfaded.
    fn follow_crossfades(&mut self, actions: &[Action]) -> Check {
        for action in actions {
            match action {
                Action::StartVoice { run, .. } => {
                    self.crossed.insert(*run, (None, None));
                }
                Action::CrossVoice { run, side, to, .. } => {
                    let sides = self.crossed.get_mut(run);
                    prop_assert!(sides.is_some(), "a crossfade of {:?}, not started", run);
                    if let Some((rise, fall)) = sides {
                        match side {
                            CrossSide::Rise => *rise = Some(*to),
                            CrossSide::Fall => *fall = Some(*to),
                        }
                    }
                }
                Action::ResumeVoice {
                    paused: from, run, ..
                }
                | Action::SeekVoice { from, run, .. }
                | Action::RelocateVoice { from, run, .. } => {
                    if let Some(sides) = self.crossed.remove(from) {
                        self.crossed.insert(*run, sides);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// One `handle` call, with the per-call rules.
    fn call(&mut self, input: Input, kind: Kind) -> Check {
        if kind == Kind::PreviewSide {
            // What is due is carried out in a call of its own, so the one that only concerns a
            // preview has nothing of the show's to mix its warnings with.
            self.call(Input::Tick, Kind::Operator { trigger: false })?;
        }
        self.input = input.clone();
        let now = self.now;
        let is_panic = input == Input::PANIC;
        let is_reset_all = input == Input::ResetAll;
        let is_hard_stop_all = input == Input::HardStopAll;
        let is_stop_all = input == Input::StopAll || is_hard_stop_all;
        let cue_panic = match input {
            Input::PanicCue { cue } | Input::PanicCueInBatch { cue } => Some(cue),
            _ => None,
        };
        let actions = handle_as_binary(&mut self.engine, &self.ws, &mut self.last, input, now);
        prop_assert!(
            self.engine.runs_match(),
            "what is kept of the runs is stale"
        );
        self.follow_crossfades(&actions)?;
        // Reset All: the workspace as just opened (only static problems remain).
        if is_reset_all {
            prop_assert!(self.engine.next_deadline().is_none());
            prop_assert!(self.engine.panic_end().is_none());
            for (id, state) in self.engine.cue_states() {
                prop_assert_eq!(state, CueState::Broken, "cue {} after Reset All", id);
            }
            for list in &self.ws.cue_lists {
                prop_assert_eq!(
                    self.engine.playhead(list.id),
                    list.cues.first().map(|c| c.id)
                );
            }
        }
        // Deadlines in `now .. now + lookahead` are committed (end excluded).
        let horizon = self.horizon();
        if matches!(self.input, Input::Scrub { .. }) {
            self.stepped = self.stepped.max(horizon) + 10;
        }
        let latest = horizon.max(self.stepped);
        if std::env::var_os("OPENLAB_PROP_TRACE").is_some() {
            eprintln!("t={now} {:?}\n    -> {:?}", self.input, actions);
        }
        self.raw.extend(actions.iter().cloned());
        self.shown.extend(
            actions
                .iter()
                .filter(|a| {
                    !preview_action(a)
                        && !(kind == Kind::PreviewSide && matches!(a, Action::Warning(_)))
                })
                .cloned(),
        );

        let mut starts = 0usize;
        let (mut arm, mut list_arm) = (Vec::new(), Vec::new());
        let ph_before = self.ph;
        let mut moves = 0usize;
        let failed_before = self.failed.clone();
        // Groups reported active in this call.
        let mut active_now: BTreeSet<CueId> = BTreeSet::new();
        // Cues active when the call began: the engine follows an edit before it carries out the
        // call's deadlines, so a group the edit puts the playhead into is entered while it is
        // still in this state, and a continue it fires later in the call belongs to the visit.
        let active_before: BTreeSet<CueId> = self
            .reported
            .iter()
            .filter(|(_, s)| !matches!(s, CueState::Idle | CueState::Broken | CueState::Loaded))
            .map(|(c, _)| *c)
            .collect();
        for action in &actions {
            match action {
                Action::PlayheadChanged { list, cue, .. } if *list == self.list => {
                    moves += 1;
                    let cues = &self.ws.cue_lists[0].cues;
                    let new = cue.map(|n| groups_around(cues, n)).unwrap_or_default();
                    // (From the group itself into it: a GO on the group, whose run's continue
                    // belongs to this visit. Stepping in from the group also lands here, where
                    // the engine forgets more: this side only checks less.)
                    let from = self.ph;
                    self.enter(new, from, &active_now);
                    self.ph = *cue;
                }
                Action::PreviewFading { cue, .. } => {
                    prop_assert!(self.previewing.contains(cue));
                    self.fading.insert(*cue);
                }
                Action::PreviewChanged { cue, active, .. } => {
                    self.fading.remove(cue);
                    if *active {
                        self.previewing.insert(*cue);
                    } else {
                        self.previewing.remove(cue);
                    }
                }
                Action::CrossfadeChanged { out, at, .. } => {
                    prop_assert!(*at <= horizon);
                    if *out {
                        self.reached.insert("crossfaded out");
                    }
                }
                Action::TailChanged { cue, tailing, at } => {
                    prop_assert!(*at <= horizon);
                    let changed = if *tailing {
                        self.reached.insert("tail heard");
                        self.tailing.insert(*cue)
                    } else {
                        self.tailing.remove(cue)
                    };
                    prop_assert!(changed, "repeated report of the tail of {}", cue);
                }
                Action::GroupWarningChanged { group, warning } => {
                    let previous = self.group_warnings.insert(*group, *warning);
                    prop_assert_ne!(
                        previous.unwrap_or(false),
                        *warning,
                        "repeated warning report of {}",
                        group
                    );
                }
                Action::StateChanged { cue, state, at } => {
                    let previous = self.reported.get(cue).copied().unwrap_or(CueState::Idle);
                    let failed =
                        *state == CueState::Broken && self.engine.broken_reason(*cue).is_some();
                    if failed {
                        self.failed.insert(*cue);
                    } else {
                        self.failed.remove(cue);
                    }
                    // Broken again only as its reason comes or goes in this call.
                    let was_failed = failed_before.contains(cue);
                    prop_assert!(
                        previous != *state || failed != was_failed,
                        "repeated report of {} as {:?} ({:?})",
                        cue,
                        state,
                        self.input
                    );
                    if *state == CueState::PreWaiting && previous != CueState::Paused {
                        starts += 1;
                    }
                    // A start reports pre-waiting first; only a resume or the end of a fade
                    // comes back to running. (A group adopted by a child started on its own went
                    // from idle to running.)
                    if *state == CueState::Running {
                        prop_assert!(
                            matches!(
                                previous,
                                CueState::PreWaiting | CueState::Paused | CueState::Fading
                            ),
                            "{} went from {:?} to running ({:?})",
                            cue,
                            previous,
                            self.input
                        );
                    }
                    // Deadlines in the window are committed; none beyond it.
                    prop_assert!(*at <= horizon, "state change dated {at} after {horizon}");
                    self.reported.insert(*cue, *state);
                    if *state != CueState::Paused {
                        self.held_in_playlist.remove(cue);
                    }
                    // A moved cue's run that ends, or a group that ends or is stopped (it lets
                    // go of the cues moved out of it), no longer ties the two together.
                    let ended = matches!(state, CueState::Idle | CueState::Loaded);
                    // (A group's new run lets go of them too.) A cue moved deeper into the
                    // group's own tree is still inside it, so the group keeps waiting on it.
                    let stopping = matches!(state, CueState::Stopping | CueState::PreWaiting);
                    let cues = &self.ws.cue_lists[0].cues;
                    self.moved_out_of.retain(|(m, g)| {
                        !(ended && m == cue)
                            && !(g == cue
                                && (ended || (stopping && !groups_around(cues, *m).contains(g))))
                    });
                    self.seen.insert(*cue);
                    if !matches!(state, CueState::Idle | CueState::Broken | CueState::Loaded) {
                        self.since_entry.insert(*cue);
                        active_now.insert(*cue);
                    }
                }
                Action::StartVoice { at, .. }
                | Action::StopVoice { at, .. }
                | Action::PauseVoice { at, .. }
                | Action::ResumeVoice { at, .. }
                | Action::Ramp { at, .. }
                | Action::DevampVoice { at, .. }
                | Action::SeekVoice { at, .. }
                | Action::RelocateVoice { at, .. }
                | Action::PreviewStart { at, .. }
                | Action::PreviewStop { at, .. } => {
                    prop_assert!(
                        *at >= now && *at <= latest,
                        "voice action {:?} dated {} outside {}..={}",
                        action,
                        at,
                        now,
                        latest
                    );
                }
                Action::SetArmed { cue, armed } => arm.push((*cue, *armed)),
                Action::SetListArmed { armed, .. } => list_arm.push(*armed),
                _ => {}
            }
            // Commands for one voice never go backwards in time (committed ones cannot be
            // withdrawn or overtaken); a resume continues the paused voice's sequence.
            let timed = match action {
                Action::StartVoice { run, at, .. }
                | Action::StopVoice { run, at, .. }
                | Action::PauseVoice { run, at, .. }
                | Action::Ramp { run, at, .. }
                | Action::DuckVoice { run, at, .. }
                | Action::CrossVoice { run, at, .. }
                | Action::DevampVoice { run, at, .. }
                | Action::PreviewStart { run, at, .. }
                | Action::PreviewStop { run, at, .. } => Some((*run, *run, *at)),
                Action::ResumeVoice {
                    run, paused, at, ..
                } => Some((*paused, *run, *at)),
                Action::SeekVoice { run, from, at, .. }
                | Action::RelocateVoice { run, from, at, .. } => Some((*from, *run, *at)),
                _ => None,
            };
            if let Some((before, after, at)) = timed {
                let previous = self.last_at.get(&before).copied().unwrap_or(0);
                prop_assert!(
                    at >= previous,
                    "voice {:?} went back from {} to {}",
                    before,
                    previous,
                    at
                );
                self.last_at.insert(after, at);
            }
        }
        // An edit can put the playhead into a group without moving it (its cue dragged in): the
        // groups around it are compared with the last ones seen, as the engine does.
        let around = self
            .ph
            .map(|p| groups_around(&self.ws.cue_lists[0].cues, p))
            .unwrap_or_default();
        let active: BTreeSet<CueId> = active_now.union(&active_before).copied().collect();
        self.enter(around, None, &active);
        // No cue is passed over when a GO leaves a group that fires no continue (Playhead):
        // the group has not been active since the playhead entered it and is
        // not running now, so its continue targets never fire, and the playhead must stand on
        // the cue right after the outermost group it leaves.
        if self.unique_ids()
            && matches!(self.input, Input::Go { .. })
            && moves == 1
            && !actions
                .iter()
                .any(|a| matches!(a, Action::GoIgnored { .. }))
            // A GO from a skipped cue acts on the next cue that is there (maybe outside the
            // group): this rule is about a GO on the playhead cue itself.
            && !ph_before
                .and_then(|p| self.ws.find_cue(p))
                .is_some_and(|c| c.skipped(c.armed))
        {
            let cues = &self.ws.cue_lists[0].cues;
            let old = ph_before
                .map(|o| groups_around(cues, o))
                .unwrap_or_default();
            let new = self.ph.map(|n| groups_around(cues, n)).unwrap_or_default();
            let left: Vec<CueId> = old.into_iter().filter(|g| !new.contains(g)).collect();
            let idle = left.iter().all(|g| {
                !self.since_entry.contains(g)
                    && matches!(self.engine.state(*g), CueState::Idle | CueState::Broken)
            });
            if let Some(&outer) = left.first()
                && idle
            {
                let positions = CueEngine::playhead_positions(&self.ws, self.list);
                let mut inside = Vec::new();
                if let Some(g) = self.ws.find_cue(outer) {
                    flatten(g.children(), &mut inside);
                }
                let at = positions.iter().position(|p| *p == outer).unwrap();
                // Skipped cues (disarmed, "skip if disarmed") are not there: the playhead
                // stands on the first position after the group that is, a skipped group's
                // children passed over with it.
                let mut next = at + 1 + inside.len();
                let expected = loop {
                    let Some(p) = positions.get(next).copied() else {
                        break None;
                    };
                    let Some(c) = self.ws.find_cue(p) else {
                        break Some(p);
                    };
                    if !c.skipped(c.armed) {
                        break Some(p);
                    }
                    let mut below = Vec::new();
                    flatten(c.children(), &mut below);
                    next += 1 + below.len();
                };
                prop_assert_eq!(
                    self.ph,
                    expected,
                    "GO left group {} for {:?}, passing over cues",
                    outer,
                    self.ph
                );
            }
        }
        // A cycle is cut: across every call at one `now`.
        let limit = 2 * CHAIN_WORK;
        if self.starts_at.0 != now {
            self.starts_at = (now, 0, 0);
        }
        self.starts_at.1 += starts;
        self.starts_at.2 = self.starts_at.2.max(limit);
        prop_assert!(
            self.starts_at.1 <= self.starts_at.2,
            "{} starts at {} (limit {})",
            self.starts_at.1,
            now,
            self.starts_at.2
        );
        // Preview actions only for audio cues, with ids apart from the show's.
        for action in &actions {
            if let Action::PreviewStart { run, .. } | Action::PreviewStop { run, .. } = action {
                prop_assert!(run.0 >= PREVIEW_RUN_BASE);
            }
            if let Action::StartVoice { run, .. } | Action::LoadVoice { run, .. } = action {
                prop_assert!(run.0 < PREVIEW_RUN_BASE);
            }
        }
        if actions.iter().any(|a| {
            matches!(
                a,
                Action::SeekVoice { .. } | Action::StartVoice { .. } | Action::PreviewStart { .. }
            )
        }) {
            let ws = &self.ws;
            self.sim.effects = (ws.cues())
                .filter_map(|c| ws.find_cue(c.id))
                .filter(|c| c.kind.effects().is_some_and(|e| !e.is_empty()))
                .map(|c| c.id)
                .collect();
            self.sim.videos = (ws.cues())
                .filter_map(|c| match ws.find_cue(c.id).map(|f| &f.kind) {
                    Some(CueKind::Video { timing, .. }) => Some((
                        c.id,
                        Picture {
                            hold: timing.hold_at_end,
                            loops: timing.last_slice_play_count == PlayCount::Endless
                                || timing
                                    .slices
                                    .iter()
                                    .any(|m| m.play_count == PlayCount::Endless),
                        },
                    )),
                    _ => None,
                })
                .collect();
        }
        for action in &actions {
            let picture = match action {
                Action::DevampVoice { cue, .. }
                | Action::StopVoice { cue, .. }
                | Action::StateChanged { cue, .. } => self.sim.videos.get(cue),
                _ => None,
            };
            let Some(picture) = picture else {
                continue;
            };
            match action {
                Action::DevampVoice { .. } if picture.hold => {
                    self.reached.insert("devamp of a held picture");
                }
                Action::DevampVoice { .. } => {
                    self.reached.insert("devamp of a picture");
                }
                Action::StateChanged {
                    state: CueState::Fading,
                    ..
                } => {
                    self.reached.insert("picture faded");
                }
                Action::StopVoice { .. } if picture.hold => {
                    self.reached.insert("held picture stopped");
                }
                _ => {}
            }
        }
        self.sim.apply(&actions);
        prop_assert!(self.sim.errors.is_empty(), "{:?}", self.sim.errors);
        // No call runs away (a cycle is cut by the chain bound).
        prop_assert!(
            actions.len() <= 2 * CHAIN_WORK,
            "{} actions in one call",
            actions.len()
        );
        // Nothing due is left for later: no deadline at or before `now`, nor anywhere in the
        // window the call committed (Deadlines, lookahead).
        prop_assert!(
            self.engine.next_deadline().is_none_or(|d| d > horizon),
            "a deadline at {:?} is left after the call at {} ({:?})",
            self.engine.next_deadline(),
            now,
            self.input
        );
        self.check_own_panics(&actions, cue_panic)?;
        // Stop All: nothing active, loaded or pending, no panic window, no preview, and every
        // voice of the show has its stop on its way (Stop All).
        if is_stop_all {
            self.reached.insert("Stop All");
            // (All that may go on is what effects still sound, and that only after Stop All.)
            // (Fading out already or not; a stopped preview has its 50 ms.)
            let soon = horizon.max(now + 50);
            for (run, r) in &self.sim.rings {
                prop_assert!(
                    r.stopped.is_none_or(|s| s <= soon)
                        && (r.stopped.is_some() || !is_hard_stop_all),
                    "{run:?} {r:?} after Stop All"
                );
            }
            if is_hard_stop_all {
                self.reached.insert("Hard Stop All");
                prop_assert!(!self.lets_ring(false) && !self.lets_ring(true));
            }
            prop_assert!(
                self.engine.next_deadline().is_none() || self.lets_ring(false),
                "a deadline survived Stop All"
            );
            prop_assert!(self.engine.panic_end().is_none());
            prop_assert!(self.engine.previewing().next().is_none());
            for (id, state) in self.engine.cue_states() {
                prop_assert!(
                    !state.is_active() && state != CueState::Loaded,
                    "cue {} {:?} after Stop All",
                    id,
                    state
                );
            }
            prop_assert!(
                self.sim.loaded.is_empty(),
                "streams left after Stop All: {:?}",
                self.sim.loaded
            );
            for v in self.sim.voices.values().filter(|v| !v.preview) {
                prop_assert!(
                    v.has_pending_stop()
                        || v.stop_end.is_some_and(|e| e <= horizon)
                        || (v.told && v.over_by(horizon)),
                    "voice {:?} of {} survived Stop All",
                    v.run,
                    v.cue
                );
            }
        }
        // The sleep-prevention query agrees with the reported states.
        prop_assert_eq!(
            self.engine.has_active_cues(),
            self.engine.cue_states().any(|(_, s)| s.is_active())
        );
        // Only audio cues and video cues (whose sound a Fade cue fades) have levels to fade.
        for (id, state) in self.engine.cue_states() {
            if state == CueState::Fading {
                let has_levels = matches!(
                    self.ws.find_cue(id).map(|c| &c.kind),
                    Some(CueKind::Audio { .. } | CueKind::Video { .. })
                );
                prop_assert!(has_levels, "cue {} fading", id);
            }
        }
        // The binary applies Arm/Disarm changes to the model before the next call.
        for (cue, armed) in arm {
            if let Some(c) = find_mut(&mut self.ws.cue_lists[0].cues, cue) {
                c.armed = armed;
            }
        }
        for armed in list_arm {
            self.ws.cue_lists[0].settings.armed = armed;
        }

        // A cue that broke at run time never auto-follows (rule 2): in a list where only a cue's
        // own continue can start the cue after it (no auto-continue, no controls), a start that
        // does not come from a GO is the previous cue's auto-follow, so that cue must have run to
        // its end or been skipped for static problems (QLab check P5).
        if self.follow_rule {
            // (A failure before the voice played, `StartFailed`, is a skip: no taint.)
            // A failure that comes after the planned end takes nothing back: what the end started
            // in this same call is reported before the cue is, so the cue counts as broken from
            // that report on. One that is not reported broken counts from the start of the call.
            let failed = match self.input {
                Input::ActionFailed { cue, .. } if self.engine.broken_reason(cue).is_some() => {
                    Some(cue)
                }
                _ => None,
            };
            let breaks = |action: &Action| {
                matches!(action, Action::StateChanged { cue, state: CueState::Broken, .. }
                    if Some(*cue) == failed)
            };
            if let Some(cue) = failed
                && !actions.iter().any(breaks)
            {
                self.tainted.insert(cue);
            }
            if !matches!(self.input, Input::Go { .. }) {
                let cues = &self.ws.cue_lists[0].cues;
                for action in &actions {
                    if breaks(action) {
                        self.tainted.extend(failed);
                    }
                    let Action::StateChanged {
                        cue,
                        state: CueState::PreWaiting,
                        ..
                    } = action
                    else {
                        continue;
                    };
                    let i = cues.iter().position(|c| c.id == *cue).unwrap();
                    prop_assert!(i > 0, "cue {} started with no GO", cue);
                    let before = &cues[i - 1];
                    prop_assert!(
                        before.continue_mode == ContinueMode::AutoFollow
                            && !self.tainted.contains(&before.id),
                        "cue {} started by the auto-follow of {} which {}",
                        cue,
                        before.id,
                        if self.tainted.contains(&before.id) {
                            "broke"
                        } else {
                            "does not follow"
                        }
                    );
                }
            }
        }
        // Panic bookkeeping (Panic, "After it").
        let trigger = matches!(kind, Kind::Operator { trigger: true });
        if kind == Kind::PanicEnd {
            if let Some((_, true)) = self.watch.take() {
                // (A preview played during the fade may ring on: it was not there to panic.)
                prop_assert!(self.engine.next_deadline().is_none() || self.lets_ring(true));
                prop_assert!(!self.lets_ring(false), "a tail survived a panic");
                for r in self.sim.rings.values().filter(|r| !r.preview) {
                    prop_assert!(r.stopped.is_some(), "{r:?} survived a panic");
                }
                prop_assert!(self.engine.panic_end().is_none());
                for (id, state) in self.engine.cue_states() {
                    prop_assert!(!state.is_active(), "cue {} {:?} after a panic", id, state);
                }
                // The mixer holds no show voice either (a stop dated on the end sample has
                // been carried out by the time the sim reaches it).
                // (A voice committed to start beyond the end, in the lookahead window, is
                // stopped on its own start sample.)
                // (Nor is one whose own fade-out was committed to end inside that window.)
                for v in self.sim.voices.values() {
                    prop_assert!(
                        v.preview
                            || v.has_pending_stop()
                            || v.stop_end.is_some_and(|e| e <= self.panic_horizon)
                            // (Nor one whose known length ends inside it: the engine carried
                            // that end out ahead, so there was nothing left to stop.)
                            || (v.told
                                && matches!(v.natural(), Some((n, Nat::End))
                                    if n <= self.panic_horizon)),
                        "voice {:?} of {} survived a panic",
                        v.run,
                        v.cue
                    );
                }
            }
        } else if let Some((_, clean)) = self.watch.as_mut()
            && !is_panic
        {
            if *clean && !trigger {
                for action in &actions {
                    let started = matches!(
                        action,
                        Action::StartVoice { .. }
                            | Action::StateChanged {
                                state: CueState::PreWaiting,
                                ..
                            }
                    );
                    prop_assert!(
                        !started,
                        "{:?} during a panic fade ({:?})",
                        action,
                        self.input
                    );
                }
            }
            if trigger {
                *clean = false;
            }
        }
        if is_panic {
            self.panic_horizon = horizon;
            // Previews go with a panic (Preview), marked until they are silent.
            let fades = self.engine.panic_end().is_some();
            for cue in self.engine.previewing() {
                prop_assert!(fades && !self.engine.is_previewing(cue));
            }
            match self.engine.panic_end() {
                Some(end) => {
                    prop_assert!(end > now);
                    self.watch = Some((end, true));
                }
                None => {
                    // An immediate panic (or a second press): nothing left at once.
                    let soon = horizon.max(now + 50);
                    for (run, r) in &self.sim.rings {
                        prop_assert!(
                            r.stopped.is_some_and(|s| s <= soon),
                            "{run:?} {r:?} after a second panic"
                        );
                    }
                    self.watch = None;
                    prop_assert!(self.engine.next_deadline().is_none());
                    for (id, state) in self.engine.cue_states() {
                        prop_assert_eq!(state, CueState::Broken, "cue {} after a panic", id);
                    }
                }
            }
        }
        self.check_playlist_marks()
    }

    /// A cue's own panic (Stop All and a cue's own panic): the cue and everything in it fade out
    /// or stop at once, no voice of theirs starts afterwards unless the cue is started again,
    /// and [`Run::settle`] finds them all inactive once the fade is over. Other cues go on.
    fn check_own_panics(&mut self, actions: &[Action], pressed: Option<CueId>) -> Check {
        for action in actions {
            for watch in &mut self.cue_panics {
                match action {
                    // Started again (a group adopted by a child started on its own goes from
                    // idle to running).
                    Action::StateChanged {
                        cue,
                        state: CueState::PreWaiting | CueState::Running,
                        ..
                    } if watch.tree.contains(cue) => {
                        watch.restarted.insert(*cue);
                    }
                    Action::StartVoice { cue, .. } => prop_assert!(
                        !watch.tree.contains(cue) || watch.restarted.contains(cue),
                        "{} started a voice after its panic ({:?})",
                        cue,
                        self.input
                    ),
                    _ => {}
                }
            }
        }
        let Some(cue) = pressed else {
            return Ok(());
        };
        self.own_panics = true;
        self.reached.insert(match self.input {
            Input::PanicCueInBatch { .. } => "own panic in a batch",
            _ => "own panic",
        });
        // (A duplicate id shares one runtime between cues.)
        if !self.unique_ids() {
            return Ok(());
        }
        let mut tree = vec![cue];
        if let Some(c) = self.ws.find_cue(cue) {
            flatten(c.children(), &mut tree);
        }
        for id in &tree {
            let state = self.engine.state(*id);
            prop_assert!(
                state == CueState::Stopping || !state.is_active(),
                "{} {:?} after the panic of {}",
                id,
                state,
                cue
            );
        }
        let frames = (self.ws.settings.panic_duration * 1000.0).round() as u64;
        self.cue_panics.push(CuePanic {
            start: self.now,
            end: self.now + frames,
            tree: tree.into_iter().collect(),
            restarted: BTreeSet::new(),
        });
        Ok(())
    }

    /// Oracle for the cue list's mark: for every Playlist group not running, the child the
    /// engine marks as next is the one a start of the group plays (tried on a copy of the
    /// engine at this `now`). A shuffled one marks none until its order is drawn.
    ///
    /// A cue that has gone round and round on this sample is not started there again, so that a cycle
    /// ends, and the start goes on past it: the mark is for a start on any later one. So where they
    /// differ it is tried on the next sample too.
    fn check_playlist_marks(&self) -> Check {
        self.check_marks_of(&self.engine, self.now)
            .or_else(|wrong| {
                let (mut later, now) = (self.engine.clone(), self.now + 1);
                handle_all(&mut later, &self.ws, Input::Tick, now);
                // A mark that the tick puts right was wrong.
                if !later.playlist_marks().eq(self.engine.playlist_marks()) {
                    return Err(wrong);
                }
                self.check_marks_of(&later, now)
            })
    }

    fn check_marks_of(&self, engine: &CueEngine, now: SampleTime) -> Check {
        // Duplicate ids make "the group's child" ambiguous.
        if self.dup {
            return Ok(());
        }
        let mut playlists = Vec::new();
        each(&self.ws.cue_lists[0].cues, &mut |c| {
            if let CueKind::Group {
                crossfade: _,
                mode:
                    GroupMode::Playlist {
                        shuffle: false,
                        loop_,
                    },
                children,
            } = &c.kind
            {
                let kids: Vec<(CueId, bool)> = children.iter().map(|k| (k.id, k.armed)).collect();
                playlists.push((c.id, *loop_, kids));
            }
        });
        for (group, loop_, children) in playlists {
            // Not running: idle, loaded, broken, or left paused by a lost device (a start clears
            // that once the device is back and plays the group from its beginning).
            if !matches!(
                engine.state(group),
                CueState::Idle | CueState::Broken | CueState::Loaded
            ) && !engine.is_lost(group)
            {
                continue;
            }
            let marked = engine.next_in_playlist(group);
            let mut copy = engine.clone();
            let actions = handle_all(&mut copy, &self.ws, Input::Start { cue: group }, now);
            // Only while the group runs: a child started (or faded) after it ended, by a cue its
            // continue started, is not one the playlist played.
            let running = actions
                .iter()
                .position(|a| {
                    matches!(a, Action::StateChanged { cue, state, .. }
                        if *cue == group && !state.is_active())
                })
                .unwrap_or(actions.len());
            // A child the start plays goes into its pre-wait or its action (a new run, or one
            // resumed). Any other change is not a play: a child already running on its own,
            // paused (or faded) by a cue the group's continue fired while the group runs.
            let started = actions.iter().take(running).find_map(|a| match a {
                Action::StateChanged { cue, state, .. }
                    if children.iter().any(|(k, _)| k == cue)
                        && matches!(state, CueState::PreWaiting | CueState::Running) =>
                {
                    Some(*cue)
                }
                _ => None,
            });
            let at = |id: CueId| children.iter().position(|(k, _)| *k == id);
            if let Some(started) = started {
                // A disarmed child plays only its pre-wait and reports no state of its own when
                // that is zero: the first state reported may be a later child's, after the marked
                // one and disarmed children only.
                let passed = marked.and_then(at).zip(at(started)).is_some_and(|(m, s)| {
                    m <= s
                        && children
                            .get(m..s)
                            .is_some_and(|between| between.iter().all(|(_, armed)| !armed))
                });
                prop_assert!(
                    passed,
                    "playlist {}: marked {:?}, but its start plays {}",
                    group,
                    marked,
                    started
                );
            } else if let Some(m) = marked.and_then(at) {
                // No child reported a state: the start may have taken a child's own run as the
                // one playing. The playlist then plays on from that child, so the next child it
                // marks comes after the marked one; a mark past that child shows up here. Not
                // checked: a looping playlist (it wraps), a child with static problems before
                // the mark (it keeps its timing as the current child although the mark passes
                // over it), and a start that was cut.
                let limited = actions
                    .iter()
                    .any(|a| matches!(a, Action::Warning(EngineWarning::ChainLimit { .. })));
                let problems_before = children
                    .get(..m)
                    .is_some_and(|b| b.iter().any(|(k, _)| !engine.problems(*k).is_empty()));
                if !loop_
                    && !limited
                    && !problems_before
                    && copy.state(group) == CueState::Running
                    && !copy.is_halted(group)
                {
                    let after = copy.next_in_playlist(group);
                    prop_assert!(
                        after.and_then(at).is_none_or(|a| a > m),
                        "playlist {}: marked {:?}, but its start plays a child before it (next \
                         after the start: {:?})",
                        group,
                        marked,
                        after
                    );
                }
            }
        }
        Ok(())
    }

    /// Delivers what the mixer has to report by `now`, as the binary would: one call each.
    /// Reports about previews are held for [`Run::flush_previews`]: a call made only for them
    /// would carry out the show's deadlines at a moment the run without previews does not,
    /// before an edit the step is about to make.
    fn deliver(&mut self) -> Check {
        for _ in 0..10_000 {
            let events = self.sim.step_to(self.now);
            prop_assert!(self.sim.errors.is_empty(), "{:?}", self.sim.errors);
            if events.is_empty() {
                return Ok(());
            }
            for event in events {
                let preview = match &event {
                    Input::ActionEnded { run, .. }
                    | Input::ActionFailed { run, .. }
                    | Input::TailBegan { run, .. }
                    | Input::TailEnded { run, .. }
                    | Input::StartFailed { run, .. } => run.0 >= PREVIEW_RUN_BASE,
                    _ => false,
                };
                if preview {
                    self.held.push(event);
                } else {
                    let failed = match &event {
                        Input::ActionFailed { cue, .. } | Input::StartFailed { cue, .. } => {
                            Some(*cue)
                        }
                        _ => None,
                    };
                    let is_playlist = |g: CueId| {
                        self.ws.find_cue(g).is_some_and(|g| {
                            matches!(
                                g.kind,
                                CueKind::Group {
                                    mode: GroupMode::Playlist { .. },
                                    ..
                                }
                            )
                        })
                    };
                    // In a playlist, or moved out of one that still runs: the playlist goes on
                    // waiting on the run it started, so the run is still its child.
                    let in_playlist = failed.is_some_and(|cue| {
                        groups_around(&self.ws.cue_lists[0].cues, cue)
                            .last()
                            .is_some_and(|g| is_playlist(*g))
                            || self.moved_out_of.iter().any(|(m, g)| {
                                *m == cue
                                    && is_playlist(*g)
                                    && !matches!(
                                        self.engine.state(*g),
                                        CueState::Idle | CueState::Loaded | CueState::Broken
                                    )
                            })
                    });
                    self.call(event, Kind::Feedback)?;
                    if let Some(cue) = failed.filter(|_| in_playlist)
                        && self.engine.state(cue) == CueState::Paused
                    {
                        self.held_in_playlist.insert(cue);
                    }
                }
            }
        }
        prop_assert!(false, "the mixer kept reporting at {}", self.now);
        Ok(())
    }

    /// Reports what previews' voices did, after the step's own call.
    fn flush_previews(&mut self) -> Check {
        for event in std::mem::take(&mut self.held) {
            self.call(event, Kind::PreviewSide)?;
        }
        Ok(())
    }

    /// Moves the clock to `t`, stopping on the way where a panic fade ends.
    fn move_to(&mut self, t: SampleTime) -> Check {
        if let Some((end, _)) = self.watch
            && t >= end
            && end >= self.now
        {
            self.now = end;
            self.deliver()?;
            self.call(Input::Tick, Kind::PanicEnd)?;
            self.deliver()?;
            self.flush_previews()?;
            self.settle()?;
        }
        self.now = self.now.max(t);
        self.deliver()
    }

    /// The rules that hold between calls.
    fn settle(&mut self) -> Check {
        let now = self.now;
        let horizon = self.horizon();
        let list = self.list;
        // Exactly one state per cue, and it is the one last reported.
        for id in &self.seen {
            let reported = self.reported.get(id).copied().unwrap_or(CueState::Idle);
            prop_assert_eq!(
                self.engine.state(*id),
                reported,
                "cue {} ({:?})",
                id,
                self.input
            );
            prop_assert_eq!(
                reported == CueState::Broken && self.engine.broken_reason(*id).is_some(),
                self.failed.contains(id),
                "the failure of cue {} ({:?})",
                id,
                self.input
            );
        }
        // Cues no longer in the workspace are idle.
        for (id, _) in self.engine.cue_states() {
            prop_assert!(self.ws.find_cue(id).is_some());
        }
        // The playhead is past the end or on a position of its list.
        if let Some(p) = self.engine.playhead(list) {
            prop_assert!(CueEngine::playhead_positions(&self.ws, list).contains(&p));
            prop_assert_eq!(
                self.engine.standing_by(&self.ws, list).map(|c| c.id),
                Some(p)
            );
        } else {
            prop_assert!(self.engine.standing_by(&self.ws, list).is_none());
        }
        // Everything due has been done.
        prop_assert!(self.engine.next_deadline().is_none_or(|d| d > horizon));
        prop_assert!(!self.engine.is_due(now));
        // A cue's own panic is over by its end: nothing it faded out is still active, unless it
        // was started again since.
        let (over, going): (Vec<CuePanic>, Vec<CuePanic>) = std::mem::take(&mut self.cue_panics)
            .into_iter()
            .partition(|w| w.end <= now);
        self.cue_panics = going;
        for watch in over {
            if watch.end > watch.start {
                self.reached.insert("own panic faded out");
            }
            for id in watch.tree.difference(&watch.restarted) {
                let state = self.engine.state(*id);
                prop_assert!(
                    !state.is_active(),
                    "{} {:?} after its panic ended at {}",
                    id,
                    state,
                    watch.end
                );
            }
        }
        // Static problems and the broken state agree: an idle cue with problems is broken.
        for (id, problems) in self.engine.broken_cues() {
            prop_assert!(!problems.is_empty());
            prop_assert!(self.ws.find_cue(id).is_some());
            // Two cues of one id (a show the loader refuses) share one entry: a fact kept
            // for one can show on the other.
            if self.unique_ids() {
                prop_assert_ne!(self.engine.state(id), CueState::Idle);
            }
        }
        // A group shows a warning exactly while a descendant is shown with problems, and the
        // reports say so (Broken cues: the group has no problems of its own).
        if self.unique_ids() {
            let broken: BTreeSet<CueId> = self
                .engine
                .broken_cues()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            let mut warned = BTreeSet::new();
            for list in &self.ws.cue_lists {
                groups_above(&list.cues, &broken, &mut Vec::new(), &mut warned);
            }
            for id in all_ids(&self.ws) {
                prop_assert_eq!(
                    self.engine.has_broken_descendant(id),
                    warned.contains(&id),
                    "warning of {} ({:?})",
                    id,
                    self.input
                );
            }
            for (group, warning) in &self.group_warnings {
                prop_assert_eq!(*warning, self.engine.has_broken_descendant(*group));
            }
            for group in &warned {
                prop_assert_eq!(self.group_warnings.get(group), Some(&true));
            }
        }
        // A pending deadline belongs to a cue that reports it (not idle, loaded or paused), or to a
        // preview a panic is fading out.
        if self.engine.next_deadline().is_some() {
            let owner = self.engine.cue_states().any(|(_, s)| {
                matches!(
                    s,
                    CueState::PreWaiting
                        | CueState::Running
                        | CueState::Fading
                        | CueState::PostWaiting
                        | CueState::Stopping
                        | CueState::Broken
                )
            });
            let mut previewed = self.engine.previewing();
            // A cue previewed afresh since counts as previewing: that one's fade shows by its voice.
            let mut voices = self.sim.voices.values();
            let fading = previewed.any(|cue| !self.engine.is_previewing(cue))
                || voices.any(|v| v.preview && (v.has_pending_stop() || v.stop_end.is_some()));
            prop_assert!(
                owner || fading || self.lets_ring(false) || self.lets_ring(true),
                "a deadline with no cue to own it"
            );
        }
        // An effect value is where the ramps sent have put it: nothing jumps when one is held.
        for ((run, param), glide) in &self.sim.values {
            let Some(voice) = self.sim.voices.get(run) else {
                continue;
            };
            let at = glide.at.max(horizon);
            if self.engine.run_of(voice.cue) == Some(*run)
                && let Some(engine) = self.engine.fade_level(voice.cue, *param, at)
                && !glide.value(at).is_nan()
            {
                self.reached.insert(match param {
                    LevelParam::Effect { kind, .. } if kind.medium() == Medium::Picture => {
                        "picture effect value followed"
                    }
                    _ => "effect value followed",
                });
                prop_assert!(
                    (engine - glide.value(at)).abs() < 0.01,
                    "{param:?} of {run:?} at {at}: {engine}, and the voice at {glide:?}"
                );
            }
        }
        // Whatever sounds on after its voice's end is known to the engine, heard of or not, so a
        // panic reaches it; and it was let ring, not left behind by a hard stop.
        for (run, ring) in self.sim.rings.iter().filter(|(_, r)| r.stopped.is_none()) {
            let owned = [
                self.engine.run_of(ring.cue),
                self.engine.preview_run(ring.cue),
            ];
            prop_assert!(
                self.engine.lets_ring(*run) || owned.contains(&Some(*run)),
                "{:?} of {:?} rings and the engine forgot it ({:?})",
                run,
                ring,
                self.input
            );
        }
        prop_assert!(self.engine.tailing().eq(self.tailing.iter().copied()));
        // Previews and their voices exist together (Preview).
        prop_assert!((self.engine.previewing()).eq(self.previewing.iter().copied()));
        prop_assert!((self.engine.previews_fading()).eq(self.fading.iter().copied()));
        for cue in self.engine.previewing() {
            // One that a panic is fading out shows its mark until it is silent, no longer.
            if !self.engine.is_previewing(cue) {
                let end = self.engine.panic_end();
                prop_assert!(
                    end.is_some_and(|end| end > horizon),
                    "{cue} is marked past the panic's end {end:?}"
                );
                self.reached.insert("preview fading in a panic");
                continue;
            }
            // A group's preview is its audio cues' (QLab check V1).
            if let Some(Cue {
                kind: CueKind::Group { .. },
                ..
            }) = self.ws.find_cue(cue)
            {
                prop_assert!(self.engine.preview_run(cue).is_none());
                continue;
            }
            let run = self.engine.preview_run(cue).unwrap();
            prop_assert!(run.0 >= PREVIEW_RUN_BASE);
            let v = self.sim.voices.get(&run);
            prop_assert!(
                v.is_some_and(|v| v.preview && v.cue == cue),
                "preview of {cue} has no voice"
            );
            let previewable = matches!(
                self.ws.find_cue(cue).map(|c| &c.kind),
                Some(CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. })
            );
            prop_assert!(previewable, "preview of {cue} which is not a playable cue");
        }
        for v in self.sim.voices.values().filter(|v| v.preview) {
            // A stop is carried out on its sample, which may still be ahead, and a stopped
            // preview is over for the engine while its fade-out is the mixer's.
            if !v.has_pending_stop() && v.stop_end.is_none() {
                prop_assert_eq!(
                    self.engine.preview_run(v.cue),
                    Some(v.run),
                    "preview voice of {} leaked",
                    v.cue
                );
            }
        }
        if !self.unique_ids() {
            // A duplicate id shares one runtime between cues; the rules below need ids that
            // name one cue.
            return Ok(());
        }
        let ids = all_ids(&self.ws);
        let mut runs = BTreeSet::new();
        for id in &ids {
            let Some(c) = self.ws.find_cue(*id) else {
                continue;
            };
            let state = self.engine.state(*id);
            let run = self.engine.run_of(*id);
            // Every runtime is reachable from the reported state, and the other way round
            // (States: idle cues have no runtime).
            match state {
                CueState::Idle => {
                    prop_assert_eq!(run, None, "idle cue {} has a runtime", id);
                    // A group with a broken descendant shows as broken (QLab check G6).
                    prop_assert!(
                        !self.engine.has_broken_descendant(*id),
                        "idle group {} has a broken descendant",
                        id
                    );
                }
                CueState::Broken => prop_assert!(
                    !self.engine.problems(*id).is_empty()
                        || self.engine.broken_reason(*id).is_some()
                        || self.engine.has_broken_descendant(*id),
                    "cue {} broken with no reason to show",
                    id
                ),
                // A playlist child that failed while paused shows `paused` until the resume and
                // owns no voice meanwhile (A failure while paused, QLab 5.5.3). So does a cue
                // its lost device left paused (it owns nothing at all).
                CueState::Paused if run.is_none() => prop_assert!(
                    self.engine.is_lost(*id)
                        || (self.engine.is_paused(*id)
                            && self.engine.broken_reason(*id).is_some()
                            && self.held_in_playlist.contains(id)),
                    "paused cue {} has no runtime and did not break while paused in a playlist",
                    id
                ),
                _ => prop_assert!(run.is_some(), "{:?} cue {} has no runtime", state, id),
            }
            // A cue its lost device left paused has no live voice: every voice of its is gone or
            // has its stop on the way. (Or plays out an end the engine carried out ahead, inside
            // the window, before the loss: the cue was in its post-wait by then and had no voice
            // left to stop, as for the leak rule below. The binary stops such a tail itself.)
            if self.engine.is_lost(*id) {
                prop_assert_eq!(state, CueState::Paused);
                let horizon = self.horizon();
                prop_assert!(
                    !self.sim.voices.values().any(|v| v.cue == *id
                        && !v.preview
                        && !v.dead
                        && !v.has_pending_stop()
                        && v.stop_end.is_none()
                        && !(v.told && v.over_by(horizon))),
                    "cue {} paused by a lost device has a live voice",
                    id
                );
            }
            if let Some(run) = run {
                prop_assert!(run.0 < PREVIEW_RUN_BASE);
                prop_assert!(runs.insert(run), "run {:?} belongs to two cues", run);
            }
            // A running group has a child that is not idle or loaded, unless it is a playlist
            // halted by a child that broke while playing, waiting out that child's nominal end
            // (QLab check Q2).
            if matches!(c.kind, CueKind::Group { .. })
                && state == CueState::Running
                && !self.engine.is_halted(*id)
            {
                let busy =
                    |k: CueId| !matches!(self.engine.state(k), CueState::Idle | CueState::Loaded);
                prop_assert!(
                    c.children().iter().any(|k| busy(k.id))
                        || self.moved_out_of.iter().any(|(m, g)| g == id && busy(*m)),
                    "group {} runs with no busy child",
                    id
                );
            }
            // A running audio cue has its voice in the mixer.
            if matches!(c.kind, CueKind::Audio { .. })
                && matches!(
                    state,
                    CueState::Running | CueState::Fading | CueState::Stopping
                )
            {
                // (A voice that has ended with a resume still on its way is reported again when
                // the resume comes. So is one that had ended before the engine, which had not
                // heard of it yet, paused and resumed it: its end with the fresh id is on its
                // way, dated on the resume, which can lie in the lookahead window.)
                let voice = run.and_then(|r| {
                    self.sim
                        .voices
                        .get(&r)
                        .or_else(|| self.sim.dead.get(&r).filter(|v| !v.cmds.is_empty()))
                });
                let end_on_its_way = run.is_some_and(|r| {
                    self.sim.late.iter().any(|(_, e)| {
                        matches!(e, Input::ActionEnded { cue, run, .. } if *cue == *id && *run == r)
                    })
                });
                prop_assert!(
                    end_on_its_way || voice.is_some_and(|v| v.cue == *id && !v.preview),
                    "{:?} audio cue {} has no voice in the mixer ({:?})",
                    state,
                    id,
                    self.input
                );
            }
        }
        // A picture held on its last frame keeps its cue active until it is stopped: the engine
        // never ends it by itself (VID-07).
        for (key, v) in self.sim.voices.iter().filter(|(_, v)| v.hold && !v.preview) {
            let held =
                v.started && v.end_pos.is_none() && !v.has_pending_stop() && v.stop_end.is_none();
            if held {
                self.reached.insert("held picture checked");
                prop_assert_eq!(self.engine.run_of(v.cue), Some(*key));
                prop_assert!(
                    self.engine.state(v.cue).is_active(),
                    "held picture of {} is {:?} ({:?})",
                    v.cue,
                    self.engine.state(v.cue),
                    self.input
                );
            }
        }
        // No voice leaks: every voice the mixer holds is the run the engine reports (unless a
        // stop for it is still ahead, or a fade-out ends inside the window).
        for (key, v) in self.sim.voices.iter().filter(|(_, v)| !v.preview) {
            // (An action whose length the engine was told ends on its deadline, which the
            // engine may have carried out ahead, inside the window, while the voice still plays
            // to that sample, or is still paused with its resume committed in the window.)
            let planned_end = v.told && v.over_by(horizon);
            let excused =
                v.has_pending_stop() || v.stop_end.is_some_and(|e| e <= horizon) || planned_end;
            if !excused {
                // (The key is the id the engine addresses; a resume re-keys the voice at once.)
                prop_assert_eq!(
                    self.engine.run_of(v.cue),
                    Some(*key),
                    "the mixer holds {:?} of {} that the engine forgot ({:?})",
                    key,
                    v.cue,
                    self.input
                );
            }
        }
        // Loaded streams are owned too.
        for (run, cue) in &self.sim.loaded {
            prop_assert_eq!(
                self.engine.run_of(*cue),
                Some(*run),
                "stream of {} leaked ({:?})",
                cue,
                self.input
            );
        }
        Ok(())
    }

    /// An audio cue with an auto-continue and a post-wait: its continue is pending while it runs.
    fn auto_continues_later(&self, id: CueId) -> bool {
        self.ws.find_cue(id).is_some_and(|c| {
            matches!(c.kind, CueKind::Audio { .. })
                && c.continue_mode == ContinueMode::AutoContinue
                && c.post_wait > 0.0
        })
    }

    /// Edits a Video cue's end time (`None`: the end of its file), and returns what the binary
    /// then tells the engine: a playing movie's plan is cut there and its run told its new
    /// length, never shorter than where the picture is; a held one is told none, and one past a
    /// devamp, in a loop or stopping keeps its plan.
    fn edit_end_time(&mut self, cue: CueId, end: Option<f64>) -> Result<Input, TestCaseError> {
        // The binary feeds a tick at the edit's `now` before it follows the end, so an end the
        // tick commits inside the window is left to the engine.
        self.call(Input::Tick, Kind::Operator { trigger: false })?;
        if let Some(CueKind::Video { timing, .. }) =
            find_mut(&mut self.ws.cue_lists[0].cues, cue).map(|c| &mut c.kind)
        {
            timing.end_time = end;
        }
        let now = self.now;
        let run = self
            .engine
            .run_of(cue)
            .filter(|r| self.engine.runs_action(cue, *r));
        if let Some(run) = run
            && let Some(v) = self.sim.voices.get_mut(&run)
            && v.cue == cue
            && v.started
            && v.playing
            && !v.hold
            && v.leave.is_none()
            && v.stop_end.is_none()
            && v.cmds.is_empty()
            && v.end_pos.is_some()
            && let Some(end) = end
        {
            let reached = v.pos + now.saturating_sub(v.since);
            let frames = ((end * 1000.0) as u64).max(reached);
            v.end_pos = Some(frames);
            v.told = true;
            self.reached.insert("end time edited while playing");
            return Ok(Input::ActionLength { cue, run, frames });
        }
        Ok(Input::Tick)
    }

    /// Applies a step's input and checks the rules that depend on what it was.
    fn step(&mut self, s: &Step) -> Check {
        self.move_to(self.now + s.dt)?;
        if let Some((cue, end)) = self.end_edit.take() {
            let input = self.edit_end_time(cue, end)?;
            self.call(input, Kind::Operator { trigger: false })?;
        }
        let list = self.list;
        // Half the time the target is a cue that is doing something (operations on idle cues
        // are mostly no-ops).
        let active: Vec<CueId> = self
            .engine
            .cue_states()
            .filter(|(_, st)| st.is_active())
            .map(|(id, _)| id)
            .collect();
        let target = if s.a.is_multiple_of(2) && !active.is_empty() {
            active[usize::from(s.a / 2) % active.len()]
        } else {
            pick(&self.ws, s.a / 2)
        };
        let mut kind = Kind::Operator { trigger: false };
        let input = match s.op {
            0 => Input::Tick,
            1 => {
                kind = Kind::Operator { trigger: true };
                // The list started by its own trigger is a GO on it.
                if s.b % 4 == 3 {
                    Input::StartList {
                        list,
                        room: MAX_CART_LOADS,
                    }
                } else {
                    Input::Go { list }
                }
            }
            2 => {
                kind = Kind::Operator { trigger: true };
                Input::Start { cue: target }
            }
            3 if s.b % 4 == 2 => Input::HardStop { cue: target },
            3 => Input::Stop {
                cue: target,
                fade_out: (s.b % 2 == 1).then_some(FadeSpec {
                    duration: f64::from(s.b) / 100.0,
                    curve: FadeCurve::Linear,
                }),
            },
            4 => Input::Pause { cue: target },
            // A cue inside a group: told as the one its playlist is on (any other group ignores it).
            5 if s.b % 2 == 1 => match groups_around(&self.ws.cue_lists[0].cues, target).last() {
                Some(&group) => {
                    kind = Kind::Operator { trigger: true };
                    Input::PlaylistGo {
                        cue: group,
                        child: target,
                    }
                }
                None => Input::Resume { cue: target },
            },
            5 => Input::Resume { cue: target },
            6 => Input::Load {
                cue: target,
                time: f64::from(s.b) / 50.0,
            },
            7 => Input::Reset { cue: target },
            8 => Input::PlayheadNext { list },
            9 => Input::PlayheadPrevious { list },
            10 => Input::SetPlayhead {
                list,
                cue: (!s.b.is_multiple_of(4)).then_some(target),
            },
            11 => {
                // Model edit: delete a cue anywhere.
                take(&mut self.ws.cue_lists[0].cues, target);
                Input::Tick
            }
            12 | 13 => {
                // The mixer ends a voice early / fails one: a show voice, or a preview's.
                let run = if s.b % 2 == 1 {
                    self.engine.preview_run(target)
                } else {
                    self.engine.run_of(target)
                };
                let now = self.now;
                if let Some(run) = run.filter(|r| self.sim.voices.contains_key(r)) {
                    let cmd = if s.op == 12 {
                        Cmd::ForceEnd
                    } else {
                        Cmd::ForceFail(match s.b % 3 {
                            0 => BrokenReason::StreamFailed,
                            1 => BrokenReason::DeviceLost,
                            _ => BrokenReason::VoiceRejected,
                        })
                    };
                    self.sim.queue(run, now, cmd);
                }
                Input::Tick
            }
            15 => {
                // Model edit: move a cue to the end of the top level.
                if let Some(&g) = groups_around(&self.ws.cue_lists[0].cues, target).last() {
                    self.moved_out_of.push((target, g));
                }
                if let Some(c) = take(&mut self.ws.cue_lists[0].cues, target) {
                    self.ws.cue_lists[0].cues.push(c);
                }
                Input::Tick
            }
            16 => {
                // Model edit: reverse a group's children, or change its mode or its crossfade.
                if let Some(CueKind::Group {
                    crossfade: blend,
                    mode,
                    children,
                }) = find_mut(&mut self.ws.cue_lists[0].cues, target).map(|c| &mut c.kind)
                {
                    if s.b.is_multiple_of(2) {
                        children.reverse();
                        self.reordered.insert(target);
                    } else if s.b % 8 == 7 {
                        *blend = crossfade(!blend.on, s.b / 8);
                    } else {
                        if matches!(mode, GroupMode::Playlist { shuffle: true, .. }) {
                            self.edited_from_shuffled.insert(target);
                        }
                        *mode = group_mode(s.b / 2);
                    }
                }
                Input::Tick
            }
            17 => Input::SetPlayheadByNumber {
                list,
                number: format!("{}", s.b % 12),
            },
            // Feedback for runs the mixer never had: ignored whatever it names.
            18 => Input::DevampScheduled {
                cue: target,
                run: RunId(u64::MAX - u64::from(s.b)),
                at: (self.now + u64::from(s.b) * 4).saturating_sub(300),
            },
            19 => Input::DevampIgnored {
                cue: target,
                run: RunId(u64::MAX - u64::from(s.b)),
            },
            20 if s.b % 8 == 7 => Input::ResetAll,
            20 => Input::PANIC,
            21 => Input::PauseAll,
            22 => Input::ResumeAll,
            23 => Input::MediaStatus {
                media: MediaRef::new("media/a.wav"),
                status: media_status(s.b),
            },
            24 => Input::PatchStatus {
                patch: patch_id(1),
                resolution: if !s.b.is_multiple_of(4) {
                    PatchResolution::Mapped {
                        device: "D".into(),
                        channels: vec![0, 1],
                    }
                } else {
                    PatchResolution::DeviceMissing { device: "D".into() }
                },
            },
            25..=27 if !self.previews => Input::Tick,
            25 => {
                kind = Kind::PreviewSide;
                Input::Preview { cue: target }
            }
            26 => {
                kind = Kind::PreviewSide;
                Input::StopPreview { cue: Some(target) }
            }
            27 => {
                kind = Kind::PreviewSide;
                Input::StopPreview { cue: None }
            }
            28 => {
                // Feedback of a run that is not any cue's.
                let run = RunId(u64::MAX - u64::from(s.b));
                if s.b.is_multiple_of(2) {
                    Input::ActionEnded {
                        cue: target,
                        run,
                        at: self.now.saturating_sub(u64::from(s.b)),
                    }
                } else {
                    Input::ActionFailed {
                        cue: target,
                        run,
                        reason: BrokenReason::StreamFailed,
                    }
                }
            }
            30 => {
                // Model edit: move a cue into a group (to the end of its children), so the
                // playhead can find itself inside a group it did not move into.
                let cues = &self.ws.cue_lists[0].cues;
                let mut groups = Vec::new();
                each(cues, &mut |c| {
                    if matches!(c.kind, CueKind::Group { .. }) {
                        groups.push(c.id);
                    }
                });
                let into = groups
                    .get(usize::from(s.b) % groups.len().max(1))
                    .copied()
                    .filter(|g| *g != target && !groups_around(cues, *g).contains(&target));
                if into.is_some()
                    && let Some(&from) = groups_around(cues, target).last()
                {
                    self.moved_out_of.push((target, from));
                }
                if let Some(g) = into
                    && let Some(c) = take(&mut self.ws.cue_lists[0].cues, target)
                {
                    match find_mut(&mut self.ws.cue_lists[0].cues, g).map(|x| &mut x.kind) {
                        Some(CueKind::Group { children, .. }) => children.push(c),
                        _ => self.ws.cue_lists[0].cues.push(c),
                    }
                }
                Input::Tick
            }
            // The output device was lost: every runtime stops at once, groups, paused runs and
            // broken runs with a continue pending included.
            31 => {
                // The binary fails every live voice with `device_lost` first (types.rs), and a
                // voice failing alone on an auto-continue cue (a broken run with its continue
                // still pending) is what the device loss then finds.
                let live: Vec<(CueId, RunId)> = self
                    .engine
                    .cue_states()
                    .filter(|(id, st)| {
                        st.is_active()
                            && self
                                .ws
                                .find_cue(*id)
                                .is_some_and(|c| matches!(c.kind, CueKind::Audio { .. }))
                    })
                    .filter_map(|(id, _)| Some((id, self.engine.run_of(id)?)))
                    .filter(|(_, run)| self.sim.voices.contains_key(run))
                    .collect();
                let operator = Kind::Operator { trigger: false };
                if s.b.is_multiple_of(3) {
                    let pending = live
                        .iter()
                        .copied()
                        .find(|(id, _)| self.auto_continues_later(*id));
                    // Nothing playing yet: start such a sound (a failure during its pre-wait
                    // leaves the same broken run with its continue pending).
                    let pending = match pending {
                        Some(p) => Some(p),
                        None => {
                            let mut sounds = Vec::new();
                            each(&self.ws.cue_lists[0].cues, &mut |c| {
                                sounds.push(c.id);
                            });
                            let idle = sounds.into_iter().find(|id| {
                                self.auto_continues_later(*id)
                                    && self.engine.state(*id) == CueState::Idle
                            });
                            match idle {
                                Some(cue) => {
                                    let start = Input::Start { cue };
                                    self.call(start, Kind::Operator { trigger: true })?;
                                    self.engine.run_of(cue).map(|run| (cue, run))
                                }
                                None => None,
                            }
                        }
                    };
                    if let Some((cue, run)) = pending {
                        let reason = BrokenReason::StreamFailed;
                        self.call(Input::ActionFailed { cue, run, reason }, operator)?;
                        // Only a run that is still active (it prints as `broken: Some`; a
                        // settled slot does not) is what the device loss must cancel.
                        let dump = format!("{:?}", self.engine);
                        if self.engine.state(cue) == CueState::Broken
                            && dump.contains("broken: Some(")
                        {
                            self.lost.push("broken run");
                        }
                    }
                } else if s.b % 3 == 1 {
                    for (cue, run) in live {
                        let reason = BrokenReason::DeviceLost;
                        self.call(Input::ActionFailed { cue, run, reason }, operator)?;
                    }
                }
                for (id, st) in self.engine.cue_states() {
                    let is_group = self
                        .ws
                        .find_cue(id)
                        .is_some_and(|c| matches!(c.kind, CueKind::Group { .. }));
                    match st {
                        CueState::Paused if self.engine.is_lost(id) => {
                            self.lost.push("left paused");
                        }
                        CueState::Paused => self.lost.push("paused"),
                        st if is_group && st.is_active() => self.lost.push("group"),
                        _ => {}
                    }
                }
                Input::DeviceLost
            }
            29 => {
                // The key that triggers it is released (second trigger on release).
                kind = Kind::Operator { trigger: true };
                Input::TriggerReleased { cue: target }
            }
            // A click in the cue's waveform: move it to a point of its file.
            32 => Input::Seek {
                cue: target,
                position: f64::from(s.b) / 50.0,
            },
            // The line of its row among the active cues is dragged to another time.
            41 => Input::Scrub {
                cue: target,
                to: f64::from(s.b) / 50.0,
                of: match s.a % 8 {
                    0 | 1 => ScrubOf::PostWait,
                    2 => ScrubOf::Pass,
                    _ => ScrubOf::Action,
                },
            },
            // Its patch was put on another device while it plays (or a stale report of that).
            33 => match self.engine.run_of(target) {
                Some(run) if !s.b.is_multiple_of(4) => Input::DeviceMoved { cue: target, run },
                _ => Input::DeviceMoved {
                    cue: target,
                    run: RunId(u64::from(s.b)),
                },
            },
            34 if s.b % 2 == 1 => Input::HardStopAll,
            34 => Input::StopAll,
            // A cue's own panic (OSC), alone or in a batch with a cue inside or around it, which
            // the binary sends as the batch's later item.
            35 => {
                let cues = &self.ws.cue_lists[0].cues;
                let inside = self.ws.find_cue(target).map(Cue::children).unwrap_or(&[]);
                let other = match s.b % 4 {
                    0 | 1 => None,
                    2 if !inside.is_empty() => Some(inside[usize::from(s.b / 4) % inside.len()].id),
                    2 => groups_around(cues, target).last().copied(),
                    _ => Some(pick(&self.ws, s.b / 4)),
                };
                match other {
                    Some(other) => {
                        self.call(
                            Input::PanicCue { cue: target },
                            Kind::Operator { trigger: false },
                        )?;
                        Input::PanicCueInBatch { cue: other }
                    }
                    None => Input::PanicCue { cue: target },
                }
            }
            // Model edit: a Video cue's end time, mostly of one that plays to an end. With none
            // playing, one is started and the next step edits it.
            36 => {
                let mut videos = Vec::new();
                each(&self.ws.cue_lists[0].cues, &mut |c| {
                    if matches!(c.kind, CueKind::Video { .. }) {
                        videos.push(c.id);
                    }
                });
                let ends = |c: CueId| {
                    let voice = self.engine.run_of(c).and_then(|r| self.sim.voices.get(&r));
                    self.engine.state(c) == CueState::Running
                        && voice.is_some_and(|v| v.end_pos.is_some())
                };
                let playing: Vec<CueId> = videos.iter().copied().filter(|c| ends(*c)).collect();
                let end = (s.b != u8::MAX).then(|| f64::from(s.b) / 40.0);
                let any = |v: &[CueId]| v.get(usize::from(s.a) % v.len().max(1)).copied();
                match (any(&playing), any(&videos)) {
                    (Some(cue), _) if !s.a.is_multiple_of(4) => self.edit_end_time(cue, end)?,
                    (_, Some(cue)) if !s.b.is_multiple_of(4) => {
                        self.end_edit = Some((cue, end));
                        kind = Kind::Operator { trigger: true };
                        Input::Start { cue }
                    }
                    (_, Some(cue)) => self.edit_end_time(cue, end)?,
                    (_, None) => Input::Tick,
                }
            }
            // Lengths told again (an edit, a probe answer), or of a cue that went away.
            37 => {
                let length = (!s.b.is_multiple_of(4)).then(|| u64::from(s.b) * 20);
                let lengths = vec![(target, length)];
                if s.b.is_multiple_of(2) {
                    Input::CueLengths { lengths }
                } else {
                    Input::CuePassLengths { lengths }
                }
            }
            38 => Input::SliceProblems {
                cues: vec![(
                    target,
                    match s.b % 3 {
                        0 => None,
                        1 => Some(SliceProblem::NothingPlays),
                        _ => Some(SliceProblem::Unplayable {
                            reason: "slice too short".into(),
                        }),
                    },
                )],
            },
            // Whether the movie has sound: the Video cues with no patch then break.
            39 => Input::MediaSound {
                media: vec![(MediaRef::new("media/v.mov"), s.b.is_multiple_of(4))],
            },
            40 => Input::Availability {
                media: vec![
                    (MediaRef::new("media/a.wav"), media_status(s.b)),
                    (MediaRef::new("media/v.mov"), media_status(s.b / 8)),
                ],
                patches: vec![(
                    patch_id(1),
                    if s.b.is_multiple_of(5) {
                        PatchResolution::DeviceMissing { device: "D".into() }
                    } else {
                        PatchResolution::Mapped {
                            device: "D".into(),
                            channels: vec![0, 1],
                        }
                    },
                )],
            },
            _ => {
                // Model edit: change a cue's timing and continue mode.
                if let Some(c) = find_mut(&mut self.ws.cue_lists[0].cues, target) {
                    c.post_wait = f64::from(s.b % 4) * 0.25;
                    c.continue_mode = mode(s.b);
                    // And its effects.
                    if s.b >= 128 {
                        let new: &[(u128, f64)] = match s.b % 5 {
                            0 => &[],
                            1 => &[(1, 200.0)],
                            2 => &[(1, 200.0), (2, 90.0)],
                            3 => &[(2, 90.0), (1, 400.0)],
                            _ => &[(1, 50.0)],
                        };
                        if matches!(c.kind, CueKind::Audio { .. } | CueKind::Video { .. }) {
                            set_effects(&mut c.kind, delays(new));
                        }
                        // And its picture's, not always with them.
                        let new: &[(u128, f64)] = match s.b % 7 {
                            0 => &[],
                            1 => &[(1, -0.5)],
                            2 => &[(1, -0.5), (2, 0.5)],
                            3 => &[(2, 0.5), (1, 0.25)],
                            _ => &[(1, 0.75)],
                        };
                        if matches!(c.kind, CueKind::Video { .. }) {
                            set_picture_effects(&mut c.kind, colours(new, &[]));
                        }
                    }
                }
                Input::Tick
            }
        };
        // A second trigger on an active cue does what its option says (Second trigger): with
        // `nothing` it never restarts it (rule 1; GO). Checked when nothing else can touch the
        // cue in the call: no deadline falls in the window, and a cue fading out in a panic is
        // not active for the rule (a workspace panic, or a per-cue one: a Panic option on the
        // cue or a group around it).
        let (trigger_on, release) = match &input {
            Input::Start { cue } => (Some(*cue), false),
            // A GO on a cue skipped for being disarmed only moves the playhead on (Playhead,
            // "Skip if disarmed"): it is no trigger of that cue.
            Input::Go { .. } => (
                self.engine
                    .playhead(list)
                    .filter(|p| !self.ws.find_cue(*p).is_some_and(|c| c.skipped(c.armed))),
                false,
            ),
            Input::TriggerReleased { cue } => (Some(*cue), true),
            _ => (None, false),
        };
        let any_panic_option = self.any_option(SecondTrigger::Panic);
        let guard = trigger_on.filter(|cue| {
            let state = self.engine.state(*cue);
            let active = matches!(
                state,
                CueState::PreWaiting
                    | CueState::Running
                    | CueState::Fading
                    | CueState::PostWaiting
                    | CueState::Stopping
            );
            active
                && !(state == CueState::Stopping && (any_panic_option || self.own_panics))
                && self.unique_ids()
                && self.engine.panic_end().is_none()
                && self
                    .engine
                    .next_deadline()
                    .is_none_or(|d| d > self.horizon())
        });
        let before = guard.and_then(|cue| {
            let model = self.ws.find_cue(cue)?;
            let option = model.second_trigger.effective(&model.kind);
            let applies =
                !release || (model.second_trigger_on_release && option != SecondTrigger::Nothing);
            // Its children not doing anything yet: a child that starts in the call is one of
            // them (a paused one that resumes is not).
            let idle_children: BTreeSet<CueId> = match &model.kind {
                CueKind::Group { children, .. } => children
                    .iter()
                    .map(|c| c.id)
                    .filter(|c| !self.engine.state(*c).is_active())
                    .collect(),
                _ => BTreeSet::new(),
            };
            let falling: BTreeSet<CueId> = match &model.kind {
                CueKind::Group { children, .. } if self.reordered.contains(&cue) => children
                    .iter()
                    .map(|c| c.id)
                    .filter(|c| self.engine.is_crossfading_out(*c))
                    .collect(),
                _ => BTreeSet::new(),
            };
            Some((
                cue,
                self.engine.run_of(cue),
                option,
                applies,
                idle_children,
                falling,
            ))
        });
        let stepping = matches!(
            input,
            Input::PlayheadNext { .. } | Input::PlayheadPrevious { .. }
        ) && self.unique_ids()
            // A deadline in the window (a GoTo cue) could move the playhead first.
            && self
                .engine
                .next_deadline()
                .is_none_or(|d| d > self.horizon());
        let from = self.engine.playhead(list);
        let start = self.raw.len();
        let device_lost = matches!(input, Input::DeviceLost);
        self.call(input, kind)?;
        // Nothing scheduled before the loss of the last device fires after it: no run is left
        // with a pending wait or continue (a cue it left paused included).
        if device_lost {
            prop_assert!(
                self.engine.next_deadline().is_none(),
                "a deadline survived the device loss"
            );
            for (id, state) in self.engine.cue_states() {
                prop_assert!(
                    !state.is_active() || self.engine.is_lost(id),
                    "cue {} {:?} after the device loss",
                    id,
                    state
                );
            }
        }
        // Stepping enters only "start first and enter" groups, or a group the playhead was
        // already inside (Playhead).
        if stepping && let Some(to) = self.engine.playhead(list) {
            let cues = &self.ws.cue_lists[0].cues;
            let around_from = from.map(|f| groups_around(cues, f)).unwrap_or_default();
            for g in groups_around(cues, to) {
                let mode = self.ws.find_cue(g).and_then(|c| match c.kind {
                    CueKind::Group { mode, .. } => Some(mode),
                    _ => None,
                });
                prop_assert!(
                    mode == Some(GroupMode::StartFirstAndEnter) || around_from.contains(&g),
                    "stepped from {:?} into {} ({:?})",
                    from,
                    to,
                    mode
                );
            }
        }
        if let Some((cue, run, option, applies, idle_children, falling)) = before {
            let actions = &self.raw[start..];
            let restarted = actions.iter().any(|a| match a {
                Action::StartVoice { cue: c, .. }
                | Action::StateChanged {
                    cue: c,
                    state: CueState::PreWaiting,
                    ..
                } => *c == cue,
                _ => false,
            });
            let state = self.engine.state(cue);
            // A GO that double-GO protection (or the cut of a cycle) ignored never reached the cue.
            // Only the operator's GO counts.
            // The operator's GO was ignored when its GoIgnored comes before the cue changed.
            let ignored_at = actions
                .iter()
                .position(|a| matches!(a, Action::GoIgnored { .. }));
            let acted_at = actions
                .iter()
                .position(|a| matches!(a, Action::StateChanged { cue: c, .. } if *c == cue));
            let go_ignored = matches!(self.input, Input::Go { .. } | Input::GoFrom { .. })
                && (ignored_at.is_some_and(|i| acted_at.is_none_or(|a| i < a))
                    // Double-GO protection only ever answers the operator's GO.
                    || actions.iter().any(|a| {
                        matches!(
                            a,
                            Action::GoIgnored {
                                reason: GoIgnoredReason::DoubleGo,
                                ..
                            }
                        )
                    }));
            let option = if go_ignored {
                SecondTrigger::Nothing
            } else {
                option
            };
            match option {
                // A release that is not a second trigger is ignored without a word.
                _ if !applies => {
                    // (Double-GO protection running out may be reported by any call.)
                    let others: Vec<_> = actions
                        .iter()
                        .filter(|a| !matches!(a, Action::GoProtection { .. }))
                        .collect();
                    prop_assert!(others.is_empty(), "release of {} did {:?}", cue, actions);
                }
                SecondTrigger::Nothing => {
                    prop_assert_eq!(
                        self.engine.run_of(cue),
                        run,
                        "a second trigger restarted {}",
                        cue
                    );
                    prop_assert!(!restarted, "a second trigger restarted {}", cue);
                }
                SecondTrigger::Stop | SecondTrigger::HardStop => {
                    prop_assert!(!state.is_active(), "{} still {:?} after a stop", cue, state);
                }
                SecondTrigger::Panic => {
                    prop_assert!(
                        state == CueState::Stopping || !state.is_active(),
                        "{} {:?} after its panic",
                        cue,
                        state
                    );
                    prop_assert!(!restarted, "a panic restarted {}", cue);
                }
                SecondTrigger::HardStopAndRestart => {
                    // Cut, or it has static problems now (its new run keeps
                    // the timing without starting, Broken cues), or its run was triggered on
                    // this very sample (at most one restart per sample).
                    let cut_or_broken = actions.iter().any(|a| match a {
                        Action::Warning(EngineWarning::ChainLimit { .. }) => true,
                        Action::Warning(
                            EngineWarning::CueBroken { cue: c }
                            | EngineWarning::TriggerIgnored { cue: c, .. },
                        ) => *c == cue,
                        _ => false,
                    });
                    // A cue a Disarm cue disarmed while it played is stopped, and its fresh run
                    // passes over its action: with no pre-wait nothing shows that it started,
                    // but the run it played is gone.
                    let disarmed = self.ws.find_cue(cue).is_some_and(|c| !c.armed)
                        && self.engine.run_of(cue) != run;
                    prop_assert!(
                        restarted || cut_or_broken || disarmed,
                        "{} was not restarted",
                        cue
                    );
                }
                SecondTrigger::Devamp | SecondTrigger::PlayNext | SecondTrigger::PlayPrevious => {
                    // Play next past a playlist's last child completes that playlist; a
                    // looping playlist around it may then start it again as its next child,
                    // which is that group's doing: the cue ended first.
                    let ended = actions.iter().position(|a| {
                        matches!(a, Action::StateChanged { cue: c, state: CueState::Idle, .. }
                            if *c == cue)
                    });
                    let started = actions.iter().position(|a| match a {
                        Action::StartVoice { cue: c, .. }
                        | Action::StateChanged {
                            cue: c,
                            state: CueState::PreWaiting,
                            ..
                        } => *c == cue,
                        _ => false,
                    });
                    let in_a_looping_playlist = groups_around(&self.ws.cue_lists[0].cues, cue)
                        .last()
                        .and_then(|g| self.ws.find_cue(*g))
                        .is_some_and(|g| {
                            matches!(
                                g.kind,
                                CueKind::Group {
                                    mode: GroupMode::Playlist { loop_: true, .. },
                                    ..
                                }
                            )
                        });
                    let by_its_group = option == SecondTrigger::PlayNext
                        && in_a_looping_playlist
                        && matches!((ended, started), (Some(e), Some(s)) if e < s);
                    prop_assert!(!restarted || by_its_group, "{:?} restarted {}", option, cue);
                    // Play next on a playlist that does not loop never goes round again: the
                    // child it starts comes after the one it stopped, in list order (the order
                    // it plays in unshuffled), until the playlist itself has ended. A group
                    // with no pre-wait shows nothing of its own when it goes round, only this.
                    let in_list_order = matches!(
                        self.ws.find_cue(cue).map(|c| &c.kind),
                        Some(CueKind::Group {
                            mode: GroupMode::Playlist {
                                loop_: false,
                                shuffle: false,
                            },
                            ..
                        })
                    ) && !self.edited_from_shuffled.contains(&cue);
                    if option == SecondTrigger::PlayNext && in_list_order {
                        let children = match self.ws.find_cue(cue).map(|c| &c.kind) {
                            Some(CueKind::Group { children, .. }) => children.as_slice(),
                            _ => &[],
                        };
                        let index = |id: CueId| children.iter().position(|c| c.id == id);
                        let until = ended.unwrap_or(actions.len());
                        // The first of its children `pick` accepts to change to `state`, from
                        // action `from` on: (where in the actions, its index, it).
                        let child_to =
                            |state: CueState, from: usize, pick: &dyn Fn(CueId) -> bool| {
                                actions[..until]
                                    .iter()
                                    .enumerate()
                                    .skip(from)
                                    .find_map(|(i, a)| match a {
                                        Action::StateChanged {
                                            cue: c, state: s, ..
                                        } if *s == state && pick(*c) => {
                                            index(*c).map(|n| (i, n, *c))
                                        }
                                        _ => None,
                                    })
                            };
                        // The child it stopped, then the one it started: a child that was doing
                        // nothing, or the one it stopped (a paused child resuming with its
                        // playlist is not a start).
                        if let Some((at, stopped_at, stopped)) =
                            child_to(CueState::Idle, 0, &|_| true)
                            && let Some((_, started_at, started)) =
                                child_to(CueState::PreWaiting, at, &|c| {
                                    c == stopped || idle_children.contains(&c)
                                })
                        {
                            prop_assert!(
                                started_at > stopped_at || falling.contains(&started),
                                "play next went round playlist {} that does not loop: {} stopped, {} started; inside {:?}",
                                cue,
                                stopped,
                                started,
                                groups_around(&self.ws.cue_lists[0].cues, cue)
                            );
                        }
                    }
                }
            }
        }
        self.deliver()?;
        self.flush_previews()?;
        self.settle()
    }

    /// Inputs stop, time advances, the mixer answers: either something is still scheduled (a
    /// timed loop) or nothing is stuck (Timing and continue modes; Devamp).
    fn drain(&mut self) -> Check {
        let end = self.now + 120_000;
        let mut quiet = false;
        for _ in 0..200_000 {
            let deadline = self.show_deadline();
            let event = self.sim.next_event_time();
            let panic_end = self.watch.map(|(e, _)| e);
            let Some(t) = [deadline, event, panic_end].into_iter().flatten().min() else {
                quiet = true;
                break;
            };
            if t > end {
                break;
            }
            self.move_to(t.max(self.now))?;
            self.call(Input::Tick, Kind::Operator { trigger: false })?;
            self.deliver()?;
            self.flush_previews()?;
            self.settle()?;
        }
        if quiet {
            // What plays on for ever has come up and does not fall.
            for (id, state) in self.engine.cue_states() {
                let sides = self
                    .engine
                    .run_of(id)
                    .and_then(|run| self.crossed.get(&run));
                if let Some((rise, fall)) = sides
                    && state == CueState::Running
                {
                    let up = matches!(rise, None | Some(CrossTo::Full))
                        && !matches!(fall, Some(CrossTo::Silence));
                    prop_assert!(up, "cue {} left at {:?}, {:?}", id, rise, fall);
                    prop_assert!(!self.engine.is_crossfading_out(id));
                }
            }
        }
        // (A duplicate id shares one runtime between two cues, possibly of different kinds.)
        if quiet && self.unique_ids() {
            // Nothing scheduled and nothing owed: every cue that is not idle is waiting for the
            // operator or for a looping voice to be stopped.
            for (id, state) in self.engine.cue_states() {
                let fine = matches!(state, CueState::Idle | CueState::Loaded | CueState::Broken)
                    || self.waits_for_the_operator(id);
                prop_assert!(fine, "cue {} stuck {:?} with nothing scheduled", id, state);
            }
        }
        Ok(())
    }

    /// Whether a cue can rest with nothing scheduled: it is paused, or its voice loops until it
    /// is stopped, or it is a group that is running or stopping around such a cue.
    fn waits_for_the_operator(&self, id: CueId) -> bool {
        self.waits_within(id, 0)
    }

    /// `waits_for_the_operator`, `depth` levels down: cues moved out of a group can lead back
    /// into it, so the walk is bounded.
    fn waits_within(&self, id: CueId, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        let Some(c) = self.ws.find_cue(id) else {
            return false;
        };
        match (self.engine.state(id), &c.kind) {
            (CueState::Paused, _) => true,
            (CueState::Running, CueKind::Audio { .. } | CueKind::Video { .. }) => {
                // Its voice has no end of its own (a loop, a still with no duration), or the
                // mixer would be due to report it.
                self.engine
                    .run_of(id)
                    .is_some_and(|r| self.sim.voices.get(&r).is_some_and(|v| v.playing))
            }
            (CueState::Running | CueState::Stopping, CueKind::Group { children, .. }) => {
                // (A broken child waits only while paused: Pause freezes a broken cue's
                // timers too, and it reports `broken` all the same. A settled broken child
                // does not hold the group open.)
                // A cue moved out of the group keeps it waiting as one of its children does.
                let moved = self
                    .moved_out_of
                    .iter()
                    .filter(|(_, g)| *g == id)
                    .map(|(m, _)| *m);
                children
                    .iter()
                    .map(|k| k.id)
                    .chain(moved)
                    .any(|k| self.engine.is_paused(k) || self.waits_within(k, depth + 1))
            }
            _ => false,
        }
    }

    /// Stopping every cue ends everything; resetting every cue clears all but static
    /// problems; stopping previews ends them (CUE-05).
    fn wind_down(&mut self) -> Check {
        // (With a duplicate id, an operation by id reaches one of the cues that share it.)
        let strict = self.unique_ids();
        let ids: Vec<CueId> = all_ids(&self.ws);
        for id in &ids {
            self.call(
                Input::Stop {
                    cue: *id,
                    fade_out: None,
                },
                Kind::Operator { trigger: false },
            )?;
        }
        self.deliver()?;
        self.flush_previews()?;
        self.settle()?;
        if strict {
            prop_assert!(
                self.engine.next_deadline().is_none()
                    || self.lets_ring(false)
                    || self.lets_ring(true),
                "a deadline survived Stop on every cue"
            );
            for (id, state) in self.engine.cue_states() {
                prop_assert!(
                    !state.is_active() && state != CueState::Loaded,
                    "cue {} {:?} after Stop on every cue",
                    id,
                    state
                );
            }
        }
        for id in &ids {
            self.call(Input::Reset { cue: *id }, Kind::Operator { trigger: false })?;
        }
        self.deliver()?;
        self.flush_previews()?;
        self.settle()?;
        let broken: BTreeSet<CueId> = self
            .engine
            .broken_cues()
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        if strict {
            prop_assert!(!self.lets_ring(false), "a tail survived Reset on every cue");
            for (id, state) in self.engine.cue_states() {
                prop_assert!(
                    state == CueState::Broken
                        && (broken.contains(&id) || self.engine.has_broken_descendant(id)),
                    "cue {} {:?} after Reset on every cue",
                    id,
                    state
                );
            }
        }
        self.call(Input::StopPreview { cue: None }, Kind::PreviewSide)?;
        // Fades are carried out by the mixer; advance past the longest.
        self.now += 1000;
        // Double-GO protection that ran out meanwhile is ended by the next call, which the control
        // loop makes when it is due.
        if self.engine.go_protection_ends().is_some() {
            self.call(Input::Tick, Kind::Operator { trigger: false })?;
        }
        self.deliver()?;
        self.flush_previews()?;
        self.settle()?;
        prop_assert!(self.engine.previewing().next().is_none());
        if strict {
            // Mixer voices are gone: show voices by the stops above, previews by their stop.
            prop_assert!(
                self.sim.voices.is_empty(),
                "voices left: {:?}",
                self.sim.voices.keys().collect::<Vec<_>>()
            );
            prop_assert!(
                self.sim.rings.is_empty(),
                "rings left: {:?}",
                self.sim.rings
            );
            prop_assert!(
                self.sim.loaded.is_empty(),
                "streams left: {:?}",
                self.sim.loaded
            );
        }
        Ok(())
    }

    fn finish(self) -> Outcome {
        Outcome {
            raw: self.raw,
            shown: self.shown,
            lost: self.lost,
            reached: self.reached,
        }
    }
}

fn run(case: &Case, previews: bool) -> Result<Outcome, TestCaseError> {
    run_with(case, previews, false)
}

fn run_with(case: &Case, previews: bool, follow_rule: bool) -> Result<Outcome, TestCaseError> {
    let mut run = Run::new(case, previews);
    run.follow_rule = follow_rule;
    // The binary tells the nominal length of every Audio and Video cue whose plan ends
    // (`CueLengths`), so a playlist halted by a child failing while it plays can time its
    // follow (QLab check Q2), and one pass of each (`CuePassLengths`), which a Load cue's
    // negative time counts back from on a cue that loops for ever.
    let mut lengths = Vec::new();
    let mut passes = Vec::new();
    each(&run.ws.cue_lists[0].cues, &mut |c| {
        let looping_picture = match &c.kind {
            CueKind::Audio { .. } => false,
            CueKind::Video { timing, .. } => {
                timing.last_slice_play_count == PlayCount::Endless || timing.hold_at_end
            }
            _ => return,
        };
        let length = match flavor(c.id) {
            _ if looping_picture => None,
            Flavor::Finite(len) | Flavor::FailsAfter { len, .. } => Some(len),
            Flavor::Loop | Flavor::FailsAtOpen => None,
        };
        // (Audio cues are told as before this was added, so the cases found then keep their
        // shape.)
        if matches!(c.kind, CueKind::Audio { .. }) || length.is_some() {
            lengths.push((c.id, length));
        }
        passes.push((c.id, Some(length.unwrap_or(400))));
    });
    run.call(
        Input::CueLengths { lengths },
        Kind::Operator { trigger: false },
    )?;
    run.call(
        Input::CuePassLengths { lengths: passes },
        Kind::Operator { trigger: false },
    )?;
    for s in &case.steps {
        run.step(s)?;
    }
    run.drain()?;
    run.wind_down()?;
    Ok(run.finish())
}

/// Top-level lists of sounds (some with no media file, so broken from the start), memos and
/// waits, each with an auto-follow or none and a pre-wait or none; the operator presses GO, and
/// sounds fail or end early.
fn follow_case() -> impl Strategy<Value = Case> {
    let spec = (0u8..4, 0u8..3, any::<bool>()).prop_map(|(kind, pre, follow)| Spec {
        kind: [0, 1, 2, 31][usize::from(kind)],
        pre,
        post: 1,
        mode: if follow { 2 } else { 0 },
        armed: true,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    });
    let ops = [1u8, 1, 1, 1, 0, 0, 13, 12];
    let step = (
        prop_oneof![2 => 0u64..30, 1 => 0u64..1500],
        0..ops.len(),
        any::<u8>(),
        any::<u8>(),
    )
        .prop_map(move |(dt, op, a, b)| Step {
            dt,
            op: ops[op],
            // Even: a cue that is doing something. Never a preview voice.
            a: a & !1,
            b: b & !1,
        });
    (
        prop::collection::vec(spec, 2..8),
        prop::collection::vec(step, 1..30),
        0u64..24,
    )
        .prop_map(|(specs, steps, lookahead)| Case {
            specs,
            steps,
            lookahead,
            min_go: 0,
            panic: 0,
        })
}

/// A playlist that crossfades, of sounds, movies, waits, memos and a group, and a cue that
/// follows it; the operator starts it, moves it on and back, stops, pauses, loads and edits it and
/// what is in it, while its voices end and fail.
fn crossfading_case() -> impl Strategy<Value = Case> {
    let plain = |kind: u8, level: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level,
        group_mode: 0,
        target: 1,
        flag: false,
        second: 0,
        release: false,
    };
    let list = (4u8..7, any::<u8>(), 12u8..16).prop_map(move |(group_mode, target, second)| Spec {
        group_mode,
        // One that takes time (`crossfade`).
        target: if target % 6 == 0 { 3 } else { target },
        second,
        mode: 2,
        flag: true,
        ..plain(4, 0)
    });
    let kinds = [2u8, 2, 2, 14, 15, 32, 36, 1, 0, 4];
    let child = (
        0..kinds.len(),
        0u8..4,
        prop::bool::weighted(0.9),
        1u8..3,
        any::<u8>(),
    );
    let child = child.prop_map(move |(kind, pre, armed, level, n)| Spec {
        pre: u8::from(pre == 3),
        armed,
        target: n,
        group_mode: if n % 2 == 0 { 0 } else { 4 },
        flag: n % 4 == 1,
        post: n % 3,
        ..plain(kinds[kind], level)
    });
    let ops = [
        2u8, 2, 2, 2, 2, 1, 0, 0, 3, 4, 4, 5, 5, 6, 12, 12, 13, 11, 14, 15, 16, 20, 21, 22, 31, 36,
    ];
    let step =
        (0u64..700, 0..ops.len(), any::<u8>(), any::<u8>()).prop_map(move |(dt, op, a, b)| Step {
            dt,
            op: ops[op],
            a,
            // It stays on: an edit of a group is one of its order.
            b: if ops[op] == 16 { b & !1 } else { b },
        });
    (
        list,
        prop::collection::vec(child, 1..6),
        prop::collection::vec(step, 1..30),
        0u64..64,
    )
        .prop_map(move |(list, children, mut steps, lookahead)| {
            // It is started first.
            steps.insert(
                0,
                Step {
                    dt: 0,
                    op: 1,
                    a: 0,
                    b: 0,
                },
            );
            let mut specs = vec![list];
            specs.extend(children);
            specs.push(plain(1, 0));
            Case {
                specs,
                steps,
                lookahead,
                min_go: 0,
                panic: 1,
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(prop_cases(256)))]

    /// The rules of `engine_invariants` in shows where cues rise and fall most of the time.
    #[test]
    fn crossfading_playlists_keep_the_rules(case in crossfading_case()) {
        invariants(&case)?;
    }

    /// Loading a Wait, Fade, memo or control cue (armed or not) to a time at or past
    /// `pre-wait + action` leaves it loaded, holding nothing (the cue it auto-continues into is
    /// loaded too); started, its action is over at
    /// once, and its post-wait counts from the load time (`W - (t - P)` left, none if <= 0).
    #[test]
    fn a_load_past_the_end_ends_the_action_and_counts_the_post_wait_from_the_time(
        kind in 0u8..4,
        pre in 0u8..8,
        action in 0u8..8,
        post in 0u8..8,
        extra in 0u16..40,
        armed in any::<bool>(),
        auto_continue in any::<bool>(),
    ) {
        let pre = f64::from(pre) * 0.5;
        let action = f64::from(action) * 0.5;
        let post = f64::from(post) * 0.5;
        let kind = match kind {
            0 => CueKind::Wait { duration: action },
            1 => CueKind::Memo,
            2 => CueKind::Reset {
                target: Some(cue_id(2)), target_patch: None, target_type: Default::default(),
            },
            _ => CueKind::Fade {
picture_effects: Default::default(),
                target: Some(cue_id(2)),
                duration: action,
                curve: FadeCueCurve::like(FadeCurve::Linear),
                // A level to fade: one with none is broken (`nothing_to_fade`).
                levels: FadeLevels {
                    gangs: Box::default(),
                    input_db: Box::default(),
                    master_db: Some(-6.0),
                    output_db: vec![],
                    crosspoints: vec![],
                },
                stop_target_when_done: false,
                mode: Default::default(),
                geometry: Default::default(),
                path: Default::default(), patch_levels: Default::default(), rate: Default::default(), target_patch: None, target_type: Default::default(),
effects: Default::default(),
            },
        };
        let timed = matches!(kind, CueKind::Wait { .. } | CueKind::Fade { .. });
        let length = pre + if timed { action } else { 0.0 };
        let time = length + f64::from(extra) * 0.5;
        // A Wait cue's post-wait is its duration.
        let post = if matches!(kind, CueKind::Wait { .. }) { action } else { post };
        let mut c = cue(1, kind);
        c.pre_wait = pre;
        c.post_wait = post;
        c.continue_mode = if auto_continue {
            ContinueMode::AutoContinue
        } else {
            ContinueMode::DoNotContinue
        };
        c.armed = armed;
        let ws = workspace(vec![c, cue(2, audio())]);
        let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
        let mut last = None;
        let call = |engine: &mut CueEngine, last: &mut Option<Workspace>, input, now| {
            handle_as_binary(engine, &ws, last, input, now)
        };
        call(&mut engine, &mut last, Input::Tick, 0);
        call(
            &mut engine,
            &mut last,
            Input::Load {
                cue: cue_id(1),
                time,
            },
            0,
        );
        prop_assert_eq!(engine.state(cue_id(1)), CueState::Loaded);
        // The cue it continues into is loaded with it: the time left once it starts, or at its
        // top when the time does not reach it.
        let next = if auto_continue { CueState::Loaded } else { CueState::Idle };
        prop_assert_eq!(engine.state(cue_id(2)), next);
        if auto_continue && time <= pre + post {
            prop_assert!(engine.loaded_offsets().all(|(c, _)| c != cue_id(2)));
        }
        prop_assert_eq!(engine.next_deadline(), None);
        call(
            &mut engine,
            &mut last,
            Input::Start { cue: cue_id(1) },
            10_000,
        );
        let state = engine.state(cue_id(1));
        prop_assert!(
            !matches!(
                state,
                CueState::PreWaiting | CueState::Running | CueState::Fading
            ),
            "{state:?}"
        );
        let left = post - (time - pre);
        if auto_continue && left > 0.0 {
            prop_assert_eq!(
                engine.next_deadline(),
                Some(10_000 + (left * 1000.0).round() as u64)
            );
        }
    }

    #[test]
    fn cues_broken_at_run_time_never_auto_follow(case in follow_case()) {
        run_with(&case, false, true)?;
    }

    #[test]
    fn random_groups_play_round_robin((armed, steps, seed) in random_group_case()) {
        random_group_round_robin(&armed, &steps, seed)?;
    }

    #[test]
    fn auditions_never_change_what_the_show_plays(
        case in prop_oneof![2 => case(), 1 => crossfading_case()],
    ) {
        auditions_beside_the_show(&case)?;
    }

    #[test]
    fn acts_done_again_in_one_call_do_what_they_do_in_calls_of_their_own(
        shape in prop::collection::vec((0u8..5, 0u8..4), 4..30),
        inputs in prop::collection::vec((any::<u8>(), 0u8..7, any::<bool>()), 1..40),
    ) {
        acts_done_again(&shape, &inputs)?;
    }

    #[test]
    fn what_waits_for_its_turn_does_what_it_does_all_at_once(
        cues in prop::collection::vec((any::<u8>(), 0u8..12, 0u8..6, any::<u8>(), prop::bool::weighted(0.2)), 4..40),
        inputs in prop::collection::vec((any::<u8>(), any::<u8>(), any::<u8>()), 1..12),
        slow in (1usize..60, 1u64..8, 0u64..12),
    ) {
        queued_or_at_once(&cues, &inputs, slow)?;
        let (cut, cases) = (CUT.load(Ordering::Relaxed), CASES.load(Ordering::Relaxed));
        prop_assert!(cut < 20 + cases / 8, "{} of {} cases had a cycle cut", cut, cases);
    }

    #[test]
    fn nothing_sounds_on_after_a_stop_or_a_delete(
        cues in prop::collection::vec((any::<u8>(), 0u8..12, 0u8..6, any::<u8>(), prop::bool::weighted(0.2)), 4..40),
        inputs in prop::collection::vec((any::<u8>(), any::<u8>(), any::<u8>()), 1..12),
        slow in (1usize..60, 1u64..8, 0u64..12),
    ) {
        stopped_and_deleted(&cues, &inputs, slow)?;
    }

    #[test]
    fn lists_aimed_at_each_other_are_bounded_and_stop(
        cues in prop::collection::vec((any::<u8>(), 0u8..12, 0u8..6, any::<u8>(), prop::bool::weighted(0.2)), 4..40),
        inputs in prop::collection::vec((any::<u8>(), any::<u8>(), any::<u8>()), 1..20),
    ) {
        lists_aimed_at_each_other(&cues, &inputs)?;
    }

    #[test]
    fn the_deadlines_kept_in_order_are_those_of_a_plain_look(
        case in prop_oneof![2 => case(), 1 => crossfading_case()],
        edits in prop::collection::vec((0u8..14, any::<u8>(), any::<u8>()), 40),
    ) {
        deadlines_in_order(&case, &edits)?;
    }

    #[test]
    fn a_cue_moved_about_follows_once_and_no_later_than_its_time_left(
        (kind, steps, lookahead) in (
            0u8..8,
            prop::collection::vec((0u64..1500, 0u8..6, 0u16..1400), 1..30),
            0u64..30,
        ),
    ) {
        moved_about(kind, &steps, lookahead)?;
    }

    #[test]
    fn engine_invariants(case in case()) {
        invariants(&case)?;
    }
}

/// A cue of 10 s (a wait, a fade, or a group of such) that follows on is moved, paused and resumed
/// in any order: the cue after it starts once, when the time its row had left has passed. A Fade
/// that begins it and stops the sound beside it does so however it is moved, and not while paused.
fn moved_about(kind: u8, steps: &[(u64, u8, u16)], lookahead: u64) -> Check {
    let wait = |n, seconds| cue(n, CueKind::Wait { duration: seconds });
    let later = |n, pre, seconds| {
        let mut c = wait(n, seconds);
        c.pre_wait = pre;
        c
    };
    let group = |mode, children| {
        let crossfade = Default::default();
        let kind = CueKind::Group {
            crossfade,
            mode,
            children,
        };
        cue(1, kind)
    };
    let list = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    let inner = {
        let mut inner = group(list, vec![wait(5, 2.0), later(6, 1.0, 2.0)]);
        (inner.id, inner.pre_wait) = (cue_id(4), 2.0);
        inner
    };
    let mut moved = match kind {
        0 => wait(1, 10.0),
        1 => {
            let mut c = cue(1, fade(9));
            if let CueKind::Fade { duration, .. } = &mut c.kind {
                *duration = 10.0;
            }
            c
        }
        2 => group(GroupMode::Timeline, vec![later(3, 1.0, 9.0), inner]),
        3 => group(list, vec![wait(3, 4.0), later(5, 1.0, 5.0)]),
        5..=7 => {
            let mut stops = cue(7, fade(9));
            if let CueKind::Fade {
                duration,
                stop_target_when_done,
                ..
            } = &mut stops.kind
            {
                (*duration, *stop_target_when_done) = (4.0, true);
            }
            let mut inner = group(GroupMode::Timeline, vec![stops.clone(), wait(5, 2.0)]);
            inner.id = cue_id(4);
            match kind {
                5 => group(list, vec![stops, wait(3, 6.0)]),
                6 => group(GroupMode::Timeline, vec![stops, wait(3, 10.0)]),
                _ => group(list, vec![inner, wait(3, 6.0)]),
            }
        }
        _ => group(list, vec![wait(3, 3.0), inner]),
    };
    moved.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![moved, memo(2), cue(9, audio())]);
    let total: u64 = 10_000;
    let mut engine = CueEngine::new(EngineConfig::new(RATE, lookahead, 1).unwrap());
    let (c, mut now) = (cue_id(1), 0);
    let mut follows = Vec::new();
    // The sample its action ends on, or the time it had left as it was paused.
    let (mut end, mut held) = (total, None);
    let mut call = |input, now| {
        let mut did = Vec::new();
        while let Some(due) = engine.next_deadline().filter(|due| *due < now) {
            did.extend(engine.handle(&ws, Input::Tick, due));
        }
        did.extend(engine.handle(&ws, input, now));
        follows.extend((starts(&did).into_iter()).filter(|(cue, _)| *cue == cue_id(2)));
        let sounds = engine.state(cue_id(9)).is_active();
        (engine.state(c), follows.clone(), sounds)
    };
    call(Input::Tick, 0);
    if kind > 4 {
        call(Input::Start { cue: cue_id(9) }, 0);
    }
    call(Input::Start { cue: c }, 0);
    for &(dt, op, to) in steps {
        now += dt;
        let (state, _, sounds) = call(Input::Tick, now);
        // In the window before its end, that is settled.
        if !state.is_active() || (held.is_none() && end <= now + 2 * lookahead) {
            break;
        }
        match op {
            0 if held.is_none() => {
                call(Input::Pause { cue: c }, now);
                held = Some(end - now);
            }
            1 if held.is_some() => {
                call(Input::Resume { cue: c }, now);
                end = now + held.take().unwrap_or(0);
            }
            0 | 1 => {}
            _ => {
                let (to, of) = (f64::from(to) / 100.0, ScrubOf::Action);
                let left = total.saturating_sub(u64::from(to_samples(to)));
                let (_, _, sounds_on) = call(Input::Scrub { cue: c, to, of }, now);
                match &mut held {
                    Some(held) => {
                        prop_assert_eq!(sounds_on, sounds, "stopped while paused");
                        *held = left;
                    }
                    None => end = now + left,
                }
            }
        }
    }
    if held.is_some() {
        now += 10;
        let (_, before, _) = call(Input::Tick, now);
        prop_assert!(before.is_empty(), "{:?} while paused", before);
        call(Input::Resume { cue: c }, now);
        end = now + held.unwrap_or(0);
    }
    let (mut last, mut sounds) = (Vec::new(), false);
    for at in [end, end + lookahead, end + total, end + 2 * total] {
        (_, last, sounds) = call(Input::Tick, at);
    }
    prop_assert!(!sounds, "its Fade has not stopped the sound");
    // A child of a group may have started within the window already, on a sample still to come.
    let window = if kind < 2 { 0 } else { lookahead };
    prop_assert!(
        matches!(last[..], [(cue, at)] if cue == cue_id(2) && (end..=end + window).contains(&at)),
        "{:?}, not once at {}",
        last,
        end
    );
    Ok(())
}

/// `seconds` at [`RATE`].
fn to_samples(seconds: f64) -> u32 {
    (seconds * f64::from(RATE)).round() as u32
}

/// Puts `new` in the last group of `level`, up to `depth` groups deep.
fn put_in_last(level: &mut Vec<Cue>, depth: u8, new: Cue) {
    match level.last_mut().map(|c| &mut c.kind) {
        Some(CueKind::Group { children, .. }) if depth > 0 => put_in_last(children, depth - 1, new),
        _ => level.push(new),
    }
}

/// An engine with its own workspace, which its Arm and Disarm cues change after each call, answered as
/// the binary does: each sound's length once it is started.
#[derive(Clone)]
struct Answered {
    ws: Workspace,
    engine: CueEngine,
    did: Vec<Action>,
    /// How much longer than a few samples each sound is.
    longer: u64,
}

impl Answered {
    fn handle(&mut self, input: Input, now: SampleTime) {
        let mut inputs = std::collections::VecDeque::from([input]);
        while let Some(input) = inputs.pop_front() {
            let out = self.engine.handle(&self.ws, input, now);
            assert!(self.engine.runs_match());
            follow_arms(&mut self.engine, &mut self.ws, &out);
            for action in &out {
                if let Action::StartVoice { cue, run, .. } | Action::SeekVoice { cue, run, .. } =
                    *action
                {
                    let frames = self.frames(cue);
                    inputs.push_back(Input::ActionLength { cue, run, frames });
                }
            }
            self.did.extend(out);
        }
    }

    fn frames(&self, cue: CueId) -> u64 {
        self.longer + 5 + (cue.0.as_u128() * 7 % 50) as u64
    }

    fn cuts(&self) -> bool {
        let cut = |w: &EngineWarning| matches!(w, EngineWarning::ChainLimit { .. });
        warnings(&self.did).iter().any(cut)
    }
}

/// How many cases of the property below had a cycle cut, of how many.
static CUT: AtomicUsize = AtomicUsize::new(0);
static CASES: AtomicUsize = AtomicUsize::new(0);

impl Answered {
    /// The runs that sound at `now` by what the engine has told: started or resumed, and neither
    /// stopped, paused nor over.
    fn sounding(&self, now: SampleTime) -> BTreeMap<RunId, CueId> {
        let mut runs = BTreeMap::new();
        for action in &self.did {
            match *action {
                Action::StartVoice {
                    cue,
                    run,
                    at,
                    offset,
                }
                | Action::ResumeVoice {
                    cue,
                    run,
                    at,
                    offset,
                    ..
                } => {
                    runs.insert(run, (cue, (at + self.frames(cue)).saturating_sub(offset)));
                }
                // A paused one is silent where it is moved to.
                Action::SeekVoice {
                    cue,
                    run,
                    from,
                    at,
                    position,
                    ..
                } => {
                    if runs.remove(&from).is_some() {
                        let end = (at + self.frames(cue)).saturating_sub(position);
                        runs.insert(run, (cue, end));
                    }
                }
                Action::StopVoice { run, .. } | Action::PauseVoice { run, .. } => {
                    runs.remove(&run);
                }
                _ => {}
            }
        }
        let sounds = runs.into_iter().filter(|(_, (_, end))| *end > now);
        sounds.map(|(run, (cue, _))| (run, cue)).collect()
    }

    /// This show with nothing more asked of it: all that waits worked out, `now` standing.
    fn left_alone(&self, now: SampleTime) -> Self {
        let mut alone = self.clone();
        while alone.engine.is_behind() {
            alone.handle(Input::Tick, now);
        }
        alone
    }

    /// The cues whose voices were told to begin or go on since `told` actions had been handed out.
    fn begun_since(&self, told: usize) -> Vec<CueId> {
        let begun = self.did[told..].iter().filter_map(|a| match *a {
            Action::StartVoice { cue, .. } | Action::ResumeVoice { cue, .. } => Some(cue),
            _ => None,
        });
        begun.collect()
    }
}

/// Stops, pauses and deletes among the starts, to an engine that does `work` a call: what stops
/// everything, or one cue, silences what sounds in its own call, and nothing it covers starts later for
/// what waited before it. Once nothing waits no cue sounds that is not there or that the engine does not
/// hold.
fn stopped_and_deleted(
    cues: &[Aimed],
    inputs: &[(u8, u8, u8)],
    (work, busy, lookahead): (usize, u64, u64),
) -> Check {
    let ws = aimed_lists(cues);
    let all: Vec<CueId> = ws.cues().map(|c| c.id).collect();
    let engine = CueEngine::new(EngineConfig::new(RATE, lookahead, 1).unwrap());
    let mut show = Answered {
        ws,
        engine,
        did: Vec::new(),
        longer: 200,
    };
    show.handle(Input::Tick, 0);
    show.engine.set_call_work(work);
    let mut now = 1;
    for &(what, which, after) in inputs.iter().chain(inputs).chain(inputs) {
        let list = list_id(u128::from(which % 3) + 1);
        let cue = all[usize::from(which) % all.len()];
        let mut one = None;
        match what % 16 {
            0..=2 => show.handle(Input::Go { list }, now),
            3 => {
                let to = f64::from(after) / 100.0;
                let of = ScrubOf::Action;
                show.handle(Input::Scrub { cue, to, of }, now);
            }
            4..=7 => show.handle(Input::Start { cue }, now),
            8 | 9 => {
                for list in &mut show.ws.cue_lists {
                    take(&mut list.cues, cue);
                }
                show.engine.model_changed();
                show.handle(Input::Tick, now);
            }
            10 | 11 => {
                let fade_out = None;
                one = Some(cue);
                show.handle(
                    match which % 3 {
                        0 => Input::Stop { cue, fade_out },
                        1 => Input::HardStop { cue },
                        _ => Input::Pause { cue },
                    },
                    now,
                );
            }
            what => {
                let input = match what {
                    12 => Input::StopAll,
                    13 => Input::HardStopAll,
                    14 => Input::PauseAll,
                    _ => Input::ResetAll,
                };
                show.handle(input.clone(), now);
                // Once it has had its turn; until then the binary keeps all that sounds silent.
                let mut alone = show.left_alone(now);
                let sounding = alone.sounding(now + lookahead);
                let pause = matches!(input, Input::PauseAll);
                prop_assert!(sounding.is_empty(), "{:?} after {:?}", sounding, input);
                prop_assert!(alone.engine.stops_of_all() == 0);
                let told = alone.did.len();
                // Nor by a deadline of before it, however long it is left.
                alone.handle(Input::Tick, now + 5000);
                let alone = alone.left_alone(now + 5000);
                // What was asked for before a pause stands paused.
                let begun = if pause {
                    alone.sounding(now + lookahead).into_values().collect()
                } else {
                    alone.begun_since(told)
                };
                prop_assert!(begun.is_empty(), "{:?} begin after {:?}", begun, input);
                // A cue that acts and waited (a GoTo, a Disarm) does, and is over.
                let left = alone.engine.has_active_cues() && !pause;
                prop_assert!(!left, "cues run after {:?}", input);
            }
        }
        if let Some(cue) = one {
            // What waited before it may start the cue on its way to the stop's place, not past it.
            let mut covered = Vec::new();
            let there = show.ws.find_cue(cue).map(std::slice::from_ref);
            flatten(there.unwrap_or_default(), &mut covered);
            let alone = show.left_alone(now);
            let sounding = alone.sounding(now + lookahead);
            let on = sounding.values().find(|c| covered.contains(c));
            prop_assert!(on.is_none(), "{:?} sounds after the stop of {}", on, cue);
        }
        for _ in 0..after % 12 {
            now += busy;
            show.handle(Input::Tick, now);
        }
        if after % 3 == 0 {
            while show.engine.is_behind() {
                show.handle(Input::Tick, now);
            }
            for (run, cue) in show.sounding(now + lookahead) {
                prop_assert!(
                    show.ws.find_cue(cue).is_some(),
                    "{} is gone and sounds",
                    cue
                );
                prop_assert_eq!(show.engine.run_of(cue), Some(run), "{} sounds", cue);
            }
        }
    }
    Ok(())
}

/// The same inputs at the same moments to an engine that does all at once and to one that does `work` a
/// call, over which the clock goes on by `busy`: the same in the same order on the same samples, unless
/// one of them cut a cycle. So the end is the same, the cue each GO starts, and which starts share a
/// sample.
fn queued_or_at_once(
    cues: &[Aimed],
    inputs: &[(u8, u8, u8)],
    (work, busy, lookahead): (usize, u64, u64),
) -> Check {
    let mut ws = aimed_lists(cues);
    for (list, spec) in ws.cue_lists.iter_mut().zip(cues) {
        for (i, c) in list.cues.iter_mut().enumerate() {
            if (usize::from(spec.1) + i) % 3 == 0 {
                c.duck_others.enabled = true;
                c.duck_others.db = -6.0 - i as f64;
                c.duck_others.duration = 0.01 * (i % 3) as f64;
            }
        }
    }
    let all: Vec<CueId> = ws.cues().map(|c| c.id).collect();
    let engine = CueEngine::new(EngineConfig::new(RATE, lookahead, 1).unwrap());
    let did = Vec::new();
    let longer = 0;
    let mut whole = Answered {
        ws,
        engine,
        did,
        longer,
    };
    whole.handle(Input::Tick, 0);
    let mut parts = Answered {
        ws: whole.ws.clone(),
        engine: whole.engine.clone(),
        did: whole.did.clone(),
        longer,
    };
    CASES.fetch_add(1, Ordering::Relaxed);
    whole.engine.set_call_work(usize::MAX);
    parts.engine.set_call_work(work);
    let mut inputs = inputs.iter().peekable();
    let (mut at, mut free) = (0, 0);
    for now in 1..400 {
        while let Some(&&(what, which, after)) = inputs.peek() {
            if at + u64::from(after % 12) > now {
                break;
            }
            at = now;
            inputs.next();
            let list = list_id(u128::from(which % 3) + 1);
            let cue = all[usize::from(which) % all.len()];
            let input = match what % 9 {
                0..=2 => Input::Go { list },
                3 | 4 => Input::Start { cue },
                5 => Input::Load { cue, time: 0.0 },
                6 => Input::PlayheadNext { list },
                7 => Input::PlayheadPrevious { list },
                _ => Input::TriggerReleased { cue },
            };
            whole.handle(input.clone(), now);
            parts.handle(input, now);
        }
        whole.handle(Input::Tick, now);
        if now >= free || !parts.engine.is_behind() {
            parts.handle(Input::Tick, now);
            free = now + if parts.engine.is_behind() { busy } else { 0 };
        }
        // Not so far behind that deadlines are worked out together.
        while now % 100 == 0 && parts.engine.is_behind() {
            parts.handle(Input::Tick, now);
        }
        if whole.cuts() || parts.cuts() {
            // How many laps it had is not compared: what was looked at again counts as work.
            CUT.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
    }
    while parts.engine.is_behind() {
        parts.handle(Input::Tick, 399);
    }
    for cue in &all {
        prop_assert_eq!(whole.engine.state(*cue), parts.engine.state(*cue));
    }
    let of = |did: &[Action]| {
        // A playlist's mark is looked at now and again; what it comes to is compared below.
        let told = |a: &&Action| {
            !matches!(
                a,
                Action::Warning(EngineWarning::LateStart { .. })
                    | Action::PlaylistNextChanged { .. }
            )
        };
        did.iter().filter(told).cloned().collect::<Vec<_>>()
    };
    let (queued, at_once) = (of(&parts.did), of(&whole.did));
    let first = (queued.iter().zip(&at_once)).position(|(a, b)| a != b);
    let near = first.unwrap_or(queued.len().min(at_once.len()));
    prop_assert!(
        first.is_none() && queued.len() == at_once.len(),
        "queued {:?}\nat once {:?}",
        &queued[near.saturating_sub(4)..queued.len().min(near + 8)],
        &at_once[near.saturating_sub(4)..at_once.len().min(near + 8)]
    );
    let marks = |of: &mut Answered| {
        of.engine.model_changed();
        of.engine.set_call_work(usize::MAX);
        of.handle(Input::Tick, 400);
        let marks = of.did.iter().filter_map(|a| match a {
            Action::PlaylistNextChanged { group, next } => Some((*group, *next)),
            _ => None,
        });
        marks.collect::<BTreeMap<_, _>>()
    };
    prop_assert_eq!(marks(&mut parts), marks(&mut whole));
    Ok(())
}

/// What an act on one target leaves to the next within a call (`cue_engine/repeats.rs`) changes nothing
/// of what they do: the same acts, by hand and by control cues, end the same in one call as in one call
/// each, in which nothing is kept.
fn acts_done_again(shape: &[(u8, u8)], inputs: &[(u8, u8, bool)]) -> Result<(), TestCaseError> {
    // Cues of sound and waits in groups up to three deep, in two lists.
    let mut tops: Vec<Cue> = Vec::new();
    for (i, &(kind, depth)) in shape.iter().enumerate() {
        let n = i as u128 + 1;
        let new = match kind {
            0 | 1 => sound(n),
            2 => wait(n, 5.0),
            _ => cue(n, group(vec![])),
        };
        put_in_last(&mut tops, depth, new);
    }
    let second = tops.split_off(tops.len() / 2);
    let mut ws = workspace(tops);
    ws.settings.panic_duration = 0.1;
    let mut list = ws.cue_lists[0].clone();
    (list.id, list.cues) = (list_id(2), second);
    ws.cue_lists.push(list);
    let count = shape.len() as u128;
    let by_hand = |&(at, act, _): &(u8, u8, bool)| {
        let cue = cue_id(u128::from(at) % count + 1);
        match act {
            0 => Input::Stop {
                cue,
                fade_out: None,
            },
            1 => Input::HardStop { cue },
            2 | 3 => Input::Pause { cue },
            4 => Input::Resume { cue },
            5 => Input::Reset { cue },
            _ => Input::Load { cue, time: 0.0 },
        }
    };
    let mut start = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    handle_all(&mut start, &ws, Input::Tick, 0);
    let all: Vec<CueId> = ws.cues().map(|c| c.id).collect();
    let cues = all
        .iter()
        .copied()
        .map(|cue| Input::Start { cue })
        .collect();
    handle_all(&mut start, &ws, Input::Each { inputs: cues }, 1);
    let (mut one, mut many) = (start.clone(), start);
    let each: Vec<Input> = inputs.iter().map(by_hand).collect();
    let together = handle_all(
        &mut one,
        &ws,
        Input::Each {
            inputs: each.clone(),
        },
        10,
    );
    let mut apart = Vec::new();
    for input in each {
        apart.extend(handle_all(&mut many, &ws, input, 10));
    }
    let same = |a: &CueEngine, b: &CueEngine| {
        for cue in &all {
            prop_assert_eq!(a.state(*cue), b.state(*cue));
            prop_assert_eq!(a.is_paused(*cue), b.is_paused(*cue));
        }
        prop_assert!(a.played().eq(b.played()));
        Ok(())
    };
    same(&one, &many)?;
    let stops = |out: &[Action]| {
        let stop = |a: &&Action| matches!(a, Action::StopVoice { .. } | Action::PauseVoice { .. });
        out.iter().filter(stop).count()
    };
    prop_assert_eq!(stops(&together), stops(&apart));

    // The same by control cues of a list of their own, one after another at one sample. No Start: in
    // one call what it starts begins after the acts that were due already.
    let targets = [list_id(1).as_target(), list_id(2).as_target()];
    let mut acts: Vec<Cue> = Vec::new();
    for (i, &(at, act, whole)) in inputs.iter().enumerate() {
        let target = Some(if whole {
            targets[usize::from(at) % 2]
        } else {
            cue_id(u128::from(at) % count + 1)
        });
        let kind = match act {
            0 | 1 => CueKind::Stop { target },
            2 | 3 => CueKind::Pause { target },
            _ => CueKind::Reset {
                target,
                target_type: Default::default(),
                target_patch: None,
            },
        };
        acts.push(cue(1000 + i as u128, kind));
    }
    let ids: Vec<CueId> = acts.iter().map(|c| c.id).collect();
    let mut list = ws.cue_lists[0].clone();
    (list.id, list.cues) = (list_id(3), acts);
    ws.cue_lists.push(list);
    let mut start = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    handle_all(&mut start, &ws, Input::Tick, 0);
    let cues = all
        .iter()
        .copied()
        .map(|cue| Input::Start { cue })
        .collect();
    handle_all(&mut start, &ws, Input::Each { inputs: cues }, 1);
    let (mut one, mut many) = (start.clone(), start);
    let cues = ids
        .iter()
        .copied()
        .map(|cue| Input::Start { cue })
        .collect();
    handle_all(&mut one, &ws, Input::Each { inputs: cues }, 10);
    for cue in ids {
        handle_all(&mut many, &ws, Input::Start { cue }, 10);
    }
    same(&one, &many)
}

/// Between the starts, stops and pauses of `case`: waits changed, cues deleted, moved and put in
/// groups, with undo and redo, through the commands an operator's edits are.
fn deadlines_in_order(case: &Case, edits: &[(u8, u8, u8)]) -> Check {
    // No duplicate ids, which commands refuse.
    let mut specs = case.specs.clone();
    specs.iter_mut().for_each(|s| s.dup = false);
    let mut ws = workspace(build(&specs));
    ws.settings.panic_duration = f64::from(case.panic) * 0.3;
    let config = EngineConfig::new(1000, case.lookahead, 1).unwrap();
    let (mut engine, mut last) = (CueEngine::new(config), None);
    let mut history = History::new();
    let mut now = 0;
    for (step, (edit, a, b)) in case.steps.iter().zip(edits) {
        now += step.dt;
        let all = all_ids(&ws);
        // With every cue deleted the step is an undo, told to the engine as any other, and its
        // input names a cue that may not be there.
        let (cue, edit) = match all.get(usize::from(*a) % all.len().max(1)) {
            Some(cue) => (*cue, *edit),
            None => (cue_id(1), 8),
        };
        let seconds = f64::from(*b % 40) * 0.05;
        let set = |property| Some(Command::SetCueProperty { id: cue, property });
        let command = match edit {
            0 | 1 => set(CueProperty::PreWait { value: seconds }),
            // A Wait cue's duration.
            2..=4 => set(CueProperty::PostWait { value: seconds }),
            5 => Some(Command::RemoveCue { id: cue }),
            6 => Some(Command::MoveCue { id: cue, index: 0 }),
            7 => Some(Command::ReparentCue {
                id: cue,
                to: Position {
                    list: list_id(1),
                    parent: all.get(usize::from(*b) % all.len()).copied(),
                    index: 0,
                },
            }),
            _ => None,
        };
        let touched = match (command, edit) {
            (Some(command), _) => {
                let before = command.footprint();
                let done = history.execute(&mut ws, command) == Ok(true);
                done.then_some(before)
            }
            (None, 8 | 9) => {
                let undone = history.peek_undo().map(|c| c.footprint());
                history.undo(&mut ws).unwrap();
                undone
            }
            (None, 10) => {
                let redone = history.peek_redo().map(|c| c.footprint());
                history.redo(&mut ws).unwrap();
                redone
            }
            (None, _) => None,
        };
        if let Some(touched) = touched {
            engine.model_changed_cues(&touched);
            last = Some(ws.clone());
        }
        let input = match step.op % 12 {
            0..=3 => Input::Start { cue },
            4 => Input::Go { list: list_id(1) },
            5 | 6 => Input::Pause { cue },
            7 => Input::Resume { cue },
            8 => Input::Stop {
                cue,
                fade_out: (step.a % 2 == 0).then(|| fade_of(seconds)),
            },
            9 => Input::PauseAll,
            10 => Input::ResumeAll,
            _ if step.a < 40 => Input::PANIC,
            _ => Input::Tick,
        };
        for input in [Input::Tick, input] {
            let actions = handle_as_binary(&mut engine, &ws, &mut last, input.clone(), now);
            prop_assert!(engine.runs_match(), "after {:?}: {:?}", input, actions);
            prop_assert!(!engine.is_due(now), "left due after {:?}", input);
        }
    }
    Ok(())
}

/// The last cue deleted, the delete undone, and one of the cues it brought back deleted, with no call
/// of the engine between the last two: it follows both edits.
#[test]
fn an_undo_of_the_last_delete_is_told_before_the_next_edit() {
    let spec = |kind, level| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = Step {
        dt: 0,
        op: 1,
        a: 0,
        b: 0,
    };
    // A Group with a memo in it.
    let case = Case {
        specs: vec![spec(4, 0), spec(0, 1)],
        steps: vec![step; 3],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    // Delete the Group; nothing is left, so undo; delete the memo.
    deadlines_in_order(&case, &[(5, 0, 0), (0, 0, 0), (5, 1, 0)]).unwrap();
}

fn fade_of(duration: f64) -> FadeSpec {
    FadeSpec {
        duration,
        curve: FadeCurve::Linear,
    }
}

/// A cue of a show whose lists are aimed at each other: its kind, what it is aimed at, its pre-wait
/// and continue, and whether it sits in a Group.
type Aimed = (u8, u8, u8, u8, bool);

/// Three cue lists and a cart of cues of every kind that takes a target, aimed at the lists, the cart
/// and one another.
fn aimed_lists(cues: &[Aimed]) -> Workspace {
    let mut ws = workspace(vec![]);
    for n in 2..=4 {
        let mut list = ws.cue_lists[0].clone();
        list.id = list_id(n);
        ws.cue_lists.push(list);
    }
    ws.cue_lists[3].cart = Some(CartGrid::default());
    ws.settings.panic_duration = 0.1;
    let count = cues.len() as u128;
    for (i, &(kind, at, pre, mode_of, grouped)) in cues.iter().enumerate() {
        let n = i as u128 + 1;
        // Mostly a list.
        let target = Some(match u128::from(at) {
            at @ 0..=7 => list_id(at % 4 + 1).as_target(),
            at => cue_id(at % count + 1),
        });
        let faded = |stop| match fade(1) {
            CueKind::Fade {
                curve,
                levels,
                mode,
                geometry,
                path,
                patch_levels,
                rate,
                effects,
                picture_effects,
                ..
            } => CueKind::Fade {
                target,
                stop_target_when_done: stop,
                duration: f64::from(pre) * 0.02,
                target_patch: None,
                target_type: Default::default(),
                curve,
                levels,
                mode,
                geometry,
                path,
                patch_levels,
                rate,
                effects,
                picture_effects,
            },
            other => other,
        };
        let kind = match kind % 14 {
            0..=3 => CueKind::Start { target },
            4 => CueKind::Stop { target },
            5 => CueKind::Pause { target },
            6 => CueKind::Load {
                target,
                load_to_time: f64::from(at) * 0.01,
            },
            7 => CueKind::Reset {
                target,
                target_patch: None,
                target_type: Default::default(),
            },
            8 | 9 => CueKind::GoTo { target },
            10 if at % 2 == 0 => CueKind::Arm { target },
            10 => CueKind::Disarm { target },
            11 => faded(at % 2 == 0),
            12 => CueKind::Wait { duration: 0.05 },
            _ => audio(),
        };
        let mut c = cue(n, kind);
        c.pre_wait = f64::from(pre % 3) * 0.01;
        c.continue_mode = mode(mode_of);
        let in_list = usize::from(mode_of / 3 % 4);
        let list = &mut ws.cue_lists[in_list].cues;
        if in_list == 3 {
            c.continue_mode = ContinueMode::DoNotContinue;
            let tile = list.len() as u16;
            c.cart_position = Some(CartPosition {
                row: tile / 4 + 1,
                column: tile % 4 + 1,
            });
            if list.len() < 16 {
                list.push(c);
            }
        } else if grouped {
            let around = CueKind::Group {
                crossfade: crossfade(at % 3 == 0, at),
                mode: group_mode(at),
                children: vec![c],
            };
            list.push(cue(1000 + n, around));
        } else {
            list.push(c);
        }
    }
    let options = [
        SecondTrigger::Nothing,
        SecondTrigger::Stop,
        SecondTrigger::HardStopAndRestart,
        SecondTrigger::Panic,
    ];
    for (list, &(kind, at, ..)) in ws.cue_lists.iter_mut().zip(cues) {
        let s = &mut list.settings;
        s.second_trigger = options[usize::from(kind) % 4];
        s.fade_and_stop_others.enabled = at % 3 == 0;
        s.duck_others.enabled = at % 4 == 0;
    }
    ws
}

/// Lists aimed at each other every way: no sample starts more lists, or cues, than it may; a panic
/// and the like leave nothing that starts by itself, in the show or auditioned; a cart keeps its
/// room; an audition plays nothing in the show; and the same inputs give the same actions.
fn lists_aimed_at_each_other(cues: &[Aimed], inputs: &[(u8, u8, u8)]) -> Check {
    const ROOM: usize = 5;
    let first = aimed_lists(cues);
    let run = |engine: &mut CueEngine, ws: &mut Workspace| -> Result<Vec<Action>, TestCaseError> {
        let mut all = Vec::new();
        let mut now = 0;
        for &(what, which, dt) in inputs {
            now += SampleTime::from(dt % 30);
            let list = list_id(u128::from(which % 3) + 1);
            let cue = pick(ws, which);
            let cue = ws.cue_lists[usize::from(which % 4)]
                .cues
                .first()
                .map_or(cue, |c| c.id);
            let input = match what % 12 {
                0..=2 => Input::Go { list },
                3 => Input::AuditionGo { list },
                4 => Input::Start { cue },
                5 => Input::AuditionStart { cue },
                6 => Input::PANIC,
                7 => Input::StopAll,
                8 => Input::ResetAll,
                9 => Input::PauseAll,
                10 => Input::ResumeAll,
                _ => Input::Tick,
            };
            let stops = match input {
                Input::StopAll | Input::ResetAll => Some(now),
                Input::PANIC => Some(now + 200),
                _ => None,
            };
            let auditions = matches!(
                input,
                Input::AuditionGo { .. } | Input::AuditionStart { .. }
            );
            if auditions {
                // What is due in the show is not the audition's doing.
                engine.set_cart_room(ROOM, ROOM);
                all.extend(handle_all(engine, ws, Input::Tick, now));
                follow_arms(engine, ws, &all);
            }
            engine.set_cart_room(ROOM, ROOM);
            let loaded = engine.loaded_count();
            let out = handle_all(engine, ws, input.clone(), now);
            prop_assert!(engine.runs_match(), "after {:?}", input);
            let limit = CHAIN_WORK;
            let started = out.iter().filter(|a| {
                matches!(
                    a,
                    Action::StateChanged {
                        state: CueState::PreWaiting,
                        ..
                    }
                )
            });
            prop_assert!(started.count() <= limit, "{input:?}");
            prop_assert!(out.len() < 2 * CHAIN_WORK, "{} actions", out.len());
            prop_assert_eq!(engine.unsignalled_model_changes(), 0);
            let carts = engine
                .list_acts()
                .iter()
                .any(|a| matches!(a.came, ListActCame::CartLoaded { .. }));
            let by_load_cue = ws.cues().any(|c| matches!(c.kind, CueKind::Load { .. }));
            if carts && !by_load_cue {
                prop_assert!(engine.loaded_count() <= loaded + ROOM);
            }
            if auditions {
                let show = out
                    .iter()
                    .find(|a| matches!(a, Action::StartVoice { .. } | Action::StateChanged { .. }));
                prop_assert!(show.is_none(), "{input:?} did {show:?}");
            }
            follow_arms(engine, ws, &out);
            all.extend(out);
            if let Some(over) = stops {
                now = over;
                let after = handle_all(engine, ws, Input::Tick, now);
                let begun = after.iter().find(|a| {
                    matches!(
                        a,
                        Action::StartVoice { .. }
                            | Action::StateChanged {
                                state: CueState::PreWaiting,
                                ..
                            }
                            | Action::AuditionStateChanged {
                                state: CueState::PreWaiting,
                                ..
                            }
                    )
                });
                prop_assert!(begun.is_none(), "{begun:?} after {input:?}");
                prop_assert!(!engine.has_active_cues(), "after {input:?}");
                prop_assert_eq!(engine.next_deadline(), None);
            }
        }
        Ok(all)
    };
    let config = EngineConfig::new(1000, 8, 7).unwrap();
    let mut both = Vec::new();
    for _ in 0..2 {
        both.push(run(&mut CueEngine::new(config), &mut first.clone())?);
    }
    prop_assert!(both[0] == both[1], "two runs of the same case differ");
    Ok(())
}

/// Applies what Arm and Disarm cues did to the model, as the binary does.
fn follow_arms(engine: &mut CueEngine, ws: &mut Workspace, actions: &[Action]) {
    for action in actions {
        match action {
            Action::SetArmed { cue, armed } => {
                if let Some(c) = ws.find_cue_mut(*cue) {
                    c.armed = *armed;
                }
            }
            Action::SetListArmed { list, armed } => {
                if let Some(l) = ws.cue_lists.iter_mut().find(|l| l.id == *list) {
                    l.settings.armed = *armed;
                }
            }
            _ => continue,
        }
        engine.model_changed();
    }
}

/// Arm, Disarm, GoTo and Target cues act on the show when auditioned too, and a Start aimed at a
/// list moves its playhead: Memos instead.
fn quieten(cues: &mut [Cue]) {
    for c in cues {
        match &mut c.kind {
            CueKind::Arm { .. }
            | CueKind::Disarm { .. }
            | CueKind::GoTo { .. }
            | CueKind::Target { .. } => c.kind = CueKind::Memo,
            CueKind::Start { target } if *target == Some(list_id(1).as_target()) => {
                c.kind = CueKind::Memo;
            }
            CueKind::Group { children, .. } => quieten(children),
            _ => {}
        }
    }
}

/// What a binary does for the show of `actions`: its voices, messages, states and playheads. A
/// preview and a tail are told of a cue whichever side has them, so they are left out, as is what
/// only an audition says. An audition's GO counts among the changes of the playhead, so their
/// numbers are not compared.
fn done_for_the_show(actions: Vec<Action>) -> Vec<Action> {
    (actions.into_iter())
        .filter(|a| {
            !matches!(
                a,
                Action::Audition { .. }
                    | Action::AuditionChanged { .. }
                    | Action::AuditionStateChanged { .. }
                    | Action::TailChanged { .. }
                    | Action::CrossfadeChanged { .. }
                    | Action::PreviewChanged { .. }
                    | Action::PreviewFading { .. }
                    | Action::Warning(_)
            )
        })
        .map(|a| match a {
            Action::PlayheadChanged { list, cue, .. } => {
                let rev = 0;
                Action::PlayheadChanged { list, cue, rev }
            }
            a => a,
        })
        .collect()
}

/// Two engines given the same show; beside one of them (`beside`) cues are auditioned.
struct Lockstep {
    ws: Workspace,
    alone: CueEngine,
    beside: CueEngine,
    now: SampleTime,
    /// The show's voices, by the last start or resume.
    playing: Vec<(CueId, RunId)>,
    /// What a client of `beside` draws: the state and the audition mark of each cue.
    drawn: BTreeMap<CueId, protocol::WireCueState>,
    marked: BTreeSet<CueId>,
    /// The cues whose action ran last as an audition.
    tried_last: BTreeSet<CueId>,
    /// A cycle was cut: how many laps it had goes by the work of every call at the sample, those of
    /// the auditions too, so what the two do is not compared from there on.
    cut: bool,
}

impl Lockstep {
    /// One call of `beside`: what it tells makes a client draw what the engine shows.
    fn beside(&mut self, input: Input) -> Result<Vec<Action>, TestCaseError> {
        let actions = handle_all(&mut self.beside, &self.ws, input, self.now);
        for a in &actions {
            match a {
                Action::StateChanged {
                    cue,
                    state: CueState::Running,
                    ..
                } => {
                    self.tried_last.remove(cue);
                }
                Action::AuditionStateChanged {
                    cue,
                    state: CueState::Running,
                    ..
                } => {
                    self.tried_last.insert(*cue);
                }
                Action::Audition { action, .. } => {
                    if let Action::StartVoice { run, .. } | Action::StopVoice { run, .. } = **action
                    {
                        prop_assert!(is_audition_run(run));
                    }
                }
                Action::StartVoice { run, .. } | Action::StopVoice { run, .. } => {
                    prop_assert!(!is_audition_run(*run));
                }
                _ => {}
            }
            match protocol::RuntimeChange::from_action(a, &self.beside) {
                Some(protocol::RuntimeChange::CueState { cue, state, .. }) => {
                    self.drawn.insert(cue, state);
                }
                Some(protocol::RuntimeChange::Auditioning { cue, active }) => {
                    let changed = if active {
                        self.marked.insert(cue)
                    } else {
                        self.marked.remove(&cue)
                    };
                    prop_assert!(changed, "marked twice: {}", cue);
                }
                _ => {}
            }
        }
        for cue in all_ids(&self.ws) {
            let shown = self.beside.shown_state(cue).into();
            let drawn = (self.drawn.get(&cue).copied()).unwrap_or(CueState::Idle.into());
            prop_assert_eq!(drawn, shown, "drawn of {}", cue);
        }
        let auditioning: BTreeSet<CueId> = self.beside.auditioning().collect();
        prop_assert_eq!(&auditioning, &self.marked);
        Ok(actions)
    }

    /// One input of the show, given to both.
    fn both(&mut self, input: Input) -> Check {
        self.each(input.clone(), input)
    }

    fn each(&mut self, alone: Input, beside: Input) -> Check {
        let expected = handle_all(&mut self.alone, &self.ws, alone, self.now);
        for a in &expected {
            if let Action::StartVoice { cue, run, .. } | Action::ResumeVoice { cue, run, .. } = a {
                self.playing.push((*cue, *run));
            }
        }
        let got = self.beside(beside.clone())?;
        let cut = |of: &[Action]| {
            (of.iter()).any(|a| matches!(a, Action::Warning(EngineWarning::ChainLimit { .. })))
        };
        self.cut |= cut(&expected);
        if self.cut {
            return Ok(());
        }
        // What is told may come ahead of the commands of its moment once that has very much to say, as
        // an audition's cycle beside it makes it (`HELD_MOST`).
        let of = |did: Vec<Action>| -> (Vec<Action>, Vec<Action>) {
            (done_for_the_show(did).into_iter()).partition(|a| {
                matches!(
                    a,
                    Action::StateChanged { .. }
                        | Action::PlayheadChanged { .. }
                        | Action::PlayedChanged { .. }
                        | Action::PlaylistNextChanged { .. }
                )
            })
        };
        let (got, expected) = (of(got), of(expected));
        prop_assert_eq!(got, expected, "{:?} at {}", beside, self.now);
        for cue in all_ids(&self.ws) {
            prop_assert_eq!(self.beside.state(cue), self.alone.state(cue));
        }
        Ok(())
    }

    fn edit(&mut self, f: impl FnOnce(&mut Workspace)) -> Check {
        f(&mut self.ws);
        self.alone.model_changed();
        self.beside.model_changed();
        self.both(Input::Tick)
    }
}

/// Two engines are given the same show; beside one of them cues are auditioned, sent nowhere but
/// to a patch of their own. Both do the same for the show, call by call.
fn auditions_beside_the_show(case: &Case) -> Check {
    let mut run = Run::new(case, false);
    quieten(&mut run.ws.cue_lists[0].cues);
    run.ws.settings.min_go_interval = 0.0;
    run.ws.patches.push(patch(2, 2));
    let silent = AuditionOutputs {
        audio: AuditionOutput::None,
        video: AuditionVideo::Window,
        midi: AuditionOutput::None,
        timecode: AuditionOutput::None,
        network: AuditionOutput::None,
        patch_cues: AuditionPatchCues::None,
    };
    let phones = AuditionOutput::Patch(patch_id(2));
    run.ws.settings.audition = AuditionOutputs {
        audio: phones,
        ..silent
    };
    let config = EngineConfig::new(1000, case.lookahead, 7).unwrap();
    let list = run.list;
    let mut l = Lockstep {
        ws: run.ws,
        alone: CueEngine::new(config),
        beside: CueEngine::new(config),
        now: 0,
        playing: Vec::new(),
        drawn: BTreeMap::new(),
        marked: BTreeSet::new(),
        tried_last: BTreeSet::new(),
        cut: false,
    };
    for s in &case.steps {
        if l.cut {
            break;
        }
        l.now += s.dt;
        let now = l.now;
        let cue = pick(&l.ws, s.a / 2);
        // What is due is carried out in both before anything is asked.
        l.both(Input::Tick)?;
        let runs: Vec<_> = l.beside.audition_runs().collect();
        let tried = match s.b % 6 {
            0 => Some(Input::AuditionStart { cue }),
            1 => Some(Input::AuditionPreview { cue }),
            2 => (runs.first()).map(|&(cue, run, _)| Input::ActionEnded { cue, run, at: now }),
            3 => (runs.last()).map(|&(cue, run, _)| Input::StartFailed {
                cue,
                run,
                reason: BrokenReason::StreamFailed,
            }),
            4 => {
                // It moves the playhead and nothing else of the show: by hand in the other.
                let did = l.beside(Input::AuditionGo { list })?;
                let did: Vec<Action> = (done_for_the_show(did).into_iter())
                    .filter(|a| {
                        !matches!(
                            a,
                            Action::PlayheadChanged { .. }
                                | Action::GoIgnored { .. }
                                | Action::Went { audition: true, .. }
                        )
                    })
                    .collect();
                prop_assert!(did.is_empty(), "GO did {:?} for the show", did);
                let cue = l.beside.playhead(list);
                handle_all(&mut l.alone, &l.ws, Input::SetPlayhead { list, cue }, now);
                None
            }
            _ => None,
        };
        if let Some(input) = tried {
            let did = done_for_the_show(l.beside(input.clone())?);
            prop_assert!(did.is_empty(), "{:?} did {:?} for the show", input, did);
        }
        let input = match s.op {
            0..=2 => Input::Go { list },
            3 => Input::Stop {
                cue,
                fade_out: None,
            },
            4 => Input::Pause { cue },
            5 => Input::Resume { cue },
            6 => Input::Load { cue, time: 0.0 },
            7 => Input::Reset { cue },
            8 => Input::PanicCue { cue },
            9 => Input::PANIC,
            10 => Input::StopAll,
            11 => Input::PauseAll,
            12 => Input::ResumeAll,
            13 => Input::HardStop { cue },
            14..=20 => (l.playing.pop()).map_or(Input::Tick, |(cue, run)| Input::ActionEnded {
                cue,
                run,
                at: now,
            }),
            21..=24 => {
                let position = f64::from(s.b) / 100.0;
                let seek = match s.a % 2 {
                    0 => Input::Seek { cue, position },
                    _ => Input::Scrub {
                        cue,
                        to: position,
                        of: ScrubOf::Action,
                    },
                };
                // A cue that only auditions is moved there, and not loaded for the show.
                let only_tried =
                    l.beside.audition_state(cue).is_active() && !l.beside.state(cue).is_active();
                l.each(
                    if only_tried {
                        Input::Tick
                    } else {
                        seek.clone()
                    },
                    seek,
                )?;
                Input::Tick
            }
            // A Fade tried since it ran in the show is undone where it was tried.
            25..=28 if !l.tried_last.contains(&cue) => Input::RevertFade { cue },
            29 | 30 => {
                l.edit(|ws| {
                    take(&mut ws.cue_lists[0].cues, cue);
                })?;
                Input::Tick
            }
            31 | 32 => {
                l.edit(|ws| {
                    if let Some(c) = find_mut(&mut ws.cue_lists[0].cues, cue)
                        && let CueKind::Audio { levels, .. } = &mut c.kind
                    {
                        levels.master_db = -f64::from(s.b % 20);
                    }
                })?;
                Input::Tick
            }
            33 => {
                l.edit(|ws| {
                    ws.settings.audition.audio = if s.a % 2 == 0 {
                        phones
                    } else {
                        AuditionOutput::None
                    };
                })?;
                Input::Tick
            }
            34 => Input::SetLive {
                cue,
                values: match s.a % 2 {
                    0 => vec![(LevelParam::Master, -f64::from(s.b % 20))],
                    _ => vec![(LevelParam::Rate, 0.5 + f64::from(s.b % 4))],
                },
            },
            _ => Input::Start { cue },
        };
        l.both(input)?;
        prop_assert!(!l.beside.is_due(now), "due after a call at {}", now);
    }
    l.both(Input::StopAll)?;
    l.both(Input::HardStopAll)?;
    prop_assert_eq!(l.beside.auditioning().count(), 0);
    prop_assert_eq!(l.beside.audition_runs().count(), 0);
    Ok(())
}

/// The `engine_invariants` property for one case.
fn invariants(case: &Case) -> Check {
    let without = run(case, false)?;
    let with = run(case, true)?;
    let again = run(case, true)?;
    // Determinism (Shape): the same workspace, inputs, times and seed give the same actions.
    prop_assert!(with.raw == again.raw, "two runs of the same case differ");
    // Previews are invisible to the show (Preview).
    let diff = with
        .shown
        .iter()
        .zip(&without.shown)
        .position(|(a, b)| a != b)
        .or_else(|| {
            (with.shown.len() != without.shown.len())
                .then_some(with.shown.len().min(without.shown.len()))
        });
    prop_assert!(
        diff.is_none(),
        "previews changed what the show does at action {:?}: with {:?} without {:?}",
        diff,
        diff.and_then(|i| with.shown.get(i)),
        diff.and_then(|i| without.shown.get(i))
    );
    prop_assert!(without.raw.iter().all(|a| !preview_action(a)));
    Ok(())
}

/// Found by a 300k-case sweep: the loop of a [sound, Devamp with stop] pair is started late,
/// devamped and paused at its first sample by Pause All, and learns its length while paused; a
/// GO's auto-continue resumes it in the lookahead window with that end inside the window, so the
/// engine completes the run ahead while the mixer still holds the paused voice with the resume
/// on its way. Not a leak: the voice plays to exactly that end (Feedback, known lengths).
#[test]
fn a_resumed_voice_whose_known_end_is_in_the_window_is_not_a_leak() {
    let spec = |kind: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = |dt: u64, op: u8, a: u8| Step { dt, op, a, b: 0 };
    let case = Case {
        specs: vec![
            Spec {
                pre: 1,
                post: 2,
                mode: 1,
                ..spec(4)
            },
            spec(0),
            Spec {
                pre: 1,
                post: 1,
                armed: true,
                ..spec(27)
            },
        ],
        steps: vec![
            step(0, 11, 122),
            step(0, 2, 156),
            step(1412, 12, 0),
            step(788, 21, 0),
            step(0, 1, 0),
            step(1350, 1, 0),
        ],
        lookahead: 251,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// The cue list's mark on a playlist is the child a start of the playlist plays. Here a child
/// started on its own fails in its pre-wait (its broken run frozen, so a start would resume it,
/// and it is marked); a device loss then ends that run, which stays broken with no state change,
/// so the mark moves on to the child after it.
#[test]
fn a_playlists_mark_moves_on_when_a_childs_broken_run_settles_with_no_state_change() {
    let spec = |kind: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level: 0,
        group_mode: 4,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let case = Case {
        specs: vec![
            spec(22),
            Spec {
                pre: 2,
                armed: false,
                level: 1,
                group_mode: 0,
                ..spec(27)
            },
        ],
        steps: vec![Step {
            dt: 0,
            op: 31,
            a: 0,
            b: 135,
        }],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A playlist's child started on its own is fading out in its own panic (its second trigger)
/// when a Disarm cue makes it skipped. A start of the playlist lets it go on fading and takes
/// it as the child playing, which reports no state: the mark names it, not the child after it.
#[test]
fn a_playlists_mark_names_a_child_of_its_own_that_the_start_takes_as_playing() {
    let spec = |kind: u8, level: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    // A Disarm cue (id 1) aimed at the sound; the playlist (id 2) holds the sound (id 3, panic on
    // a second trigger, skipped while disarmed) and a Wait (id 4).
    let case = Case {
        specs: vec![
            spec(12, 0),
            Spec {
                group_mode: 4,
                ..spec(4, 0)
            },
            Spec {
                second: 8,
                ..spec(2, 1)
            },
            Spec {
                post: 2,
                ..spec(1, 1)
            },
        ],
        // Start the sound, start it again (its panic, 0.4 s), then disarm it.
        steps: [(0, 5), (50, 5), (10, 1), (10, 0)]
            .into_iter()
            .map(|(dt, a)| Step {
                dt,
                op: if a == 0 { 0 } else { 2 },
                a,
                b: 0,
            })
            .collect(),
        lookahead: 0,
        min_go: 0,
        panic: 2,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A playlist's child started on its own is in its pre-wait, with a panic as its second trigger
/// and a panic time above 0. A start of the playlist stops it at once (a panic fades out only a
/// voice that is playing) and plays the next child, so the mark names that one.
#[test]
fn a_playlists_mark_passes_over_a_child_in_its_pre_wait_that_its_panic_stops_at_once() {
    let spec = |kind: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level: 1,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    // The playlist (id 1) holds the sound (id 2: a pre-wait, a panic on a second trigger) and a
    // Wait (id 3).
    let case = Case {
        specs: vec![
            Spec {
                level: 0,
                group_mode: 4,
                ..spec(4)
            },
            Spec {
                pre: 1,
                second: 8,
                ..spec(2)
            },
            Spec { post: 2, ..spec(1) },
        ],
        // Start the sound, then let a little time pass inside its pre-wait.
        steps: vec![
            Step {
                dt: 0,
                op: 2,
                a: 3,
                b: 0,
            },
            Step {
                dt: 10,
                op: 0,
                a: 0,
                b: 0,
            },
        ],
        lookahead: 0,
        min_go: 0,
        panic: 1,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A looping playlist holds a Start cue (id 2) started on its own, in its pre-wait, with a stop as
/// its second trigger, and a disarmed Start cue (id 3) whose target is missing. A start of the
/// playlist stops 2, passes 3 (it starts, with static problems, and ends at once), goes round
/// and plays 2 afresh: the mark names 2.
#[test]
fn a_looping_playlists_mark_names_a_child_its_start_stops_and_then_plays_afresh() {
    let spec = |target: u8| Spec {
        kind: 5,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level: 1,
        group_mode: 0,
        target,
        flag: false,
        second: 0,
        release: false,
    };
    let case = Case {
        specs: vec![
            Spec {
                kind: 4,
                level: 0,
                group_mode: 5,
                ..spec(0)
            },
            Spec {
                pre: 1,
                second: 9,
                ..spec(10)
            },
            Spec {
                armed: false,
                ..spec(109)
            },
        ],
        steps: vec![Step {
            dt: 0,
            op: 2,
            a: 2,
            b: 0,
        }],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// Playlist 4 is loaded 0.6 s into its action, at or past its span (two disarmed children that
/// take nothing and a Memo); a start plays no child, so it marks none.
#[test]
fn a_playlist_loaded_past_its_span_marks_no_child() {
    let case = Case {
        specs: vec![
            Spec {
                kind: 5,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 0,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 23,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 4,
                pre: 0,
                post: 0,
                mode: 0,
                armed: true,
                dup: false,
                level: 0,
                group_mode: 4,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 10,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 7,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 2,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 13,
                pre: 0,
                post: 1,
                mode: 0,
                armed: true,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 0,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 0,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
        ],
        steps: vec![
            Step {
                dt: 0,
                op: 6,
                a: 96,
                b: 30,
            },
            Step {
                dt: 0,
                op: 2,
                a: 62,
                b: 0,
            },
        ],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// Play next on a playlist that does not loop, playing its last child, completes the playlist:
/// it never goes round to its first child again. The playlist has no pre-wait, so going round
/// shows nothing of its own (no start, no voice): only its child starting again does. At the top
/// level and inside a timeline group.
#[test]
fn play_next_past_the_last_child_of_a_playlist_that_does_not_loop_completes_it() {
    let spec = |kind: u8, level: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    for nested in [false, true] {
        let level = u8::from(nested);
        // The playlist (kind 22, play next) and its one child, a Wait (kind 1); nested, inside a
        // timeline group (kind 4).
        let mut specs = vec![
            Spec {
                group_mode: 4,
                second: 14,
                ..spec(22, level)
            },
            Spec {
                post: 2,
                ..spec(1, level + 1)
            },
        ];
        if nested {
            specs.insert(0, spec(4, 0));
        }
        // Start the playlist, then start it again while its child plays.
        let start = |dt: u64| Step {
            dt,
            op: 2,
            a: 2 * level + 1,
            b: 0,
        };
        let case = Case {
            specs,
            steps: vec![start(0), start(100)],
            lookahead: 0,
            min_go: 0,
            panic: 0,
        };
        if let Err(e) = invariants(&case) {
            panic!("nested {nested}: {e}");
        }
    }
}

/// Found on CI: Pause All lands while a playlist's pre-wait ends inside the lookahead window, so
/// its first child, a sound, is started and paused in one call; its stream then fails to open.
/// The child owns no voice but shows `paused` until the resume (A failure while paused, QLab
/// 5.5.3), which is not a paused cue that lost its runtime. It keeps showing `paused` when it is
/// then moved out of its playlist, and turns `broken` on Resume All.
#[test]
fn a_playlist_child_failing_while_paused_shows_paused_with_no_voice() {
    let spec = |kind: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = |dt: u64, op: u8, a: u8| Step { dt, op, a, b: 0 };
    let case = Case {
        specs: vec![
            spec(0),
            spec(0),
            spec(0),
            spec(27),
            spec(0),
            spec(0),
            spec(0),
            spec(0),
            Spec {
                pre: 1,
                armed: true,
                group_mode: 6,
                ..spec(4)
            },
            Spec {
                armed: true,
                level: 1,
                target: 198,
                ..spec(5)
            },
            Spec {
                armed: true,
                level: 1,
                ..spec(14)
            },
        ],
        steps: vec![
            step(0, 2, 18),
            step(495, 21, 0),
            step(10, 15, 23),
            step(10, 22, 0),
        ],
        lookahead: 6,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A cue dragged into a group whose auto-continue is due later in the same call: the engine
/// follows the edit first, so the playhead enters the group while it still post-waits, and the
/// continue it then fires belongs to that visit. A GO leaving the group from the dragged cue
/// passes over the continue's target, which has started; it is not a cue passed over.
#[test]
fn a_continue_fired_in_the_call_that_drags_the_playhead_into_its_group_belongs_to_the_visit() {
    let spec = |kind: u8, pre: u8, post: u8, mode: u8| Spec {
        kind,
        pre,
        post,
        mode,
        armed: false,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = |dt: u64, op: u8, a: u8| Step { dt, op, a, b: 0 };
    let case = Case {
        specs: vec![
            Spec {
                armed: true,
                ..spec(14, 1, 1, 1)
            },
            spec(18, 1, 2, 1),
            spec(5, 1, 0, 0),
            spec(0, 0, 0, 0),
        ],
        steps: vec![
            step(0, 1, 0),
            step(982, 2, 0),
            step(1095, 12, 0),
            step(405, 30, 39),
            step(0, 1, 0),
        ],
        lookahead: 19,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// One random group of memos and what happens to it: `(op, a)` steps where op 0..=5 starts the
/// group, 6 toggles child `a`'s armed flag, 7 removes child `a`, 8 adds a child.
fn random_group_case() -> impl Strategy<Value = (Vec<bool>, Vec<(u8, u8)>, u64)> {
    (
        prop::collection::vec(any::<bool>(), 1..7),
        prop::collection::vec((0u8..9, any::<u8>()), 1..60),
        any::<u64>(),
    )
}

/// Random groups (Groups, "Random"; QLab 5 round-robin) against a reference: each pick is a
/// playable child not yet picked this cycle; a new cycle starts only when none is left and does
/// not open with the last pick. Within a cycle no child repeats.
fn random_group_round_robin(armed: &[bool], steps: &[(u8, u8)], seed: u64) -> Check {
    let memo = |n: u128, armed: bool| {
        let mut c = cue(n, CueKind::Memo);
        c.armed = armed;
        c
    };
    let children: Vec<Cue> = armed
        .iter()
        .enumerate()
        .map(|(i, a)| memo(100 + i as u128, *a))
        .collect();
    let group = cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::StartRandom,
            children,
        },
    );
    let mut ws = workspace(vec![group]);
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, seed).unwrap());
    let mut last_ws = None;
    let mut next_id = 100 + armed.len() as u128;
    let mut played: BTreeSet<CueId> = BTreeSet::new();
    let mut last: Option<CueId> = None;
    for (t, (op, a)) in steps.iter().enumerate() {
        let now = t as u64 * 1000;
        let kids = match &mut ws.cue_lists[0].cues[0].kind {
            CueKind::Group { children, .. } => children,
            _ => panic!("not a group"),
        };
        match op {
            6 if !kids.is_empty() => {
                let i = usize::from(*a) % kids.len();
                kids[i].armed = !kids[i].armed;
            }
            7 if !kids.is_empty() => {
                kids.remove(usize::from(*a) % kids.len());
            }
            8 => {
                kids.push(memo(next_id, *a % 2 == 0));
                next_id += 1;
            }
            _ => {}
        }
        let ids: Vec<CueId> = kids.iter().map(|c| c.id).collect();
        let playable: Vec<CueId> = kids.iter().filter(|c| c.armed).map(|c| c.id).collect();
        if *op > 5 {
            handle_as_binary(&mut engine, &ws, &mut last_ws, Input::Tick, now);
            continue;
        }
        let out = handle_as_binary(
            &mut engine,
            &ws,
            &mut last_ws,
            Input::Start { cue: cue_id(1) },
            now,
        );
        let picks: Vec<CueId> = out
            .iter()
            .filter_map(|a| match a {
                Action::StateChanged { cue, .. } if ids.contains(cue) => Some(*cue),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if ids.is_empty() {
            prop_assert!(picks.is_empty());
            continue;
        }
        prop_assert_eq!(picks.len(), 1, "{:?}", out);
        let pick = picks[0];
        let pool = if playable.is_empty() { &ids } else { &playable };
        played.retain(|p| ids.contains(p));
        let open: Vec<CueId> = pool
            .iter()
            .copied()
            .filter(|p| !played.contains(p))
            .collect();
        if open.is_empty() {
            prop_assert!(pool.contains(&pick), "{} not in {:?}", pick, pool);
            prop_assert!(
                pool.len() < 2 || Some(pick) != last,
                "new cycle opened with {}",
                pick
            );
            played.clear();
        } else {
            prop_assert!(
                open.contains(&pick),
                "{} repeated in its cycle; open {:?}",
                pick,
                open
            );
        }
        played.insert(pick);
        last = Some(pick);
    }
    Ok(())
}

/// The generator must keep reaching what the rules are about: a property test that never gets
/// to a devamp, a pause or a panic proves nothing about them. A fixed seed, so it is stable.
#[test]
fn the_generator_reaches_what_the_rules_are_about() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    let mut lost: Vec<&'static str> = Vec::new();
    let mut reached: BTreeMap<&'static str, u32> = BTreeMap::new();
    let strategy = case();
    // (1000 cases: chain-limit cuts are rare and need a cycle in the generated show.)
    let blended = crossfading_case();
    for n in 0..1040 {
        let case = if n < 1000 {
            strategy.new_tree(&mut runner).unwrap().current()
        } else {
            blended.new_tree(&mut runner).unwrap().current()
        };
        let out = run(&case, true).unwrap_or_else(|e| panic!("{e}"));
        lost.extend(out.lost.iter().copied());
        for what in out.reached {
            *reached.entry(what).or_default() += 1;
        }
        for a in &out.raw {
            let name = match a {
                Action::StateChanged { state, .. } => format!("state {state:?}"),
                Action::StopVoice { fade: Some(_), .. } => "StopVoice with a fade".into(),
                Action::StopVoice { fade: None, .. } => "StopVoice".into(),
                Action::Warning(w) => format!("{w:?}")
                    .split([' ', '{'])
                    .next()
                    .map(|n| format!("warning {n}"))
                    .unwrap_or_default(),
                Action::GoIgnored { reason, .. } => format!("GoIgnored {reason:?}"),
                other => format!("{other:?}")
                    .split([' ', '{'])
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            };
            *seen.entry(name).or_default() += 1;
        }
    }
    // DeviceLost reaches running groups, paused runs, broken runs with a continue pending and
    // cues an earlier failure of their voice for the device left paused.
    for what in ["group", "paused", "broken run", "left paused"] {
        let n = lost.iter().filter(|l| **l == what).count();
        assert!(n >= 10, "DeviceLost found {what} only {n} times");
    }
    // Stop All, a cue's own panic (alone and in a batch), and Video cues held on their last
    // frame, devamped, faded and with their end time edited while they play: each in some cases.
    for what in [
        "Stop All",
        "Hard Stop All",
        "tail heard",
        "effect value followed",
        "picture effect value followed",
        "own panic",
        "own panic in a batch",
        "own panic faded out",
        "crossfaded out",
        "preview fading in a panic",
        "held picture checked",
        "held picture stopped",
        "devamp of a picture",
        "devamp of a held picture",
        "picture faded",
        "end time edited while playing",
    ] {
        let n = reached.get(what).copied().unwrap_or(0);
        assert!(n >= 5, "{what} reached in only {n} cases: {reached:?}");
    }
    let wanted = [
        "StartVoice",
        "LoadVoice",
        "UnloadVoice",
        "StopVoice",
        "StopVoice with a fade",
        "PauseVoice",
        "ResumeVoice",
        "DevampVoice",
        "Ramp",
        "SetArmed",
        "SetEffects",
        "PreviewStart",
        "PreviewStop",
        "ProblemsChanged",
        "GroupWarningChanged",
        "state Loaded",
        "state PreWaiting",
        "state Running",
        "state Paused",
        "state PostWaiting",
        "state Fading",
        "state Stopping",
        "state Broken",
        "warning TriggerIgnored",
        "warning CueBroken",
        "warning LateStart",
        "warning ChainLimit",
        "warning PreviewIgnored",
        "warning PreviewFailed",
        "GoIgnored DoubleGo",
    ];
    let missing: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|w| seen.get(*w).copied().unwrap_or(0) < 3)
        .collect();
    assert!(
        missing.is_empty(),
        "never (or hardly) reached: {missing:?} in {seen:?}"
    );
}

/// Found on CI: a sound in a Start First and Enter group is started on its own, then dragged into
/// a nested group inside that same group. A GO then runs the outer group: its first child, a
/// memo, ends at once, and the group keeps running on the sound, which started in it and is still
/// inside it, two levels down under a nested group that is idle. The group's new run lets go only
/// of runs moved out of its tree.
#[test]
fn a_group_waits_on_a_run_moved_deeper_into_its_own_tree() {
    let spec = |kind: u8, level: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = |op: u8, a: u8, b: u8| Step { dt: 0, op, a, b };
    let case = Case {
        specs: vec![
            spec(5, 0),
            Spec {
                armed: true,
                group_mode: 1,
                ..spec(4, 0)
            },
            Spec {
                target: 13,
                ..spec(0, 1)
            },
            spec(22, 1),
            spec(0, 1),
            spec(0, 1),
            spec(27, 1),
            spec(0, 0),
            spec(0, 0),
            spec(22, 0),
            Spec {
                target: 3,
                ..spec(27, 0)
            },
        ],
        steps: vec![
            step(2, 38, 0),
            step(2, 0, 0),
            step(2, 4, 0),
            step(30, 104, 46),
            step(1, 0, 0),
        ],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A disarmed playlist (id 1, auto-continue) keeps only its timing: its start plays none of its
/// children, so it marks none. Its continue starts a Start cue (id 8) that starts the playlist's
/// child 6 after the playlist has ended, which is not the playlist playing it.
#[test]
fn a_disarmed_playlist_marks_no_child() {
    let case = Case {
        specs: vec![
            Spec {
                kind: 22,
                pre: 0,
                post: 0,
                mode: 1,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 4,
                target: 25,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 27,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 4,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 4,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 22,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 0,
                pre: 1,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 1,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 5,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 3,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 5,
                pre: 0,
                post: 0,
                mode: 0,
                armed: true,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 145,
                flag: false,
                second: 0,
                release: false,
            },
        ],
        steps: vec![Step {
            dt: 0,
            op: 1,
            a: 0,
            b: 0,
        }],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A disarmed playlist (id 2) with broken children ends shown broken; its continue starts a
/// Fade cue that fades the playlist's child 0x7f4, which is not the playlist playing it.
#[test]
fn a_disarmed_playlist_ending_broken_marks_no_child() {
    let case = Case {
        specs: vec![
            Spec {
                kind: 27,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 22,
                pre: 0,
                post: 0,
                mode: 1,
                armed: false,
                dup: false,
                level: 0,
                group_mode: 4,
                target: 13,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 5,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 5,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 10,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 179,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 27,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 28,
                pre: 0,
                post: 1,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
            Spec {
                kind: 0,
                pre: 0,
                post: 0,
                mode: 0,
                armed: false,
                dup: false,
                level: 1,
                group_mode: 0,
                target: 0,
                flag: false,
                second: 0,
                release: false,
            },
        ],
        steps: vec![
            Step {
                dt: 0,
                op: 1,
                a: 0,
                b: 0,
            },
            Step {
                dt: 0,
                op: 11,
                a: 44,
                b: 0,
            },
            Step {
                dt: 0,
                op: 10,
                a: 192,
                b: 1,
            },
            Step {
                dt: 0,
                op: 30,
                a: 56,
                b: 0,
            },
            Step {
                dt: 0,
                op: 15,
                a: 18,
                b: 0,
            },
            Step {
                dt: 0,
                op: 1,
                a: 0,
                b: 0,
            },
        ],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// Found by the first sweep with end-time edits: a movie told 300 frames plays to 284 with
/// nothing ticking the engine meanwhile, and its end time is then edited to 525. The engine's
/// end on 300 lies inside the window of the next call, which carries it out before the new
/// length, so the run ends on 300 while the picture plays on. The binary had the same fault (a
/// message is handled before its block's tick); it now ticks before following the end, and so
/// does the simulation, which leaves the picture to that end.
#[test]
fn an_end_time_edit_inside_the_window_of_the_old_end_is_left_to_that_end() {
    let spec = |kind: u8, armed: bool| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let mut specs = vec![spec(0, false); 9];
    specs[1] = spec(27, false);
    specs[5] = spec(27, false);
    specs[6] = spec(32, true);
    let step = |dt: u64, op: u8, a: u8, b: u8| Step { dt, op, a, b };
    let case = Case {
        specs,
        steps: vec![step(0, 6, 158, 0), step(0, 36, 0, 21), step(284, 1, 0, 0)],
        lookahead: 17,
        min_go: 0,
        panic: 0,
    };
    let out = run(&case, false).unwrap_or_else(|e| panic!("{e}"));
    // The movie (cue 7) ends on the end it was told first.
    assert!(out.raw.iter().any(|a| matches!(
        a,
        Action::StateChanged { cue, state: CueState::Idle, at: 300 } if *cue == cue_id(7)
    )));
}

/// Found by the wider generator: a sound with the Panic second trigger plays, a Disarm cue
/// disarms it (it passes over when disarmed) and the playhead stands on it. The GO there only
/// moves the playhead on, in every state of the cue (Playhead, "Skip if disarmed"), so the sound
/// plays on: that GO is no second trigger of it, while a trigger aimed at the cue would be.
#[test]
fn a_go_on_a_playing_cue_skipped_since_is_no_second_trigger() {
    let spec = |kind: u8, post: u8, mode: u8, armed: bool, target: u8, second: u8| Spec {
        kind,
        pre: 0,
        post,
        mode,
        armed,
        dup: false,
        level: 0,
        group_mode: 0,
        target,
        flag: false,
        second,
        release: false,
    };
    let memo = spec(0, 0, 0, false, 0, 0);
    let step = |op: u8, a: u8| Step { dt: 0, op, a, b: 0 };
    let case = Case {
        specs: vec![
            spec(2, 0, 0, false, 0, 0),
            // Disarms cue 4.
            spec(12, 1, 0, true, 56, 0),
            spec(14, 0, 0, false, 0, 0),
            // The sound: auto-follow, passes over when disarmed, Panic as its second trigger.
            spec(2, 0, 2, true, 21, 8),
            memo.clone(),
            memo.clone(),
            memo.clone(),
            spec(27, 0, 0, false, 0, 0),
            memo,
        ],
        // Playhead to the Disarm cue, start the sound, GO the Disarm cue, GO on the sound.
        steps: vec![step(8, 0), step(2, 66), step(1, 0), step(1, 0)],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    let out = run(&case, false).unwrap_or_else(|e| panic!("{e}"));
    assert!(out.raw.iter().any(|a| matches!(
        a,
        Action::SetArmed { cue, armed: false } if *cue == cue_id(4)
    )));
}

/// Found on the release branch: a Playlist group (id 1, auto-continue into a Pause cue aimed at
/// it) is not running while its Wait child (id 5) runs on its own. Its first child (id 2) is
/// disarmed with a pre-wait and no media file, so a start of the playlist counts that pre-wait
/// and then plays the looping sound (id 2012), which the mark names; the Pause cue its continue
/// fires at once pauses the group and the Wait with it. The Wait going to paused is not the
/// start playing it.
#[test]
fn a_playlists_mark_is_not_contradicted_by_a_child_its_continue_pauses() {
    let spec = |kind: u8, level: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = |dt: u64, op: u8, a: u8, b: u8| Step { dt, op, a, b };
    let case = Case {
        specs: vec![
            // The group (a timeline until the third step makes it a playlist), auto-continue.
            Spec {
                mode: 1,
                armed: true,
                ..spec(18, 0)
            },
            // A sound with no media file, disarmed, with a pre-wait.
            Spec {
                pre: 1,
                target: 31,
                ..spec(31, 1)
            },
            // A looping sound (2012) and a Devamp of it (2013).
            Spec {
                second: 8,
                ..spec(27, 1)
            },
            // A disarmed Start cue aimed at the group, and a Wait (id 5).
            spec(5, 1),
            Spec {
                post: 1,
                armed: true,
                ..spec(1, 1)
            },
            // A looping sound and a Fade of it.
            Spec {
                post: 1,
                ..spec(28, 1)
            },
            // After the group: a Pause cue aimed at it.
            Spec {
                armed: true,
                target: 218,
                ..spec(7, 0)
            },
        ],
        // Start a cue, GO, make the group a playlist, lose the device, start the Wait.
        steps: vec![
            step(0, 2, 58, 0),
            step(0, 1, 0, 0),
            step(400, 16, 88, 79),
            step(0, 31, 0, 143),
            step(0, 2, 6, 0),
        ],
        lookahead: 0,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}

/// A playlist whose only child (a Start cue with a pre-wait, moved into it) gives it a span of
/// that pre-wait is loaded past that span, so its start plays no child and it marks none; it is
/// then loaded again to a time inside its own pre-wait. That load reports no state change (it
/// was loaded already), yet its start now plays the child: the mark names it.
#[test]
fn a_playlist_loaded_again_before_its_span_marks_its_child() {
    let spec = |kind: u8| Spec {
        kind,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let step = |op: u8, a: u8, b: u8| Step { dt: 0, op, a, b };
    let case = Case {
        // A looping sound and a Devamp of it; a Start cue (pre-wait 1 s) aimed at the playlist;
        // the playlist (pre-wait 0.5 s).
        specs: vec![
            spec(27),
            Spec {
                pre: 2,
                target: 146,
                ..spec(5)
            },
            Spec {
                pre: 1,
                armed: true,
                group_mode: 4,
                second: 2,
                ..spec(22)
            },
        ],
        // Move the Start cue into the playlist, load the playlist to 1.5 s, then to 0.12 s.
        steps: vec![step(30, 52, 0), step(6, 164, 75), step(6, 92, 6)],
        lookahead: 381,
        min_go: 0,
        panic: 0,
    };
    if let Err(e) = invariants(&case) {
        panic!("{e}");
    }
}
/// The operator previews a cue, panics, and previews the cue again while its first preview fades out:
/// the end of that fade is a deadline of the engine's though the cue counts as previewing.
#[test]
fn a_cue_previewed_again_while_a_panic_fades_its_first_preview_out() {
    let step = |op, a| Step { dt: 0, op, a, b: 0 };
    let sound = Spec {
        kind: 27,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    invariants(&Case {
        specs: vec![sound],
        steps: vec![step(25, 84), step(20, 0), step(25, 0)],
        lookahead: 0,
        min_go: 0,
        panic: 1,
    })
    .unwrap();
}

/// A cue with effects is previewed twice and played, and stopped with a fade: its panic is pressed as
/// the show's sound of it dies away in that fade and a preview's still rings. The press is a second one
/// for the show's, which it cuts, as with no preview.
#[test]
fn what_a_preview_still_sounds_does_not_change_what_a_cues_panic_does_to_the_show() {
    let step = |dt, op, b| Step { dt, op, a: 0, b };
    let sound = Spec {
        kind: 14,
        pre: 0,
        post: 0,
        mode: 0,
        armed: true,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let steps = [
        (0, 25, 0),
        (50, 1, 0),
        (250, 1, 0),
        (34, 25, 0),
        (16, 2, 0),
        (0, 3, 179),
        (700, 0, 0),
        (0, 35, 0),
    ];
    invariants(&Case {
        specs: vec![sound],
        steps: steps.map(|(dt, op, b)| step(dt, op, b)).to_vec(),
        lookahead: 0,
        min_go: 0,
        panic: 1,
    })
    .unwrap();
}

/// A looping sound's pre-wait ends late, in a moment that a cycle of zero waits keeps from being done,
/// and a panic with no fade comes in the middle of it: the sound's start, which nobody was told of,
/// is taken back with an unload of a run that was never loaded.
#[test]
fn a_start_taken_back_before_anyone_heard_of_it_unloads_nothing() {
    let memo = Spec {
        kind: 0,
        pre: 0,
        post: 0,
        mode: 0,
        armed: false,
        dup: false,
        level: 0,
        group_mode: 0,
        target: 0,
        flag: false,
        second: 0,
        release: false,
    };
    let mut specs = vec![memo; 11];
    specs[1].target = 1;
    (specs[2].kind, specs[2].pre, specs[2].second) = (27, 1, 2);
    (specs[3].mode, specs[3].target) = (2, 40);
    (specs[4].dup, specs[4].target) = (true, 16);
    specs[9].kind = 5;
    let steps = [
        (0, 11, 12),
        (0, 11, 138),
        (0, 1, 0),
        (300, 1, 0),
        (300, 1, 0),
        (598, 20, 0),
    ];
    invariants(&Case {
        specs,
        steps: steps.map(|(dt, op, a)| Step { dt, op, a, b: 0 }).to_vec(),
        lookahead: 3,
        min_go: 0,
        panic: 0,
    })
    .unwrap();
}

/// A child of the playlists below: its kind (0 to 4 a sound, 5 a wait, 6 a group of a wait, 7 a memo, 8
/// and 9 a playlist of three sounds, triggered again for the next or the previous one), what it lasts
/// beyond the crossfade, whether it has a pre-wait and whether it is armed.
type Child = (u8, u64, bool, bool);

/// The child that plays: from its action's start to its end, and what of that it has done.
#[derive(Clone, Copy)]
struct Turn {
    i: usize,
    start: u64,
    end: u64,
    /// When it is next to be seen whether it falls, and the next one comes in.
    due: u64,
    /// The same but for one it waits for that still falls.
    planned: u64,
    began: bool,
    fell: bool,
}

/// Where a child that is a playlist itself is: the sound that plays, until when, or what it has left
/// while it is paused.
#[derive(Clone, Copy)]
struct Inside {
    part: usize,
    ends: u64,
    held: Option<u64>,
    skipped: Option<u64>,
}

/// What a playlist of children does by the rules alone: the samples its children start, begin to fall
/// and end on, worked out anew without the engine. In the playlist's own time, which a pause stops.
struct Course<'c> {
    children: &'c [Child],
    x: u64,
    loops: bool,
    now: Option<Turn>,
    /// Where the next is looked for from.
    from: usize,
    /// Falls without the playlist waiting for them: which one, and until when.
    leaving: Vec<(usize, u64)>,
    /// The one of those it does wait for, to start it again.
    again: Option<usize>,
    inside: BTreeMap<usize, Inside>,
    /// Failed, and passed over from then on.
    failed: BTreeSet<usize>,
    starts: Vec<(u64, usize)>,
    falls: Vec<(u64, usize)>,
    ends: Vec<(u64, usize)>,
    /// When it is over, and whether what follows it starts then.
    over: Option<(u64, bool)>,
    cut_short: bool,
}

const CHILD_PRE: u64 = 40;

/// How a child's turn comes.
#[derive(Clone, Copy, PartialEq)]
enum Comes {
    ByHand,
    /// The one before is over.
    Over,
    /// The one before begins to fall.
    Join,
}

/// Whether it came: it did, not before this sample, or not at all.
#[derive(Clone, Copy, PartialEq)]
enum Came {
    Now,
    Later(u64),
    No,
}

fn is_nested(child: &Child) -> bool {
    child.0 >= 8
}

/// The lengths of the sounds of a child that is a playlist itself.
fn parts((_, more, ..): &Child, x: u64) -> [u64; 3] {
    let third = (x + 60 + more) / 3;
    [third, third, x + 60 + more - 2 * third]
}

fn length_of(child: &Child, x: u64) -> u64 {
    if is_nested(child) {
        parts(child, x).iter().sum()
    } else {
        x + 20 + child.1
    }
}

impl Course<'_> {
    fn sounds(&self, i: usize) -> bool {
        self.children[i].0 < 5
    }

    /// When the nested child `i` is over as it stands on `t`; none while it is paused.
    fn nested_end(&mut self, i: usize, t: u64) -> u64 {
        let parts = parts(&self.children[i], self.x);
        let inside = self.inside.get_mut(&i).unwrap();
        if inside.held.is_some() {
            return u64::MAX;
        }
        while inside.ends <= t && inside.part < 2 {
            inside.part += 1;
            inside.ends += parts[inside.part];
        }
        inside.ends + parts[inside.part + 1..].iter().sum::<u64>()
    }

    /// The next child that plays starts on `t`.
    fn arrive(&mut self, t: u64, comes: Comes) -> Came {
        let n = self.children.len();
        for k in 0..n {
            let i = self.from + k;
            if i >= n && !self.loops {
                break;
            }
            let i = i % n;
            let (kind, _, pre, armed) = self.children[i];
            if !armed || kind == 7 || self.failed.contains(&i) {
                continue;
            }
            if comes == Comes::Join && self.now.is_some_and(|now| now.i == i) {
                return Came::No;
            }
            if let Some((_, end)) = self.leaving.iter().copied().find(|(of, _)| *of == i) {
                // It is heard out, but by hand, or if it is paused.
                if comes != Comes::ByHand && end != u64::MAX && end > t {
                    if comes == Comes::Over {
                        self.again = Some(i);
                        self.from = i;
                    }
                    return Came::Later(end);
                }
                self.leaving.retain(|(of, _)| *of != i);
                self.ends.push((t.min(end), i));
            }
            let start = t + if pre { CHILD_PRE } else { 0 };
            let end = start + length_of(&self.children[i], self.x);
            self.now = Some(Turn {
                i,
                start,
                end,
                due: end - self.x,
                planned: end - self.x,
                began: false,
                // A wait runs its whole time.
                fell: kind == 5,
            });
            self.from = i + 1;
            self.again = None;
            self.cut_short = false;
            return Came::Now;
        }
        Came::No
    }

    /// Everything the playlist does by itself up to and on `t`.
    fn until(&mut self, t: u64) {
        while self.over.is_none() {
            let left = self.leaving.iter().copied().min_by_key(|(_, end)| *end);
            // What the one playing does next: start, fall, end.
            let next = self.now.map(|n| match (n.began, n.fell) {
                (false, _) => n.start,
                (true, false) => n.end.min(n.due),
                (true, true) => n.end,
            });
            let left_first = left.filter(|(_, end)| next.is_none_or(|n| *end <= n));
            if let Some((i, end)) = left_first {
                if end > t {
                    return;
                }
                self.leaving.retain(|l| *l != (i, end));
                self.ends.push((end, i));
                if self.again == Some(i) && self.now.is_none() {
                    self.arrive(end, Comes::Over);
                }
                if self.leaving.is_empty() && self.now.is_none() {
                    self.over = Some((end, !self.cut_short));
                }
                continue;
            }
            let (Some(at), Some(mut now)) = (next, self.now) else {
                return;
            };
            if at > t {
                return;
            }
            let Turn { i, end, .. } = now;
            if !now.began {
                now.began = true;
                self.starts.push((at, i));
                self.now = Some(now);
                if is_nested(&self.children[i]) {
                    let inside = Inside {
                        part: 0,
                        ends: at + parts(&self.children[i], self.x)[0],
                        held: None,
                        skipped: None,
                    };
                    self.inside.insert(i, inside);
                }
            } else if at == end {
                self.ends.push((end, i));
                self.now = None;
                if self.arrive(end, Comes::Over) == Came::No && self.leaving.is_empty() {
                    self.over = Some((end, true));
                }
            } else if end == u64::MAX || end.saturating_sub(self.x) > at {
                // A group that is over later than it was to be, or nobody knows when.
                now.planned = if end == u64::MAX { end } else { end - self.x };
                now.due = now.planned;
                self.now = Some(now);
            } else {
                match self.arrive(at, Comes::Join) {
                    Came::Later(until) => {
                        now.due = until;
                        self.now = Some(now);
                        continue;
                    }
                    Came::Now => self.leaving.push((i, end)),
                    Came::No => {
                        now.fell = true;
                        self.now = Some(now);
                    }
                }
                self.falls.push((at, i));
            }
        }
    }

    /// The operator moves it on at `t`.
    fn next(&mut self, t: u64) {
        if let Some(now) = self.now.take().filter(|now| now.began) {
            if self.sounds(now.i) {
                if !now.fell {
                    self.falls.push((t, now.i));
                }
                self.leaving.push((now.i, now.end.min(t + self.x)));
            } else {
                self.ends.push((t, now.i));
            }
        }
        if self.arrive(t, Comes::ByHand) == Came::No && self.leaving.is_empty() {
            self.over = Some((t, true));
        }
        self.until(t);
    }

    /// The one it waits for is stopped at `t` while another falls.
    fn stop_arriving(&mut self, t: u64) {
        if let Some(now) = self.now.take() {
            if now.began {
                self.ends.push((t, now.i));
            }
            self.cut_short = true;
        }
    }

    /// The one that plays fails at `t` before it was heard: the turn is the next one's.
    fn fail(&mut self, t: u64) {
        if let Some(now) = self.now.take() {
            self.ends.push((t, now.i));
            self.failed.insert(now.i);
            if self.arrive(t, Comes::Over) == Came::No && self.leaving.is_empty() {
                self.over = Some((t, true));
            }
            self.until(t);
        }
    }

    /// The nested child that runs, the one that plays before one that has left.
    fn nested(&self, leaving: bool) -> Option<usize> {
        let now = self
            .now
            .filter(|now| now.began && !leaving)
            .map(|now| now.i);
        let left = self.leaving.iter().map(|(i, _)| *i);
        now.into_iter()
            .chain(left)
            .find(|i| is_nested(&self.children[*i]))
    }

    /// `act` moves what plays in the nested child `i` at `t`, and the playlist goes on from there.
    fn move_inside(&mut self, i: usize, t: u64, act: impl FnOnce(&mut Inside, [u64; 3])) {
        self.change_inside(i, t, act);
        self.until(t);
    }

    fn change_inside(&mut self, i: usize, t: u64, act: impl FnOnce(&mut Inside, [u64; 3])) {
        self.nested_end(i, t);
        act(
            self.inside.get_mut(&i).unwrap(),
            parts(&self.children[i], self.x),
        );
        let end = self.nested_end(i, t);
        if let Some(now) = self.now.as_mut().filter(|now| now.i == i && now.began) {
            now.end = end;
        }
        for (_, over) in self.leaving.iter_mut().filter(|(of, _)| *of == i) {
            *over = end;
        }
    }

    /// The whole playlist was paused and goes on at `t`, and with it what was paused in it before.
    /// Whether the next one still falls is looked at again, once all of it goes on: between two of them
    /// the end of one would be taken for unknown.
    fn resumed(&mut self, t: u64) {
        if let Some(now) = self.now.as_mut() {
            now.due = now.due.min(now.planned.max(t));
        }
        let held = self
            .inside
            .iter()
            .filter(|(_, inside)| inside.held.is_some());
        for i in held.map(|(i, _)| *i).collect::<Vec<_>>() {
            self.change_inside(i, t, |inside, _| resume(inside, t));
        }
        self.until(t);
    }
}

fn resume(inside: &mut Inside, t: u64) {
    if let Some(left) = inside.held.take() {
        inside.ends = t + left;
    }
}

/// A playlist that crossfades beside [`Course`]: moved on by hand, paused, one of two stopped, failed,
/// panicked, and what plays in a playlist inside it moved, paused and sought.
fn a_playlists_course(
    children: &[Child],
    (x, loops): (u64, bool),
    steps: &[(u64, u8, u64)],
) -> Check {
    let kids: Vec<Cue> = (0u128..)
        .zip(children)
        .map(|(i, child)| {
            let (kind, _, pre, armed) = child;
            let duration = length_of(child, x) as f64 / 1000.0;
            let kind = match kind {
                0..=4 => audio(),
                5 => CueKind::Wait { duration },
                6 => group(vec![cue(200 + 10 * i, CueKind::Wait { duration })]),
                7 => CueKind::Memo,
                _ => CueKind::Group {
                    crossfade: Default::default(),
                    mode: GroupMode::Playlist {
                        loop_: false,
                        shuffle: false,
                    },
                    children: (0..3).map(|k| cue(200 + 10 * i + k, audio())).collect(),
                },
            };
            let mut c = cue(100 + i, kind);
            c.pre_wait = if *pre { CHILD_PRE as f64 / 1000.0 } else { 0.0 };
            c.armed = *armed;
            c.second_trigger = match child.0 {
                8 => SecondTrigger::PlayNext,
                9 => SecondTrigger::PlayPrevious,
                _ => SecondTrigger::Nothing,
            };
            c
        })
        .collect();
    let mut playlist = cue(
        1,
        CueKind::Group {
            crossfade: Box::new(PlaylistCrossfade {
                on: true,
                duration: x as f64 / 1000.0,
                ..Default::default()
            }),
            mode: GroupMode::Playlist {
                loop_: loops,
                shuffle: false,
            },
            children: kids,
        },
    );
    playlist.second_trigger = SecondTrigger::PlayNext;
    playlist.continue_mode = ContinueMode::AutoFollow;
    let ws = workspace(vec![playlist, cue(2, CueKind::Wait { duration: 1.0 })]);
    let mut course = Course {
        children,
        x,
        loops,
        now: None,
        from: 0,
        leaving: vec![],
        again: None,
        inside: BTreeMap::new(),
        failed: BTreeSet::new(),
        starts: vec![],
        falls: vec![],
        ends: vec![],
        over: None,
        cut_short: false,
    };
    let child = |id: CueId| {
        let n = id.0.as_u128();
        (100..200).contains(&n).then(|| (n - 100) as usize)
    };
    // The length of a sound: of a child, or inside one.
    let length = |id: CueId| {
        let n = id.0.as_u128() as usize;
        match n {
            200.. => {
                let of = children.get((n - 200) / 10).filter(|c| is_nested(c))?;
                parts(of, x).get(n % 10).copied()
            }
            100.. => (children.get(n - 100).filter(|c| c.0 < 5)).map(|c| length_of(c, x)),
            _ => None,
        }
    };
    let mut engine = CueEngine::new(EngineConfig::new(1000, 0, 1).unwrap());
    let (mut now, mut held) = (0, 0);
    let (mut starts, mut falls, mut ends) = (vec![], vec![], vec![]);
    let mut follows: Vec<u64> = vec![];
    // Nothing is edited but by the operator, which would have everything looked at again.
    let mut last = None;
    let runs = RefCell::new(BTreeMap::new());
    let mut did = |engine: &mut CueEngine, input: Input, now: u64, held: u64| -> Check {
        let mut inputs = vec![input];
        while let Some(input) = inputs.pop() {
            let mut voices: BTreeMap<CueId, u64> = BTreeMap::new();
            let told = format!("{input:?}");
            let actions = handle_as_binary(engine, &ws, &mut last, input, now);
            if std::env::var_os("OPENLAB_PROP_TRACE").is_some() {
                eprintln!("t={now} {told}\n    -> {actions:?}");
            }
            for action in actions {
                match action {
                    Action::StateChanged { cue, state, at } => match (state, child(cue)) {
                        (CueState::Running, Some(i)) => {
                            // Told again as it is resumed.
                            let ran = starts.iter().filter(|(_, s)| *s == i).count();
                            if ran == ends.iter().filter(|(_, e)| *e == i).count() {
                                starts.push((at - held, i));
                            }
                        }
                        (CueState::Idle | CueState::Broken, Some(i)) => {
                            let ran = starts.iter().filter(|(_, s)| *s == i).count();
                            if ran > ends.iter().filter(|(_, e)| *e == i).count() {
                                ends.push((at - held, i));
                            }
                        }
                        (CueState::Running, None) if cue == cue_id(2) => follows.push(at - held),
                        _ => {}
                    },
                    Action::StartVoice { cue, run, at, .. } => {
                        if child(cue).is_some() {
                            voices.insert(cue, at);
                        }
                        runs.borrow_mut().insert(cue, run);
                        let frames = length(cue).unwrap();
                        inputs.push(Input::ActionLength { cue, run, frames });
                    }
                    Action::ResumeVoice { cue, run, .. } => {
                        runs.borrow_mut().insert(cue, run);
                    }
                    Action::SeekVoice { cue, run, .. } => {
                        runs.borrow_mut().insert(cue, run);
                        let frames = length(cue).unwrap();
                        inputs.push(Input::ActionLength { cue, run, frames });
                    }
                    Action::CrossfadeChanged { cue, out, at } => {
                        prop_assert!(out, "it came back");
                        falls.push((at - held, child(cue).unwrap()));
                    }
                    Action::CrossVoice {
                        cue,
                        at,
                        side: CrossSide::Rise,
                        to: CrossTo::Silence,
                        ..
                    } => {
                        prop_assert_eq!(voices.remove(&cue), Some(at), "heard before it is silent");
                    }
                    _ => {}
                }
            }
            prop_assert!(voices.is_empty(), "comes in at full: {:?}", voices);
        }
        Ok(())
    };
    let lengths = (100..200 + 10 * children.len() as u128)
        .map(cue_id)
        .filter_map(|id| Some((id, Some(length(id)?))))
        .collect();
    did(&mut engine, Input::CueLengths { lengths }, 0, 0)?;
    did(&mut engine, Input::Start { cue: cue_id(1) }, 0, 0)?;
    if course.arrive(0, Comes::ByHand) == Came::No {
        course.over = Some((0, true));
    }
    let (mut panicked, mut skipped) = (false, None);
    for &(dt, op, gap) in steps {
        let to = now + dt;
        while let Some(due) = engine.next_deadline().filter(|due| *due <= to) {
            now = now.max(due);
            did(&mut engine, Input::Tick, now, held)?;
        }
        now = to;
        course.until(now - held);
        if course.over.is_some() {
            break;
        }
        let playing = |i: usize| cue_id(100 + i as u128);
        match op {
            0..=2 => {
                did(&mut engine, Input::Start { cue: cue_id(1) }, now, held)?;
                // Triggers on one sample move it on once.
                if skipped.replace(now) != Some(now) {
                    course.next(now - held);
                }
            }
            3 | 4 => {
                did(&mut engine, Input::Pause { cue: cue_id(1) }, now, held)?;
                prop_assert!(engine.next_deadline().is_none(), "runs on in a pause");
                now += gap;
                held += gap;
                did(&mut engine, Input::Resume { cue: cue_id(1) }, now, held)?;
                course.resumed(now - held);
            }
            5 | 6 => {
                let stopped = if op == 5 {
                    let first = (!course.leaving.is_empty()).then(|| course.leaving.remove(0).0);
                    if let Some(i) = first {
                        course.cut_short |= course.now.is_none() && course.again == Some(i);
                        if course.leaving.is_empty() && course.now.is_none() {
                            course.over = Some((now - held, false));
                        }
                    }
                    first.inspect(|i| course.ends.push((now - held, *i)))
                } else if course.leaving.is_empty() {
                    None
                } else {
                    let now_playing = course.now.map(|now| now.i);
                    course.stop_arriving(now - held);
                    now_playing
                };
                if let Some(i) = stopped {
                    let stop = Input::Stop {
                        cue: playing(i),
                        fade_out: None,
                    };
                    did(&mut engine, stop, now, held)?;
                }
            }
            7 | 8 => {
                let sound = course.now.filter(|now| now.began && course.sounds(now.i));
                if let Some(Turn { i, .. }) = sound {
                    let failed = Input::StartFailed {
                        cue: playing(i),
                        run: runs.borrow()[&playing(i)],
                        reason: BrokenReason::StreamFailed,
                    };
                    did(&mut engine, failed, now, held)?;
                    course.fail(now - held);
                }
            }
            9.. if op < 18 => {
                let t = now - held;
                let Some(i) = course.nested(gap % 4 == 0) else {
                    continue;
                };
                course.nested_end(i, t);
                let inside = course.inside[&i];
                let sound = cue_id(200 + 10 * i as u128 + inside.part as u128);
                match op {
                    9..=11 => {
                        let back = children[i].0 == 9;
                        if inside.skipped == Some(now) || (back && inside.part == 0) {
                            continue;
                        }
                        did(&mut engine, Input::Start { cue: playing(i) }, now, held)?;
                        course.move_inside(i, t, |inside, parts| {
                            (inside.skipped, inside.held) = (Some(now), None);
                            if !back && inside.part == 2 {
                                inside.ends = t;
                                return;
                            }
                            inside.part = if back {
                                inside.part - 1
                            } else {
                                inside.part + 1
                            };
                            inside.ends = t + parts[inside.part];
                        });
                    }
                    12..=14 if inside.held.is_some() => {
                        did(&mut engine, Input::Resume { cue: sound }, now, held)?;
                        course.move_inside(i, t, |inside, _| resume(inside, t));
                    }
                    12..=14 => {
                        did(&mut engine, Input::Pause { cue: sound }, now, held)?;
                        course.move_inside(i, t, |inside, _| inside.held = Some(inside.ends - t));
                    }
                    _ => {
                        let seek = Input::Seek {
                            cue: sound,
                            position: 0.0,
                        };
                        did(&mut engine, seek, now, held)?;
                        course.move_inside(i, t, |inside, parts| match inside.held.as_mut() {
                            Some(left) => *left = parts[inside.part],
                            None => inside.ends = t + parts[inside.part],
                        });
                    }
                }
            }
            _ => {
                did(&mut engine, Input::PANIC, now, held)?;
                panicked = true;
                break;
            }
        }
    }
    if !panicked && course.over.is_none() {
        // What is still paused inside goes on.
        did(&mut engine, Input::Pause { cue: cue_id(1) }, now, held)?;
        did(&mut engine, Input::Resume { cue: cue_id(1) }, now, held)?;
        course.resumed(now - held);
    }
    // A loop goes round for ever: a while longer.
    let end = now
        + if loops && !panicked {
            6 * (x + 500)
        } else {
            60 * (x + 3000)
        };
    while let Some(due) = engine.next_deadline().filter(|due| *due <= end) {
        now = now.max(due);
        did(&mut engine, Input::Tick, now, held)?;
    }
    if panicked {
        prop_assert_eq!(starts.len(), course.starts.len(), "started after a panic");
        prop_assert!(follows.is_empty());
        prop_assert_eq!(
            engine.cue_states().filter(|(_, s)| s.is_active()).count(),
            0
        );
        return Ok(());
    }
    course.until(end - held);
    for list in [
        &mut starts,
        &mut falls,
        &mut ends,
        &mut course.starts,
        &mut course.falls,
        &mut course.ends,
    ] {
        list.sort_unstable();
    }
    // A group begins to fall in name only: it does not say so.
    course.falls.retain(|(_, i)| children[*i].0 < 5);
    prop_assert_eq!(starts, course.starts, "starts");
    prop_assert_eq!(falls, course.falls, "falls");
    prop_assert_eq!(ends, course.ends, "ends");
    let follow: Vec<u64> = (course.over.into_iter())
        .filter(|(_, follow)| *follow)
        .map(|(at, _)| at)
        .collect();
    prop_assert_eq!(follows, follow, "what follows it");
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(prop_cases(512)))]

    #[test]
    fn a_crossfading_playlist_runs_its_course(
        children in prop::collection::vec(
            (0u8..10, 0u64..1500, prop::bool::weighted(0.2), prop::bool::weighted(0.9)),
            1..6,
        ),
        settings in (1u64..1000, any::<bool>()),
        steps in prop::collection::vec((0u64..1500, 0u8..19, 1u64..3000), 0..12),
    ) {
        a_playlists_course(&children, settings, &steps)?;
    }
}

/// A looping playlist of two playlists, on the sample the second would join the first, which still
/// falls: a sound in each is paused by itself, then the whole is paused and goes on. Both go on on one
/// sample, so the end of the second is known and the first starts again as soon as its fall is over.
#[test]
fn a_resumed_playlist_joins_by_all_that_goes_on_in_it() {
    let children = [(8, 734, false, true), (8, 430, false, true)];
    let steps = [
        (443, 3, 1),
        (759, 12, 1),
        (0, 7, 1),
        (30, 9, 85),
        (1113, 9, 377),
        (713, 3, 1),
        (1440, 12, 1004),
        (0, 12, 409),
    ];
    a_playlists_course(&children, (965, true), &steps).unwrap();
}

/// The mark names what a start plays, but on a sample where that cue has gone round and round already:
/// a looping playlist whose sounds fail or are passed over, started again on the sample of the failure.
#[test]
fn a_mark_is_tried_past_the_sample_a_cycle_was_cut_on() {
    let spec = |kind, mode, armed, level, group_mode, target, flag, second| Spec {
        kind,
        pre: 0,
        post: 0,
        mode,
        armed,
        dup: false,
        level,
        group_mode,
        target,
        flag,
        second,
        release: false,
    };
    let step = |dt, op, a, b| Step { dt, op, a, b };
    let crossfading = Case {
        specs: vec![
            spec(4, 2, true, 0, 5, 166, true, 12),
            spec(1, 0, false, 1, 0, 0, false, 0),
            spec(4, 0, true, 1, 0, 0, false, 0),
            spec(2, 0, true, 2, 0, 0, false, 0),
            spec(2, 0, true, 1, 0, 0, false, 0),
            spec(1, 0, true, 0, 0, 1, false, 0),
        ],
        steps: vec![step(0, 1, 0, 0), step(0, 31, 0, 160), step(0, 2, 101, 0)],
        lookahead: 0,
        min_go: 0,
        panic: 1,
    };
    let plain = Case {
        specs: vec![
            spec(4, 2, true, 0, 5, 6, true, 12),
            Spec {
                post: 1,
                ..spec(0, 0, false, 1, 4, 13, true, 0)
            },
            spec(1, 0, true, 1, 4, 3, false, 0),
            spec(2, 0, false, 1, 0, 0, false, 0),
            spec(2, 0, true, 1, 0, 0, false, 0),
            spec(1, 0, true, 0, 0, 1, false, 0),
        ],
        steps: vec![
            step(0, 1, 0, 0),
            step(223, 2, 2, 0),
            step(176, 5, 0, 0),
            step(101, 2, 48, 0),
        ],
        lookahead: 0,
        min_go: 0,
        panic: 1,
    };
    for case in [crossfading, plain] {
        invariants(&case).unwrap();
    }
}
