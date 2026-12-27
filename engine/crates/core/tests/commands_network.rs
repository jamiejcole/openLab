// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Editing a Network cue: `Destination`, `Address` and `Args` (CT-30, ED-07).

mod common;

use common::*;
use openlab_core::*;

fn net(n: u128) -> NetworkPatch {
    NetworkPatch {
        id: net_id(n),
        name: format!("Net {n}"),
        host: "10.0.0.1".into(),
        port: 8000,
        protocol: NetworkProtocol::Udp,
        interface: None,
        message: Default::default(),
    }
}

fn network_cue(n: u128) -> Cue {
    let mut c = cue(n, CueKind::Memo);
    c.kind = CueKind::Network {
        destination: net_id(1),
        address: "/go".into(),
        args: vec![OscArg::Int { value: 1 }],
        send: Default::default(),
    };
    c
}

fn ws() -> Workspace {
    let mut ws = workspace(vec![network_cue(1), cue(2, CueKind::Memo)]);
    ws.network_patches.push(net(2));
    ws
}

fn set(id: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: cue_id(id),
        property,
    }
}

fn network(ws: &Workspace) -> (NetworkPatchId, String, Vec<OscArg>) {
    match &ws.find_cue(cue_id(1)).unwrap().kind {
        CueKind::Network {
            destination,
            address,
            args,
            ..
        } => (*destination, address.clone(), args.clone()),
        other => panic!("{other:?}"),
    }
}

fn address(v: &str) -> CueProperty {
    CueProperty::Address { value: v.into() }
}

fn args(v: Vec<OscArg>) -> CueProperty {
    CueProperty::Args { value: v }
}

#[test]
fn each_property_edits_the_cue_and_undoes() {
    let mut w = ws();
    let before = w.clone();
    let mut history = History::new();
    for p in [
        CueProperty::Destination { value: net_id(2) },
        address("/cue/[1-3]/*"),
        args(vec![
            OscArg::Float { value: 0.5 },
            OscArg::String { value: "x".into() },
            OscArg::Bool { value: true },
        ]),
    ] {
        assert!(history.execute(&mut w, set(1, p)).unwrap());
    }
    let (d, a, r) = network(&w);
    assert_eq!((d, a.as_str(), r.len()), (net_id(2), "/cue/[1-3]/*", 3));
    let edited = w.clone();
    for _ in 0..3 {
        history.undo(&mut w).unwrap();
    }
    assert_eq!(w, before);
    for _ in 0..3 {
        history.redo(&mut w).unwrap();
    }
    assert_eq!(w, edited);
}

#[test]
fn the_same_value_is_not_an_edit() {
    let mut w = ws();
    let mut history = History::new();
    assert!(!history.execute(&mut w, set(1, address("/go"))).unwrap());
    assert_eq!(history.undo_len(), 0);
}

#[test]
fn other_kinds_do_not_have_the_properties() {
    let mut w = ws();
    for p in [
        CueProperty::Destination { value: net_id(1) },
        address("/x"),
        args(vec![]),
    ] {
        assert_eq!(
            w.apply(set(2, p)),
            Err(CommandError::PropertyNotApplicable(cue_id(2)))
        );
    }
}

#[test]
fn an_oversize_value_is_refused_and_changes_nothing() {
    // Far above the send limits (512 / 32 / 4096): only memory-bounding, never normal typing.
    let mut w = ws();
    let before = w.clone();
    let cases = [
        (
            address(&format!("/{}", "a".repeat(64 * 1024))),
            MessageIssue::AddressTooLong,
        ),
        (
            args(vec![OscArg::Int { value: 0 }; 1025]),
            MessageIssue::TooManyArgs,
        ),
        (
            args(vec![OscArg::Float { value: f32::NAN }]),
            MessageIssue::FloatNotFinite,
        ),
        (
            args(vec![OscArg::String {
                value: "x".repeat(64 * 1024 + 1),
            }]),
            MessageIssue::StringTooLong,
        ),
    ];
    for (property, issue) in cases {
        assert_eq!(
            w.apply(set(1, property)),
            Err(CommandError::InvalidMessage(issue))
        );
        assert_eq!(w, before);
    }
}

