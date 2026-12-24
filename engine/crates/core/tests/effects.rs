// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio effects (AUD-16) in the model: the catalogue, the edits of a chain with undo and redo,
//! the limits on every path that carries one, and the show file. Nothing plays them yet.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use openlab_core::protocol::{MAX_CLIENT_FRAME_BYTES, MAX_SERVER_FRAME_BYTES};
use openlab_core::*;
use serde_json::{Value, json};
use uuid::Uuid;

fn fx(n: u128) -> EffectId {
    EffectId(Uuid::from_u128(n))
}

fn eq(n: u128) -> Effect {
    Effect::new(fx(n), EffectKind::Eq)
}

/// Effects as a client or a file sends them.
fn read(json: Value) -> Effects {
    serde_json::from_value(json).unwrap()
}

fn plugin(n: u128, state: usize) -> Value {
    json!({
        "id": fx(n), "on": true, "kind": "plugin",
        "params": {
            "format": "vst3", "identifier": "ABC", "name": "Big Hall",
            "state": "x".repeat(state),
        },
    })
}

/// One of each kind of cue that holds effects, ids 10 to 13; the Fade aims at the Audio cue.
fn cues_with(effects: &Effects) -> Vec<Cue> {
    [audio(), mic(), video(), fade(10)]
        .into_iter()
        .zip(10..)
        .map(|(mut kind, n)| {
            put(&mut kind, effects.clone());
            cue(n, kind)
        })
        .collect()
}

fn put(kind: &mut CueKind, new: Effects) {
    match kind {
        CueKind::Audio { effects, .. } | CueKind::Mic { effects, .. } => *effects = new,
        CueKind::Fade { effects, .. } => **effects = new,
        CueKind::Video { sound, .. } => sound.effects = new,
        other => panic!("{other:?}"),
    }
}

fn effects_of(ws: &Workspace, n: u128) -> Effects {
    ws.find_cue(cue_id(n))
        .unwrap()
        .kind
        .effects()
        .unwrap()
        .clone()
}

fn set(n: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: cue_id(n),
        property,
    }
}

fn edit(n: u128, edit: EffectEdit) -> Command {
    set(
        n,
        CueProperty::EditEffects {
            list: Medium::Sound,
            edit,
        },
    )
}

fn param(effect: u128, param: &str, value: ParamValue) -> EffectEdit {
    EffectEdit::SetParam {
        id: fx(effect),
        param: param.into(),
        value,
    }
}

fn gain(db: f64) -> EffectEdit {
    param(1, "band_2.gain", ParamValue::Number(db))
}

fn issues(warnings: &[ValidationIssue]) -> Vec<EffectIssue> {
    warnings
        .iter()
        .filter_map(|w| match &w.kind {
            IssueKind::Effect { issue, .. } => Some(issue.clone()),
            _ => None,
        })
        .collect()
}

/// The names, ranges and defaults the design gives, as clients get them.
#[test]
fn the_catalogue_lists_every_kind_with_its_ranges_and_defaults() {
    let sent = serde_json::to_value(EffectCatalogue::new()).unwrap();
    let back: EffectCatalogue = serde_json::from_value(sent.clone()).unwrap();
    assert_eq!(back, EffectCatalogue::new());
    assert_eq!(
        (&sent["max_per_cue"], &sent["max_per_output"]),
        (&json!(8), &json!(4))
    );
    let mut lines = Vec::new();
    for (n, kind) in sent["kinds"].as_array().unwrap().iter().enumerate() {
        assert_eq!(kind["medium"], if n < 4 { "sound" } else { "picture" });
    }
    for kind in sent["kinds"].as_array().unwrap() {
        for p in kind["params"].as_array().unwrap() {
            let range = match p["type"].as_str().unwrap() {
                "switch" => "switch".to_owned(),
                "number" => format!("{}..{}", p["min"], p["max"]),
                _ => p["values"].to_string(),
            };
            let unit = p["unit"].as_str().unwrap_or("-");
            let (kind, key) = (kind["kind"].as_str().unwrap(), p["key"].as_str().unwrap());
            lines.push(format!("{kind} {key} {range} {unit} {}", p["default"]));
        }
    }
    let mut want: Vec<String> = Vec::new();
    let mut section = |name: &str, freq: &str, rest: &[&str]| {
        want.push(format!("eq {name}.on switch - false"));
        want.push(format!("eq {name}.freq 20.0..20000.0 hz {freq}"));
        want.extend(rest.iter().map(|r| format!("eq {name}.{r}")));
    };
    let (slope, gain) = (
        "slope [12.0,24.0] db_per_octave 12.0",
        "gain -24.0..24.0 db 0.0",
    );
    let band = [gain, "q 0.1..18.0 none 1.0"];
    section("high_pass", "80.0", &[slope]);
    section("low_shelf", "100.0", &[gain]);
    section("band_1", "200.0", &band);
    section("band_2", "800.0", &band);
    section("band_3", "2500.0", &band);
    section("band_4", "6000.0", &band);
    section("high_shelf", "8000.0", &[gain]);
    section("low_pass", "12000.0", &[slope]);
    want.extend(
        [
            "eq output -24.0..24.0 db 0.0",
            "compressor threshold -60.0..0.0 db -18.0",
            "compressor ratio 1.0..20.0 ratio 3.0",
            "compressor attack 0.1..200.0 ms 10.0",
            "compressor release 5.0..2000.0 ms 120.0",
            "compressor knee 0.0..24.0 db 6.0",
            "compressor makeup 0.0..24.0 db 0.0",
            "compressor limiter_on switch - false",
            "compressor ceiling -24.0..0.0 db -1.0",
            "delay time 1.0..2000.0 ms 350.0",
            "delay feedback 0.0..95.0 percent 30.0",
            "delay high_cut 1000.0..20000.0 hz 8000.0",
            "delay ping_pong switch - false",
            "delay mix 0.0..100.0 percent 25.0",
            "reverb size 0.0..100.0 percent 50.0",
            "reverb decay 0.2..20.0 s 2.0",
            "reverb pre_delay 0.0..200.0 ms 20.0",
            "reverb damping 0.0..100.0 percent 50.0",
            "reverb low_cut 20.0..1000.0 hz 100.0",
            "reverb width 0.0..100.0 percent 100.0",
            "reverb mix 0.0..100.0 percent 20.0",
            "colour brightness -1.0..1.0 none 0.0",
            "colour contrast 0.0..4.0 none 1.0",
            "colour hue -180.0..180.0 degrees 0.0",
            "colour saturation 0.0..4.0 none 1.0",
            "exposure stops -8.0..8.0 stops 0.0",
            "gamma power 0.1..10.0 none 1.0",
            "tint mode [0.0,1.0] none 0.0",
            "tint red 0.0..1.0 none 1.0",
            "tint green 0.0..1.0 none 1.0",
            "tint blue 0.0..1.0 none 1.0",
            "tint amount 0.0..1.0 none 1.0",
            "invert min 0.0..1.0 none 1.0",
            "invert max 0.0..1.0 none 0.0",
            "temperature kelvin 4000.0..25000.0 kelvin 6504.0",
            "key screen [0.0,1.0] none 0.0",
            "key threshold 0.0..1.0 none 0.2",
            "key softness 0.0..1.0 none 0.1",
            "key spill 0.0..1.0 none 0.5",
            "shutter shape [0.0,1.0] none 0.0",
            "shutter left 0.0..1.0 none 0.0",
            "shutter right 0.0..1.0 none 0.0",
            "shutter top 0.0..1.0 none 0.0",
            "shutter bottom 0.0..1.0 none 0.0",
            "shutter softness 0.0..1.0 none 0.0",
            "blur shape [0.0,1.0,2.0] none 2.0",
            "blur radius 0.0..400.0 none 10.0",
            "sharpen amount 0.0..2.0 none 0.4",
            "sharpen radius 0.0..100.0 none 2.5",
            "bloom intensity 0.0..1.0 none 0.5",
            "bloom radius 0.0..100.0 none 10.0",
            "shadow distance 0.0..400.0 none 10.0",
            "shadow angle -360.0..360.0 degrees -45.0",
            "shadow blur 0.0..400.0 none 10.0",
            "shadow opacity 0.0..1.0 none 0.5",
        ]
        .map(str::to_owned),
    );
    assert_eq!(lines, want);
    // Every default is a value the parameter may hold.
    for spec in EffectKind::ALL.iter().flat_map(|k| k.params()) {
        assert_eq!(spec.nearest(spec.default_value()), spec.default_value());
    }
}

