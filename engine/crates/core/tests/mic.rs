// SPDX-License-Identifier: GPL-3.0-or-later
//! Live audio input (CT-02, AUD-20): audio input patches and the Mic cue in the model, their
//! edits, undo and redo, and the show file. The engine's playing tests are in
//! `engine/tests/control/mic.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use openlab_core::*;

fn ws_with_input(cues: Vec<Cue>) -> Workspace {
    let mut ws = workspace(cues);
    ws.input_patches.push(input_patch());
    ws
}

fn fields(json: serde_json::Value) -> CueProperty {
    CueProperty::KindFields {
        value: json.as_object().unwrap().clone(),
    }
}

fn mic_of(ws: &Workspace) -> (Option<InputPatchId>, u16, u16, Option<PatchId>, f64) {
    match &ws.cue_lists[0].cues[0].kind {
        CueKind::Mic {
            input_patch,
            channels,
            first_channel,
            patch,
            duration,
            ..
        } => (*input_patch, *channels, *first_channel, *patch, *duration),
        other => panic!("{other:?}"),
    }
}

/// Applies `command`, then its undo and the undo's undo (redo), checking each state.
fn edit_undo_redo(ws: &mut Workspace, command: Command) {
    let before = ws.clone();
    let undo = ws.apply(command).unwrap();
    let after = ws.clone();
    assert_ne!(before, after, "the edit changed nothing");
    let redo = ws.apply(undo).unwrap();
    assert_eq!(*ws, before, "undo");
    ws.apply(redo).unwrap();
    assert_eq!(*ws, after, "redo");
}

/// A Mic cue's input patch, channels, first channel, output patch, duration and levels are each
/// edited, undone and redone; a value out of range is refused and changes nothing (QLab 5
/// manual p. 186: 1 to 24 channels).
#[test]
fn mic_cue_edits_undo_and_redo_and_refuse_values_out_of_range() {
    let mut ws = ws_with_input(vec![cue(1, mic())]);
    for bad in [
        serde_json::json!({"channels": 0}),
        serde_json::json!({"channels": 25}),
        serde_json::json!({"first_channel": 0}),
        serde_json::json!({"first_channel": 65}),
        serde_json::json!({"duration": -1.0}),
        serde_json::json!({"duration": f64::MAX}),
    ] {
        let before = ws.clone();
        let result = ws.apply(Command::SetCueProperty {
            id: cue_id(1),
            property: fields(bad.clone()),
        });
        assert!(result.is_err(), "{bad}");
        assert_eq!(ws, before, "{bad}");
    }
    for good in [
        serde_json::json!({"channels": 24}),
        serde_json::json!({"first_channel": 3}),
        serde_json::json!({"input_patch": null}),
        serde_json::json!({"patch": null}),
    ] {
        edit_undo_redo(
            &mut ws,
            Command::SetCueProperty {
                id: cue_id(1),
                property: fields(good),
            },
        );
    }
    edit_undo_redo(
        &mut ws,
        Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Duration { value: 2.5 },
        },
    );
    assert_eq!(mic_of(&ws), (None, 24, 3, None, 2.5));
    let mut levels = ws.cue_lists[0].cues[0].kind.levels().unwrap().clone();
    levels.master_db = -10.0;
    let CueKind::Mic {
        input_patch,
        channels,
        first_channel,
        patch,
        duration,
        ..
    } = ws.cue_lists[0].cues[0].kind.clone()
    else {
        panic!()
    };
    edit_undo_redo(
        &mut ws,
        Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Kind {
                value: CueKind::Mic {
                    input_patch,
                    channels,
                    first_channel,
                    patch,
                    duration,
                    levels: Box::new(levels),
                    effects: Default::default(),
                },
            },
        },
    );
    assert_eq!(
        ws.cue_lists[0].cues[0].kind.levels().unwrap().master_db,
        -10.0
    );
}