/// A float argument that does not fit an `f32`, or the `null` such a one is written as, is
/// refused on every path that takes arguments, and known before the command is passed on.
#[test]
fn a_number_no_float_argument_holds_is_refused_on_every_path() {
    let w = ws();
    let at = || serde_json::json!({ "list": w.cue_lists[0].id, "parent": null, "index": 0 });
    for number in ["1e39", "-1e39", "null"] {
        let number: serde_json::Value = serde_json::from_str(number).unwrap();
        let args = serde_json::json!([{ "type": "float", "value": number }]);
        let mut cue = serde_json::to_value(network_cue(3)).unwrap();
        cue["kind"]["args"] = args.clone();
        let kind = cue["kind"].clone();
        let property = serde_json::json!({ "type": "args", "value": args });
        let set = serde_json::json!({ "type": "set_cue_property", "id": cue_id(1), "property": property });
        let mut group = cue.clone();
        group["id"] = serde_json::json!(cue_id(4));
        group["kind"] = serde_json::json!({
            "type": "group", "mode": { "type": "timeline" }, "children": [cue],
        });
        let mut template = cue.clone();
        template["number"] = serde_json::Value::Null;
        template["triggers"]["hotkey_enabled"] = false.into();
        for (command, known) in [
            (set.clone(), true),
            (
                serde_json::json!({ "type": "transaction", "commands": [set] }),
                true,
            ),
            (
                serde_json::json!({ "type": "batch_set", "ids": [cue_id(1)], "property": property }),
                true,
            ),
            (
                serde_json::json!({ "type": "set_cue_property", "id": cue_id(1),
                "property": { "type": "kind", "value": kind } }),
                true,
            ),
            // Passed on as it was written, so whoever applies it refuses it.
            (
                serde_json::json!({ "type": "set_cue_property", "id": cue_id(1),
                "property": { "type": "kind_fields", "value": { "args": args } } }),
                false,
            ),
            (
                serde_json::json!({ "type": "add_cue", "at": at(), "cue": cue }),
                true,
            ),
            (
                serde_json::json!({ "type": "paste", "at": at(), "cues": [group] }),
                true,
            ),
            (
                serde_json::json!({ "type": "set_cue_template", "kind": "network",
                "template": template }),
                true,
            ),
        ] {
            let command: Command = serde_json::from_value(command).unwrap();
            let mut after = w.clone();
            let refusal = after.apply(command.clone()).unwrap_err();
            let mut why = &refusal;
            while let CommandError::InTransaction { source, .. } = why {
                why = source;
            }
            assert!(
                matches!(
                    why,
                    CommandError::InvalidMessage(MessageIssue::FloatNotFinite)
                        | CommandError::InvalidCue(_)
                ),
                "{command:?}: {refusal}"
            );
            assert_eq!(after, w);
            assert_eq!(command.damaged_values(), known.then_some(refusal));
        }
    }
}

#[test]
fn a_malformed_message_is_accepted_and_undoes() {
    let mut w = ws();
    let before = w.clone();
    let mut history = History::new();
    for p in [
        address("go"),
        address("/a b"),
        address("/"),
        args(vec![OscArg::Int { value: 0 }; 100]),
        args(vec![OscArg::String {
            value: "x".repeat(5000),
        }]),
    ] {
        assert!(history.execute(&mut w, set(1, p)).unwrap());
    }
    for _ in 0..5 {
        history.undo(&mut w).unwrap();
    }
    assert_eq!(w, before);
}

#[test]
fn an_unknown_destination_is_accepted() {
    let mut w = ws();
    w.apply(set(1, CueProperty::Destination { value: net_id(9) }))
        .unwrap();
    assert_eq!(network(&w).0, net_id(9));
}

#[test]
fn a_batch_refused_halfway_rolls_back() {
    let mut w = ws();
    let before = w.clone();
    let batch = Command::BatchSet {
        ids: vec![cue_id(1), cue_id(2)],
        property: address("/x"),
    };
    assert!(matches!(
        w.apply(batch),
        Err(CommandError::InTransaction { index: 1, .. })
    ));
    assert_eq!(w, before);
}

