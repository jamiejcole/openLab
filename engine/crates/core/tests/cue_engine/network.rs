// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Network cues (CT-30) and their problems (NFR-07).
//! Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;

fn network_to(n: u128, patch: u128, address: &str, args: Vec<OscArg>) -> Cue {
    cue(
        n,
        CueKind::Network {
            destination: net_id(patch),
            address: address.into(),
            args,
            send: Default::default(),
        },
    )
}

pub(crate) fn network(n: u128) -> Cue {
    network_to(n, 1, "/lx/go", vec![OscArg::Int { value: 7 }])
}

fn sends(actions: &[Action]) -> Vec<&Action> {
    actions
        .iter()
        .filter(|a| matches!(a, Action::SendNetwork { .. }))
        .collect()
}

fn osc(address: &str, args: Vec<OscArg>) -> NetworkMessage {
    NetworkMessage::Osc {
        address: address.into(),
        args,
    }
}

fn set_patch(rig: &mut Rig, f: impl FnOnce(&mut NetworkPatch)) {
    f(&mut rig.ws.network_patches[0]);
}

#[test]
fn go_sends_the_message_once_and_the_cue_completes_at_once() {
    let mut rig = Rig::checked(vec![network(1), memo(2)]);
    let actions = rig.go(5);
    assert_eq!(
        sends(&actions),
        vec![&Action::SendNetwork {
            cue: id(1),
            at: 5,
            destination: net_id(1),
            message: osc("/lx/go", vec![OscArg::Int { value: 7 }]),
        }]
    );
    assert_eq!(rig.engine.state(id(1)), CueState::Idle);
    // The playhead moved on: the next GO is the memo, and sends nothing.
    assert!(sends(&rig.go(10)).is_empty());
    assert!(rig.engine.next_deadline().is_none());
}

#[test]
fn a_pre_wait_delays_the_send_to_its_end() {
    let mut c = network(1);
    c.pre_wait = 2.0;
    let mut rig = Rig::checked(vec![c]);
    assert!(sends(&rig.go(0)).is_empty());
    assert_eq!(rig.engine.state(id(1)), CueState::PreWaiting);
    assert!(sends(&rig.at(1999, Input::Tick)).is_empty());
    let actions = rig.at(2000, Input::Tick);
    let sent = sends(&actions);
    assert_eq!(sent.len(), 1);
    assert!(matches!(sent[0], Action::SendNetwork { at: 2000, .. }));
    assert_eq!(rig.engine.state(id(1)), CueState::Idle);
}

#[test]
fn auto_follow_continues_to_the_next_cue_straight_away() {
    let mut c = network(1);
    c.continue_mode = ContinueMode::AutoFollow;
    let mut rig = Rig::checked(vec![c, network_to(2, 1, "/two", vec![])]);
    let actions = rig.go(0);
    let addresses: Vec<&str> = sends(&actions)
        .into_iter()
        .filter_map(|a| match a {
            Action::SendNetwork {
                message: NetworkMessage::Osc { address, .. },
                ..
            } => Some(address.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(addresses, ["/lx/go", "/two"]);
}

#[test]
fn a_start_cue_sends_its_target_s_message() {
    let mut rig = Rig::checked(vec![
        network(1),
        cue(
            2,
            CueKind::Start {
                target: Some(id(1)),
            },
        ),
    ]);
    // Go on the first sends; a Start cue then fires it again.
    assert_eq!(sends(&rig.go(0)).len(), 1);
    assert_eq!(sends(&rig.go(10)).len(), 1);
}

#[test]
fn a_disarmed_cue_sends_nothing_but_still_completes() {
    let mut c = network(1);
    c.armed = false;
    let mut rig = Rig::checked(vec![c, network_to(2, 1, "/two", vec![])]);
    assert!(sends(&rig.go(0)).is_empty());
    // The playhead passed it.
    assert_eq!(sends(&rig.go(10)).len(), 1);
}

#[test]
fn all_argument_types_are_sent() {
    let args = vec![
        OscArg::Int { value: -3 },
        OscArg::Float { value: 0.25 },
        OscArg::String { value: "hi".into() },
        OscArg::Bool { value: false },
    ];
    let mut rig = Rig::checked(vec![network_to(1, 1, "/all", args.clone())]);
    let actions = rig.go(0);
    assert!(matches!(
        sends(&actions)[0],
        Action::SendNetwork { message: NetworkMessage::Osc { args: sent, .. }, .. } if *sent == args
    ));
}

#[test]
fn a_missing_patch_breaks_the_cue_and_nothing_is_sent() {
    let mut rig = Rig::checked(vec![network_to(1, 9, "/x", vec![])]);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::NetworkPatchMissing { patch: net_id(9) }]
    );
    assert_eq!(rig.engine.state(id(1)), CueState::Broken);
    let actions = rig.go(0);
    assert!(sends(&actions).is_empty());
    assert!(actions.contains(&Action::Warning(EngineWarning::CueBroken { cue: id(1) })));
}

#[test]
fn an_address_that_cannot_be_used_breaks_the_cue_with_the_reason() {
    for (host, port, reason) in [
        ("", 53000, "the host is empty"),
        (
            "my host",
            53000,
            "the host is not a valid IP address or host name",
        ),
        (
            "300.1.1.1",
            53000,
            "the host is not a valid IP address or host name",
        ),
        ("127.0.0.1", 0, "the port must be 1 to 65535"),
    ] {
        let mut ws = workspace(vec![network(1)]);
        ws.network_patches[0].host = host.into();
        ws.network_patches[0].port = port;
        let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
        assert_eq!(
            rig.problems(1),
            vec![CueProblem::NetworkHostInvalid {
                patch: net_id(1),
                reason: reason.into()
            }],
            "{host:?}:{port}"
        );
        assert!(sends(&rig.go(0)).is_empty());
    }
}

#[test]
fn a_malformed_message_breaks_the_cue() {
    let long = "x".repeat(MAX_OSC_STRING_BYTES + 1);
    let cases = [
        network_to(1, 1, "", vec![]),
        network_to(1, 1, "lx/go", vec![]),
        network_to(1, 1, "/lx go", vec![]),
        network_to(1, 1, "/x", vec![OscArg::String { value: long }]),
        network_to(1, 1, "/x", vec![OscArg::Float { value: f32::NAN }]),
        network_to(1, 1, "/x", vec![OscArg::Int { value: 0 }; MAX_OSC_ARGS + 1]),
    ];
    for c in cases {
        let mut rig = Rig::checked(vec![c.clone()]);
        let problems = rig.problems(1);
        assert!(
            matches!(
                problems.as_slice(),
                [CueProblem::NetworkMessageInvalid { .. }]
            ),
            "{c:?}: {problems:?}"
        );
        assert_eq!(rig.engine.state(id(1)), CueState::Broken);
        assert!(sends(&rig.go(0)).is_empty());
    }
}

#[test]
fn problems_add_up_in_order() {
    let mut ws = workspace(vec![network_to(1, 1, "nope", vec![])]);
    ws.network_patches[0].port = 0;
    let rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    let problems = rig.problems(1);
    assert!(matches!(
        problems.as_slice(),
        [
            CueProblem::NetworkHostInvalid { .. },
            CueProblem::NetworkMessageInvalid { .. }
        ]
    ));
}

#[test]
fn a_host_name_is_never_checked_before_go_and_go_sends() {
    // QLab 5 does not flag a destination it cannot find (manual pp. 371-372 list only a missing
    // patch, an incomplete patch and a malformed message), so a name is not a problem: the
    // cue stays playable and GO emits the send for the worker to resolve and warn about.
    let mut ws = workspace(vec![network(1), memo(2)]);
    ws.network_patches[0].host = "no-such-host.invalid".into();
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    assert!(rig.problems(1).is_empty());
    assert_eq!(rig.engine.state(id(1)), CueState::Idle);
    assert!(rig.engine.broken_cues().is_empty());
    let actions = rig.go(10);
    assert_eq!(sends(&actions).len(), 1);
}

#[test]
fn a_broken_network_cue_with_auto_follow_is_skipped_like_other_broken_cues() {
    let mut a = network_to(1, 1, "bad", vec![]);
    a.continue_mode = ContinueMode::AutoFollow;
    let mut rig = Rig::checked(vec![a, network_to(2, 1, "/two", vec![])]);
    let actions = rig.go(0);
    // Skipped for its problems, so the next cue starts (QLab: GO on a broken auto-follow cue).
    let sent = sends(&actions);
    assert_eq!(sent.len(), 1);
    assert!(matches!(sent[0], Action::SendNetwork { cue, .. } if *cue == id(2)));
}

#[test]
fn deleting_a_network_cue_leaves_the_problem_cache_consistent() {
    let mut ws = workspace(vec![network_to(1, 1, "bad", vec![])]);
    ws.network_patches[0].host = "lights.local".into();
    let mut rig = Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap());
    assert!(!rig.problems(1).is_empty());
    rig.ws.cue_lists[0].cues.clear();
    rig.engine.model_changed();
    rig.last = Some(rig.ws.clone());
    rig.engine.handle(&rig.ws, Input::Tick, 1);
    rig.engine.verify_problem_cache(&rig.ws).unwrap();
    assert!(rig.engine.broken_cues().is_empty());
}