/// Audio input patches: add, rename, set the device, move and remove, each undone and redone;
/// a patch a Mic cue uses is not removed unless asked; a bad device name or a 257th patch is
/// refused.
#[test]
fn input_patch_commands_edit_undo_and_redo() {
    let mut ws = ws_with_input(vec![cue(1, mic())]);
    let second = InputPatch {
        id: input_id(2),
        name: "Spare".into(),
        device: InputDevice::None,
    };
    edit_undo_redo(
        &mut ws,
        Command::AddInputPatch {
            index: 1,
            patch: second.clone(),
        },
    );
    assert!(matches!(
        ws.apply(Command::AddInputPatch {
            index: 0,
            patch: second.clone(),
        }),
        Err(CommandError::DuplicateInputPatchId(_))
    ));
    for device in ["", "a\nb", &"x".repeat(256)] {
        let before = ws.clone();
        assert!(
            ws.apply(Command::SetInputPatchProperty {
                id: input_id(2),
                property: InputPatchProperty::Device {
                    value: InputDevice::Named {
                        name: device.into(),
                    },
                },
            })
            .is_err(),
            "{device:?}"
        );
        assert_eq!(ws, before);
    }
    for property in [
        InputPatchProperty::Device {
            value: InputDevice::System,
        },
        InputPatchProperty::Device {
            value: InputDevice::Named {
                name: "Interface 2".into(),
            },
        },
        InputPatchProperty::Name {
            value: "Choir".into(),
        },
    ] {
        edit_undo_redo(
            &mut ws,
            Command::SetInputPatchProperty {
                id: input_id(2),
                property,
            },
        );
    }
    edit_undo_redo(
        &mut ws,
        Command::MoveInputPatch {
            id: input_id(2),
            index: 0,
        },
    );
    assert_eq!(ws.input_patches[0].name, "Choir");
    assert!(matches!(
        ws.apply(Command::RemoveInputPatch {
            id: input_id(1),
            even_if_used: false,
        }),
        Err(CommandError::InputPatchInUse { .. })
    ));
    edit_undo_redo(
        &mut ws,
        Command::RemoveInputPatch {
            id: input_id(1),
            even_if_used: true,
        },
    );
    assert!(matches!(
        ws.apply(Command::SetInputPatchProperty {
            id: input_id(1),
            property: InputPatchProperty::Name { value: "x".into() },
        }),
        Err(CommandError::InputPatchNotFound(_))
    ));
    while ws.input_patches.len() < MAX_INPUT_PATCHES {
        let n = ws.input_patches.len() as u128;
        ws.input_patches.push(InputPatch {
            id: input_id(100 + n),
            ..second.clone()
        });
    }
    assert!(
        ws.apply(Command::AddInputPatch {
            index: 0,
            patch: InputPatch {
                id: input_id(99),
                ..second
            },
        })
        .is_err()
    );
}

/// Every edit of an input patch names it in the change sent to the apps, and an output patch
/// a Mic cue uses is not removed unless asked.
#[test]
fn input_patch_edits_are_sent_and_a_used_output_patch_stays() {
    let mut ws = ws_with_input(vec![cue(1, mic())]);
    let command = Command::SetInputPatchProperty {
        id: input_id(1),
        property: InputPatchProperty::Name {
            value: "Choir".into(),
        },
    };
    let footprint = command.footprint();
    assert!(footprint.input_patches.changed.contains(&input_id(1)));
    assert!(matches!(
        ws.apply(Command::RemovePatch {
            id: patch_id(1),
            even_if_used: false,
        }),
        Err(CommandError::PatchInUse { .. })
    ));
}