#[test]
fn undo_restores_a_value_that_load_tolerates() {
    // A destination that no longer exists (the patch was removed on purpose) is the usual
    // broken-cue state; undoing back to it must not be refused.
    let mut w = ws();
    let mut history = History::new();
    history
        .execute(
            &mut w,
            Command::RemoveNetworkPatch {
                id: net_id(1),
                even_if_used: true,
            },
        )
        .unwrap();
    history
        .execute(
            &mut w,
            set(1, CueProperty::Destination { value: net_id(2) }),
        )
        .unwrap();
    history.undo(&mut w).unwrap();
    assert_eq!(network(&w).0, net_id(1));
    history.redo(&mut w).unwrap();
    assert_eq!(network(&w).0, net_id(2));
}

#[test]
fn rapid_edits_of_one_field_are_one_undo_step() {
    let mut w = ws();
    let before = w.clone();
    let mut history = History::new();
    for n in 0..20 {
        history
            .execute_coalescing(&mut w, set(1, address(&format!("/fade/{n}"))), Some("addr"))
            .unwrap();
    }
    assert_eq!(network(&w).1, "/fade/19");
    history.undo(&mut w).unwrap();
    assert_eq!(w, before);
    assert_eq!(history.undo_len(), 0);
}

#[test]
fn edits_of_different_fields_in_one_gesture_all_undo() {
    let mut w = ws();
    let before = w.clone();
    let mut history = History::new();
    for p in [address("/a"), args(vec![]), address("/b")] {
        history
            .execute_coalescing(&mut w, set(1, p), Some("k"))
            .unwrap();
    }
    history.undo(&mut w).unwrap();
    assert_eq!(w, before);
}

#[test]
fn the_footprint_is_the_cue() {
    let c = set(1, address("/x"));
    assert!(c.footprint().edited.contains(&cue_id(1)));
}

/// A cue that a show file carries with a bad address and too many arguments (load repairs only
/// non-finite floats). Each half can be mended on its own, and both in one transaction.
fn loaded_invalid() -> Workspace {
    let mut w = ws();
    if let CueKind::Network { address, args, .. } = &mut w.cue_lists[0].cues[0].kind {
        *address = "bad".into();
        *args = vec![OscArg::Int { value: 0 }; 40];
    }
    let text = save_show(&w).unwrap();
    let loaded = load_show(&text).unwrap().workspace;
    assert_eq!(network(&loaded).1, "bad");
    assert_eq!(network(&loaded).2.len(), 40);
    loaded
}

#[test]
fn a_cue_loaded_invalid_is_mended_one_half_at_a_time() {
    let mut w = loaded_invalid();
    w.apply(set(1, address("/ok"))).unwrap();
    w.apply(set(1, args(vec![OscArg::Int { value: 1 }])))
        .unwrap();
    assert_eq!(network(&w).1, "/ok");
    let mut w = loaded_invalid();
    w.apply(set(1, args(vec![]))).unwrap();
    w.apply(set(1, address("/ok"))).unwrap();
}

#[test]
fn a_cue_loaded_invalid_is_mended_by_a_transaction_of_both() {
    let mut w = loaded_invalid();
    let mut history = History::new();
    history
        .execute(
            &mut w,
            Command::Transaction {
                commands: vec![set(1, address("/ok")), set(1, args(vec![]))],
            },
        )
        .unwrap();
    assert_eq!((network(&w).1.as_str(), network(&w).2.len()), ("/ok", 0));
    history.undo(&mut w).unwrap();
    assert_eq!(network(&w).1, "bad");
}

#[test]
fn setting_the_current_value_of_a_loaded_invalid_cue_is_a_no_op() {
    let mut w = loaded_invalid();
    let before = w.clone();
    let inverse = w.apply(set(1, address("bad"))).unwrap();
    assert_eq!(inverse, Command::Transaction { commands: vec![] });
    assert_eq!(w, before);
}