/// Add, change, switch, move and remove on every kind of cue that holds effects, then all of it
/// undone and redone.
#[test]
fn a_chain_is_edited_undone_and_redone_on_every_kind_of_cue() {
    for n in 10..=13 {
        let mut ws = workspace(cues_with(&Effects::default()));
        let mut history = History::new();
        let mut states = vec![ws.clone()];
        for change in [
            EffectEdit::Add {
                index: 0,
                effect: eq(1),
            },
            EffectEdit::Add {
                index: 0,
                effect: Effect::new(fx(2), EffectKind::Reverb),
            },
            gain(-12.0),
            param(1, "high_pass.slope", ParamValue::Number(24.0)),
            param(1, "band_2.on", ParamValue::Switch(true)),
            EffectEdit::SetOn {
                id: fx(2),
                value: false,
            },
            EffectEdit::Move {
                id: fx(2),
                index: 1,
            },
        ] {
            assert!(history.execute(&mut ws, edit(n, change)).unwrap());
            assert_eq!(validate_effects(&ws), []);
            states.push(ws.clone());
        }
        let now = effects_of(&ws, n);
        assert_eq!(now.iter().map(|e| e.id).collect::<Vec<_>>(), [fx(1), fx(2)]);
        assert!(!now[1].on);
        assert_eq!(now[0].param("band_2.gain"), Some(ParamValue::Number(-12.0)));
        assert_eq!(
            now[0].param("high_pass.slope"),
            Some(ParamValue::Number(24.0))
        );
        history
            .execute(&mut ws, edit(n, EffectEdit::Remove { id: fx(1) }))
            .unwrap();
        assert_eq!(effects_of(&ws, n).len(), 1);
        for state in states.iter().rev() {
            assert!(history.undo(&mut ws).unwrap());
            assert_eq!(&ws, state, "undo");
        }
        for state in states.iter().skip(1) {
            assert!(history.redo(&mut ws).unwrap());
            assert_eq!(&ws, state, "redo");
        }
    }
}

fn validate_effects(ws: &Workspace) -> Vec<EffectIssue> {
    issues(&validate(ws))
}

/// Dragging a parameter is one undo step, however many values it sent, holding one list; a
/// value it already has is no edit, and an edit another client made meanwhile is kept.
#[test]
fn a_drag_of_a_parameter_is_one_undo_step() {
    let mut ws = workspace(cues_with(&vec![eq(1)].into()));
    let before = ws.clone();
    let mut history = History::new();
    for step in 1..=200 {
        let drag = edit(10, gain(-f64::from(step) / 10.0));
        assert!(
            history
                .execute_coalescing(&mut ws, drag, Some("fx:1"))
                .unwrap()
        );
    }
    assert_eq!(history.undo_len(), 1);
    assert!(matches!(
        history.peek_undo(),
        Some(Command::SetCueProperty {
            property: CueProperty::Effects { .. },
            ..
        })
    ));
    assert!(!history.execute(&mut ws, edit(10, gain(-20.0))).unwrap());
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    history.redo(&mut ws).unwrap();
    // One parameter alone is set: the others stay as the engine has them.
    history
        .execute(
            &mut ws,
            edit(10, param(1, "output", ParamValue::Number(3.0))),
        )
        .unwrap();
    let e = &effects_of(&ws, 10)[0];
    assert_eq!(e.param("band_2.gain"), Some(ParamValue::Number(-20.0)));
    assert_eq!(e.param("output"), Some(ParamValue::Number(3.0)));
}

/// A gesture that changes a cue's kind, its effects and its kind again undoes: the effects go
/// back into the kind that holds them, not into the one the cue ended as, which has none.
#[test]
fn a_merged_kind_change_keeps_its_place_before_the_effects() {
    let mut ws = workspace(vec![cue(10, CueKind::Memo)]);
    let before = ws.clone();
    let mut history = History::new();
    for property in [
        CueProperty::Kind { value: audio() },
        CueProperty::Effects {
            list: Medium::Sound,
            value: vec![eq(1)].into(),
        },
        CueProperty::Kind {
            value: CueKind::Memo,
        },
    ] {
        history
            .execute_coalescing(&mut ws, set(10, property), Some("one"))
            .unwrap();
    }
    assert_eq!(history.undo_len(), 1);
    assert_eq!(history.undo(&mut ws), Ok(true));
    assert_eq!(ws, before);
}

/// Edits of two outputs' effects, or pairs, under one key are two values: undoing the step puts
/// both back.
#[test]
fn a_gesture_over_two_outputs_undoes_both() {
    let mut ws = workspace(vec![]);
    ws.patches = vec![patch(1, 4)];
    let before = ws.clone();
    for channels in [false, true] {
        let mut history = History::new();
        for output in [0, 2] {
            let at = PatchPlace::Output { output };
            let property = if channels {
                PatchProperty::Channels { at, value: 2 }
            } else {
                PatchProperty::Effects {
                    at,
                    value: vec![eq(1)].into(),
                }
            };
            history
                .execute_coalescing(&mut ws, of_patch(property), Some("one"))
                .unwrap();
        }
        assert_eq!(history.undo_len(), 1);
        history.undo(&mut ws).unwrap();
        assert_eq!(ws, before);
    }
}

/// Edits that name what is not there, and cues that hold no effects.
#[test]
fn an_edit_of_what_is_not_there_is_refused() {
    let mut ws = workspace(vec![
        cues_with(&read(json!([eq(1), plugin(2, 4)]))).remove(0),
        cue(20, CueKind::Memo),
    ]);
    let before = ws.clone();
    for (change, missing) in [
        (EffectEdit::Remove { id: fx(9) }, true),
        (
            EffectEdit::SetOn {
                id: fx(9),
                value: true,
            },
            true,
        ),
        (
            EffectEdit::Move {
                id: fx(9),
                index: 0,
            },
            true,
        ),
        (param(9, "output", ParamValue::Number(0.0)), true),
        (
            EffectEdit::Move {
                id: fx(1),
                index: 2,
            },
            false,
        ),
        (
            EffectEdit::Add {
                index: usize::MAX,
                effect: eq(3),
            },
            false,
        ),
        (param(1, "band_5.gain", ParamValue::Number(0.0)), false),
        // Its settings are not openLab's to change.
        (param(2, "state", ParamValue::Number(0.0)), false),
    ] {
        let error = ws.apply(edit(10, change.clone())).unwrap_err();
        assert_eq!(
            matches!(error, CommandError::EffectNotFound(_)),
            missing,
            "{change:?}: {error}"
        );
        assert_eq!(ws, before);
    }
    let add = EffectEdit::Add {
        index: 0,
        effect: eq(1),
    };
    assert_eq!(
        ws.apply(edit(20, add)),
        Err(CommandError::PropertyNotApplicable(cue_id(20)))
    );
}