/// Input patches and Mic cues round-trip through save and load; a show with bad values opens
/// with each put right and a warning, and an input patch past the limit is dropped.
#[test]
fn mic_saves_and_loads_and_bad_values_load_repaired() {
    let mut ws = ws_with_input(vec![cue(1, mic())]);
    ws.input_patches.push(InputPatch {
        id: input_id(2),
        name: "System".into(),
        device: InputDevice::System,
    });
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.workspace, ws);

    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let w = &mut doc["workspace"];
    w["input_patches"][1]["device"] = serde_json::json!({"type": "named", "name": "a\u{1}b"});
    let kind = &mut w["cue_lists"][0]["cues"][0]["kind"];
    kind["channels"] = 0.into();
    kind["first_channel"] = 900.into();
    kind["duration"] = (-4.0).into();
    let loaded = load_show(&doc.to_string()).unwrap();
    let fields: Vec<String> = loaded.warnings.iter().map(|w| w.to_string()).collect();
    assert!(loaded.warnings.len() >= 4, "{fields:?}");
    assert_eq!(mic_of(&loaded.workspace).1, 1);
    assert_eq!(mic_of(&loaded.workspace).2, MAX_INPUT_CHANNEL);
    assert_eq!(mic_of(&loaded.workspace).4, 0.0);
    let again = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert_eq!(
        again.workspace, loaded.workspace,
        "what loads repaired saves as it is"
    );
    // The show-file fuzzer's seed of the same: it loads repaired and saves as it loaded.
    let seed = load_show(include_str!("../../../fuzz/seeds/mic-out-of-range.openlab")).unwrap();
    assert!(seed.warnings.len() >= 4, "{:?}", seed.warnings);
    let again = load_show(&save_show(&seed.workspace).unwrap()).unwrap();
    assert_eq!(again.workspace, seed.workspace);

    // Channels beyond any u16, a device of the wrong shape: the file is refused, not panicked on.
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    doc["workspace"]["cue_lists"][0]["cues"][0]["kind"]["channels"] = 70_000.into();
    assert!(load_show(&doc.to_string()).is_err());
    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    doc["workspace"]["input_patches"][0]["device"] = "USB".into();
    assert!(load_show(&doc.to_string()).is_err());

    let mut many = ws.clone();
    for n in 0..=MAX_INPUT_PATCHES as u128 {
        many.input_patches.push(InputPatch {
            id: input_id(1000 + n),
            name: "More".into(),
            device: InputDevice::None,
        });
    }
    let loaded = load_show(&show_text(&many)).unwrap();
    assert_eq!(loaded.workspace.input_patches.len(), MAX_INPUT_PATCHES);
    assert!(
        loaded
            .warnings
            .iter()
            .any(|w| w.kind == IssueKind::TooManyInputPatches)
    );
}

/// A Mic cue pasted into a workspace without its patches takes that workspace's first input
/// and output patch; one with none set keeps none; one out of range is refused.
#[test]
fn a_pasted_mic_cue_takes_this_workspaces_patches_and_is_checked() {
    let mut other = cue(5, mic());
    if let CueKind::Mic {
        input_patch, patch, ..
    } = &mut other.kind
    {
        *input_patch = Some(input_id(77));
        *patch = Some(patch_id(77));
    }
    let mut unpatched = cue(6, mic());
    if let CueKind::Mic {
        input_patch, patch, ..
    } = &mut unpatched.kind
    {
        *input_patch = None;
        *patch = None;
    }
    let ws = ws_with_input(vec![]);
    let mut n = 100;
    let pasted = prepare_paste(&ws, &[other, unpatched], || {
        n += 1;
        cue_id(n)
    })
    .unwrap();
    let patches = |c: &Cue| match &c.kind {
        CueKind::Mic {
            input_patch, patch, ..
        } => (*input_patch, *patch),
        _ => panic!(),
    };
    assert_eq!(patches(&pasted[0]), (Some(input_id(1)), Some(patch_id(1))));
    assert_eq!(patches(&pasted[1]), (None, None));

    let mut ws = ws_with_input(vec![]);
    let mut bad = cue(7, mic());
    if let CueKind::Mic { channels, .. } = &mut bad.kind {
        *channels = 30;
    }
    let result = ws.apply(Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cue: bad,
        auto_number: false,
    });
    assert!(result.is_err());
    assert!(ws.cue_lists[0].cues.is_empty());
}