#[test]
fn editing_the_patch_host_rebuilds_the_problems() {
    let mut rig = Rig::checked(vec![network(1)]);
    assert!(rig.problems(1).is_empty());
    set_patch(&mut rig, |p| p.port = 0);
    assert!(rig.at(1, Input::Tick).iter().any(|a| matches!(
        a,
        Action::ProblemsChanged { problems, .. } if !problems.is_empty()
    )));
    assert!(matches!(
        rig.problems(1).as_slice(),
        [CueProblem::NetworkHostInvalid { .. }]
    ));
    set_patch(&mut rig, |p| p.port = 9000);
    rig.at(2, Input::Tick);
    assert!(rig.problems(1).is_empty());
}

/// L1: an incremental update (`model_changed_cues`) notices a network patch whose host or port
/// changed although its id did not.
#[test]
fn an_incremental_edit_notices_a_changed_network_patch() {
    let mut rig = Rig::checked(vec![network(1), memo(2)]);
    assert!(rig.problems(1).is_empty());
    rig.ws.network_patches[0].port = 0;
    rig.engine.model_changed_cues(&Footprint::edited([id(2)]));
    rig.last = Some(rig.ws.clone());
    rig.engine.handle(&rig.ws, Input::Tick, 1);
    rig.engine.verify_problem_cache(&rig.ws).unwrap();
    assert!(matches!(
        rig.problems(1).as_slice(),
        [CueProblem::NetworkHostInvalid { .. }]
    ));
}

/// The commands that edit a Network cue reach the engine; GO sends the edited message.
#[test]
fn an_edited_network_cue_sends_the_edited_message() {
    let mut rig = Rig::checked(vec![network(1), memo(2)]);
    rig.ws.network_patches.push(NetworkPatch {
        id: net_id(2),
        name: "Second".into(),
        host: "10.0.0.2".into(),
        port: 9000,
        protocol: NetworkProtocol::Udp,
        interface: None,
        message: Default::default(),
    });
    for property in [
        CueProperty::Destination { value: net_id(2) },
        CueProperty::Address {
            value: "/lx/[1-2]/go".into(),
        },
        CueProperty::Args {
            value: vec![
                OscArg::String { value: "q".into() },
                OscArg::Float { value: 0.5 },
            ],
        },
    ] {
        rig.ws
            .apply(Command::SetCueProperty {
                id: id(1),
                property,
            })
            .unwrap();
        rig.at(1, Input::Tick);
    }
    assert!(rig.problems(1).is_empty());
    assert_eq!(
        sends(&rig.go(5)),
        vec![&Action::SendNetwork {
            cue: id(1),
            at: 5,
            destination: net_id(2),
            message: osc(
                "/lx/[1-2]/go",
                vec![
                    OscArg::String { value: "q".into() },
                    OscArg::Float { value: 0.5 }
                ]
            ),
        }]
    );
}

/// QLab parity (manual pp. 371-372): a malformed address typed into the cue is accepted, the cue
/// shows broken (`network_message_invalid`) and sends nothing; fixing it clears the problem.
#[test]
fn a_malformed_address_edit_breaks_the_cue_until_it_is_fixed() {
    let mut rig = Rig::checked(vec![network(1), memo(2)]);
    let edit = |rig: &mut Rig, value: &str| {
        rig.ws
            .apply(Command::SetCueProperty {
                id: id(1),
                property: CueProperty::Address {
                    value: value.into(),
                },
            })
            .unwrap();
        rig.at(1, Input::Tick);
    };
    edit(&mut rig, "lx go");
    assert!(matches!(
        rig.problems(1).as_slice(),
        [CueProblem::NetworkMessageInvalid { .. }]
    ));
    assert_eq!(rig.engine.state(id(1)), CueState::Broken);
    assert!(sends(&rig.go(2)).is_empty());
    edit(&mut rig, "/lx/go");
    assert!(rig.problems(1).is_empty());
    assert_ne!(rig.engine.state(id(1)), CueState::Broken);
}