/// What a cue may not hold: each as the effects a client or a file sends.
fn bad() -> Vec<(&'static str, Value)> {
    let mut out: Vec<(&str, Value)> = vec![
        ("not a list", json!({"id": fx(1)})),
        ("null", json!(null)),
        ("not an effect", json!([5])),
        ("no kind", json!([{"id": fx(1), "on": true}])),
        ("a kind that is no text", json!([{"id": fx(1), "kind": 3}])),
        ("no id", json!([{"on": true, "kind": "eq"}])),
        ("a bad id", json!([{"id": "x", "on": true, "kind": "eq"}])),
        ("a repeated id", json!([eq(1), eq(1)])),
        (
            "on is no switch",
            json!([{"id": fx(1), "on": 1, "kind": "eq"}]),
        ),
        ("nine effects", json!((1..=9).map(eq).collect::<Vec<_>>())),
        (
            "a long state",
            json!([plugin(1, MAX_PLUGIN_STATE_BYTES + 1)]),
        ),
        (
            "a long unknown effect",
            json!([{
                "id": fx(1), "on": true, "kind": "granulator",
                "params": {"a": "x".repeat(MAX_KEPT_EFFECT_BYTES)},
            }]),
        ),
        (
            "a deep unknown effect",
            json!([{"id": fx(1), "on": true, "kind": "granulator", "params": deep(30)}]),
        ),
    ];
    for (what, kind, params) in [
        ("above its range", "eq", json!({"band_1": {"gain": 24.1}})),
        ("below its range", "delay", json!({"time": 0.5})),
        ("a slope between", "eq", json!({"low_pass": {"slope": 18}})),
        ("a number as text", "reverb", json!({"decay": "2"})),
        ("a number as a switch", "reverb", json!({"decay": true})),
        ("a switch as a number", "delay", json!({"ping_pong": 1})),
        ("nothing", "compressor", json!({"ratio": null})),
        ("a group that is none", "eq", json!({"band_1": 3})),
        ("params that are none", "eq", json!([1, 2])),
    ] {
        let effect = json!([{"id": fx(1), "on": true, "kind": kind, "params": params}]);
        out.push((what, effect));
    }
    out
}

fn deep(levels: usize) -> Value {
    (0..levels).fold(json!(1), |v, _| json!([v]))
}

/// The same limits on every path that puts effects in a cue: the whole list, one field of the
/// kind (as Paste Cue Properties sends it), the whole kind, an added cue, a paste, a
/// clipboard, a duplicate among others, a template and its edit. Refused whole, each time.
#[test]
fn effects_out_of_range_are_refused_on_every_path_that_carries_them() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    ws.cue_lists[0].cues.extend(cues_with(&vec![eq(1)].into()));
    let at = || Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let paths = MediaPaths {
        show_dir: None,
        style: PathStyle::Posix,
    };
    for (what, json) in bad() {
        for (n, name) in [(10, "audio"), (11, "mic"), (12, "video"), (13, "fade")] {
            let mut templated = ws.clone();
            let mut template = ws.find_cue(cue_id(n)).unwrap().clone();
            template.triggers.hotkey_enabled = false;
            if let CueKind::Audio { media, .. } | CueKind::Video { media, .. } = &mut template.kind
            {
                *media = None;
            }
            templated
                .apply(Command::SetCueTemplate {
                    kind: name.into(),
                    template: Some(Box::new(template.clone())),
                })
                .unwrap();
            let effects = read(json.clone());
            let mut bad_cue = ws.find_cue(cue_id(n)).unwrap().clone();
            put(&mut bad_cue.kind, effects.clone());
            let kind = bad_cue.kind.clone();
            put(&mut template.kind, effects.clone());
            bad_cue.id = cue_id(99);
            let mut fields = serde_json::Map::new();
            fields.insert("effects".into(), json.clone());
            let property = CueProperty::Effects {
                list: Medium::Sound,
                value: effects,
            };
            let fields = CueProperty::KindFields { value: fields };
            let commands = [
                set(n, property.clone()),
                set(n, fields.clone()),
                set(n, CueProperty::Kind { value: kind }),
                Command::BatchSet {
                    ids: vec![cue_id(n)],
                    property: property.clone(),
                },
                Command::AddCue {
                    at: at(),
                    cue: bad_cue.clone(),
                    auto_number: false,
                },
                Command::Paste {
                    at: at(),
                    cues: vec![cue(98, group(vec![bad_cue.clone()]))],
                },
                Command::PasteClipboard {
                    at: at(),
                    cues: vec![bad_cue.clone()],
                    source_dir: None,
                },
                Command::SetCueTemplate {
                    kind: name.into(),
                    template: Some(Box::new(template)),
                },
                Command::SetCueTemplateProperty {
                    kind: name.into(),
                    property,
                },
                Command::SetCueTemplateProperty {
                    kind: name.into(),
                    property: fields,
                },
            ];
            for (i, command) in commands.into_iter().enumerate() {
                let mut after = templated.clone();
                let command = command.prepare(&after, &paths, &mut || cue_id(97)).unwrap();
                assert!(
                    matches!(after.apply(command), Err(e) if refused(&e)),
                    "{what} on {name}, path {i}"
                );
                assert_eq!(after, templated, "{what} on {name}, path {i}");
            }
        }
    }
}