#[test]
fn paste_keeps_a_network_cue_with_no_patch_and_rehomes_one_with_a_missing_patch() {
    let w = ws();
    let mut unpatched = network_cue(5);
    if let CueKind::Network { destination, .. } = &mut unpatched.kind {
        *destination = NetworkPatchId(uuid::Uuid::nil());
    }
    let mut missing = network_cue(6);
    if let CueKind::Network { destination, .. } = &mut missing.kind {
        *destination = net_id(99);
    }
    let mut next = 1000;
    let copy = prepare_paste(&w, &[unpatched, missing], || {
        next += 1;
        cue_id(next)
    })
    .unwrap();
    let dest = |c: &Cue| match &c.kind {
        CueKind::Network { destination, .. } => *destination,
        other => panic!("{other:?}"),
    };
    assert_eq!(dest(&copy[0]), NetworkPatchId(uuid::Uuid::nil()));
    assert_eq!(dest(&copy[1]), net_id(1));
}

// ----- Duration, fade and rate (QLab 5 manual pp. 366-368) -----

fn send(ws: &Workspace) -> NetworkSend {
    match &ws.find_cue(cue_id(1)).unwrap().kind {
        CueKind::Network { send, .. } => (**send).clone(),
        other => panic!("{other:?}"),
    }
}

fn fields(v: serde_json::Value) -> CueProperty {
    let serde_json::Value::Object(value) = v else {
        panic!("{v}")
    };
    CueProperty::KindFields { value }
}

#[test]
fn a_duration_on_a_cue_with_none_makes_it_resend_and_undoes() {
    let mut w = ws();
    let mut history = History::new();
    assert!(
        send(&w).fade_type == NetworkFadeType::None && !send(&w).is_timed(NetworkMessageType::Osc)
    );
    history
        .execute(&mut w, set(1, CueProperty::Duration { value: 10.0 }))
        .unwrap();
    assert_eq!(send(&w).duration, 10.0);
    assert!(send(&w).is_timed(NetworkMessageType::Osc));
    // On a patch that sends text or hex it goes out once whatever is stored.
    assert!(!send(&w).is_timed(NetworkMessageType::Text));
    assert_eq!(send(&w).fade_type, NetworkFadeType::None);
    history.undo(&mut w).unwrap();
    assert_eq!(send(&w).duration, 0.0);
}

#[test]
fn the_fade_fields_are_edited_by_kind_fields_and_undo() {
    let mut w = ws();
    let before = w.clone();
    let mut history = History::new();
    let edit = serde_json::json!({
        "fade_type": "fade_2d", "fps": 120, "number_type": "integers",
        "fade_from": -5.0, "fade_to": 5.0,
        "fade_curve": {"type": "custom", "parameter": 1.0, "points": [{"t": 0.5, "v": 0.2}]},
        // Some of the path's parts: the others stay.
        "path": {"points": [{"x": -30.0, "y": -20.0}, {"x": 35.0, "y": 10.0}], "height": 80.0}
    });
    history.execute(&mut w, set(1, fields(edit))).unwrap();
    let s = send(&w);
    assert_eq!(s.fade_type, NetworkFadeType::Fade2d);
    assert_eq!((s.fps, s.number_type), (120, NetworkNumberType::Integers));
    assert_eq!((s.fade_from, s.fade_to), (-5.0, 5.0));
    assert_eq!((s.path.width, s.path.height), (100.0, 80.0));
    assert_eq!(s.path.points[1], Pair { x: 35.0, y: 10.0 });
    assert_eq!(s.fade_curve.points.len(), 1);
    history.undo(&mut w).unwrap();
    assert_eq!(w, before);
}

#[test]
fn a_value_out_of_range_is_refused_with_its_range_and_changes_nothing() {
    let mut w = ws();
    let before = w.clone();
    let bad_curve = serde_json::json!({
        "fade_curve": {"type": "custom", "parameter": 1.0, "points": [{"t": 2.0, "v": 0.5}]}
    });
    for (edit, words) in [
        (serde_json::json!({"fps": 0}), "1 to 120"),
        (serde_json::json!({"fps": 121}), "1 to 120"),
        (serde_json::json!({"fade_from": 2e9}), "1,000,000,000"),
        (
            serde_json::json!({"path": {"points": [{"x": 2e7, "y": 0.0}]}}),
            "path",
        ),
        (
            serde_json::json!({"path": {"points": vec![serde_json::json!({"x": 0.0, "y": 0.0}); MAX_PATH_POINTS + 1]}}),
            "path",
        ),
        (serde_json::json!({"path": {"width": 0.0}}), "path"),
        (bad_curve, "curve"),
    ] {
        let refused = w.apply(set(1, fields(edit.clone())));
        assert!(
            matches!(&refused, Err(e) if e.to_string().contains(words)),
            "{words}: {refused:?}"
        );
        assert_eq!(w, before);
    }
    for value in [-1.0, f64::NAN, 24.0 * 3600.0 + 1.0] {
        assert!(
            w.apply(set(1, CueProperty::Duration { value })).is_err(),
            "{value}"
        );
        assert_eq!(w, before);
    }
}