/// A destination naming no patch is accepted by the edit; the cue shows broken and sends nothing.
#[test]
fn an_unknown_destination_edit_breaks_the_cue() {
    let mut rig = Rig::checked(vec![network(1)]);
    rig.ws
        .apply(Command::SetCueProperty {
            id: id(1),
            property: CueProperty::Destination { value: net_id(9) },
        })
        .unwrap();
    rig.at(1, Input::Tick);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::NetworkPatchMissing { patch: net_id(9) }]
    );
    assert!(sends(&rig.go(2)).is_empty());
}

#[test]
fn send_now_sends_the_message_once_and_touches_no_show_state() {
    let mut rig = Rig::checked(vec![network(1), memo(2)]);
    let actions = rig.preview(40, 1);
    assert_eq!(
        sends(&actions),
        vec![&Action::SendNetwork {
            cue: id(1),
            at: 40,
            destination: net_id(1),
            message: osc("/lx/go", vec![OscArg::Int { value: 7 }]),
        }]
    );
    assert_eq!(actions.len(), 1, "no preview state, no warning");
    assert!(!rig.engine.is_previewing(id(1)));
    assert_eq!(rig.engine.state(id(1)), CueState::Idle);
    // The playhead did not move: GO still fires this cue.
    assert_eq!(sends(&rig.go(50)).len(), 1);
    // And a second send is not "already previewing".
    assert_eq!(sends(&rig.preview(60, 1)).len(), 1);
}

#[test]
fn send_now_from_a_broken_cue_sends_nothing() {
    let mut rig = Rig::checked(vec![network_to(1, 9, "/x", vec![])]);
    let actions = rig.preview(0, 1);
    assert!(sends(&actions).is_empty());
    assert_eq!(
        actions,
        vec![Action::Warning(EngineWarning::CueBroken { cue: id(1) })]
    );
    let mut rig = Rig::checked(vec![network_to(1, 1, "no-slash", vec![])]);
    assert!(sends(&rig.preview(0, 1)).is_empty());
}

#[test]
fn send_now_from_a_disarmed_cue_sends_nothing() {
    let mut c = network(1);
    c.armed = false;
    let mut rig = Rig::checked(vec![c]);
    let actions = rig.preview(0, 1);
    assert!(sends(&actions).is_empty());
    assert_eq!(
        actions,
        vec![Action::Warning(EngineWarning::PreviewIgnored {
            cue: id(1),
            reason: PreviewIgnoredReason::Disarmed
        })]
    );
}

// ----- A Network cue with a duration: resend and fades (QLab 5 manual pp. 366-368) -----

/// A Network cue sending `address`/`args` over `duration` seconds at `fps`, as it is.
fn timed(n: u128, address: &str, args: Vec<OscArg>, duration: f64, fps: u32) -> Cue {
    let mut c = network_to(n, 1, address, args);
    send_of(&mut c).duration = duration;
    send_of(&mut c).fps = fps;
    c
}

fn send_of(c: &mut Cue) -> &mut NetworkSend {
    match &mut c.kind {
        CueKind::Network { send, .. } => send,
        other => panic!("{other:?}"),
    }
}

/// A 1D fade of `#v#` from `from` to `to` over one second, ten messages a second.
fn fade_1d(n: u128, address: &str, args: Vec<OscArg>, from: f64, to: f64) -> Cue {
    let mut c = timed(n, address, args, 1.0, 10);
    let send = send_of(&mut c);
    send.fade_type = NetworkFadeType::Fade1d;
    send.fade_from = from;
    send.fade_to = to;
    c
}

fn token() -> OscArg {
    OscArg::String {
        value: VALUE_TOKEN.into(),
    }
}

type Sent = Vec<(SampleTime, String, Vec<OscArg>)>;

/// Every send, as (sample, address, args), from a tick every `block` samples (with a lookahead
/// of one block, as the binary runs) from `from` until `to`.
fn sent_until(rig: &mut Rig, from: SampleTime, to: SampleTime, block: SampleTime) -> Sent {
    let mut out = Vec::new();
    let mut now = from;
    while now <= to {
        for a in rig.tick(now) {
            if let Action::SendNetwork {
                at,
                message: NetworkMessage::Osc { address, args },
                ..
            } = a
            {
                out.push((at, address, args));
            }
        }
        now += block;
    }
    out
}

/// GO on `at`, then [`sent_until`] `to`: every message the run sends.
fn go_sent(rig: &mut Rig, at: SampleTime, to: SampleTime) -> Sent {
    let mut out: Sent = rig
        .go(at)
        .into_iter()
        .filter_map(|a| match a {
            Action::SendNetwork {
                at,
                message: NetworkMessage::Osc { address, args },
                ..
            } => Some((at, address, args)),
            _ => None,
        })
        .collect();
    out.extend(sent_until(rig, at + 10, to, 10));
    out
}