/// A command that holds effects which could not be read whole says so before it is passed on, on
/// every path, in the words applying it would use: written again it would no longer show.
#[test]
fn damaged_effects_are_known_before_a_command_is_passed_on() {
    let mut ws = workspace(cues_with(&vec![eq(1)].into()));
    for at in [OUTPUT, DEVICE] {
        let value = vec![eq(1)].into();
        ws.apply(of_patch(PatchProperty::Effects { at, value }))
            .unwrap();
    }
    let damaged = || read(json!(["no effect"]));
    let at = || Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let holding = |n: u128, id: u128, effects: Effects| {
        let mut cue = ws.find_cue(cue_id(n)).unwrap().clone();
        put(&mut cue.kind, effects);
        cue.id = cue_id(id);
        cue
    };
    let commands = |effects: &dyn Fn() -> Effects| {
        let mut commands = Vec::new();
        for n in 10..=13 {
            let kind = holding(n, n, effects()).kind;
            let added = holding(n, 90, effects());
            commands.extend([
                set(n, CueProperty::Kind { value: kind }),
                Command::AddCue {
                    at: at(),
                    cue: added.clone(),
                    auto_number: false,
                },
                Command::Paste {
                    at: at(),
                    cues: vec![
                        holding(n, 91, Effects::default()),
                        cue(98, group(vec![added])),
                    ],
                },
            ]);
        }
        for list in [Medium::Sound, Medium::Picture] {
            let value = effects();
            commands.push(set(12, CueProperty::Effects { list, value }));
        }
        let property = CueProperty::Effects {
            list: Medium::Sound,
            value: effects(),
        };
        commands.push(Command::BatchSet {
            ids: vec![cue_id(10), cue_id(11)],
            property,
        });
        let mut picture = holding(12, 92, Effects::default());
        let CueKind::Video { picture: look, .. } = &mut picture.kind else {
            panic!("a Video cue");
        };
        look.picture_effects = effects();
        commands.push(Command::AddCue {
            at: at(),
            cue: picture,
            auto_number: false,
        });
        let chain = || OutputChain {
            channels: 1,
            effects: effects(),
        };
        let mut added = patch(2, 1);
        added.outputs[0].chain = chain();
        let outputs = added.outputs.clone();
        let devices = vec![DeviceOutputLevel {
            device_output: 5,
            level_db: 0.0,
            mute: false,
            solo: false,
            chain: chain(),
        }];
        let mut by_device = patch(3, 1);
        by_device.device_outputs = devices.clone();
        for patch in [added, by_device] {
            commands.push(Command::AddPatch { index: 0, patch });
        }
        commands.push(of_patch(PatchProperty::Outputs { value: outputs }));
        commands.push(of_patch(PatchProperty::DeviceOutputs { value: devices }));
        for at in [OUTPUT, DEVICE] {
            let value = effects();
            commands.push(of_patch(PatchProperty::Effects { at, value }));
        }
        commands
    };
    let bad = commands(&damaged);
    for command in commands(&Effects::default) {
        assert_eq!(command.damaged_effects(), None, "{command:?}");
    }
    for command in bad {
        let batch = Command::Transaction {
            commands: vec![
                set(10, CueProperty::Flagged { value: true }),
                command.clone(),
            ],
        };
        for command in [command, batch] {
            let said = command.damaged_effects().expect("known").to_string();
            assert!(said.contains("its effects are not valid"), "{said}");
            let refusal = ws.clone().apply(command.clone()).unwrap_err().to_string();
            assert_eq!(said, refusal, "{command:?}");
        }
    }
    // Those applying says otherwise of, or that `prepare` gives other ids.
    let template = Box::new(holding(10, 90, damaged()));
    let property = || CueProperty::Effects {
        list: Medium::Sound,
        value: damaged(),
    };
    for command in [
        Command::PasteClipboard {
            at: at(),
            cues: vec![holding(10, 90, damaged())],
            source_dir: None,
        },
        Command::SetCueTemplate {
            kind: "audio".into(),
            template: Some(template),
        },
        Command::SetCueTemplateProperty {
            kind: "audio".into(),
            property: property(),
        },
        Command::SetCueListProperty {
            id: list_id(1),
            property: property(),
        },
    ] {
        assert!(command.damaged_effects().is_some_and(|e| refused(&e)));
    }
}

fn refused(error: &CommandError) -> bool {
    match error {
        CommandError::InvalidCue(_) | CommandError::InvalidModel(_) => true,
        CommandError::InTransaction { source, .. } => refused(source),
        _ => false,
    }
}

/// One parameter out of range, or one effect too many, by the edits of a chain.
#[test]
fn an_edit_past_a_range_or_the_limit_is_refused() {
    let full: Effects = (1..=8).map(eq).collect::<Vec<_>>().into();
    let mut ws = workspace(cues_with(&full));
    for value in [
        ParamValue::Number(24.5),
        ParamValue::Number(f64::NAN),
        ParamValue::Number(f64::INFINITY),
        ParamValue::Switch(true),
    ] {
        let before = ws.clone();
        let command = edit(10, param(1, "band_1.gain", value));
        let error = ws.apply(command).unwrap_err();
        assert!(refused(&error), "{error}");
        assert_eq!(ws, before);
    }
    let error = ws.apply(edit(10, gain(30.0))).unwrap_err().to_string();
    assert!(error.contains("“band 2 gain” of its eq effect"), "{error}");
    for (index, effect) in [(8, eq(9)), (0, eq(1))] {
        let error = ws
            .apply(edit(10, EffectEdit::Add { index, effect }))
            .unwrap_err();
        assert!(refused(&error), "{error}");
    }
    // An edit's own effect is not read leniently: garbage in it is a malformed message.
    let garbage =
        json!({"type": "add", "index": 0, "effect": {"id": fx(9), "kind": "eq", "params": 3}});
    assert!(serde_json::from_value::<EffectEdit>(garbage).is_err());
}

/// The file with each bad list opens, with a warning; what it loads is valid, saves, and loads
/// back with nothing left to say but which effects openLab lacks.
#[test]
fn bad_effects_in_a_file_load_with_a_warning_and_save_clean() {
    for (what, json) in bad() {
        let base = workspace(cues_with(&Effects::default()));
        let mut file: Value = serde_json::from_str(&show_text(&base)).unwrap();
        for c in file["workspace"]["cue_lists"][0]["cues"]
            .as_array_mut()
            .unwrap()
        {
            c["kind"]["effects"] = json.clone();
        }
        let loaded = load_show(&file.to_string()).unwrap();
        let found = issues(&loaded.warnings);
        assert!(found.len() >= 4, "{what}: {found:?}");
        for w in &loaded.warnings {
            assert!(!w.to_string().is_empty());
        }
        let again = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
        assert_eq!(again.workspace, loaded.workspace, "{what}");
        for issue in issues(&again.warnings) {
            assert!(
                matches!(
                    issue,
                    EffectIssue::Missing { .. } | EffectIssue::TooLarge { .. }
                ),
                "{what}: {issue:?}"
            );
        }
    }
}

/// The show-file fuzz seed for effects holds one of each fault, in a cue and a patch: it opens
/// with them reported and saves to a file with only the effects openLab lacks to report.
#[test]
fn the_fuzz_seed_of_bad_effects_opens_and_saves_clean() {
    let seed = include_str!("../../../fuzz/seeds/effects-out-of-range.openlab");
    let loaded = load_show(seed).unwrap();
    let found = issues(&loaded.warnings);
    assert!(found.contains(&EffectIssue::Damaged));
    assert!(found.contains(&EffectIssue::Id));
    assert!(found.iter().any(|i| matches!(i, EffectIssue::Param { .. })));
    assert!(
        found
            .iter()
            .any(|i| matches!(i, EffectIssue::TooDeep { .. }))
    );
    let again = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert_eq!(again.workspace, loaded.workspace);
    let left = issues(&again.warnings);
    assert_eq!(left.len(), again.warnings.len(), "{:?}", again.warnings);
    assert!(
        left.iter()
            .all(|i| matches!(i, EffectIssue::Missing { .. }))
    );
}