#[test]
fn a_loaded_value_out_of_range_is_put_in_range_with_a_warning_naming_it() {
    let mut w = ws();
    if let CueKind::Network { send, .. } = &mut w.cue_lists[0].cues[0].kind {
        send.duration = 5.0;
    }
    let text = save_show(&w)
        .unwrap()
        .replace("\"fps\": 30", "\"fps\": 500")
        .replace("\"fade_to\": 1.0", "\"fade_to\": 1e12")
        .replace("\"height\": 100.0", "\"height\": 0.0")
        .replace("\"duration\": 5.0", "\"duration\": -3.0");
    let loaded = load_show(&text).unwrap();
    let s = send(&loaded.workspace);
    assert_eq!(
        (s.fps, s.fade_to, s.duration),
        (MAX_SEND_RATE, MAX_FADE_VALUE, 0.0)
    );
    let named: Vec<String> = loaded.warnings.iter().map(|w| format!("{w:?}")).collect();
    assert_eq!(s.path.height, 1.0);
    for f in ["\"fps\"", "\"fade_to\"", "\"duration\"", "\"path.height\""] {
        assert!(named.iter().any(|w| w.contains(f)), "{f}: {named:?}");
    }
}

#[test]
fn duration_fade_and_curve_survive_save_and_load() {
    let mut w = ws();
    if let CueKind::Network { send, .. } = &mut w.cue_lists[0].cues[0].kind {
        send.duration = 3.5;
        send.fade_type = NetworkFadeType::Fade1d;
        send.fps = 7;
        send.number_type = NetworkNumberType::Integers;
        send.fade_from = -2.0;
        send.fade_to = 9.0;
        send.fade_curve.points = vec![CurvePoint { t: 0.25, v: 0.75 }];
        send.path = NetworkPath {
            points: vec![Pair { x: 1.5, y: -2.0 }, Pair { x: 3.0, y: 4.0 }],
            width: 640.0,
            height: 480.0,
            origin: PathOrigin::BottomLeft,
            smooth: true,
            looped: true,
        };
    }
    let loaded = load_show(&save_show(&w).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(send(&loaded.workspace), send(&w));
}

/// The curve's points are values between From and To: a new From or To alone drops them (QLab 5,
/// seen 2026-12-23), and an undo brings them back; any other edit, the same value again, and a
/// curve sent with the new value keep them.
#[test]
fn a_new_start_or_end_value_drops_the_curves_points_and_undo_brings_them_back() {
    let curve = serde_json::json!({
        "type": "custom", "parameter": 1.0, "points": [{"t": 0.5, "v": 0.2}]
    });
    for field in ["fade_from", "fade_to"] {
        let mut w = ws();
        let mut history = History::new();
        let mut edit = |w: &mut Workspace, v: serde_json::Value| {
            history.execute(w, set(1, fields(v))).unwrap();
            send(w).fade_curve
        };
        edit(&mut w, serde_json::json!({ "fade_curve": curve }));
        let same = serde_json::json!({"fade_from": 0.0, "fade_to": 1.0, "fps": 10});
        assert_eq!(edit(&mut w, same).points.len(), 1);
        let with = serde_json::json!({ field: 3.0, "fade_curve": curve });
        assert_eq!(edit(&mut w, with).points.len(), 1);
        let after = edit(&mut w, serde_json::json!({ field: 7.0 }));
        assert_eq!((after.kind, after.points.len()), (CurveType::Custom, 0));
        history.undo(&mut w).unwrap();
        assert_eq!(send(&w).fade_curve.points.len(), 1, "{field}");
    }
}

fn text(v: &str) -> CueProperty {
    fields(serde_json::json!({ "text": v }))
}

/// The patch's type is an edit of its own, and typing the text one undo step; neither touches
/// what the other form holds.
#[test]
fn a_patchs_type_and_a_cues_text_are_edited_and_undone() {
    let mut w = ws();
    let before = w.clone();
    let mut history = History::new();
    let kind = Command::SetNetworkPatchProperty {
        id: net_id(1),
        property: NetworkPatchProperty::Message {
            value: NetworkMessageType::Text,
        },
    };
    history.execute(&mut w, kind).unwrap();
    assert_eq!(w.network_message_type(net_id(1)), NetworkMessageType::Text);
    history.execute(&mut w, set(1, text("PLAY\n1"))).unwrap();
    assert_eq!(send(&w).text, "PLAY\n1");
    assert_eq!(network(&w), network(&before), "the OSC message stays");
    // Whatever is typed is kept, as an OSC message that cannot be sent is.
    history.execute(&mut w, set(1, text("caf\u{e9}"))).unwrap();
    for _ in 0..3 {
        history.undo(&mut w).unwrap();
    }
    assert_eq!(w, before);
}

/// The bound on the text holds for every command that can bring one, and load cuts what is over
/// it with a warning, between characters.
#[test]
fn a_text_over_its_limit_is_refused_by_every_command_and_cut_on_load() {
    let most = "x".repeat(MAX_NETWORK_TEXT_BYTES);
    let over = format!("{most}x");
    let mut w = ws();
    w.apply(set(1, text(&most))).unwrap();
    let before = w.clone();
    let mut big = network_cue(50);
    if let CueKind::Network { send, .. } = &mut big.kind {
        send.text = over.clone();
    }
    let at = Position {
        list: w.cue_lists[0].id,
        parent: None,
        index: 0,
    };
    let mut inside = big.clone();
    inside.id = cue_id(51);
    let refused = [
        set(1, text(&over)),
        set(
            1,
            CueProperty::Kind {
                value: big.kind.clone(),
            },
        ),
        Command::AddCue {
            at: at.clone(),
            cue: big.clone(),
            auto_number: false,
        },
        Command::AddCue {
            at: at.clone(),
            cue: cue(52, group(vec![inside])),
            auto_number: false,
        },
        Command::Paste {
            at,
            cues: vec![big.clone()],
        },
        Command::SetCueTemplate {
            kind: "network".into(),
            template: Some(Box::new(big.clone())),
        },
    ];
    for command in refused {
        let name = format!("{command:?}").chars().take(40).collect::<String>();
        assert!(w.apply(command).is_err(), "{name}");
        assert_eq!(w, before, "{name}");
    }
    // Load: two-byte characters, so the limit falls inside one.
    w.cue_lists[0].cues[0].kind = big.kind;
    if let CueKind::Network { send, .. } = &mut w.cue_lists[0].cues[0].kind {
        send.text = format!("x{}", "\u{e9}".repeat(MAX_NETWORK_TEXT_BYTES / 2));
    }
    let loaded = load_show(&save_show(&w).unwrap()).unwrap();
    assert_eq!(
        send(&loaded.workspace).text.len(),
        MAX_NETWORK_TEXT_BYTES - 1
    );
    assert!(
        loaded
            .warnings
            .iter()
            .any(|w| format!("{w:?}").contains("message_text")),
        "{:?}",
        loaded.warnings
    );
}

/// The type and the text are in the file only when they are not the usual, and a type openLab
/// does not know refuses the file, as an unknown protocol does.
#[test]
fn a_patchs_type_and_a_cues_text_survive_save_and_load() {
    let mut w = ws();
    let plain = save_show(&w).unwrap();
    assert!(!plain.contains("\"message\"") && !plain.contains("\"text\""));
    w.network_patches[1].message = NetworkMessageType::Hex;
    if let CueKind::Network { send, .. } = &mut w.cue_lists[0].cues[0].kind {
        send.text = "02 41\n4f".into();
    }
    let file = save_show(&w).unwrap();
    let loaded = load_show(&file).unwrap();
    assert_eq!(loaded.workspace, w);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let unknown = file.replace("\"message\": \"hex\"", "\"message\": \"morse\"");
    assert_ne!(unknown, file);
    assert!(load_show(&unknown).is_err());
}