fn floats(sent: &Sent) -> Vec<f32> {
    sent.iter()
        .map(|(_, _, args)| match args.first() {
            Some(OscArg::Float { value }) => *value,
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn resend_sends_the_same_message_at_its_rate_until_the_duration_ends() {
    let mut rig = Rig::with_lookahead(
        vec![timed(1, "/lx/go", vec![OscArg::Int { value: 7 }], 10.0, 30)],
        10,
    );
    let sent = go_sent(&mut rig, 0, 12_000);
    // A message every 1/30 s from the start, the last on the end: 301 in ten seconds.
    assert_eq!(sent.len(), 301);
    let ats: Vec<SampleTime> = sent.iter().map(|s| s.0).collect();
    let expected: Vec<SampleTime> = (0..=300u64).map(|k| (k * 1000 * 2 + 30) / 60).collect();
    assert_eq!(ats, expected);
    assert!(
        sent.iter()
            .all(|(_, a, args)| a == "/lx/go" && *args == [OscArg::Int { value: 7 }])
    );
    // Nothing after its end, and it finished on its end.
    assert_eq!(rig.state(1), CueState::Idle);
    assert!(rig.engine.next_deadline().is_none());
}

#[test]
fn a_timed_network_cue_runs_with_a_countdown_and_ends_on_its_duration() {
    let mut rig = Rig::with_lookahead(vec![timed(1, "/x", vec![], 10.0, 30)], 10);
    rig.go(0);
    sent_until(&mut rig, 0, 4_000, 10);
    assert_eq!(rig.state(1), CueState::Running);
    let action: Vec<TimerProgress> = rig
        .engine
        .timers(4_000)
        .filter(|t| t.timer == Timer::Action)
        .collect();
    assert_eq!(action.len(), 1);
    assert_eq!(action[0].elapsed, 4_000);
    assert_eq!(action[0].remaining, Some(6_000));
    let mut ended = Vec::new();
    let mut now = 4_010;
    while now <= 10_000 {
        ended.extend(changes(&rig.tick(now), 1));
        now += 10;
    }
    assert_eq!(ended, [(CueState::Idle, 10_000)]);
}

#[test]
fn the_rate_is_what_is_sent_at_each_end_of_its_range() {
    for fps in [MIN_SEND_RATE, MAX_SEND_RATE] {
        let mut rig = Rig::with_lookahead(vec![timed(1, "/x", vec![], 2.0, fps)], 10);
        let sent = go_sent(&mut rig, 0, 3_000);
        // Two seconds at `fps`, and the last message on the end.
        assert_eq!(sent.len(), 2 * fps as usize + 1, "{fps}");
    }
}

#[test]
fn a_1d_fade_sends_values_rising_evenly_and_ends_on_its_end_value() {
    let mut rig = Rig::with_lookahead(vec![fade_1d(1, "/x/level", vec![token()], 0.0, 1.0)], 10);
    let values = floats(&go_sent(&mut rig, 0, 2_000));
    // Ten a second for one second: 0, 0.1, ... 1.0, each a float.
    assert_eq!(values.len(), 11);
    for (k, v) in values.iter().enumerate() {
        assert!((f64::from(*v) - k as f64 / 10.0).abs() < 1e-6, "{values:?}");
    }
    assert_eq!(values.last(), Some(&1.0));
}

#[test]
fn a_1d_fade_in_integers_sends_whole_numbers_only() {
    let mut c = fade_1d(1, "/x/level", vec![token()], 0.0, 10.0);
    send_of(&mut c).number_type = NetworkNumberType::Integers;
    let mut rig = Rig::with_lookahead(vec![c], 10);
    let ints: Vec<i32> = go_sent(&mut rig, 0, 2_000)
        .iter()
        .map(|(_, _, args)| match args.first() {
            Some(OscArg::Int { value }) => *value,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ints, (0..=10).collect::<Vec<i32>>());
}

#[test]
fn a_token_in_the_address_is_replaced_there_too() {
    let mut c = fade_1d(1, "/ch/#v#/on", vec![OscArg::Int { value: 1 }], 1.0, 3.0);
    send_of(&mut c).number_type = NetworkNumberType::Integers;
    let mut rig = Rig::with_lookahead(vec![c], 10);
    let sent = go_sent(&mut rig, 0, 2_000);
    assert_eq!(sent.first().map(|s| s.1.as_str()), Some("/ch/1/on"));
    assert_eq!(sent.last().map(|s| s.1.as_str()), Some("/ch/3/on"));
    assert!(
        sent.iter()
            .all(|(_, _, args)| *args == [OscArg::Int { value: 1 }])
    );
}

/// A 2D fade over one second, ten messages a second, along `points`.
fn fade_2d(n: u128, points: &[(f64, f64)], set: impl FnOnce(&mut NetworkPath)) -> Cue {
    let args = [X_TOKEN, Y_TOKEN].map(|t| OscArg::String { value: t.into() });
    let mut c = timed(n, "/pan", args.to_vec(), 1.0, 10);
    let send = send_of(&mut c);
    send.fade_type = NetworkFadeType::Fade2d;
    send.path.points = points.iter().map(|&(x, y)| Pair { x, y }).collect();
    set(&mut send.path);
    c
}

/// The x and y of each message, to the nearest thousandth.
fn places(sent: &Sent) -> Vec<(f64, f64)> {
    let near = |v: f32| (f64::from(v) * 1000.0).round() / 1000.0;
    sent.iter()
        .map(|(_, _, args)| match args.as_slice() {
            [OscArg::Float { value: x }, OscArg::Float { value: y }] => (near(*x), near(*y)),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// Flow (#951): a 2D fade along a drawn path sends its x and y together, evenly by the path's
/// length, whatever its From, To and curve (a 1D fade's) say; the box around it changes nothing.
#[test]
fn a_2d_fade_sends_the_points_of_its_path_evenly_by_its_length() {
    // 30 along x then 20 down y: 5 a message.
    let mut c = fade_2d(1, &[(-10.0, 40.0), (20.0, 40.0), (20.0, 20.0)], |p| {
        (p.width, p.height) = (7.0, 3.0);
        p.origin = PathOrigin::TopLeft;
    });
    (send_of(&mut c).fade_from, send_of(&mut c).fade_to) = (500.0, 900.0);
    send_of(&mut c).fade_curve.points = vec![CurvePoint { t: 0.5, v: 0.9 }];
    let mut rig = Rig::with_lookahead(vec![c], 10);
    let sent = go_sent(&mut rig, 0, 2_000);
    let expected: Vec<(f64, f64)> = (0..=10)
        .map(|k| f64::from(k) * 5.0)
        .map(|d| (d.min(30.0) - 10.0, 40.0 - (d - 30.0).max(0.0)))
        .collect();
    assert_eq!(places(&sent), expected);
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_smooth_2d_fade_leaves_the_straight_lines_between_its_points_but_not_its_ends() {
    let corners = [(0.0, 0.0), (50.0, 50.0), (100.0, 0.0)];
    let run = |smooth: bool| {
        let mut rig = Rig::with_lookahead(vec![fade_2d(1, &corners, |p| p.smooth = smooth)], 10);
        places(&go_sent(&mut rig, 0, 2_000))
    };
    let (straight, smooth) = (run(false), run(true));
    assert_eq!((straight[0], straight[10]), ((0.0, 0.0), (100.0, 0.0)));
    assert_eq!((smooth[0], smooth[10]), ((0.0, 0.0), (100.0, 0.0)));
    assert!((straight[2].1 - straight[2].0).abs() < 0.01);
    assert!((smooth[2].1 - smooth[2].0).abs() > 1.0, "{smooth:?}");
}

/// QLab 5 manual p. 369: a looping path goes round, jumping back to its start, until the cue is
/// stopped; it has no end, so no auto-follow, and its countdown has nothing left to show.
#[test]
fn a_looping_2d_fade_goes_round_until_it_is_stopped() {
    let mut c = fade_2d(1, &[(0.0, 0.0), (100.0, 0.0)], |p| p.looped = true);
    c.continue_mode = ContinueMode::AutoFollow;
    let mut rig = Rig::with_lookahead(vec![c, network_to(2, 1, "/two", vec![])], 10);
    let sent = go_sent(&mut rig, 0, 2_490);
    let xs: Vec<f64> = places(&sent).iter().map(|p| p.0).collect();
    let once: Vec<f64> = (1..=10).map(|k| f64::from(k) * 10.0).collect();
    let expected: Vec<f64> = std::iter::once(0.0)
        .chain(once.iter().copied())
        .chain(once.iter().copied())
        .chain(once[..4].iter().copied())
        .collect();
    assert_eq!(xs, expected);
    assert_eq!(rig.state(1), CueState::Running);
    let action = (rig.engine.timers(2_490)).find(|t| t.timer == Timer::Action);
    assert_eq!(action.map(|t| t.remaining), Some(None));
    // A pause holds it where it is and a resume goes on from there.
    let at_pause = rig.pause(2_500, 1);
    assert_eq!(sends(&at_pause).len(), 1, "the message due then");
    assert!(sent_until(&mut rig, 2_510, 4_000, 10).is_empty());
    rig.resume(4_010, 1);
    let after = places(&sent_until(&mut rig, 4_010, 4_200, 10));
    assert_eq!(after[0], (60.0, 0.0), "{after:?}");
    rig.stop(4_210, 1);
    assert!(sent_until(&mut rig, 4_220, 8_000, 10).is_empty());
    assert_eq!(rig.state(1), CueState::Idle);
}

/// A tick an hour late on a looping fade sends the place it is at now, not an hour of messages;
/// a loop with no time to go round in ends at once.
#[test]
fn a_looping_2d_fade_survives_a_late_tick_and_a_duration_under_a_sample() {
    let looping = |duration: f64| {
        let mut c = fade_2d(1, &[(0.0, 0.0), (100.0, 0.0)], |p| p.looped = true);
        send_of(&mut c).duration = duration;
        Rig::with_lookahead(vec![c], 10)
    };
    let mut rig = looping(1.0);
    go_sent(&mut rig, 0, 100);
    let late = sends(&rig.tick(3_600_300)).len();
    assert!((1..=2).contains(&late), "{late}");
    assert_eq!(rig.state(1), CueState::Running);
    let mut rig = looping(1.0e-9);
    assert_eq!(places(&go_sent(&mut rig, 0, 100)), [(100.0, 0.0)]);
    assert_eq!(rig.state(1), CueState::Idle);
}

/// A new 2D fade has no points (QLab 5): it is broken, sends nothing by GO or Send, and the
/// show goes on, until two are drawn.
#[test]
fn a_2d_fade_with_fewer_than_two_points_is_broken_until_they_are_drawn() {
    let mut rig = Rig::with_lookahead(
        vec![
            fade_2d(1, &[(5.0, 5.0)], |_| {}),
            network_to(2, 1, "/next", vec![]),
        ],
        10,
    );
    assert_eq!(rig.problems(1), vec![CueProblem::PathTooShort]);
    assert!(sends(&rig.preview(0, 1)).is_empty());
    assert!(sends(&rig.go(0)).is_empty());
    assert_eq!(sends(&rig.go(10)).len(), 1, "the next cue");
    send_of(&mut rig.ws.cue_lists[0].cues[0])
        .path
        .points
        .push(Pair { x: 6.0, y: 5.0 });
    rig.engine.model_changed();
    rig.tick(20);
    assert!(rig.problems(1).is_empty());
}

/// Edits the path of the first cue at `now`; what the live preview sends in that call.
fn edit_path(rig: &mut Rig, now: SampleTime, points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    send_of(&mut rig.ws.cue_lists[0].cues[0]).path.points =
        points.iter().map(|&(x, y)| Pair { x, y }).collect();
    rig.engine.model_changed();
    places(&sent_until(rig, now, now, 1))
}

/// QLab 5 manual p. 369: with the live fade preview on, an edit of a 2D fade's path sends the
/// point that moved or was added; not one taken away, not while the cue is disarmed or has a
/// problem, and nothing with the preview off.
#[test]
fn live_preview_sends_the_point_of_a_2d_path_an_edit_moved_or_added() {
    let mut rig = Rig::with_lookahead(vec![fade_2d(1, &[(0.0, 0.0), (10.0, 0.0)], |_| {})], 10);
    assert!(edit_path(&mut rig, 1_000, &[(0.0, 0.0), (11.0, 0.0)]).is_empty());
    rig.engine.set_live_fade_preview(&rig.ws, true);
    let moved = [(0.0, 5.0), (11.0, 5.0)];
    assert_eq!(edit_path(&mut rig, 2_000, &moved), [(0.0, 5.0)]);
    let added = [(0.0, 5.0), (11.0, 5.0), (20.0, 7.0)];
    assert_eq!(edit_path(&mut rig, 3_000, &added), [(20.0, 7.0)]);
    // One taken away sends nothing: the last, or the first (every one after it is then in
    // another place of the list, but none was moved).
    assert!(edit_path(&mut rig, 4_000, &moved).is_empty(), "the last");
    edit_path(&mut rig, 5_000, &added);
    assert!(
        edit_path(&mut rig, 6_000, &added[1..]).is_empty(),
        "the first"
    );
    assert!(edit_path(&mut rig, 7_000, &[]).is_empty());
    assert!(
        edit_path(&mut rig, 8_000, &[(1.0, 1.0)]).is_empty(),
        "too short"
    );
    edit_path(&mut rig, 9_000, &moved);
    rig.ws.cue_lists[0].cues[0].armed = false;
    assert!(edit_path(&mut rig, 10_000, &added).is_empty(), "disarmed");
    assert!(rig.engine.next_deadline().is_none(), "nothing waits");
}

/// A cue that runs says itself where it is: an edit then is never previewed, not after it ends
/// either, and a point still waiting for its turn when the cue starts is dropped.
#[test]
fn live_preview_of_a_2d_path_is_silent_while_the_cue_runs() {
    let mut cue = fade_2d(1, &[(0.0, 0.0), (10.0, 0.0)], |_| {});
    // Shorter than the time between two messages.
    send_of(&mut cue).duration = 0.05;
    let mut rig = Rig::with_lookahead(vec![cue], 10);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    let first = edit_path(&mut rig, 1_000, &[(0.0, 0.0), (20.0, 0.0)]);
    assert_eq!(first, [(20.0, 0.0)]);
    assert!(edit_path(&mut rig, 1_010, &[(0.0, 0.0), (30.0, 0.0)]).is_empty());
    rig.go(1_020);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(edit_path(&mut rig, 1_030, &[(0.0, 0.0), (40.0, 0.0)]).is_empty());
    // The run's own last message, along the path it started with, and nothing of the edits.
    let rest = places(&sent_until(&mut rig, 1_040, 3_000, 10));
    assert_eq!(rest, [(30.0, 0.0)]);
    assert_eq!(rig.state(1), CueState::Idle);
    // A long one, started while a point waits, then edited well after the last preview.
    send_of(&mut rig.ws.cue_lists[0].cues[0]).duration = 60.0;
    rig.set_playhead(3_980, 1);
    assert_eq!(
        edit_path(&mut rig, 3_990, &[(0.0, 0.0), (50.0, 0.0)]).len(),
        1
    );
    assert!(edit_path(&mut rig, 4_000, &[(0.0, 0.0), (60.0, 0.0)]).is_empty());
    let mut sent = places(&go_sent(&mut rig, 4_010, 4_500));
    assert!(!sent.is_empty());
    sent.extend(edit_path(&mut rig, 9_000, &[(0.0, 0.0), (90.0, 0.0)]));
    assert!(sent.iter().all(|&(x, _)| x < 10.0), "{sent:?}");
}

/// A point dragged edits far faster than the fade sends: the points go out at the fade's rate,
/// the newest each time, and the place it is let go at always.
#[test]
fn live_preview_of_a_dragged_point_keeps_to_the_fades_rate_and_ends_where_it_was_left() {
    let mut rig = Rig::with_lookahead(vec![fade_2d(1, &[(0.0, 0.0), (0.0, 1.0)], |_| {})], 10);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    // An edit every 10 samples for 1 005; 10 messages a second is one every 100.
    let mut sent = Sent::new();
    for k in 1..=100_u32 {
        let now = SampleTime::from(k) * 10;
        send_of(&mut rig.ws.cue_lists[0].cues[0]).path.points[1].x = f64::from(k);
        rig.engine.model_changed();
        sent.extend(sent_until(&mut rig, now, now, 1));
    }
    assert!((10..=11).contains(&sent.len()), "{}", sent.len());
    // The last place is still to come, and the engine asks to be woken for it.
    assert!(rig.engine.next_deadline().is_some());
    sent.extend(sent_until(&mut rig, 1_010, 5_000, 10));
    assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= 100), "{sent:?}");
    assert_eq!(places(&sent).last(), Some(&(100.0, 1.0)));
    assert!(rig.engine.next_deadline().is_none());
    // Let go, then taken off the path before its turn: nothing more.
    assert_eq!(
        edit_path(&mut rig, 6_000, &[(0.0, 0.0), (1.0, 1.0)]).len(),
        1
    );
    assert!(edit_path(&mut rig, 6_010, &[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]).is_empty());
    assert!(edit_path(&mut rig, 6_020, &[(0.0, 0.0), (1.0, 1.0)]).is_empty());
    assert!(sent_until(&mut rig, 6_030, 8_000, 10).is_empty());
}

/// A looping 2D fade has no end, so a playlist loaded far past its first time round stands on
/// it and does not count it as played.
#[test]
fn a_playlist_loaded_past_a_looping_2d_fade_plays_it() {
    let fade = fade_2d(10, &[(0.0, 0.0), (100.0, 0.0)], |p| p.looped = true);
    let mode = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    let children = vec![fade, network(11)];
    let mut g = cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    );
    g.continue_mode = ContinueMode::AutoFollow;
    let mut rig = Rig::with_lookahead(vec![g, memo(2)], 10);
    let time = 100.0;
    rig.at(0, Input::Load { cue: id(1), time });
    rig.start(1_000, 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.state(10), CueState::Running);
    assert!(!sent_until(&mut rig, 1_010, 2_000, 10).is_empty());
}

#[test]
fn a_custom_curve_shapes_the_values_and_a_reset_curve_is_straight_again() {
    let mut c = fade_1d(1, "/x", vec![token()], 0.0, 1.0);
    send_of(&mut c).fade_curve = CurveShape {
        kind: CurveType::Linear,
        parameter: 1.0,
        points: vec![CurvePoint { t: 0.5, v: 0.9 }],
    };
    let mut rig = Rig::with_lookahead(vec![c], 10);
    let values = floats(&go_sent(&mut rig, 0, 2_000));
    // Halfway the curve is at 0.9, not 0.5.
    assert!((values[5] - 0.9).abs() < 1e-6, "{values:?}");
    assert_eq!(values.last(), Some(&1.0));
    // The curve reset: a straight line again.
    send_of(&mut rig.ws.cue_lists[0].cues[0]).fade_curve = straight_curve();
    rig.engine.model_changed();
    rig.set_playhead(3_000, 1);
    let values = floats(&go_sent(&mut rig, 3_000, 5_000));
    assert!((values[5] - 0.5).abs() < 1e-6, "{values:?}");
}

#[test]
fn a_fade_without_its_token_is_broken_and_sends_nothing_while_the_show_goes_on() {
    let mut rig = Rig::with_lookahead(
        vec![
            fade_1d(1, "/x", vec![OscArg::Int { value: 1 }], 0.0, 1.0),
            network_to(2, 1, "/next", vec![]),
        ],
        10,
    );
    assert!(matches!(
        rig.problems(1).as_slice(),
        [CueProblem::NetworkMessageInvalid { reason }] if reason.contains("#v#")
    ));
    assert_eq!(rig.state(1), CueState::Broken);
    assert!(sends(&rig.go(0)).is_empty());
    assert!(sent_until(&mut rig, 10, 2_000, 10).is_empty());
    // The next GO still sends the next cue.
    assert_eq!(sends(&rig.go(2_010)).len(), 1);
}

#[test]
fn pause_stops_the_messages_and_resume_carries_on_from_the_same_one() {
    let mut rig = Rig::with_lookahead(vec![fade_1d(1, "/x", vec![token()], 0.0, 1.0)], 10);
    let before = go_sent(&mut rig, 0, 400);
    rig.pause(410, 1);
    assert_eq!(rig.state(1), CueState::Paused);
    // Nothing while paused, and the countdown stands.
    let at_pause: Vec<TimerProgress> = rig.engine.timers(410).collect();
    assert!(sent_until(&mut rig, 420, 5_000, 10).is_empty());
    assert_eq!(rig.engine.timers(5_000).collect::<Vec<_>>(), at_pause);
    rig.resume(5_010, 1);
    let after = sent_until(&mut rig, 5_010, 7_000, 10);
    let values: Vec<f32> = floats(&before).into_iter().chain(floats(&after)).collect();
    // Every value once, in order, and the cue ends.
    assert_eq!(values.len(), 11, "{values:?}");
    assert!(values.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn stop_and_panic_end_the_messages_at_once() {
    for panic_all in [false, true] {
        let mut rig = Rig::panicking_with(vec![timed(1, "/x", vec![], 10.0, 30)], 10);
        rig.go(0);
        assert!(!sent_until(&mut rig, 0, 1_000, 10).is_empty());
        if panic_all {
            rig.at(1_010, Input::PANIC);
        } else {
            rig.stop(1_010, 1);
        }
        assert!(
            sent_until(&mut rig, 1_020, 12_000, 10).is_empty(),
            "panic: {panic_all}"
        );
        assert_eq!(rig.state(1), CueState::Idle);
    }
}

#[test]
fn a_late_tick_sends_the_latest_value_once_not_a_burst() {
    let mut rig = Rig::with_lookahead(vec![fade_1d(1, "/x", vec![token()], 0.0, 1.0)], 10);
    go_sent(&mut rig, 0, 100);
    // The next call comes half a second late: of the messages it missed only the one due
    // last goes, then the one due now; not the burst of 0.2 to 0.4.
    let late = rig.tick(600);
    let sent: Vec<(SampleTime, &[OscArg])> = sends(&late)
        .into_iter()
        .filter_map(|a| match a {
            Action::SendNetwork {
                at,
                message: NetworkMessage::Osc { args, .. },
                ..
            } => Some((*at, args.as_slice())),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [
            (500, &[OscArg::Float { value: 0.5 }][..]),
            (600, &[OscArg::Float { value: 0.6 }][..])
        ]
    );
}

#[test]
fn a_fade_with_no_duration_sends_its_end_value_once() {
    let mut c = fade_1d(1, "/x", vec![token()], 0.0, 5.0);
    send_of(&mut c).duration = 0.0;
    let mut rig = Rig::checked(vec![c]);
    let actions = rig.go(0);
    let sent = sends(&actions);
    assert_eq!(sent.len(), 1);
    assert!(
        matches!(sent[0], Action::SendNetwork { message: NetworkMessage::Osc { args, .. }, .. } if args == &[OscArg::Float { value: 5.0 }])
    );
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn send_now_on_a_timed_cue_sends_its_first_message_once() {
    let mut rig = Rig::checked(vec![fade_1d(1, "/x", vec![token()], 2.0, 5.0)]);
    let actions = rig.preview(0, 1);
    let sent = sends(&actions);
    assert_eq!(sent.len(), 1);
    assert!(
        matches!(sent[0], Action::SendNetwork { message: NetworkMessage::Osc { args, .. }, .. } if args == &[OscArg::Float { value: 2.0 }])
    );
    assert!(rig.engine.next_deadline().is_none());
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn a_timed_network_cue_auto_follows_when_its_duration_ends() {
    let mut c = timed(1, "/x", vec![], 1.0, 10);
    c.continue_mode = ContinueMode::AutoFollow;
    let mut rig = Rig::with_lookahead(vec![c, network_to(2, 1, "/two", vec![])], 10);
    let sent = go_sent(&mut rig, 0, 2_000);
    let two: Vec<SampleTime> = sent.iter().filter(|s| s.1 == "/two").map(|s| s.0).collect();
    assert_eq!(two, [1_000]);
}

#[test]
fn a_fade_loaded_to_a_time_starts_from_the_value_there_and_ends_on_time() {
    let mut rig = Rig::with_lookahead(vec![fade_1d(1, "/x", vec![token()], 0.0, 1.0)], 10);
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 0.5,
        },
    );
    let sent = go_sent(&mut rig, 10, 1_000);
    let values = floats(&sent);
    // The messages from halfway on: 0.5 to 1.0, the last half a second after GO.
    assert_eq!(values.len(), 6, "{values:?}");
    assert!((values[0] - 0.5).abs() < 1e-6, "{values:?}");
    assert_eq!(values.last(), Some(&1.0));
    assert_eq!(sent.last().map(|s| s.0), Some(510));
    assert_eq!(rig.state(1), CueState::Idle);
}

#[test]
fn an_hour_late_tick_sends_only_the_message_due_last_and_the_one_due_now() {
    let mut rig = Rig::with_lookahead(vec![timed(1, "/x", vec![], 7_200.0, 120)], 10);
    go_sent(&mut rig, 0, 100);
    let hour = 3_600_000;
    let ats: Vec<SampleTime> = sends(&rig.tick(hour))
        .into_iter()
        .filter_map(|a| match a {
            Action::SendNetwork { at, .. } => Some(*at),
            _ => None,
        })
        .collect();
    // 120 a second at 1000 samples a second: the one before the hour, the hour's own and the
    // next, inside the lookahead.
    assert_eq!(ats, [hour - 8, hour, hour + 8]);
    assert_eq!(rig.state(1), CueState::Running);
}

// ----- Text and hex patches (QLab 5 manual pp. 369-371) -----

/// A Network cue with `text`, on patch 1, that also has an OSC message fading over 3 s.
fn text_cue(n: u128, text: &str) -> Cue {
    let mut c = fade_1d(n, "/x", vec![token()], 0.0, 1.0);
    send_of(&mut c).duration = 3.0;
    send_of(&mut c).text = text.into();
    c
}

fn on_type(kind: NetworkMessageType, cues: Vec<Cue>) -> Rig {
    let mut ws = workspace(cues);
    ws.network_patches[0].message = kind;
    Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap())
}

fn raw(actions: &[Action]) -> Vec<(CueId, SampleTime, Vec<u8>)> {
    sends(actions)
        .into_iter()
        .map(|a| match a {
            Action::SendNetwork {
                cue,
                at,
                message: NetworkMessage::Bytes { bytes, .. },
                ..
            } => (*cue, *at, bytes.clone()),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// It sends its bytes once and is over, so what follows it follows at once, whatever duration
/// and fade it has stored for OSC.
#[test]
fn a_text_cue_sends_its_bytes_once_and_is_over_whatever_duration_is_stored() {
    let mut first = text_cue(1, "PLAY\n1");
    first.continue_mode = ContinueMode::AutoFollow;
    let mut rig = on_type(NetworkMessageType::Text, vec![first, text_cue(2, "x")]);
    let sent = raw(&rig.go(5));
    assert_eq!(
        sent,
        [(id(1), 5, b"PLAY\n1".to_vec()), (id(2), 5, b"x".to_vec())]
    );
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(rig.state(2), CueState::Idle);
    assert!(rig.engine.next_deadline().is_none());
    // Send: the same bytes, no state.
    assert_eq!(raw(&rig.preview(50, 1)), [(id(1), 50, b"PLAY\n1".to_vec())]);
}

/// A playlist reckons a text cue as taking no time, also one whose stored 2D fade goes round for
/// ever.
#[test]
fn a_playlist_loaded_past_a_text_cue_stands_on_what_follows() {
    let mut looping = fade_2d(10, &[(0.0, 0.0), (100.0, 0.0)], |p| p.looped = true);
    send_of(&mut looping).text = "go".into();
    let mode = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    let children = vec![looping, wait(11, 5.0)];
    let mut rig = on_type(
        NetworkMessageType::Text,
        vec![cue(
            1,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        )],
    );
    rig.at(
        0,
        Input::Load {
            cue: id(1),
            time: 2.0,
        },
    );
    let started = rig.start(1_000, 1);
    assert!(sends(&started).is_empty(), "{started:?}");
    assert_eq!(rig.state(11), CueState::Running);
    let left = (rig.engine.timers(1_000))
        .find(|t| t.cue == id(11) && t.timer == Timer::Action)
        .and_then(|t| t.remaining);
    assert_eq!(left, Some(3_000));
}

/// Each message that cannot be sent breaks its cue with its own reason, sends nothing and lets
/// the show go on; put right, the mark goes at once.
#[test]
fn a_text_or_hex_message_that_cannot_be_sent_breaks_the_cue_with_its_reason() {
    use NetworkMessageType::{Hex, Text};
    use NetworkTextProblem::{Empty, NotAscii, NotHex, OddDigits, TooLong};
    let long = "00".repeat(MAX_RAW_MESSAGE_BYTES + 1);
    for (kind, text, problem) in [
        (Text, "", Empty),
        (Text, "caf\u{e9}", NotAscii),
        (Text, long.as_str(), TooLong),
        (Hex, " ", Empty),
        (Hex, "0G", NotHex),
        (Hex, "024", OddDigits),
        (Hex, long.as_str(), TooLong),
    ] {
        let mut rig = on_type(kind, vec![text_cue(1, text), text_cue(2, "41")]);
        assert_eq!(
            rig.problems(1),
            [CueProblem::NetworkTextInvalid { problem }]
        );
        assert!(raw(&rig.preview(0, 1)).is_empty(), "{text}");
        let sent = raw(&rig.go(5));
        assert!(
            sent.iter().all(|(cue, ..)| *cue == id(2)),
            "{text}: {sent:?}"
        );
        send_of(rig.find_mut(1)).text = "41".into();
        rig.engine.model_changed_cues(&Footprint::edited([id(1)]));
        rig.tick(10);
        assert!(rig.problems(1).is_empty(), "{text}");
    }
}

/// A run goes on in the form it started with: an OSC fade whose patch becomes a text one ends as
/// OSC, on its duration; the next GO sends the text. Changing it back brings the fade back.
#[test]
fn a_run_ends_in_the_form_it_started_with_when_its_patchs_type_changes() {
    let mut rig = Rig::with_lookahead(vec![text_cue(1, "")], 10);
    rig.go(0);
    let before = sent_until(&mut rig, 0, 1_000, 10);
    set_patch(&mut rig, |p| p.message = NetworkMessageType::Text);
    rig.engine.model_changed_cues(&Footprint::edited([]));
    // Every one an OSC message, down to the fade's end value on its end.
    let after = sent_until(&mut rig, 1_010, 3_100, 10);
    assert!(!before.is_empty());
    assert_eq!(after.last().map(|s| s.0), Some(3_000));
    assert_eq!(floats(&after).last(), Some(&1.0));
    assert_eq!(
        rig.problems(1),
        [CueProblem::NetworkTextInvalid {
            problem: NetworkTextProblem::Empty
        }]
    );
    assert_eq!(rig.state(1), CueState::Broken);
    send_of(rig.find_mut(1)).text = "PLAY".into();
    rig.engine.model_changed_cues(&Footprint::edited([id(1)]));
    assert_eq!(
        raw(&rig.start(4_000, 1)),
        [(id(1), 4_000, b"PLAY".to_vec())]
    );
    set_patch(&mut rig, |p| p.message = NetworkMessageType::Osc);
    rig.engine.model_changed();
    rig.start(5_000, 1);
    assert_eq!(sent_until(&mut rig, 5_010, 8_100, 10).len(), 30);
}

/// Dragging the path a text cue has stored sends nothing.
#[test]
fn live_preview_of_a_path_sends_nothing_on_a_text_patch() {
    let mut c = fade_2d(1, &[(0.0, 0.0), (0.0, 1.0)], |_| {});
    send_of(&mut c).text = "PLAY".into();
    let mut rig = on_type(NetworkMessageType::Text, vec![c]);
    rig.engine.set_live_fade_preview(&rig.ws, true);
    send_of(&mut rig.ws.cue_lists[0].cues[0]).path.points[1].x = 5.0;
    rig.engine.model_changed();
    assert!(sends(&rig.tick(100)).is_empty());
}