/// What the repair makes of a value: the nearest one it may hold, or the default; a repeated or
/// missing id becomes one of its own on a cue, and the effect goes from a Fade.
#[test]
fn a_load_repair_keeps_as_much_as_it_can() {
    let list = read(json!([
        {"id": fx(1), "kind": "eq", "params": {
            "band_1": {"gain": 99, "freq": "x"}, "low_pass": {"slope": 23}, "novelty": 1}},
        {"id": fx(1), "on": false, "kind": "delay"},
        {"kind": "reverb"},
    ]));
    let loaded = load_show(&show_text(&workspace(cues_with(&list)))).unwrap();
    let on_cue = effects_of(&loaded.workspace, 10);
    let kinds: Vec<_> = on_cue.iter().map(|e| (e.kind().unwrap(), e.on)).collect();
    assert_eq!(
        kinds,
        [
            (EffectKind::Eq, true),
            (EffectKind::Delay, false),
            (EffectKind::Reverb, true)
        ]
    );
    let number = |key: &str| on_cue[0].param(key).unwrap();
    assert_eq!(number("band_1.gain"), ParamValue::Number(24.0));
    assert_eq!(number("band_1.freq"), ParamValue::Number(200.0));
    assert_eq!(number("low_pass.slope"), ParamValue::Number(24.0));
    assert_eq!(on_cue[0].id, fx(1), "the first keeps its id");
    let ids: std::collections::HashSet<_> = on_cue.iter().map(|e| e.id).collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&fx(0)));
    assert_eq!(
        effects_of(&loaded.workspace, 13)
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        [fx(1)]
    );
}

/// An effect openLab does not have, a plug-in or a later version's, comes through a load, edits
/// around it, undo and a save as it was, key for key, and is reported.
#[test]
fn an_effect_openlab_does_not_have_is_kept_whole_and_reported() {
    let unknown = json!({
        "id": fx(3), "on": false, "kind": "granulator", "version": 7,
        "params": {"grains": 9007199254740993_u64, "shape": [1.5, null, {"deep": true}]},
    });
    let list = json!([plugin(2, 1000), eq(1), unknown]);
    let file = show_text(&workspace(cues_with(&read(list.clone()))));
    let loaded = load_show(&file).unwrap();
    let missing = |name: &str| EffectIssue::Missing {
        name: name.into(),
        medium: Medium::Sound,
    };
    let found = issues(&loaded.warnings);
    assert_eq!(
        found[..2],
        [missing("Big Hall"), missing("granulator")],
        "a plug-in by its name"
    );
    assert_eq!(found.len(), 8, "one for each on each cue");

    let mut ws = loaded.workspace;
    let saved = save_show(&ws).unwrap();
    let kept: Value = serde_json::from_str(&saved).unwrap();
    for n in 0..4 {
        assert_eq!(
            kept["workspace"]["cue_lists"][0]["cues"][n]["kind"]["effects"],
            list
        );
    }
    let mut history = History::new();
    for change in [
        gain(-3.0),
        EffectEdit::SetOn {
            id: fx(2),
            value: false,
        },
        EffectEdit::Move {
            id: fx(3),
            index: 0,
        },
    ] {
        history.execute(&mut ws, edit(10, change)).unwrap();
    }
    // Any other edit of the cue, and a copy of it, take it along.
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let original = ws.find_cue(cue_id(10)).unwrap().clone();
    let copy = prepare_paste(&ws, &[original], || cue_id(50)).unwrap();
    history
        .execute(&mut ws, Command::Paste { at, cues: copy })
        .unwrap();
    let copied = effects_of(&ws, 50);
    assert_eq!(copied, effects_of(&ws, 10));
    assert_eq!(copied[0], read(json!([unknown]))[0]);
    while history.undo(&mut ws).unwrap() {}
    assert_eq!(save_show(&ws).unwrap(), saved);
}

/// A show that already holds a state over the limit opens, and is not locked by it: the cue and
/// the patch can be edited, the state can go and come back by undo, and nothing makes it longer.
#[test]
fn a_loaded_effect_over_its_size_limit_can_be_edited_around() {
    let long = read(json!([plugin(2, MAX_PLUGIN_STATE_BYTES + 5), eq(1)]));
    let mut ws = workspace(cues_with(&long));
    ws.patches[0].outputs[0].chain.effects = long.clone();
    let loaded = load_show(&show_text(&ws)).unwrap();
    assert!(issues(&loaded.warnings).contains(&EffectIssue::TooLarge {
        name: "Big Hall".into()
    }));
    let mut ws = loaded.workspace;
    let before = ws.clone();
    let mut history = History::new();
    let of_patch = |property| Command::SetPatchProperty {
        id: patch_id(1),
        property,
    };
    let at = PatchPlace::Output { output: 0 };
    for command in [
        edit(10, gain(-3.0)),
        edit(10, EffectEdit::Remove { id: fx(2) }),
        of_patch(PatchProperty::MasterDb { value: -6.0 }),
        of_patch(PatchProperty::EditEffects {
            at,
            edit: gain(1.0),
        }),
        of_patch(PatchProperty::EditEffects {
            at,
            edit: EffectEdit::Remove { id: fx(2) },
        }),
    ] {
        assert!(history.execute(&mut ws, command).unwrap());
    }
    while history.undo(&mut ws).unwrap() {}
    assert_eq!(ws, before);
    let longer = read(json!([plugin(2, MAX_PLUGIN_STATE_BYTES + 6), eq(1)]));
    for command in [
        set(
            10,
            CueProperty::Effects {
                list: Medium::Sound,
                value: longer.clone(),
            },
        ),
        of_patch(PatchProperty::Effects { at, value: longer }),
    ] {
        let error = history.execute(&mut ws, command).unwrap_err();
        assert!(refused(&error), "{error}");
    }
    // A patch removed with one comes back by undo.
    let remove = Command::RemovePatch {
        id: patch_id(1),
        even_if_used: true,
    };
    history.execute(&mut ws, remove).unwrap();
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    // The largest effect an edit may bring fits in the frame that brings it.
    const { assert!(MAX_KEPT_EFFECT_BYTES < MAX_CLIENT_FRAME_BYTES) };
    const { assert!(MAX_KEPT_EFFECT_BYTES * MAX_CUE_EFFECTS < MAX_SERVER_FRAME_BYTES) };
}

/// The deepest effect openLab keeps, in a cue at the deepest group level, still saves to a file
/// it can open and goes to a client it can read.
#[test]
fn the_deepest_kept_effect_in_the_deepest_group_saves_and_loads() {
    let effect = json!([{
        "id": fx(1), "on": true, "kind": "granulator",
        "params": deep(MAX_KEPT_EFFECT_DEPTH),
    }]);
    let mut kind = audio();
    put(&mut kind, read(effect));
    let mut inner = cue(100, kind);
    for n in 0..(MAX_GROUP_DEPTH as u128 - 1) {
        inner = cue(200 + n, group(vec![inner]));
    }
    let loaded = load_show(&show_text(&workspace(vec![inner]))).unwrap();
    assert_eq!(
        issues(&loaded.warnings),
        [EffectIssue::Missing {
            medium: Medium::Sound,
            name: "granulator".into()
        }]
    );
    let saved = save_show(&loaded.workspace).unwrap();
    assert_eq!(load_show(&saved).unwrap().workspace, loaded.workspace);
}

/// A copy of a cue keeps its effects' ids, which are the cue's own, so a Fade finds its
/// target's effects by them: a Fade copied alone in the original, one copied with its target in
/// the copy.
#[test]
fn a_duplicated_cue_keeps_its_effect_ids_so_a_fade_still_finds_them() {
    let list: Effects = vec![eq(1), Effect::new(fx(2), EffectKind::Reverb)].into();
    let mut ws = workspace(cues_with(&list));
    ws.apply(edit(13, EffectEdit::Remove { id: fx(1) }))
        .unwrap();
    let of = |n| ws.find_cue(cue_id(n)).unwrap().clone();
    let mut next = 50;
    let copies = prepare_paste(&ws, &[of(10), of(13)], || {
        next += 1;
        cue_id(next)
    })
    .unwrap();
    let alone = prepare_paste(&ws, &[of(13)], || cue_id(60)).unwrap();
    let at = |index| Position {
        list: list_id(1),
        parent: None,
        index,
    };
    for cues in [copies, alone] {
        ws.apply(Command::Paste { at: at(4), cues }).unwrap();
    }
    for (fade, target) in [(13, 10), (52, 51), (60, 10)] {
        let fade_cue = ws.find_cue(cue_id(fade)).unwrap();
        assert_eq!(fade_cue.kind.target(), Some(cue_id(target)));
        let named = effects_of(&ws, fade);
        assert_eq!(named.len(), 1);
        let found = effects_of(&ws, target).get(named[0].id).cloned().unwrap();
        assert_eq!(found.kind(), named[0].kind(), "fade {fade}");
    }
    assert_eq!(validate_effects(&ws), []);
}

fn of_patch(property: PatchProperty) -> Command {
    Command::SetPatchProperty {
        id: patch_id(1),
        property,
    }
}

const OUTPUT: PatchPlace = PatchPlace::Output { output: 0 };
const DEVICE: PatchPlace = PatchPlace::DeviceOutput { device_output: 5 };

/// The effects of a patch's cue outputs and device outputs: edited, coalesced, undone and
/// redone; a device output given back what it had by default leaves the list.
#[test]
fn the_effects_of_a_patch_output_are_edited_undone_and_redone() {
    let mut ws = workspace(vec![]);
    let plain = serde_json::to_string(&ws).unwrap();
    let mut history = History::new();
    for at in [OUTPUT, DEVICE] {
        let mut states = vec![ws.clone()];
        let add = EffectEdit::Add {
            index: 0,
            effect: eq(1),
        };
        for property in [
            PatchProperty::EditEffects { at, edit: add },
            PatchProperty::Channels { at, value: 2 },
            PatchProperty::EditEffects {
                at,
                edit: gain(-6.0),
            },
        ] {
            assert!(history.execute(&mut ws, of_patch(property)).unwrap());
            states.push(ws.clone());
        }
        let steps = history.undo_len();
        for db in 1..50 {
            let property = PatchProperty::EditEffects {
                at,
                edit: gain(f64::from(db) / 10.0),
            };
            history
                .execute_coalescing(&mut ws, of_patch(property), Some("drag"))
                .unwrap();
        }
        assert_eq!(history.undo_len(), steps + 1);
        let last = ws.clone();
        for state in states.iter().rev() {
            history.undo(&mut ws).unwrap();
            assert_eq!(&ws, state);
        }
        while history.redo(&mut ws).unwrap() {}
        assert_eq!(ws, last);
        let saved = save_show(&ws).unwrap();
        assert_eq!(load_show(&saved).unwrap().workspace, ws);
        for property in [
            PatchProperty::Effects {
                at,
                value: Effects::default(),
            },
            PatchProperty::Channels { at, value: 1 },
        ] {
            history.execute(&mut ws, of_patch(property)).unwrap();
        }
        assert_eq!(serde_json::to_string(&ws).unwrap(), plain, "none left");
    }
}

/// The limits hold on every path that gives a patch effects: an edit, the whole list, the
/// outputs as one, an added patch and a file. Four an output; the last output has none to pair
/// with, and pairs do not overlap.
#[test]
fn a_patch_output_s_effects_and_pairs_keep_their_limits() {
    let four: Effects = (1..=4).map(eq).collect::<Vec<_>>().into();
    let five: Effects = (1..=5).map(eq).collect::<Vec<_>>().into();
    let mut ws = workspace(vec![]);
    ws.patches = vec![patch(1, 3)];
    for at in [OUTPUT, DEVICE] {
        ws.apply(of_patch(PatchProperty::Effects {
            at,
            value: four.clone(),
        }))
        .unwrap();
    }
    ws.apply(of_patch(PatchProperty::Channels {
        at: OUTPUT,
        value: 2,
    }))
    .unwrap();
    let chain = |channels, effects: &Effects| OutputChain {
        channels,
        effects: effects.clone(),
    };
    let outputs = |chains: [OutputChain; 3]| {
        chains
            .map(|chain| PatchOutput {
                chain,
                ..patch_output()
            })
            .to_vec()
    };
    let none = Effects::default();
    let wrong = [
        (
            "five",
            [chain(1, &five), chain(1, &none), chain(1, &none)],
            1,
        ),
        (
            "last",
            [chain(1, &none), chain(1, &none), chain(2, &none)],
            1,
        ),
        (
            "over",
            [chain(2, &none), chain(2, &none), chain(1, &none)],
            1,
        ),
        (
            "zero",
            [chain(0, &none), chain(1, &none), chain(1, &none)],
            1,
        ),
        (
            "three",
            [chain(3, &none), chain(1, &none), chain(1, &none)],
            1,
        ),
    ];
    let mut commands: Vec<Command> = vec![
        of_patch(PatchProperty::Effects {
            at: OUTPUT,
            value: five.clone(),
        }),
        of_patch(PatchProperty::Effects {
            at: DEVICE,
            value: five.clone(),
        }),
        of_patch(PatchProperty::EditEffects {
            at: OUTPUT,
            edit: EffectEdit::Add {
                index: 0,
                effect: eq(5),
            },
        }),
        of_patch(PatchProperty::EditEffects {
            at: OUTPUT,
            edit: gain(99.0),
        }),
    ];
    for (at, value) in [
        (PatchPlace::Output { output: 1 }, 2),
        (PatchPlace::Output { output: 2 }, 2),
        (PatchPlace::DeviceOutput { device_output: 63 }, 2),
        (OUTPUT, 3),
        (DEVICE, 0),
    ] {
        commands.push(of_patch(PatchProperty::Channels { at, value }));
    }
    for (what, chains, warnings) in wrong {
        let value = outputs(chains);
        let bad = OutputPatch {
            outputs: value.clone(),
            ..patch(2, 3)
        };
        commands.push(of_patch(PatchProperty::Outputs { value }));
        commands.push(Command::AddPatch {
            index: 0,
            patch: bad.clone(),
        });
        let mut file = workspace(vec![]);
        file.patches = vec![bad];
        let loaded = load_show(&show_text(&file)).unwrap();
        assert_eq!(loaded.warnings.len(), warnings, "{what}");
        let saved = save_show(&loaded.workspace).unwrap();
        assert_eq!(load_show(&saved).unwrap().warnings, [], "{what}");
    }
    let before = ws.clone();
    for command in commands {
        let error = ws.apply(command.clone()).unwrap_err();
        assert!(refused(&error), "{command:?}: {error}");
        assert_eq!(ws, before);
    }
    for at in [
        PatchPlace::Output { output: 3 },
        PatchPlace::DeviceOutput { device_output: 64 },
    ] {
        let edit = gain(0.0);
        assert!(
            ws.apply(of_patch(PatchProperty::EditEffects { at, edit }))
                .is_err()
        );
    }
    // A patch made smaller has no pair past its end, and undo brings it back.
    let undo = ws
        .apply(of_patch(PatchProperty::ChannelCount { value: 1 }))
        .unwrap();
    assert_eq!(ws.patches[0].outputs[0].chain, chain(1, &four));
    ws.apply(undo).unwrap();
    assert_eq!(ws, before);
    // Garbage where the count is, is one channel and a warning.
    let mut file: Value = serde_json::from_str(&show_text(&workspace(vec![]))).unwrap();
    file["workspace"]["patches"][0]["outputs"][0]["channels"] = json!("two");
    let loaded = load_show(&file.to_string()).unwrap();
    assert_eq!(loaded.warnings.len(), 1);
    assert_eq!(loaded.workspace.patches[0].outputs[0].chain.channels, 1);
}

/// A show without effects says nothing of them, so it saves as it did before they existed.
#[test]
fn a_show_without_effects_has_no_key_of_them() {
    let ws = workspace(cues_with(&Effects::default()));
    let saved = save_show(&ws).unwrap();
    assert!(!saved.contains("effects"));
    let patch = serde_json::to_string(&ws.patches).unwrap();
    assert!(!patch.contains("channels"));
}

/// The list an edit acts on is the sound's when it is not named, and is then not written; one
/// openLab does not have is an error, never taken for the sound's.
#[test]
fn an_edit_names_its_list_and_the_sound_s_is_the_default() {
    for mut json in [
        json!({"type": "effects", "value": []}),
        json!({"type": "edit_effects", "edit": {"type": "remove", "id": fx(1)}}),
    ] {
        let plain: CueProperty = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&plain).unwrap(), json);
        json["list"] = json!("sound");
        assert_eq!(
            serde_json::from_value::<CueProperty>(json.clone()).unwrap(),
            plain
        );
        json["list"] = json!("smell");
        assert!(serde_json::from_value::<CueProperty>(json).is_err());
    }
}

/// Several cues given the same effects, and one property of a kind that leaves effects out.
#[test]
fn effects_are_set_on_several_cues_at_once_and_by_the_kind_s_field() {
    let mut ws = workspace(cues_with(&Effects::default()));
    let before = ws.clone();
    let value: Effects = vec![eq(1)].into();
    let undo = ws
        .apply(Command::BatchSet {
            ids: (10..=13).map(cue_id).collect(),
            property: CueProperty::Effects {
                list: Medium::Sound,
                value: value.clone(),
            },
        })
        .unwrap();
    assert!((10..=13).all(|n| effects_of(&ws, n) == value));
    ws.apply(undo).unwrap();
    assert_eq!(ws, before);
    for (n, name) in [(10, "audio"), (11, "mic"), (12, "video"), (13, "fade")] {
        assert_eq!(omitted_kind_field(name, "effects"), Some(json!([])));
        let mut fields = serde_json::Map::new();
        fields.insert("effects".into(), json!([eq(1)]));
        ws.apply(set(n, CueProperty::KindFields { value: fields }))
            .unwrap();
        assert_eq!(effects_of(&ws, n), value);
    }
}

// ---- Pictures (VID-10): effects and blend modes of Video and Text cues ----

fn colour(n: u128) -> Effect {
    Effect::new(fx(n), EffectKind::Colour)
}

/// A Video cue (20), a Text cue (21), a Fade of the first (22) and an Audio cue (23).
fn picture_cues() -> Workspace {
    let mut ws = workspace(vec![
        cue(20, video()),
        cue(21, text()),
        cue(22, fade(20)),
        cue(23, audio()),
    ]);
    ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
    ws
}

fn pictures_of(ws: &Workspace, n: u128) -> Effects {
    let kind = &ws.find_cue(cue_id(n)).unwrap().kind;
    kind.picture_effects().unwrap().clone()
}

fn pictures(value: Value) -> CueProperty {
    CueProperty::Effects {
        list: Medium::Picture,
        value: read(value),
    }
}

fn picture_edit(n: u128, edit: EffectEdit) -> Command {
    set(
        n,
        CueProperty::EditEffects {
            list: Medium::Picture,
            edit,
        },
    )
}

fn blend(n: u128, value: BlendMode) -> Command {
    set(n, CueProperty::BlendMode { value })
}

fn tick(param: &str, value: bool) -> EffectEdit {
    EffectEdit::SetFade {
        id: fx(1),
        param: param.into(),
        value,
    }
}

/// Each new command on each cue that takes it, all of it saved and loaded, then undone and
/// redone.
#[test]
fn a_picture_s_effects_and_blend_mode_are_edited_saved_and_undone() {
    let mut ws = picture_cues();
    let before = ws.clone();
    let mut history = History::new();
    let add = |n, effect| picture_edit(n, EffectEdit::Add { index: 0, effect });
    let mut commands = vec![
        blend(20, BlendMode::Multiply),
        blend(21, BlendMode::Luminosity),
        set(21, pictures(json!([eq_of("tint", 2)]))),
    ];
    for n in [20, 21, 22] {
        commands.push(add(n, colour(1)));
        commands.push(picture_edit(
            n,
            param(1, "saturation", ParamValue::Number(0.0)),
        ));
    }
    commands.push(picture_edit(22, tick("saturation", true)));
    commands.push(picture_edit(22, tick("brightness", true)));
    commands.push(picture_edit(22, tick("brightness", false)));
    for command in commands {
        assert!(history.execute(&mut ws, command).unwrap());
    }
    assert_eq!(
        pictures_of(&ws, 22)[0].ticked().collect::<Vec<_>>(),
        ["saturation"]
    );
    assert_eq!(pictures_of(&ws, 20)[0].ticked().count(), 0);
    // The sound's list of the Video cue is another one.
    assert!(
        ws.find_cue(cue_id(20))
            .unwrap()
            .kind
            .effects()
            .unwrap()
            .is_empty()
    );

    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.warnings, []);
    assert_eq!(loaded.workspace, ws);
    let after = ws.clone();
    while history.undo(&mut ws).unwrap() {}
    assert_eq!(ws, before);
    while history.redo(&mut ws).unwrap() {}
    assert_eq!(ws, after);
}

fn eq_of(kind: &str, n: u128) -> Value {
    json!({"id": fx(n), "kind": kind})
}

/// Every path that carries a picture's effects or blend mode refuses a bad one, and a kind that
/// has no picture takes none.
#[test]
fn bad_pictures_are_refused_on_every_path() {
    let mut ws = picture_cues();
    let before = ws.clone();
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    let bad_effects = [
        json!([{"id": fx(1), "kind": "colour", "params": {"saturation": 4.1}}]),
        json!([{"id": fx(1), "kind": "tint", "params": {"mode": 0.5}}]),
        json!([eq_of("eq", 1)]),
        json!([colour(1), colour(1)]),
        json!((1..=9).map(colour).collect::<Vec<_>>()),
        // Only a Fade ticks numbers, and only numbers.
        json!([{"id": fx(1), "kind": "colour", "fade": ["hue"]}]),
        json!([{"id": fx(1), "kind": "tint", "fade": ["mode"]}]),
    ];
    for value in bad_effects {
        let mut fields = serde_json::Map::new();
        fields.insert("picture_effects".into(), value.clone());
        let mut kind = video();
        if let CueKind::Video { picture, .. } = &mut kind {
            picture.picture_effects = read(value.clone());
        }
        for command in [
            set(20, pictures(value.clone())),
            set(20, CueProperty::KindFields { value: fields }),
            set(
                20,
                CueProperty::Kind {
                    value: kind.clone(),
                },
            ),
            Command::AddCue {
                at: at.clone(),
                cue: cue(30, kind.clone()),
                auto_number: false,
            },
            Command::Paste {
                at: at.clone(),
                cues: vec![cue(30, kind.clone())],
            },
        ] {
            let error = ws.apply(command).unwrap_err();
            assert!(refused(&error), "{value}: {error}");
        }
    }
    // A picture's effect is no sound's.
    let sound = CueProperty::Effects {
        list: Medium::Sound,
        value: vec![colour(1)].into(),
    };
    assert!(refused(&ws.apply(set(23, sound)).unwrap_err()));

    let mut fields = serde_json::Map::new();
    fields.insert("blend_mode".into(), json!("glow"));
    let kind_field = set(21, CueProperty::KindFields { value: fields });
    for command in [blend(20, BlendMode::Invalid), kind_field] {
        assert!(refused(&ws.apply(command).unwrap_err()));
    }
    for command in [
        blend(23, BlendMode::Add),
        set(23, pictures(json!([]))),
        edit(21, EffectEdit::Remove { id: fx(1) }),
    ] {
        assert!(matches!(
            ws.apply(command).unwrap_err(),
            CommandError::PropertyNotApplicable(_)
        ));
    }
    ws.apply(picture_edit(
        20,
        EffectEdit::Add {
            index: 0,
            effect: colour(1),
        },
    ))
    .unwrap();
    let held = ws.clone();
    for change in [tick("hue", true), tick("gain", true)] {
        assert!(ws.apply(picture_edit(20, change)).is_err());
        assert_eq!(ws, held);
    }
    assert_ne!(held, before);
}

/// A file's bad picture opens with a warning and saves clean; a show from before pictures had
/// effects opens with none.
#[test]
fn a_bad_picture_in_a_file_loads_repaired_and_an_old_show_has_none() {
    let saved = save_show(&picture_cues()).unwrap();
    assert!(!saved.contains("effects") && !saved.contains("blend_mode"));
    let loaded = load_show(&saved).unwrap();
    assert_eq!(loaded.warnings, []);
    assert!(pictures_of(&loaded.workspace, 20).is_empty());

    let mut file: Value = serde_json::from_str(&saved).unwrap();
    let cues = &mut file["workspace"]["cue_lists"][0]["cues"];
    cues[0]["kind"]["blend_mode"] = json!(7);
    cues[0]["kind"]["picture_effects"] = json!([
        {"id": fx(1), "kind": "gamma", "params": {"power": 99}},
        eq_of("reverb", 2),
        {"id": fx(3), "kind": "kaleidoscope", "sides": 6},
    ]);
    cues[1]["kind"]["blend_mode"] = json!("from_a_later_openlab");
    let loaded = load_show(&file.to_string()).unwrap();
    let found = issues(&loaded.warnings);
    assert!(found.contains(&EffectIssue::WrongMedium {
        kind: EffectKind::Reverb,
        count: 1
    }));
    assert!(found.contains(&EffectIssue::Missing {
        name: "kaleidoscope".into(),
        medium: Medium::Picture
    }));
    let modes = (loaded.warnings.iter())
        .filter(|w| {
            matches!(
                w.kind,
                IssueKind::InvalidValue {
                    field: "blend_mode"
                }
            )
        })
        .count();
    assert_eq!(modes, 2);
    let effects = pictures_of(&loaded.workspace, 20);
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].param("power"), Some(ParamValue::Number(10.0)));
    // The stage host is given openLab's own alone.
    assert_eq!(effects.drawable(), effects[..1]);
    let clean = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert_eq!(clean.workspace, loaded.workspace);
    assert_eq!(issues(&clean.warnings).len(), 1, "the unknown one, kept");
}

/// However many effects of the other medium a file holds, each kind is reported once, with how
/// many there were, and they take no place among the eight.
#[test]
fn effects_of_the_wrong_medium_are_reported_once_a_kind() {
    let mut file: Value = serde_json::from_str(&save_show(&picture_cues()).unwrap()).unwrap();
    let mut list: Vec<Value> = (1..=1000).map(|n| eq_of("reverb", n)).collect();
    list.extend((1001..=1500).map(|n| eq_of("delay", n)));
    list.extend((1501..=1508).map(|n| eq_of("gamma", n)));
    file["workspace"]["cue_lists"][0]["cues"][0]["kind"]["picture_effects"] = json!(list);
    let loaded = load_show(&file.to_string()).unwrap();
    assert_eq!(
        issues(&loaded.warnings),
        [
            EffectIssue::WrongMedium {
                kind: EffectKind::Reverb,
                count: 1000
            },
            EffectIssue::WrongMedium {
                kind: EffectKind::Delay,
                count: 500
            },
        ]
    );
    assert_eq!(pictures_of(&loaded.workspace, 20).len(), 8);
}

/// A Fade's number for a picture's effect is what the effect goes to or, in a relative Fade, what
/// is added to it: it may be either whatever the mode is now, so switching the mode both ways, an
/// undo and a save lose nothing. Past both it is refused in an edit and held at the end in a file;
/// a cue's own number keeps to its range.
#[test]
fn a_fade_keeps_signed_amounts_of_picture_effects_through_its_modes() {
    let mut ws = picture_cues();
    let mut history = History::new();
    let list = json!([eq_of("colour", 1), eq_of("temperature", 2)]);
    for n in [20, 22] {
        history
            .execute(&mut ws, set(n, pictures(list.clone())))
            .unwrap();
    }
    let number = |effect, key, v| param(effect, key, ParamValue::Number(v));
    let mode = |mode: &str| {
        let fields = json!({ "mode": mode });
        let value = serde_json::from_value(json!({ "type": "kind_fields", "value": fields }));
        set(22, value.unwrap())
    };
    history.execute(&mut ws, mode("relative")).unwrap();
    // Contrast is 0 to 4, so 4 wide either way; kelvin 4000 to 25000, 21000 wide.
    for edit in [
        number(1, "contrast", -4.0),
        number(2, "kelvin", 25_000.0),
        number(2, "kelvin", -21_000.0),
    ] {
        history.execute(&mut ws, picture_edit(22, edit)).unwrap();
    }
    for edit in [
        number(1, "contrast", -4.1),
        number(1, "contrast", 4.1),
        number(2, "kelvin", -21_001.0),
        number(2, "kelvin", 25_001.0),
    ] {
        let error = history
            .execute(&mut ws, picture_edit(22, edit))
            .unwrap_err();
        assert!(refused(&error), "{error:?}");
    }
    let own = picture_edit(20, number(1, "contrast", -1.0));
    assert!(refused(&history.execute(&mut ws, own).unwrap_err()));

    let held = pictures_of(&ws, 22);
    assert_eq!(held[0].param("contrast"), Some(ParamValue::Number(-4.0)));
    for m in ["absolute", "relative", "absolute"] {
        history.execute(&mut ws, mode(m)).unwrap();
        assert_eq!(pictures_of(&ws, 22), held, "{m}");
    }
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.warnings, []);
    assert_eq!(pictures_of(&loaded.workspace, 22), held);
    history.undo(&mut ws).unwrap();
    assert_eq!(pictures_of(&ws, 22), held);

    let far = save_show(&ws).unwrap().replace("-4.0", "-40.0");
    let loaded = load_show(&far).unwrap();
    assert_eq!(
        issues(&loaded.warnings),
        [EffectIssue::Param {
            kind: EffectKind::Colour,
            param: "contrast"
        }]
    );
    assert_eq!(pictures_of(&loaded.workspace, 22), held);
}
